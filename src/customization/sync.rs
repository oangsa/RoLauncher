//! Transactional Roblox cosmetic asset synchronization, conflict detection, and rollback.

use super::catalog::{is_allowed_roblox_rel_path, is_valid_family_stem, lookup_slot};
use super::storage::{
    AppliedFileOwnership, AppliedVersionState, AssetStore, CustomizationBackupStore,
    FontMappingMode, OriginalsStore, PendingSyncMarker, SavedCustomization, write_file_atomic_in,
};
use super::validation::{decode_and_verify_png, is_reparse_or_symlink};
use crate::fastflags::{RobloxInstallationReport, sha256_hex};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_FONT_FAMILY_JSON_BYTES: u64 = 512 * 1024;
const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_CUSTOMIZATION_WRITE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub fn inject_next_customization_write_failure() {
    FAIL_NEXT_CUSTOMIZATION_WRITE.with(|flag| flag.set(true));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomizationConflictPolicy {
    #[default]
    RequireClean,
    BackupAndApply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomizationSyncStatusKind {
    RobloxMissing,
    SyncDisabled,
    Applied,
    RestartRequired,
    VersionUpdateDetected,
    ExternalModification,
    InterruptedOperation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomizationSyncStatus {
    pub kind: CustomizationSyncStatusKind,
    pub message: String,
    pub running_roblox_count: usize,
    pub shared_scope_notice: String,
    pub restart_required: bool,
    pub conflicted_files: Vec<String>,
    pub owned_file_count: usize,
    pub pending_interrupted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFontFamily {
    pub family_key: String,
    pub display_name: String,
    pub face_count: usize,
    pub has_cloud_faces: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CustomizationSyncError {
    MissingInstallation(String),
    ExternalModification {
        message: String,
        conflicted_files: Vec<String>,
    },
    BackupFailed(String),
    UnsafePath(String),
    MissingAsset(String),
    Io(String),
}

impl std::fmt::Display for CustomizationSyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingInstallation(m)
            | Self::ExternalModification { message: m, .. }
            | Self::BackupFailed(m)
            | Self::UnsafePath(m)
            | Self::MissingAsset(m)
            | Self::Io(m) => f.write_str(m),
        }
    }
}

/// Verifies `versions_root`, `active_version_dir`, and every segment of `rel_path` are
/// non-symlinked, non-reparse-point paths strictly inside the verified Roblox Player version.
pub fn verified_content_target(
    versions_root: &Path,
    active_version_dir: &Path,
    rel_path: &str,
) -> Result<PathBuf, CustomizationSyncError> {
    if !is_allowed_roblox_rel_path(rel_path) {
        return Err(CustomizationSyncError::UnsafePath(format!(
            "Path '{rel_path}' is outside the cosmetic customization allowlist."
        )));
    }
    if is_reparse_or_symlink(versions_root) || is_reparse_or_symlink(active_version_dir) {
        return Err(CustomizationSyncError::UnsafePath(
            "Refusing to access Roblox installation through a symbolic link or reparse point."
                .into(),
        ));
    }
    let canon_root = versions_root.canonicalize().map_err(|_| {
        CustomizationSyncError::MissingInstallation("Roblox Versions directory unavailable.".into())
    })?;
    let canon_ver = active_version_dir.canonicalize().map_err(|_| {
        CustomizationSyncError::MissingInstallation(
            "Active Roblox version directory unavailable.".into(),
        )
    })?;
    if canon_ver.parent() != Some(canon_root.as_path()) {
        return Err(CustomizationSyncError::UnsafePath(
            "Active Roblox version path is outside the verified Versions root.".into(),
        ));
    }
    let exe = canon_ver.join("RobloxPlayerBeta.exe");
    if !exe.is_file() || is_reparse_or_symlink(&exe) {
        return Err(CustomizationSyncError::MissingInstallation(
            "RobloxPlayerBeta.exe is missing from the active version directory.".into(),
        ));
    }

    let mut cur = canon_ver;
    for segment in rel_path.split('/') {
        cur.push(segment);
        if is_reparse_or_symlink(&cur) {
            return Err(CustomizationSyncError::UnsafePath(format!(
                "Target path '{rel_path}' traverses a symbolic link or reparse point."
            )));
        }
    }
    Ok(cur)
}

/// Discovers Roblox's installed font-family manifests under `content/fonts/families/*.json` read-only.
pub fn discover_installed_font_families(
    versions_root: &Path,
    install: &RobloxInstallationReport,
) -> Vec<InstalledFontFamily> {
    let Some(ver_dir) = &install.active_version_dir else {
        return Vec::new();
    };
    if is_reparse_or_symlink(versions_root) || is_reparse_or_symlink(ver_dir) {
        return Vec::new();
    }
    let families_dir = ver_dir.join("content").join("fonts").join("families");
    if !families_dir.is_dir() || is_reparse_or_symlink(&families_dir) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&families_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_or_symlink(&path) || !path.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if !is_valid_family_stem(stem) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_FONT_FAMILY_JSON_BYTES {
            continue;
        }
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let display_name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(stem)
            .to_string();
        let faces = obj
            .get("faces")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let has_cloud_faces = faces.iter().any(|f| {
            f.get("assetId")
                .and_then(|a| a.as_str())
                .is_some_and(|id| id.starts_with("rbxassetid://"))
        });
        out.push(InstalledFontFamily {
            family_key: stem.to_string(),
            display_name,
            face_count: faces.len(),
            has_cloud_faces,
        });
    }
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    out
}

/// Reads the default Roblox cursor PNG bytes (preferring backed-up originals if already modified).
pub fn read_default_cursor_preview(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    originals: &OriginalsStore,
    slot_id: &str,
) -> Result<Option<Vec<u8>>, String> {
    let Some(slot) = lookup_slot(slot_id) else {
        return Err(format!("Unknown slot '{slot_id}'."));
    };
    if slot.category != super::catalog::AssetCategory::Cursor {
        return Err("Default image preview is only available for cursor slots.".into());
    }
    let (Some(active_ver), Some(ver_dir)) = (&install.active_version, &install.active_version_dir)
    else {
        return Ok(None);
    };

    if let Some(orig) = originals.get_entry(active_ver, slot.roblox_relative_path) {
        if !orig.existed {
            return Ok(None);
        }
        if let Some(sha) = &orig.sha256
            && let Ok(bytes) = originals.read_original(active_ver, slot.roblox_relative_path, sha)
            && decode_and_verify_png(&bytes).is_ok()
        {
            return Ok(Some(bytes));
        }
    }

    let target = verified_content_target(versions_root, ver_dir, slot.roblox_relative_path)
        .map_err(|e| e.to_string())?;
    if !target.is_file() {
        return Ok(None);
    }
    let meta = std::fs::metadata(&target).map_err(|e| e.to_string())?;
    if meta.len() > MAX_PREVIEW_BYTES {
        return Ok(None);
    }
    let bytes = std::fs::read(&target).map_err(|e| e.to_string())?;
    if decode_and_verify_png(&bytes).is_err() {
        return Ok(None);
    }
    Ok(Some(bytes))
}

#[derive(Clone, Debug)]
struct DesiredTarget {
    slot_id: String,
    bytes: Vec<u8>,
}

fn build_desired_targets(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    asset_store: &AssetStore,
    originals: &OriginalsStore,
    saved: &SavedCustomization,
) -> Result<BTreeMap<String, DesiredTarget>, CustomizationSyncError> {
    let mut desired = BTreeMap::new();
    if !saved.sync_enabled {
        return Ok(desired);
    }
    let (Some(active_ver), Some(ver_dir)) = (&install.active_version, &install.active_version_dir)
    else {
        return Ok(desired);
    };

    for (slot_id, record) in &saved.slots {
        let Some(slot_def) = lookup_slot(slot_id) else {
            return Err(CustomizationSyncError::MissingAsset(format!(
                "Unknown customization slot '{slot_id}'."
            )));
        };
        let bytes = asset_store
            .read_verified(record)
            .map_err(CustomizationSyncError::MissingAsset)?;

        if slot_id == "font_custom" {
            let font_ext = if record.extension.eq_ignore_ascii_case("otf") {
                "otf"
            } else {
                "ttf"
            };
            let font_rel = format!("content/fonts/CustomFont.{font_ext}");
            let rbx_asset_id = format!("rbxasset://fonts/CustomFont.{font_ext}");
            desired.insert(
                font_rel,
                DesiredTarget {
                    slot_id: slot_id.clone(),
                    bytes,
                },
            );

            let families = discover_installed_font_families(versions_root, install);
            for fam in families {
                if saved.font_mapping.mode == FontMappingMode::Selected
                    && !saved
                        .font_mapping
                        .selected_families
                        .contains(&fam.family_key)
                {
                    continue;
                }
                let fam_rel = format!("content/fonts/families/{}.json", fam.family_key);
                if let Some(patched) = build_patched_family_json(
                    versions_root,
                    ver_dir,
                    active_ver,
                    originals,
                    &fam_rel,
                    &rbx_asset_id,
                )? {
                    desired.insert(
                        fam_rel,
                        DesiredTarget {
                            slot_id: slot_id.clone(),
                            bytes: patched,
                        },
                    );
                }
            }
        } else {
            desired.insert(
                slot_def.roblox_relative_path.to_string(),
                DesiredTarget {
                    slot_id: slot_id.clone(),
                    bytes,
                },
            );
        }
    }

    Ok(desired)
}

fn build_patched_family_json(
    versions_root: &Path,
    ver_dir: &Path,
    active_ver: &str,
    originals: &OriginalsStore,
    fam_rel: &str,
    rbx_asset_id: &str,
) -> Result<Option<Vec<u8>>, CustomizationSyncError> {
    // Always derive patched family JSON from the original Roblox manifest when available
    // so repeated syncs remain deterministic and never lose original metadata.
    let source_bytes = if let Some(orig) = originals.get_entry(active_ver, fam_rel)
        && orig.existed
        && let Some(sha) = &orig.sha256
    {
        originals
            .read_original(active_ver, fam_rel, sha)
            .map_err(CustomizationSyncError::BackupFailed)?
    } else {
        let disk_path = verified_content_target(versions_root, ver_dir, fam_rel)?;
        let meta = std::fs::metadata(&disk_path)
            .map_err(|e| CustomizationSyncError::Io(format!("Unable to inspect {fam_rel}: {e}")))?;
        if meta.len() > MAX_FONT_FAMILY_JSON_BYTES {
            return Ok(None);
        }
        std::fs::read(&disk_path)
            .map_err(|e| CustomizationSyncError::Io(format!("Unable to read {fam_rel}: {e}")))?
    };

    let Ok(mut root) = serde_json::from_slice::<Value>(&source_bytes) else {
        return Ok(None);
    };
    let Some(obj) = root.as_object_mut() else {
        return Ok(None);
    };
    let Some(faces) = obj.get_mut("faces").and_then(|v| v.as_array_mut()) else {
        return Ok(None);
    };

    let mut changed = false;
    for face in faces {
        if let Some(face_obj) = face.as_object_mut()
            && face_obj.get("assetId").and_then(|v| v.as_str()) != Some(rbx_asset_id)
        {
            face_obj.insert(
                "assetId".to_string(),
                Value::String(rbx_asset_id.to_string()),
            );
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    let encoded = serde_json::to_vec_pretty(&Value::Object(obj.clone()))
        .map_err(|e| CustomizationSyncError::Io(format!("Unable to encode {fam_rel}: {e}")))?;
    Ok(Some(encoded))
}

fn write_target_file_atomic(dest: &Path, bytes: &[u8]) -> Result<(), CustomizationSyncError> {
    #[cfg(test)]
    if FAIL_NEXT_CUSTOMIZATION_WRITE.with(|flag| flag.replace(false)) {
        return Err(CustomizationSyncError::Io(
            "Injected customization write failure".into(),
        ));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| CustomizationSyncError::UnsafePath("Target file has no parent.".into()))?;
    write_file_atomic_in(parent, dest, bytes).map_err(CustomizationSyncError::Io)
}

/// Captures exact pre-operation bytes for all touched Roblox files for transactional rollback.
#[derive(Clone, Debug)]
pub struct CustomizationRollback {
    versions_root: PathBuf,
    active_version_dir: PathBuf,
    entries: BTreeMap<String, Option<Vec<u8>>>,
}

impl CustomizationRollback {
    pub fn capture_for_paths(
        versions_root: &Path,
        install: &RobloxInstallationReport,
        rel_paths: &BTreeSet<String>,
    ) -> Result<Option<Self>, CustomizationSyncError> {
        let Some(ver_dir) = &install.active_version_dir else {
            return Ok(None);
        };
        let mut entries = BTreeMap::new();
        for rel in rel_paths {
            let target = verified_content_target(versions_root, ver_dir, rel)?;
            if target.is_file() {
                let bytes = std::fs::read(&target).map_err(|e| {
                    CustomizationSyncError::Io(format!(
                        "Unable to capture rollback snapshot for '{rel}': {e}"
                    ))
                })?;
                entries.insert(rel.clone(), Some(bytes));
            } else {
                entries.insert(rel.clone(), None);
            }
        }
        Ok(Some(Self {
            versions_root: versions_root.to_path_buf(),
            active_version_dir: ver_dir.clone(),
            entries,
        }))
    }

    pub fn restore(&self) -> Result<(), CustomizationSyncError> {
        for (rel, prev_opt) in &self.entries {
            let target =
                verified_content_target(&self.versions_root, &self.active_version_dir, rel)?;
            match prev_opt {
                Some(bytes) => {
                    if target.is_file()
                        && std::fs::read(&target).ok().as_deref() == Some(bytes.as_slice())
                    {
                        continue;
                    }
                    let parent = target.parent().ok_or_else(|| {
                        CustomizationSyncError::UnsafePath("Rollback target has no parent.".into())
                    })?;
                    write_file_atomic_in(parent, &target, bytes)
                        .map_err(CustomizationSyncError::Io)?;
                }
                None => {
                    if target.is_file() {
                        std::fs::remove_file(&target).map_err(|e| {
                            CustomizationSyncError::Io(format!(
                                "Unable to remove rolled-back file '{rel}': {e}"
                            ))
                        })?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Computes the union of Roblox-relative paths that `synchronize_customization` may read or touch.
pub fn collect_candidate_paths(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    asset_store: &AssetStore,
    originals: &OriginalsStore,
    previous_saved: &SavedCustomization,
    next_saved: &SavedCustomization,
) -> Result<BTreeSet<String>, CustomizationSyncError> {
    let mut paths = BTreeSet::new();
    if let Some(active_ver) = &install.active_version
        && let Some(prev_ver) = previous_saved.applied_versions.get(active_ver)
    {
        paths.extend(prev_ver.files.keys().cloned());
    }
    let desired =
        build_desired_targets(versions_root, install, asset_store, originals, next_saved)?;
    paths.extend(desired.keys().cloned());
    Ok(paths)
}

/// Synchronizes cosmetic asset overrides atomically and safely across Roblox versions.
///
/// Guarantees:
/// - Phase 1 verifies all paths, detects external edits, creates required backups, and captures
///   original Roblox assets BEFORE any Roblox file is modified.
/// - Phase 2 writes/restores atomically; if any write fails, `rollback` restores pre-op state.
/// - Ownership is strictly scoped per `version-*` directory.
#[allow(clippy::too_many_arguments)]
pub fn synchronize_customization(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    asset_store: &AssetStore,
    originals: &OriginalsStore,
    backups: &CustomizationBackupStore,
    previous_saved: &SavedCustomization,
    saved: &mut SavedCustomization,
    policy: CustomizationConflictPolicy,
    rollback: Option<&CustomizationRollback>,
) -> Result<(), CustomizationSyncError> {
    // Prune stale version ownership records for uninstalled Roblox versions.
    let installed_set: BTreeSet<&str> = install
        .installed_versions
        .iter()
        .map(String::as_str)
        .collect();
    saved
        .applied_versions
        .retain(|ver, _| installed_set.contains(ver.as_str()));

    let (Some(active_ver), Some(ver_dir)) = (&install.active_version, &install.active_version_dir)
    else {
        return if saved.sync_enabled {
            Err(CustomizationSyncError::MissingInstallation(
                "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                    .into(),
            ))
        } else {
            Ok(())
        };
    };

    let desired = build_desired_targets(versions_root, install, asset_store, originals, saved)?;
    let empty_files = BTreeMap::new();
    let previous_owned = previous_saved
        .applied_versions
        .get(active_ver)
        .map(|v| &v.files)
        .unwrap_or(&empty_files);

    // ---- Phase 1: Path verification, conflict detection, and mandatory backups ----
    let mut external_conflicts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut missing_conflicts: Vec<String> = Vec::new();
    for (rel, ownership) in previous_owned {
        let target = verified_content_target(versions_root, ver_dir, rel)?;
        if target.is_file() {
            let disk_bytes = std::fs::read(&target)
                .map_err(|e| CustomizationSyncError::Io(format!("Unable to read '{rel}': {e}")))?;
            if sha256_hex(&disk_bytes) != ownership.applied_sha256 {
                external_conflicts.insert(rel.clone(), disk_bytes);
            }
        } else {
            missing_conflicts.push(rel.clone());
        }
    }

    let mut all_conflicted_paths: Vec<String> = external_conflicts
        .keys()
        .chain(missing_conflicts.iter())
        .cloned()
        .collect();
    all_conflicted_paths.sort();
    all_conflicted_paths.dedup();

    if saved.sync_enabled && !saved.slots.is_empty() && !all_conflicted_paths.is_empty() {
        match policy {
            CustomizationConflictPolicy::RequireClean => {
                return Err(CustomizationSyncError::ExternalModification {
                    message: format!(
                        "{} customized Roblox file(s) were modified outside RoLauncher. Choose Back up & apply to snapshot them before overwriting.",
                        all_conflicted_paths.len()
                    ),
                    conflicted_files: all_conflicted_paths,
                });
            }
            CustomizationConflictPolicy::BackupAndApply => {
                backups
                    .create(
                        "pre_external_overwrite",
                        previous_saved,
                        Some(active_ver),
                        &external_conflicts,
                    )
                    .map_err(CustomizationSyncError::BackupFailed)?;
            }
        }
    }

    // Verify all desired target paths and capture originals BEFORE writing anything to Roblox.
    let mut captured_originals = BTreeMap::new();
    for rel in desired.keys() {
        let target = verified_content_target(versions_root, ver_dir, rel)?;
        let entry = originals
            .ensure_captured(active_ver, rel, &target)
            .map_err(CustomizationSyncError::BackupFailed)?;
        captured_originals.insert(rel.clone(), entry);
    }

    // Pre-verify original backups for any previously-owned files that will be restored.
    let mut restore_plan: Vec<(String, Option<Vec<u8>>)> = Vec::new();
    for (rel, ownership) in previous_owned {
        if desired.contains_key(rel) {
            continue;
        }
        // Preserve externally modified files when disabling or removing an override.
        if external_conflicts.contains_key(rel) {
            continue;
        }
        let target = verified_content_target(versions_root, ver_dir, rel)?;
        if !target.is_file() {
            continue;
        }
        if ownership.existed_originally {
            let expected_sha = ownership.original_sha256.as_deref().ok_or_else(|| {
                CustomizationSyncError::BackupFailed(format!(
                    "Missing original SHA-256 for '{rel}'."
                ))
            })?;
            let orig_bytes = originals
                .read_original(active_ver, rel, expected_sha)
                .map_err(CustomizationSyncError::BackupFailed)?;
            restore_plan.push((rel.clone(), Some(orig_bytes)));
        } else {
            restore_plan.push((rel.clone(), None));
        }
    }

    // ---- Phase 2: Atomic disk writes and restorations (rollback on any failure) ----
    let phase2_result =
        (|| -> Result<BTreeMap<String, AppliedFileOwnership>, CustomizationSyncError> {
            let mut next_owned = BTreeMap::new();

            for (rel, target_data) in &desired {
                let dest = verified_content_target(versions_root, ver_dir, rel)?;
                let needs_write = if dest.is_file() {
                    std::fs::read(&dest)
                        .ok()
                        .is_none_or(|cur| sha256_hex(&cur) != sha256_hex(&target_data.bytes))
                } else {
                    true
                };
                if needs_write {
                    write_target_file_atomic(&dest, &target_data.bytes)?;
                }

                let orig = captured_originals.get(rel);
                next_owned.insert(
                    rel.clone(),
                    AppliedFileOwnership {
                        slot_id: target_data.slot_id.clone(),
                        applied_sha256: sha256_hex(&target_data.bytes),
                        existed_originally: orig.is_some_and(|o| o.existed),
                        original_sha256: orig.and_then(|o| o.sha256.clone()),
                        backup_rel_path: orig.and_then(|o| o.backup_rel_path.clone()),
                    },
                );
            }

            for (rel, restore_bytes) in &restore_plan {
                let dest = verified_content_target(versions_root, ver_dir, rel)?;
                match restore_bytes {
                    Some(bytes) => write_target_file_atomic(&dest, bytes)?,
                    None => {
                        if dest.is_file() {
                            std::fs::remove_file(&dest).map_err(|e| {
                                CustomizationSyncError::Io(format!(
                                    "Unable to remove RoLauncher-created asset '{rel}': {e}"
                                ))
                            })?;
                        }
                    }
                }
            }

            Ok(next_owned)
        })();

    let next_owned = match phase2_result {
        Ok(owned) => owned,
        Err(err) => {
            if let Some(rb) = rollback {
                let _ = rb.restore();
            }
            return Err(err);
        }
    };

    if saved.sync_enabled && !next_owned.is_empty() {
        saved.applied_versions.insert(
            active_ver.clone(),
            AppliedVersionState {
                applied_at: Utc::now(),
                files: next_owned,
            },
        );
        saved.last_applied_version = Some(active_ver.clone());
        saved.last_applied_at = Some(Utc::now());
    } else {
        saved.applied_versions.remove(active_ver);
        if saved.last_applied_version.as_deref() == Some(active_ver.as_str()) {
            saved.last_applied_version = None;
            saved.last_applied_at = None;
        }
    }

    Ok(())
}

/// Inspects current customization synchronization status without modifying disk state.
pub fn inspect_customization_status(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    saved: &SavedCustomization,
    pending_marker: &PendingSyncMarker,
    running_roblox_count: usize,
) -> CustomizationSyncStatus {
    let shared_scope_notice =
        "Cosmetic assets apply globally to the active Roblox Player installation and are shared across all accounts and instances. Running clients are not closed automatically."
            .to_string();
    let pending_interrupted = pending_marker.exists();

    let Some(active_ver) = install.active_version.as_deref() else {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::RobloxMissing,
            message: "No Roblox Player installation found. You can still import, preview, and export customization packages."
                .to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count: 0,
            pending_interrupted,
        };
    };

    if pending_interrupted {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::InterruptedOperation,
            message: "A previous customization sync did not finish cleanly. Save & apply or Reset to defaults to reconcile."
                .to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count: saved
                .applied_versions
                .get(active_ver)
                .map_or(0, |v| v.files.len()),
            pending_interrupted: true,
        };
    }

    let ver_state = saved.applied_versions.get(active_ver);
    let owned_file_count = ver_state.map_or(0, |v| v.files.len());

    if !saved.sync_enabled {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::SyncDisabled,
            message: "Client asset sync is off. Assets stay saved in RoLauncher for preview and package export."
                .to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
        };
    }

    if let Some(ver_dir) = &install.active_version_dir
        && let Some(state) = ver_state
    {
        let mut conflicts = Vec::new();
        for (rel, ownership) in &state.files {
            match verified_content_target(versions_root, ver_dir, rel) {
                Ok(dest) if dest.is_file() => {
                    if std::fs::read(&dest)
                        .ok()
                        .is_none_or(|b| sha256_hex(&b) != ownership.applied_sha256)
                    {
                        conflicts.push(rel.clone());
                    }
                }
                _ => conflicts.push(rel.clone()),
            }
        }
        if !conflicts.is_empty() {
            return CustomizationSyncStatus {
                kind: CustomizationSyncStatusKind::ExternalModification,
                message: format!(
                    "{} customized file(s) in {active_ver} changed outside RoLauncher.",
                    conflicts.len()
                ),
                running_roblox_count,
                shared_scope_notice,
                restart_required: running_roblox_count > 0,
                conflicted_files: conflicts,
                owned_file_count,
                pending_interrupted: false,
            };
        }
    }

    if saved.slots.is_empty() {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::Applied,
            message: format!("Roblox default assets active for {active_ver}."),
            running_roblox_count,
            shared_scope_notice,
            restart_required: running_roblox_count > 0,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
        };
    }

    if ver_state.is_none() {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::VersionUpdateDetected,
            message: format!(
                "Active Roblox version {active_ver} does not have your saved customization yet. Save & apply or launch to sync."
            ),
            running_roblox_count,
            shared_scope_notice,
            restart_required: running_roblox_count > 0,
            conflicted_files: Vec::new(),
            owned_file_count: 0,
            pending_interrupted: false,
        };
    }

    if running_roblox_count > 0 {
        CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::RestartRequired,
            message: format!(
                "Synced to {active_ver}. {running_roblox_count} running Roblox client(s) keep their loaded assets until restarted."
            ),
            running_roblox_count,
            shared_scope_notice,
            restart_required: true,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
        }
    } else {
        CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::Applied,
            message: format!("Applied to {active_ver} ({owned_file_count} file(s) managed)."),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
        }
    }
}
