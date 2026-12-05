//! Transactional Roblox cosmetic asset synchronization, conflict detection, and rollback.

use super::catalog::{is_allowed_roblox_rel_path, is_valid_family_stem, lookup_slot};
use super::storage::{
    AppliedFileOwnership, AppliedVersionState, AssetStore, CustomizationBackupStore,
    FontMappingMode, OriginalFileEntry, OriginalsStore, PendingFileState, PendingSyncMarker,
    SavedCustomization, saved_state_fingerprint, write_file_atomic_in,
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
    static FAIL_NEXT_CUSTOMIZATION_ROLLBACK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub fn inject_next_customization_write_failure() {
    FAIL_NEXT_CUSTOMIZATION_WRITE.with(|flag| flag.set(true));
}

#[cfg(test)]
pub fn inject_next_customization_rollback_failure() {
    FAIL_NEXT_CUSTOMIZATION_ROLLBACK.with(|flag| flag.set(true));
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
    CleanupPending,
    InstallationMismatch,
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
    #[serde(default)]
    pub unresolved_versions: Vec<String>,
    #[serde(default)]
    pub recovery_error: Option<String>,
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
    previous_owned: &BTreeMap<String, AppliedFileOwnership>,
    saved: &SavedCustomization,
) -> Result<BTreeMap<String, DesiredTarget>, CustomizationSyncError> {
    let mut desired = BTreeMap::new();
    if !saved.sync_enabled {
        return Ok(desired);
    }
    for fam in &saved.font_mapping.selected_families {
        if !is_valid_family_stem(fam) {
            return Err(CustomizationSyncError::UnsafePath(format!(
                "Invalid font family name '{fam}'."
            )));
        }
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
        let (bytes, canonical) = asset_store
            .verify_record_for_slot(slot_id, record)
            .map_err(CustomizationSyncError::MissingAsset)?;

        if slot_id == "font_custom" {
            let font_ext = if canonical.extension.eq_ignore_ascii_case("otf") {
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
                    previous_owned,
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
    previous_owned: &BTreeMap<String, AppliedFileOwnership>,
    fam_rel: &str,
    rbx_asset_id: &str,
) -> Result<Option<Vec<u8>>, CustomizationSyncError> {
    // Always derive patched family JSON from the original Roblox manifest when available
    // so repeated syncs remain deterministic and never lose original metadata.
    let source_bytes = if let Some(prev_own) = previous_owned.get(fam_rel)
        && prev_own.existed_originally
    {
        let expected_sha = prev_own.original_sha256.as_deref().ok_or_else(|| {
            CustomizationSyncError::BackupFailed(format!(
                "Missing original SHA-256 for '{fam_rel}'."
            ))
        })?;
        originals
            .read_original(active_ver, fam_rel, expected_sha)
            .map_err(CustomizationSyncError::BackupFailed)?
    } else if let Some(orig) = originals
        .get_entry_checked(active_ver, fam_rel)
        .map_err(CustomizationSyncError::BackupFailed)?
        && orig.existed
    {
        let sha = orig.sha256.as_deref().ok_or_else(|| {
            CustomizationSyncError::BackupFailed(format!(
                "Missing original SHA-256 for '{fam_rel}'."
            ))
        })?;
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
    let empty_files = BTreeMap::new();
    let previous_owned = install
        .active_version
        .as_deref()
        .and_then(|v| previous_saved.applied_versions.get(v))
        .map(|v| &v.files)
        .unwrap_or(&empty_files);
    paths.extend(previous_owned.keys().cloned());
    let desired = build_desired_targets(
        versions_root,
        install,
        asset_store,
        originals,
        previous_owned,
        next_saved,
    )?;
    paths.extend(desired.keys().cloned());
    Ok(paths)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingRecoveryOutcome {
    None,
    AlreadyCommitted,
    RolledBack {
        restored_files: usize,
        removed_files: usize,
        preserved_external: Vec<String>,
    },
}

/// Recovers an interrupted customization transaction using the durable `PendingSyncMarker` journal.
///
/// - If `current_saved` already matches `journal.target_state_sha256`, clears the journal as committed.
/// - Otherwise restores pre-operation snapshots (and deletes newly created files) while preserving
///   any externally modified files.
/// - Retains the journal and records `last_recovery_error` if any restoration step fails.
pub fn recover_pending_sync(
    pending: &PendingSyncMarker,
    current_saved: &SavedCustomization,
) -> Result<PendingRecoveryOutcome, String> {
    let Some(journal) = pending.read_journal()? else {
        return Ok(PendingRecoveryOutcome::None);
    };

    if saved_state_fingerprint(current_saved) == journal.target_state_sha256 {
        pending.clear();
        return Ok(PendingRecoveryOutcome::AlreadyCommitted);
    }

    let versions_root = Path::new(&journal.versions_root);
    let mut restored_files = 0usize;
    let mut removed_files = 0usize;
    let mut preserved_external = Vec::new();
    let mut errors = Vec::new();

    for ver_journal in &journal.versions {
        let ver_dir = versions_root.join(&ver_journal.version);
        for file in &ver_journal.files {
            let target = match verified_content_target(versions_root, &ver_dir, &file.rel_path) {
                Ok(path) => path,
                Err(err) => {
                    errors.push(format!("{}/{}: {err}", ver_journal.version, file.rel_path));
                    continue;
                }
            };

            match file.pre_state {
                PendingFileState::Existing => {
                    let (Some(snap_file), Some(pre_sha)) = (&file.snapshot_file, &file.pre_sha256)
                    else {
                        errors.push(format!(
                            "{}/{}: missing rollback snapshot metadata",
                            ver_journal.version, file.rel_path
                        ));
                        continue;
                    };
                    let snapshot_bytes =
                        match pending.read_snapshot(&journal.transaction_id, snap_file, pre_sha) {
                            Ok(bytes) => bytes,
                            Err(err) => {
                                errors.push(format!(
                                    "{}/{}: {err}",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            }
                        };

                    if is_reparse_or_symlink(&target) {
                        errors.push(format!(
                            "{}/{}: target path is a symbolic link or reparse point",
                            ver_journal.version, file.rel_path
                        ));
                        continue;
                    }

                    if target.is_file() {
                        let disk_bytes = match std::fs::read(&target) {
                            Ok(b) => b,
                            Err(err) => {
                                errors.push(format!(
                                    "{}/{}: unable to read current file ({err})",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            }
                        };
                        let disk_sha = sha256_hex(&disk_bytes);
                        if disk_sha == *pre_sha {
                            continue;
                        }
                        if file.target_sha256.as_deref() == Some(disk_sha.as_str()) {
                            #[cfg(test)]
                            if FAIL_NEXT_CUSTOMIZATION_ROLLBACK.with(|flag| flag.replace(false)) {
                                errors.push(format!(
                                    "{}/{}: Injected customization rollback failure",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            }
                            let Some(parent) = target.parent() else {
                                errors.push(format!(
                                    "{}/{}: target path has no parent",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            };
                            if let Err(err) = write_file_atomic_in(parent, &target, &snapshot_bytes)
                            {
                                errors.push(format!(
                                    "{}/{}: {err}",
                                    ver_journal.version, file.rel_path
                                ));
                            } else {
                                restored_files += 1;
                            }
                        } else {
                            preserved_external
                                .push(format!("{}/{}", ver_journal.version, file.rel_path));
                        }
                    } else if !target.exists() {
                        if file.target_sha256.is_none() {
                            #[cfg(test)]
                            if FAIL_NEXT_CUSTOMIZATION_ROLLBACK.with(|flag| flag.replace(false)) {
                                errors.push(format!(
                                    "{}/{}: Injected customization rollback failure",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            }
                            let Some(parent) = target.parent() else {
                                errors.push(format!(
                                    "{}/{}: target path has no parent",
                                    ver_journal.version, file.rel_path
                                ));
                                continue;
                            };
                            if let Err(err) = write_file_atomic_in(parent, &target, &snapshot_bytes)
                            {
                                errors.push(format!(
                                    "{}/{}: {err}",
                                    ver_journal.version, file.rel_path
                                ));
                            } else {
                                restored_files += 1;
                            }
                        } else {
                            preserved_external
                                .push(format!("{}/{}", ver_journal.version, file.rel_path));
                        }
                    } else {
                        errors.push(format!(
                            "{}/{}: target path is not a regular file",
                            ver_journal.version, file.rel_path
                        ));
                    }
                }
                PendingFileState::Absent => {
                    if is_reparse_or_symlink(&target) {
                        errors.push(format!(
                            "{}/{}: target path is a symbolic link or reparse point",
                            ver_journal.version, file.rel_path
                        ));
                        continue;
                    }
                    if !target.exists() {
                        continue;
                    }
                    if !target.is_file() {
                        errors.push(format!(
                            "{}/{}: target path is not a regular file",
                            ver_journal.version, file.rel_path
                        ));
                        continue;
                    }
                    let disk_bytes = match std::fs::read(&target) {
                        Ok(b) => b,
                        Err(err) => {
                            errors.push(format!(
                                "{}/{}: unable to read current file ({err})",
                                ver_journal.version, file.rel_path
                            ));
                            continue;
                        }
                    };
                    let disk_sha = sha256_hex(&disk_bytes);
                    if file.target_sha256.as_deref() == Some(disk_sha.as_str()) {
                        #[cfg(test)]
                        if FAIL_NEXT_CUSTOMIZATION_ROLLBACK.with(|flag| flag.replace(false)) {
                            errors.push(format!(
                                "{}/{}: Injected customization rollback failure",
                                ver_journal.version, file.rel_path
                            ));
                            continue;
                        }
                        if let Err(err) = std::fs::remove_file(&target) {
                            errors.push(format!(
                                "{}/{}: unable to remove newly created file ({err})",
                                ver_journal.version, file.rel_path
                            ));
                        } else {
                            removed_files += 1;
                        }
                    } else {
                        preserved_external
                            .push(format!("{}/{}", ver_journal.version, file.rel_path));
                    }
                }
            }
        }
    }

    if !errors.is_empty() {
        let msg = format!(
            "Unable to recover interrupted customization transaction: {}",
            errors.join("; ")
        );
        pending.record_recovery_error(&msg);
        return Err(msg);
    }

    pending.clear();
    Ok(PendingRecoveryOutcome::RolledBack {
        restored_files,
        removed_files,
        preserved_external,
    })
}

#[derive(Clone, Debug)]
enum PlannedFileOp {
    Write {
        rel_path: String,
        bytes: Vec<u8>,
        sha256: String,
    },
    Delete {
        rel_path: String,
    },
}

impl PlannedFileOp {
    fn rel_path(&self) -> &str {
        match self {
            Self::Write { rel_path, .. } | Self::Delete { rel_path } => rel_path,
        }
    }

    fn target_sha256(&self) -> Option<String> {
        match self {
            Self::Write { sha256, .. } => Some(sha256.clone()),
            Self::Delete { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreparedSyncPlan {
    versions_root: PathBuf,
    ops_by_version: BTreeMap<String, Vec<PlannedFileOp>>,
    pub next_saved: SavedCustomization,
    pub target_state_sha256: String,
}

impl PreparedSyncPlan {
    pub fn has_disk_changes(&self) -> bool {
        !self.ops_by_version.is_empty()
    }
}

/// Phase 1: validates paths, detects conflicts, verifies/captures originals, and plans
/// all active and cross-version disk operations without modifying any Roblox files.
#[allow(clippy::too_many_arguments)]
pub fn prepare_sync_plan(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    asset_store: &AssetStore,
    originals: &OriginalsStore,
    backups: &CustomizationBackupStore,
    previous_saved: &SavedCustomization,
    desired_saved: &SavedCustomization,
    policy: CustomizationConflictPolicy,
) -> Result<PreparedSyncPlan, CustomizationSyncError> {
    let mut next_saved = desired_saved.clone();
    next_saved.applied_versions = previous_saved.applied_versions.clone();
    let installed_set: BTreeSet<&str> = install
        .installed_versions
        .iter()
        .map(String::as_str)
        .collect();
    let root_valid = versions_root.is_dir() && !is_reparse_or_symlink(versions_root);
    let mut ops_by_version: BTreeMap<String, Vec<PlannedFileOp>> = BTreeMap::new();

    if !next_saved.sync_enabled || next_saved.slots.is_empty() {
        for (ver, prev_ver_state) in &previous_saved.applied_versions {
            if !root_valid {
                continue;
            }
            if installed_set.contains(ver.as_str()) {
                let ver_dir = versions_root.join(ver);
                let mut ver_ops = Vec::new();
                for (rel, ownership) in &prev_ver_state.files {
                    let target = verified_content_target(versions_root, &ver_dir, rel)?;
                    if target.is_file() {
                        let disk_bytes = std::fs::read(&target).map_err(|e| {
                            CustomizationSyncError::Io(format!(
                                "Unable to read '{rel}' in {ver}: {e}"
                            ))
                        })?;
                        if sha256_hex(&disk_bytes) != ownership.applied_sha256 {
                            // Preserve externally modified files.
                            continue;
                        }
                        if ownership.existed_originally {
                            let expected_sha =
                                ownership.original_sha256.as_deref().ok_or_else(|| {
                                    CustomizationSyncError::BackupFailed(format!(
                                        "Missing original SHA-256 for '{rel}' in {ver}."
                                    ))
                                })?;
                            let orig_bytes = originals
                                .read_original(ver, rel, expected_sha)
                                .map_err(CustomizationSyncError::BackupFailed)?;
                            if ownership.applied_sha256 != expected_sha {
                                ver_ops.push(PlannedFileOp::Write {
                                    rel_path: rel.clone(),
                                    bytes: orig_bytes,
                                    sha256: expected_sha.to_string(),
                                });
                            }
                        } else {
                            ver_ops.push(PlannedFileOp::Delete {
                                rel_path: rel.clone(),
                            });
                        }
                    } else if target.exists() {
                        return Err(CustomizationSyncError::UnsafePath(format!(
                            "Target path '{rel}' in {ver} is not a regular file."
                        )));
                    }
                }
                if !ver_ops.is_empty() {
                    ops_by_version.insert(ver.clone(), ver_ops);
                }
                next_saved.applied_versions.remove(ver);
            } else {
                let ver_dir = versions_root.join(ver);
                match std::fs::symlink_metadata(&ver_dir) {
                    Err(e)
                        if e.kind() == std::io::ErrorKind::NotFound
                            && !installed_set.is_empty() =>
                    {
                        next_saved.applied_versions.remove(ver);
                    }
                    _ => {
                        // Unavailable installation: preserve ownership until cleanup is verified.
                    }
                }
            }
        }

        if next_saved.applied_versions.is_empty() {
            next_saved.last_applied_version = None;
            next_saved.last_applied_at = None;
        } else if let Some(last_ver) = &next_saved.last_applied_version
            && !next_saved.applied_versions.contains_key(last_ver)
        {
            next_saved.last_applied_version = None;
            next_saved.last_applied_at = None;
        }

        let target_state_sha256 = saved_state_fingerprint(&next_saved);
        return Ok(PreparedSyncPlan {
            versions_root: versions_root.to_path_buf(),
            ops_by_version,
            next_saved,
            target_state_sha256,
        });
    }

    let (Some(active_ver), Some(ver_dir)) = (&install.active_version, &install.active_version_dir)
    else {
        return Err(CustomizationSyncError::MissingInstallation(
            "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions.".into(),
        ));
    };

    let empty_files = BTreeMap::new();
    let previous_owned = previous_saved
        .applied_versions
        .get(active_ver)
        .map(|v| &v.files)
        .unwrap_or(&empty_files);

    let desired = build_desired_targets(
        versions_root,
        install,
        asset_store,
        originals,
        previous_owned,
        &next_saved,
    )?;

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

    if !all_conflicted_paths.is_empty() {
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

    // Verify or capture originals BEFORE modifying any Roblox file.
    // Never replace missing or corrupted originals with already-customized assets.
    let mut captured_originals = BTreeMap::new();
    for rel in desired.keys() {
        let target = verified_content_target(versions_root, ver_dir, rel)?;
        if let Some(prev_own) = previous_owned.get(rel) {
            if prev_own.existed_originally {
                let expected_sha = prev_own.original_sha256.as_deref().ok_or_else(|| {
                    CustomizationSyncError::BackupFailed(format!(
                        "Missing original SHA-256 for '{rel}' in {active_ver}."
                    ))
                })?;
                let _ = originals
                    .read_original(active_ver, rel, expected_sha)
                    .map_err(CustomizationSyncError::BackupFailed)?;
                captured_originals.insert(
                    rel.clone(),
                    OriginalFileEntry {
                        existed: true,
                        sha256: Some(expected_sha.to_string()),
                        backup_rel_path: Some(rel.clone()),
                    },
                );
            } else {
                captured_originals.insert(
                    rel.clone(),
                    OriginalFileEntry {
                        existed: false,
                        sha256: None,
                        backup_rel_path: None,
                    },
                );
            }
        } else {
            let entry = originals
                .ensure_captured(active_ver, rel, &target)
                .map_err(CustomizationSyncError::BackupFailed)?;
            captured_originals.insert(rel.clone(), entry);
        }
    }

    let mut active_ops = Vec::new();
    let mut next_owned = BTreeMap::new();

    for (rel, target_data) in &desired {
        let dest = verified_content_target(versions_root, ver_dir, rel)?;
        let desired_sha = sha256_hex(&target_data.bytes);
        let needs_write = if dest.is_file() {
            std::fs::read(&dest)
                .ok()
                .is_none_or(|cur| sha256_hex(&cur) != desired_sha)
        } else {
            true
        };
        if needs_write {
            active_ops.push(PlannedFileOp::Write {
                rel_path: rel.clone(),
                bytes: target_data.bytes.clone(),
                sha256: desired_sha.clone(),
            });
        }
        let orig = captured_originals.get(rel);
        next_owned.insert(
            rel.clone(),
            AppliedFileOwnership {
                slot_id: target_data.slot_id.clone(),
                applied_sha256: desired_sha,
                existed_originally: orig.is_some_and(|o| o.existed),
                original_sha256: orig.and_then(|o| o.sha256.clone()),
                backup_rel_path: orig.and_then(|o| o.backup_rel_path.clone()),
            },
        );
    }

    for (rel, ownership) in previous_owned {
        if desired.contains_key(rel) || external_conflicts.contains_key(rel) {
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
            if ownership.applied_sha256 != expected_sha {
                active_ops.push(PlannedFileOp::Write {
                    rel_path: rel.clone(),
                    bytes: orig_bytes,
                    sha256: expected_sha.to_string(),
                });
            }
        } else {
            active_ops.push(PlannedFileOp::Delete {
                rel_path: rel.clone(),
            });
        }
    }

    if !active_ops.is_empty() {
        ops_by_version.insert(active_ver.clone(), active_ops);
    }

    if root_valid && !installed_set.is_empty() {
        next_saved.applied_versions.retain(|ver, _| {
            if ver == active_ver || installed_set.contains(ver.as_str()) {
                return true;
            }
            !matches!(
                std::fs::symlink_metadata(versions_root.join(ver)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        });
    }

    let now = Utc::now();
    if !next_owned.is_empty() {
        next_saved.applied_versions.insert(
            active_ver.clone(),
            AppliedVersionState {
                applied_at: now,
                files: next_owned,
                applied_revision: Some(next_saved.revision),
            },
        );
        next_saved.last_applied_version = Some(active_ver.clone());
        next_saved.last_applied_at = Some(now);
    } else {
        next_saved.applied_versions.remove(active_ver);
        if next_saved.last_applied_version.as_deref() == Some(active_ver.as_str()) {
            next_saved.last_applied_version = None;
            next_saved.last_applied_at = None;
        }
    }

    let target_state_sha256 = saved_state_fingerprint(&next_saved);
    Ok(PreparedSyncPlan {
        versions_root: versions_root.to_path_buf(),
        ops_by_version,
        next_saved,
        target_state_sha256,
    })
}

fn apply_planned_ops(
    versions_root: &Path,
    ops_by_version: &BTreeMap<String, Vec<PlannedFileOp>>,
) -> Result<(), CustomizationSyncError> {
    for (ver, ops) in ops_by_version {
        let ver_dir = versions_root.join(ver);
        for op in ops {
            let dest = verified_content_target(versions_root, &ver_dir, op.rel_path())?;
            match op {
                PlannedFileOp::Write { bytes, .. } => write_target_file_atomic(&dest, bytes)?,
                PlannedFileOp::Delete { rel_path } => {
                    if dest.is_file() {
                        std::fs::remove_file(&dest).map_err(|e| {
                            CustomizationSyncError::Io(format!(
                                "Unable to remove RoLauncher-created asset '{rel_path}': {e}"
                            ))
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Phase 2 (durable): persists `PendingSyncMarker` transaction journal and pre-op snapshots
/// before modifying any Roblox files, then executes planned writes/deletions.
pub fn execute_sync_plan_durable(
    plan: &PreparedSyncPlan,
    previous_saved: &SavedCustomization,
    pending: &PendingSyncMarker,
    operation: &str,
    previous_revision: u64,
    target_revision: Option<u64>,
) -> Result<bool, CustomizationSyncError> {
    if plan.ops_by_version.is_empty() {
        return Ok(false);
    }

    let mut journal_versions = Vec::with_capacity(plan.ops_by_version.len());
    for (ver, ops) in &plan.ops_by_version {
        let ver_dir = plan.versions_root.join(ver);
        let mut files = Vec::with_capacity(ops.len());
        for op in ops {
            let target = verified_content_target(&plan.versions_root, &ver_dir, op.rel_path())?;
            let pre_bytes = if target.is_file() {
                Some(std::fs::read(&target).map_err(|e| {
                    CustomizationSyncError::Io(format!(
                        "Unable to snapshot '{}' before sync: {e}",
                        op.rel_path()
                    ))
                })?)
            } else {
                None
            };
            files.push((op.rel_path().to_string(), pre_bytes, op.target_sha256()));
        }
        journal_versions.push((ver.clone(), files));
    }

    pending
        .begin_transaction(
            operation,
            &plan.versions_root,
            previous_revision,
            target_revision,
            plan.target_state_sha256.clone(),
            journal_versions,
        )
        .map_err(CustomizationSyncError::Io)?;

    if let Err(err) = apply_planned_ops(&plan.versions_root, &plan.ops_by_version) {
        return match recover_pending_sync(pending, previous_saved) {
            Ok(_) => Err(err),
            Err(rb_err) => Err(CustomizationSyncError::Io(format!(
                "{err}; rollback failed and recovery state was retained: {rb_err}"
            ))),
        };
    }

    Ok(true)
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
    let plan = prepare_sync_plan(
        versions_root,
        install,
        asset_store,
        originals,
        backups,
        previous_saved,
        saved,
        policy,
    )?;

    let mut multi_rollbacks = Vec::new();
    if rollback.is_none() || plan.ops_by_version.len() > 1 {
        for (ver, ops) in &plan.ops_by_version {
            let ver_install = RobloxInstallationReport {
                installed_versions: vec![ver.clone()],
                active_version: Some(ver.clone()),
                selection_reason: install.selection_reason,
                active_version_dir: Some(versions_root.join(ver)),
                client_settings_relative_path: None,
                client_settings_exists: false,
                protocol_handler_kind: install.protocol_handler_kind,
                protocol_handler_exe: install.protocol_handler_exe.clone(),
                protocol_target_version: install.protocol_target_version.clone(),
                target_mismatch: install.target_mismatch,
                mismatch_reason: install.mismatch_reason.clone(),
                active_executable_path: None,
            };
            let paths: BTreeSet<String> = ops.iter().map(|o| o.rel_path().to_string()).collect();
            if let Some(rb) =
                CustomizationRollback::capture_for_paths(versions_root, &ver_install, &paths)?
            {
                multi_rollbacks.push(rb);
            }
        }
    }

    if let Err(err) = apply_planned_ops(&plan.versions_root, &plan.ops_by_version) {
        if let Some(rb) = rollback {
            let _ = rb.restore();
        }
        for rb in &multi_rollbacks {
            let _ = rb.restore();
        }
        return Err(err);
    }

    *saved = plan.next_saved;
    Ok(())
}

/// Returns `true` when `state` in `applied_versions` no longer matches `saved` configuration.
pub fn is_version_state_stale(state: &AppliedVersionState, saved: &SavedCustomization) -> bool {
    if state
        .applied_revision
        .is_some_and(|applied_rev| applied_rev != saved.revision)
    {
        return true;
    }
    let applied_slots: BTreeSet<&str> = state.files.values().map(|f| f.slot_id.as_str()).collect();
    let desired_slots: BTreeSet<&str> = saved.slots.keys().map(String::as_str).collect();
    if applied_slots != desired_slots {
        return true;
    }
    for (slot_id, record) in &saved.slots {
        if slot_id == "font_custom" {
            let expected_rel = if record.extension.eq_ignore_ascii_case("otf") {
                "content/fonts/CustomFont.otf"
            } else {
                "content/fonts/CustomFont.ttf"
            };
            if state
                .files
                .get(expected_rel)
                .is_none_or(|f| f.applied_sha256 != record.sha256)
            {
                return true;
            }
        } else if let Some(def) = lookup_slot(slot_id)
            && state
                .files
                .get(def.roblox_relative_path)
                .is_none_or(|f| f.applied_sha256 != record.sha256)
        {
            return true;
        }
    }
    false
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

    if pending_marker.exists() {
        let (unresolved_versions, recovery_error) = match pending_marker.read_journal() {
            Ok(Some(journal)) => (
                journal
                    .versions
                    .iter()
                    .map(|v| v.version.clone())
                    .collect::<Vec<_>>(),
                journal.last_recovery_error,
            ),
            Ok(None) => (Vec::new(), None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let message = if let Some(err) = &recovery_error {
            format!("Previous customization sync was interrupted and could not recover: {err}")
        } else {
            "A previous customization sync did not finish cleanly. Restart or Save & apply / Reset to defaults to reconcile."
                .to_string()
        };
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::InterruptedOperation,
            message,
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count: install
                .active_version
                .as_deref()
                .and_then(|v| saved.applied_versions.get(v))
                .map_or(0, |v| v.files.len()),
            pending_interrupted: true,
            unresolved_versions,
            recovery_error,
        };
    }

    if (!saved.sync_enabled || saved.slots.is_empty()) && !saved.applied_versions.is_empty() {
        let unresolved_versions: Vec<String> = saved.applied_versions.keys().cloned().collect();
        let owned_file_count = install
            .active_version
            .as_deref()
            .and_then(|v| saved.applied_versions.get(v))
            .map(|v| v.files.len())
            .unwrap_or_else(|| saved.applied_versions.values().map(|v| v.files.len()).sum());
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::CleanupPending,
            message: format!(
                "Restoration pending for {} installation(s) ({}). Ensure Roblox installations are available and Reset or Save & apply to finish cleanup.",
                unresolved_versions.len(),
                unresolved_versions.join(", ")
            ),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
            unresolved_versions,
            recovery_error: None,
        };
    }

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
            pending_interrupted: false,
            unresolved_versions: Vec::new(),
            recovery_error: None,
        };
    };

    if saved.sync_enabled
        && !saved.slots.is_empty()
        && install.target_mismatch
        && let Some(reason) = &install.mismatch_reason
    {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::InstallationMismatch,
            message: reason.clone(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: running_roblox_count > 0,
            conflicted_files: Vec::new(),
            owned_file_count: saved
                .applied_versions
                .get(active_ver)
                .map_or(0, |v| v.files.len()),
            pending_interrupted: false,
            unresolved_versions: Vec::new(),
            recovery_error: None,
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
            unresolved_versions: Vec::new(),
            recovery_error: None,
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
                unresolved_versions: Vec::new(),
                recovery_error: None,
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
            unresolved_versions: Vec::new(),
            recovery_error: None,
        };
    }

    if ver_state.is_none_or(|state| is_version_state_stale(state, saved)) {
        return CustomizationSyncStatus {
            kind: CustomizationSyncStatusKind::VersionUpdateDetected,
            message: format!(
                "Active Roblox version {active_ver} does not have your current saved customization yet. Save & apply or launch to sync."
            ),
            running_roblox_count,
            shared_scope_notice,
            restart_required: running_roblox_count > 0,
            conflicted_files: Vec::new(),
            owned_file_count,
            pending_interrupted: false,
            unresolved_versions: Vec::new(),
            recovery_error: None,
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
            unresolved_versions: Vec::new(),
            recovery_error: None,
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
            unresolved_versions: Vec::new(),
            recovery_error: None,
        }
    }
}
