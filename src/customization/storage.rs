//! Managed customization asset storage, per-version original backups, and configuration state.

use super::catalog::{
    SlotDefinition, SlotFormat, allowed_stored_extensions, is_allowed_roblox_rel_path,
    is_valid_family_stem, lookup_slot,
};
use super::validation::{
    AssetPreviewMeta, MAX_CURSOR_DIM, ValidatedAsset, is_reparse_or_symlink,
    is_safe_storage_basename, sanitize_display_name, validate_asset_bytes,
};
use crate::fastflags::sha256_hex;
use crate::roblox_install::{InstallRootKind, is_valid_installation_key, valid_version_dir_name};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_BACKUPS: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontMappingMode {
    #[default]
    AllInstalled,
    Selected,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontMappingConfig {
    #[serde(default)]
    pub mode: FontMappingMode,
    #[serde(default)]
    pub selected_families: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedAssetRecord {
    pub slot_id: String,
    pub display_name: String,
    pub storage_file: String,
    pub sha256: String,
    pub extension: String,
    pub size_bytes: usize,
    pub imported_at: DateTime<Utc>,
    pub preview: AssetPreviewMeta,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFileOwnership {
    pub slot_id: String,
    pub applied_sha256: String,
    pub existed_originally: bool,
    pub original_sha256: Option<String>,
    pub backup_rel_path: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedVersionState {
    pub applied_at: DateTime<Utc>,
    #[serde(default)]
    pub files: BTreeMap<String, AppliedFileOwnership>,
    #[serde(default)]
    pub applied_revision: Option<u64>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub install_root_kind: Option<InstallRootKind>,
    #[serde(default)]
    pub versions_root: Option<String>,
    #[serde(default)]
    pub instance_token: Option<String>,
}

/// Persistent customization configuration and per-version ownership metadata stored in `Database`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCustomization {
    #[serde(default)]
    pub sync_enabled: bool,
    #[serde(default)]
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    #[serde(default)]
    pub font_mapping: FontMappingConfig,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub applied_versions: BTreeMap<String, AppliedVersionState>,
    #[serde(default)]
    pub last_applied_version: Option<String>,
    #[serde(default)]
    pub last_applied_installation_id: Option<String>,
    #[serde(default)]
    pub last_applied_at: Option<DateTime<Utc>>,
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_preview_shape_for_slot(
    slot: &SlotDefinition,
    record_ext: &str,
    preview: &AssetPreviewMeta,
) -> Result<(), String> {
    match (slot.format, preview) {
        (
            SlotFormat::PngCursor,
            AssetPreviewMeta::Image {
                width,
                height,
                source_format,
            },
        ) if (1..=MAX_CURSOR_DIM).contains(width)
            && (1..=MAX_CURSOR_DIM).contains(height)
            && matches!(source_format.as_str(), "PNG" | "ICO" | "CUR" | "ANI") =>
        {
            Ok(())
        }
        (SlotFormat::FontTtfOtf | SlotFormat::EmojiTtf, AssetPreviewMeta::Font { format, .. })
            if format == &record_ext.to_ascii_uppercase() =>
        {
            Ok(())
        }
        (
            SlotFormat::AudioOgg,
            AssetPreviewMeta::Audio {
                codec,
                playable_in_app,
                ..
            },
        ) if matches!(codec.as_str(), "Ogg Vorbis" | "Ogg Opus") && !*playable_in_app => Ok(()),
        (
            SlotFormat::AudioMp3,
            AssetPreviewMeta::Audio {
                codec,
                playable_in_app,
                ..
            },
        ) if codec == "MP3" && *playable_in_app => Ok(()),
        _ => Err(format!(
            "Managed asset preview metadata is incompatible with slot '{}'.",
            slot.id
        )),
    }
}

fn validate_record_preview_matches(
    slot: &SlotDefinition,
    record_ext: &str,
    record_preview: &AssetPreviewMeta,
    validated_preview: &AssetPreviewMeta,
) -> Result<AssetPreviewMeta, String> {
    validate_preview_shape_for_slot(slot, record_ext, record_preview)?;
    match (slot.format, record_preview, validated_preview) {
        (
            SlotFormat::PngCursor,
            AssetPreviewMeta::Image {
                width: rw,
                height: rh,
                source_format,
            },
            AssetPreviewMeta::Image {
                width: vw,
                height: vh,
                ..
            },
        ) if rw == vw && rh == vh => Ok(AssetPreviewMeta::Image {
            width: *vw,
            height: *vh,
            source_format: source_format.clone(),
        }),
        (SlotFormat::FontTtfOtf | SlotFormat::EmojiTtf, r, v)
        | (SlotFormat::AudioOgg | SlotFormat::AudioMp3, r, v)
            if r == v =>
        {
            Ok(v.clone())
        }
        _ => Err("Managed asset preview metadata does not match verified asset contents.".into()),
    }
}

/// Validates a `SavedCustomization` record restored from a full database backup.
pub fn validate_saved_customization(saved: &mut SavedCustomization) -> Result<(), String> {
    for (slot_key, record) in &mut saved.slots {
        let Some(def) = lookup_slot(slot_key) else {
            return Err(format!(
                "Invalid customization slot '{slot_key}' in backup."
            ));
        };
        if record.slot_id != *slot_key {
            return Err("Mismatched customization slot ID in backup.".into());
        }
        if !is_safe_storage_basename(&record.storage_file) || !is_valid_sha256_hex(&record.sha256) {
            return Err("Invalid customization asset reference in backup.".into());
        }
        if !allowed_stored_extensions(def.format).contains(&record.extension.as_str()) {
            return Err(format!(
                "Invalid customization asset extension '{}' for slot '{slot_key}' in backup.",
                record.extension
            ));
        }
        if record.storage_file != format!("{}.{}", record.sha256, record.extension) {
            return Err("Customization asset storage identity mismatch in backup.".into());
        }
        if record.size_bytes == 0 || record.size_bytes > def.max_bytes {
            return Err("Customization asset size out of bounds in backup.".into());
        }
        validate_preview_shape_for_slot(def, &record.extension, &record.preview)?;
        record.display_name = sanitize_display_name(&record.display_name);
    }
    for fam in &saved.font_mapping.selected_families {
        if !is_valid_family_stem(fam) {
            return Err(format!("Invalid font family name '{fam}' in backup."));
        }
    }
    // Reset disk ownership after full DB restore so disk state is re-verified cleanly.
    saved.applied_versions.clear();
    saved.last_applied_version = None;
    saved.last_applied_installation_id = None;
    saved.last_applied_at = None;
    Ok(())
}

pub(crate) fn write_file_atomic_in(dir: &Path, dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if is_reparse_or_symlink(dir) || is_reparse_or_symlink(dest) {
        return Err("Refusing to write through a symbolic link or reparse point.".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Unable to create folder: {e}"))?;
    let temp = dir.join(format!(".tmp.{}", Uuid::new_v4()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("Unable to write temporary file: {err}"));
    }
    if let Err(err) = crate::platform::replace_file(&temp, dest) {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}

/// Content-addressed managed asset store under `<data_dir>/customization/assets`.
#[derive(Clone, Debug)]
pub struct AssetStore {
    directory: PathBuf,
}

impl AssetStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("customization").join("assets"),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn store_validated(&self, asset: &ValidatedAsset) -> Result<ManagedAssetRecord, String> {
        let storage_file = format!("{}.{}", asset.sha256, asset.stored_extension);
        if !is_safe_storage_basename(&storage_file) {
            return Err("Generated storage filename is invalid.".into());
        }
        let dest = self.directory.join(&storage_file);
        if !dest.exists() {
            write_file_atomic_in(&self.directory, &dest, &asset.normalized_bytes)?;
        }
        Ok(ManagedAssetRecord {
            slot_id: asset.slot_id.clone(),
            display_name: asset.display_name.clone(),
            storage_file,
            sha256: asset.sha256.clone(),
            extension: asset.stored_extension.clone(),
            size_bytes: asset.normalized_bytes.len(),
            imported_at: Utc::now(),
            preview: asset.preview.clone(),
            warnings: asset.warnings.clone(),
        })
    }

    pub fn resolve_safe_path(&self, storage_file: &str) -> Result<PathBuf, String> {
        if !is_safe_storage_basename(storage_file) {
            return Err("Invalid managed asset filename.".into());
        }
        if is_reparse_or_symlink(&self.directory) {
            return Err("Managed asset folder is a symbolic link or reparse point.".into());
        }
        let path = self.directory.join(storage_file);
        if is_reparse_or_symlink(&path) || !path.is_file() {
            return Err("Managed asset file is missing or unsafe.".into());
        }
        let canon_dir = self
            .directory
            .canonicalize()
            .map_err(|_| "Managed asset directory unavailable.".to_string())?;
        let canon_file = path
            .canonicalize()
            .map_err(|_| "Managed asset file unavailable.".to_string())?;
        if canon_file.parent() != Some(canon_dir.as_path()) {
            return Err("Managed asset path escaped storage directory.".into());
        }
        Ok(canon_file)
    }

    pub fn verify_record_for_slot(
        &self,
        expected_slot_id: &str,
        record: &ManagedAssetRecord,
    ) -> Result<(Vec<u8>, ManagedAssetRecord), String> {
        let slot = lookup_slot(expected_slot_id)
            .ok_or_else(|| format!("Unknown slot '{expected_slot_id}'."))?;
        if record.slot_id != expected_slot_id {
            return Err(format!(
                "Managed asset slot_id '{}' does not match requested slot '{expected_slot_id}'.",
                record.slot_id
            ));
        }
        if !is_valid_sha256_hex(&record.sha256) {
            return Err("Managed asset SHA-256 digest is invalid.".into());
        }
        if !allowed_stored_extensions(slot.format).contains(&record.extension.as_str()) {
            return Err(format!(
                "Managed asset extension '.{}' is not allowed for {}.",
                record.extension, slot.label
            ));
        }
        let expected_storage_file = format!("{}.{}", record.sha256, record.extension);
        if record.storage_file != expected_storage_file {
            return Err(
                "Managed asset storage filename does not match its SHA-256 and extension.".into(),
            );
        }

        let path = self.resolve_safe_path(&record.storage_file)?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| "Unable to inspect managed asset file.".to_string())?;
        if meta.len() == 0 || meta.len() > slot.max_bytes as u64 {
            return Err("Managed asset file is empty or exceeds slot size limit.".into());
        }
        let bytes =
            std::fs::read(&path).map_err(|_| "Unable to read managed asset file.".to_string())?;
        if bytes.is_empty() || bytes.len() > slot.max_bytes {
            return Err("Managed asset file is empty or exceeds slot size limit.".into());
        }
        if record.size_bytes != bytes.len() {
            return Err("Managed asset size_bytes does not match stored file length.".into());
        }
        if sha256_hex(&bytes) != record.sha256 {
            return Err(format!(
                "Managed asset '{}' failed SHA-256 integrity verification.",
                record.display_name
            ));
        }

        let validated = validate_asset_bytes(
            expected_slot_id,
            &record.display_name,
            &record.extension,
            &bytes,
        )?;
        if validated.sha256 != record.sha256
            || validated.stored_extension != record.extension
            || validated.normalized_bytes.len() != bytes.len()
        {
            return Err("Stored managed asset does not match canonical slot validation.".into());
        }

        let canonical_preview = validate_record_preview_matches(
            slot,
            &record.extension,
            &record.preview,
            &validated.preview,
        )?;
        let mut canonical_warnings = validated.warnings;
        if let AssetPreviewMeta::Image { source_format, .. } = &canonical_preview
            && source_format == "ANI"
        {
            canonical_warnings.push(
                "Animated .ani cursor was converted to a static PNG from its first frame.".into(),
            );
        }

        let canonical_record = ManagedAssetRecord {
            slot_id: slot.id.to_string(),
            display_name: sanitize_display_name(&record.display_name),
            storage_file: expected_storage_file,
            sha256: validated.sha256,
            extension: validated.stored_extension,
            size_bytes: bytes.len(),
            imported_at: record.imported_at,
            preview: canonical_preview,
            warnings: canonical_warnings,
        };
        Ok((bytes, canonical_record))
    }

    pub fn read_verified(&self, record: &ManagedAssetRecord) -> Result<Vec<u8>, String> {
        self.verify_record_for_slot(&record.slot_id, record)
            .map(|(bytes, _)| bytes)
    }

    pub fn read_by_filename(&self, storage_file: &str) -> Result<(Vec<u8>, &'static str), String> {
        let Some((stem, ext)) = storage_file.split_once('.') else {
            return Err("Invalid managed asset filename.".into());
        };
        if !is_valid_sha256_hex(stem) || !matches!(ext, "png" | "ttf" | "otf" | "ogg" | "mp3") {
            return Err("Invalid managed asset storage identity.".into());
        }
        let path = self.resolve_safe_path(storage_file)?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| "Unable to inspect managed asset file.".to_string())?;
        if meta.len() == 0 || meta.len() > super::catalog::MAX_EMOJI_FONT_BYTES as u64 {
            return Err("Managed asset is empty or exceeds preview size limit.".into());
        }
        let bytes =
            std::fs::read(&path).map_err(|_| "Unable to read managed asset file.".to_string())?;
        if sha256_hex(&bytes) != stem {
            return Err("Managed asset failed SHA-256 verification.".into());
        }
        let mime = match ext {
            "png" => "image/png",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "ogg" => "audio/ogg",
            "mp3" => "audio/mpeg",
            _ => unreachable!(),
        };
        Ok((bytes, mime))
    }

    pub fn prune_unreferenced(&self, keep_files: &BTreeSet<String>) {
        if !self.directory.is_dir() || is_reparse_or_symlink(&self.directory) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if is_safe_storage_basename(&name) && !keep_files.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OriginalFileEntry {
    pub existed: bool,
    pub sha256: Option<String>,
    pub backup_rel_path: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct OriginalsManifest {
    schema: u32,
    #[serde(default)]
    entries: BTreeMap<String, OriginalFileEntry>,
}

/// Captures original shipped Roblox files per version before any RoLauncher modification.
#[derive(Clone, Debug)]
pub struct OriginalsStore {
    root: PathBuf,
    #[cfg(test)]
    fail_next_capture: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl OriginalsStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("customization").join("originals"),
            #[cfg(test)]
            fail_next_capture: Default::default(),
        }
    }

    #[cfg(test)]
    pub fn with_fail_next_capture(
        mut self,
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.fail_next_capture = flag;
        self
    }

    fn version_dir(&self, install_key: &str) -> Result<PathBuf, String> {
        if !is_valid_installation_key(install_key) {
            return Err("Invalid Roblox installation identifier.".into());
        }
        Ok(self.root.join(install_key))
    }

    pub fn backup_file_path(&self, install_key: &str, rel_path: &str) -> Result<PathBuf, String> {
        if !is_allowed_roblox_rel_path(rel_path) {
            return Err("Invalid original asset relative path.".into());
        }
        Ok(self.version_dir(install_key)?.join("files").join(rel_path))
    }

    fn load_manifest(&self, ver_dir: &Path) -> Result<OriginalsManifest, String> {
        let path = ver_dir.join("manifest.json");
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(OriginalsManifest {
                    schema: 1,
                    entries: BTreeMap::new(),
                });
            }
            Err(e) => {
                return Err(format!(
                    "Unable to inspect originals manifest for '{}': {e}",
                    ver_dir.display()
                ));
            }
        }
        if is_reparse_or_symlink(&path) {
            return Err("Originals manifest is a symbolic link or reparse point.".into());
        }
        let bytes = std::fs::read(&path).map_err(|e| {
            format!("Originals manifest is unreadable; refusing to overwrite original backups: {e}")
        })?;
        let manifest: OriginalsManifest = serde_json::from_slice(&bytes).map_err(|_| {
            "Originals manifest is corrupted; refusing to overwrite original backups.".to_string()
        })?;
        if manifest.schema != 1 {
            return Err(
                "Originals manifest has an unsupported schema; refusing to overwrite original backups."
                    .into(),
            );
        }
        Ok(manifest)
    }

    fn save_manifest(&self, ver_dir: &Path, manifest: &OriginalsManifest) -> Result<(), String> {
        let path = ver_dir.join("manifest.json");
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|_| "Unable to serialize originals manifest.".to_string())?;
        write_file_atomic_in(ver_dir, &path, &bytes)
    }

    pub fn get_entry_checked(
        &self,
        version: &str,
        rel_path: &str,
    ) -> Result<Option<OriginalFileEntry>, String> {
        let ver_dir = self.version_dir(version)?;
        Ok(self.load_manifest(&ver_dir)?.entries.get(rel_path).cloned())
    }

    pub fn get_entry(&self, version: &str, rel_path: &str) -> Option<OriginalFileEntry> {
        self.get_entry_checked(version, rel_path).ok().flatten()
    }

    pub fn get_entry_checked_for(
        &self,
        install_key: &str,
        kind: InstallRootKind,
        version: &str,
        rel_path: &str,
    ) -> Result<Option<OriginalFileEntry>, String> {
        if let Some(entry) = self.get_entry_checked(install_key, rel_path)? {
            return Ok(Some(entry));
        }
        if kind == InstallRootKind::Official && install_key != version {
            return self.get_entry_checked(version, rel_path);
        }
        Ok(None)
    }

    /// Captures the original Roblox file once for `(version, rel_path)` if not already recorded.
    pub fn ensure_captured(
        &self,
        version: &str,
        rel_path: &str,
        roblox_file: &Path,
    ) -> Result<OriginalFileEntry, String> {
        self.ensure_captured_internal(version, None, rel_path, roblox_file)
    }

    /// Captures the original Roblox file once for `(install_key, rel_path)`, safely migrating
    /// legacy bare-version originals only for `InstallRootKind::Official`.
    pub fn ensure_captured_for(
        &self,
        install_key: &str,
        kind: InstallRootKind,
        version: &str,
        rel_path: &str,
        roblox_file: &Path,
    ) -> Result<OriginalFileEntry, String> {
        let legacy_fallback =
            (kind == InstallRootKind::Official && install_key != version).then_some(version);
        self.ensure_captured_internal(install_key, legacy_fallback, rel_path, roblox_file)
    }

    fn ensure_captured_internal(
        &self,
        install_key: &str,
        legacy_version: Option<&str>,
        rel_path: &str,
        roblox_file: &Path,
    ) -> Result<OriginalFileEntry, String> {
        #[cfg(test)]
        if self
            .fail_next_capture
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Injected original-file backup failure".into());
        }

        if !is_allowed_roblox_rel_path(rel_path) {
            return Err(format!(
                "Refusing to back up non-allowlisted path '{rel_path}'."
            ));
        }
        let ver_dir = self.version_dir(install_key)?;
        let mut manifest = self.load_manifest(&ver_dir)?;
        if let Some(existing) = manifest.entries.get(rel_path) {
            if !existing.existed {
                return Ok(existing.clone());
            }
            if existing.backup_rel_path.as_deref() != Some(rel_path) {
                return Err(format!(
                    "Original backup manifest entry for '{rel_path}' in {install_key} is invalid."
                ));
            }
            let expected_sha = existing.sha256.as_deref().ok_or_else(|| {
                format!("Original backup for '{rel_path}' in {install_key} is missing its SHA-256.")
            })?;
            let _ = self.read_original(install_key, rel_path, expected_sha)?;
            return Ok(existing.clone());
        }

        // Safe one-time migration from legacy bare-version originals (Official only).
        if let Some(legacy_ver) = legacy_version
            && let Some(legacy_entry) = self.get_entry_checked(legacy_ver, rel_path)?
        {
            let migrated = if legacy_entry.existed {
                let expected_sha = legacy_entry.sha256.as_deref().ok_or_else(|| {
                    format!(
                        "Original backup for '{rel_path}' in {legacy_ver} is missing its SHA-256."
                    )
                })?;
                let bytes = self.read_original(legacy_ver, rel_path, expected_sha)?;
                let backup_file = ver_dir.join("files").join(rel_path);
                let parent = backup_file
                    .parent()
                    .ok_or_else(|| "Invalid original backup path.".to_string())?;
                write_file_atomic_in(parent, &backup_file, &bytes)?;
                OriginalFileEntry {
                    existed: true,
                    sha256: Some(expected_sha.to_string()),
                    backup_rel_path: Some(rel_path.to_string()),
                }
            } else {
                OriginalFileEntry {
                    existed: false,
                    sha256: None,
                    backup_rel_path: None,
                }
            };
            manifest.schema = 1;
            manifest
                .entries
                .insert(rel_path.to_string(), migrated.clone());
            self.save_manifest(&ver_dir, &manifest)?;
            return Ok(migrated);
        }

        if is_reparse_or_symlink(roblox_file) {
            return Err("Refusing to back up a symbolic link or reparse point.".into());
        }

        let entry = if roblox_file.is_file() {
            let bytes = std::fs::read(roblox_file)
                .map_err(|e| format!("Unable to read original Roblox file '{rel_path}': {e}"))?;
            let sha = sha256_hex(&bytes);
            let backup_file = ver_dir.join("files").join(rel_path);
            let parent = backup_file
                .parent()
                .ok_or_else(|| "Invalid original backup path.".to_string())?;
            write_file_atomic_in(parent, &backup_file, &bytes)?;
            OriginalFileEntry {
                existed: true,
                sha256: Some(sha),
                backup_rel_path: Some(rel_path.to_string()),
            }
        } else {
            OriginalFileEntry {
                existed: false,
                sha256: None,
                backup_rel_path: None,
            }
        };

        manifest.schema = 1;
        manifest.entries.insert(rel_path.to_string(), entry.clone());
        self.save_manifest(&ver_dir, &manifest)?;
        Ok(entry)
    }

    pub fn read_original_for(
        &self,
        install_key: &str,
        kind: InstallRootKind,
        version: &str,
        rel_path: &str,
        expected_sha256: &str,
    ) -> Result<Vec<u8>, String> {
        match self.read_original(install_key, rel_path, expected_sha256) {
            Ok(bytes) => Ok(bytes),
            Err(primary_err) => {
                if kind == InstallRootKind::Official
                    && install_key != version
                    && !self
                        .version_dir(install_key)?
                        .join("manifest.json")
                        .exists()
                    && let Ok(bytes) = self.read_original(version, rel_path, expected_sha256)
                {
                    return Ok(bytes);
                }
                Err(primary_err)
            }
        }
    }

    pub fn read_original(
        &self,
        version: &str,
        rel_path: &str,
        expected_sha256: &str,
    ) -> Result<Vec<u8>, String> {
        if !is_allowed_roblox_rel_path(rel_path) {
            return Err("Invalid original asset relative path.".into());
        }
        if !is_valid_sha256_hex(expected_sha256) {
            return Err(format!(
                "Original backup for '{rel_path}' in {version} has an invalid SHA-256."
            ));
        }
        let ver_dir = self.version_dir(version)?;
        let files_dir = ver_dir.join("files");
        if is_reparse_or_symlink(&ver_dir) || is_reparse_or_symlink(&files_dir) {
            return Err("Original backup folder is a symbolic link or reparse point.".into());
        }
        let backup_file = files_dir.join(rel_path);
        if is_reparse_or_symlink(&backup_file) || !backup_file.is_file() {
            return Err(format!(
                "Original backup for '{rel_path}' in {version} is missing."
            ));
        }
        let bytes = std::fs::read(&backup_file)
            .map_err(|e| format!("Unable to read original backup for '{rel_path}': {e}"))?;
        if sha256_hex(&bytes) != expected_sha256 {
            return Err(format!(
                "Original backup for '{rel_path}' in {version} failed integrity check."
            ));
        }
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomizationBackupSummary {
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub reason: String,
    pub slot_count: usize,
    pub disk_version: Option<String>,
    pub has_external_snapshots: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomizationBackupRecord {
    pub schema: u32,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub reason: String,
    pub sync_enabled: bool,
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    pub font_mapping: FontMappingConfig,
    pub disk_version: Option<String>,
    #[serde(default)]
    pub external_snapshots_base64: BTreeMap<String, String>,
}

/// Manages customization configuration snapshots under `<data_dir>/customization-backups`.
#[derive(Clone, Debug)]
pub struct CustomizationBackupStore {
    directory: PathBuf,
    #[cfg(test)]
    fail_next_create: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CustomizationBackupStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("customization-backups"),
            #[cfg(test)]
            fail_next_create: Default::default(),
        }
    }

    #[cfg(test)]
    pub fn with_fail_next_create(
        mut self,
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.fail_next_create = flag;
        self
    }

    pub fn valid_name(name: &str) -> bool {
        name.ends_with(".custbackup.json")
            && name.len() >= 32
            && name.len() <= 128
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    }

    pub fn list(&self) -> Result<Vec<CustomizationBackupSummary>, String> {
        if !self.directory.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.directory)
            .map_err(|_| "Unable to list customization backups")?
            .flatten()
        {
            if entry.file_type().is_ok_and(|t| t.is_file())
                && let Some(name) = entry.file_name().into_string().ok()
                && Self::valid_name(&name)
            {
                names.push(name);
            }
        }
        names.sort_by(|a, b| b.cmp(a));
        let mut summaries = Vec::new();
        for name in names {
            if let Ok(record) = self.read(&name) {
                summaries.push(CustomizationBackupSummary {
                    name: record.name,
                    created_at: record.created_at,
                    reason: record.reason,
                    slot_count: record.slots.len(),
                    disk_version: record.disk_version,
                    has_external_snapshots: !record.external_snapshots_base64.is_empty(),
                });
            }
        }
        Ok(summaries)
    }

    pub fn create(
        &self,
        reason: &str,
        saved: &SavedCustomization,
        disk_version: Option<&str>,
        external_snapshots: &BTreeMap<String, Vec<u8>>,
    ) -> Result<CustomizationBackupSummary, String> {
        #[cfg(test)]
        if self
            .fail_next_create
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Injected customization backup creation failure".into());
        }
        std::fs::create_dir_all(&self.directory)
            .map_err(|_| "Unable to create customization backup folder")?;
        let now = Utc::now();
        let name = format!(
            "{}-{}.custbackup.json",
            now.format("%Y%m%dT%H%M%S%9f"),
            Uuid::new_v4()
        );
        let encoded_snapshots: BTreeMap<String, String> = external_snapshots
            .iter()
            .map(|(k, v)| (k.clone(), STANDARD.encode(v)))
            .collect();
        let record = CustomizationBackupRecord {
            schema: 1,
            name: name.clone(),
            created_at: now,
            reason: reason.to_string(),
            sync_enabled: saved.sync_enabled,
            slots: saved.slots.clone(),
            font_mapping: saved.font_mapping.clone(),
            disk_version: disk_version.map(str::to_string),
            external_snapshots_base64: encoded_snapshots,
        };
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|_| "Unable to serialize customization backup")?;
        let path = self.directory.join(&name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "Unable to create customization backup")?;
        if let Err(err) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("Unable to flush customization backup: {err}"));
        }

        let mut all_names = std::fs::read_dir(&self.directory)
            .map_err(|_| "Unable to list customization backups")?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| Self::valid_name(n))
            .collect::<Vec<_>>();
        all_names.sort_by(|a, b| b.cmp(a));
        for old in all_names.into_iter().skip(MAX_BACKUPS) {
            let _ = std::fs::remove_file(self.directory.join(old));
        }

        Ok(CustomizationBackupSummary {
            name,
            created_at: now,
            reason: reason.to_string(),
            slot_count: saved.slots.len(),
            disk_version: disk_version.map(str::to_string),
            has_external_snapshots: !external_snapshots.is_empty(),
        })
    }

    pub fn read(&self, name: &str) -> Result<CustomizationBackupRecord, String> {
        if !Self::valid_name(name) {
            return Err("Invalid customization backup filename".into());
        }
        let path = self.directory.join(name);
        let meta = std::fs::metadata(&path).map_err(|_| "Customization backup not found")?;
        if meta.len() > 16 * 1024 * 1024 {
            return Err("Customization backup exceeds size limit".into());
        }
        let raw = std::fs::read(&path).map_err(|_| "Unable to read customization backup")?;
        let record: CustomizationBackupRecord =
            serde_json::from_slice(&raw).map_err(|_| "Invalid customization backup contents")?;
        if record.schema != 1 {
            return Err("Unsupported customization backup schema".into());
        }
        Ok(record)
    }

    /// Collects all `storage_file` names referenced by retained backups so pruning keeps them safe.
    pub fn referenced_storage_files(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let Ok(summaries) = self.list() else {
            return set;
        };
        for summary in summaries {
            if let Ok(rec) = self.read(&summary.name) {
                for asset in rec.slots.values() {
                    set.insert(asset.storage_file.clone());
                }
            }
        }
        set
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingFileState {
    Existing,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFileRecord {
    pub rel_path: String,
    pub pre_state: PendingFileState,
    pub pre_sha256: Option<String>,
    pub snapshot_file: Option<String>,
    pub target_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingVersionJournal {
    pub version: String,
    #[serde(default)]
    pub versions_root: Option<String>,
    pub files: Vec<PendingFileRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSyncJournal {
    pub schema: u32,
    pub transaction_id: String,
    pub operation: String,
    pub versions_root: String,
    pub started_at: DateTime<Utc>,
    pub previous_revision: u64,
    pub target_revision: Option<u64>,
    pub target_state_sha256: String,
    pub versions: Vec<PendingVersionJournal>,
    #[serde(default)]
    pub last_recovery_error: Option<String>,
}

pub fn saved_state_fingerprint(saved: &SavedCustomization) -> String {
    sha256_hex(&serde_json::to_vec(saved).unwrap_or_default())
}

/// Pre-operation snapshot entry `(rel_path, pre_bytes_if_existing, target_sha256_after_op)`.
pub type PendingFileSnapshot = (String, Option<Vec<u8>>, Option<String>);
/// Per-version pre-operation snapshots `(version, files)` for `PendingSyncMarker::begin_transaction`.
pub type PendingVersionSnapshots = (String, Vec<PendingFileSnapshot>);
/// Scoped per-target pre-operation snapshots `(version, optional_versions_root, files)`.
pub type PendingTargetSnapshots = (String, Option<String>, Vec<PendingFileSnapshot>);

/// Manages a durable customization transaction journal under `<data_dir>/customization/pending-sync.json`
/// and pre-operation snapshots under `<data_dir>/customization/pending-rollback/`.
#[derive(Clone, Debug)]
pub struct PendingSyncMarker {
    path: PathBuf,
    rollback_root: PathBuf,
}

impl PendingSyncMarker {
    pub fn new(data_dir: &Path) -> Self {
        let cust_dir = data_dir.join("customization");
        Self {
            path: cust_dir.join("pending-sync.json"),
            rollback_root: cust_dir.join("pending-rollback"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok()
    }

    pub fn read_journal(&self) -> Result<Option<PendingSyncJournal>, String> {
        match std::fs::symlink_metadata(&self.path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Unable to inspect pending sync journal: {e}")),
        }
        if is_reparse_or_symlink(&self.path) {
            return Err("Pending sync journal is a symbolic link or reparse point.".into());
        }
        let bytes = std::fs::read(&self.path)
            .map_err(|e| format!("Unable to read pending sync journal: {e}"))?;
        let journal: PendingSyncJournal = serde_json::from_slice(&bytes).map_err(|_| {
            "Interrupted customization marker is corrupted or uses a legacy format without durable rollback data."
                .to_string()
        })?;
        if journal.schema != 2 {
            return Err(
                "Interrupted customization marker uses an unsupported schema without durable rollback data."
                    .into(),
            );
        }
        if Uuid::parse_str(&journal.transaction_id).is_err()
            || !is_valid_sha256_hex(&journal.target_state_sha256)
            || journal.versions_root.trim().is_empty()
        {
            return Err("Interrupted customization journal metadata is invalid.".into());
        }
        for ver in &journal.versions {
            if !valid_version_dir_name(&ver.version) {
                return Err(format!(
                    "Interrupted customization journal contains invalid version '{}'.",
                    ver.version
                ));
            }
            if ver
                .versions_root
                .as_deref()
                .is_some_and(|root| root.trim().is_empty())
            {
                return Err(
                    "Interrupted customization journal contains empty versions_root.".into(),
                );
            }
            for file in &ver.files {
                if !is_allowed_roblox_rel_path(&file.rel_path) {
                    return Err(format!(
                        "Interrupted customization journal contains non-allowlisted path '{}'.",
                        file.rel_path
                    ));
                }
                if let Some(target_sha) = &file.target_sha256
                    && !is_valid_sha256_hex(target_sha)
                {
                    return Err(
                        "Interrupted customization journal target SHA-256 is invalid.".into(),
                    );
                }
                match file.pre_state {
                    PendingFileState::Existing => {
                        let Some(pre_sha) = &file.pre_sha256 else {
                            return Err(
                                "Interrupted customization journal missing pre_sha256.".into()
                            );
                        };
                        let Some(snap) = &file.snapshot_file else {
                            return Err(
                                "Interrupted customization journal missing snapshot_file.".into()
                            );
                        };
                        if !is_valid_sha256_hex(pre_sha) || !is_safe_storage_basename(snap) {
                            return Err(
                                "Interrupted customization journal snapshot reference is invalid."
                                    .into(),
                            );
                        }
                    }
                    PendingFileState::Absent => {
                        if file.pre_sha256.is_some() || file.snapshot_file.is_some() {
                            return Err("Interrupted customization journal has invalid absent-file snapshot.".into());
                        }
                    }
                }
            }
        }
        Ok(Some(journal))
    }

    pub fn begin_transaction(
        &self,
        operation: &str,
        versions_root: &Path,
        previous_revision: u64,
        target_revision: Option<u64>,
        target_state_sha256: String,
        versions: Vec<PendingVersionSnapshots>,
    ) -> Result<PendingSyncJournal, String> {
        let targets = versions
            .into_iter()
            .map(|(ver, files)| (ver, None, files))
            .collect();
        self.begin_transaction_multi(
            operation,
            versions_root,
            previous_revision,
            target_revision,
            target_state_sha256,
            targets,
        )
    }

    pub fn begin_transaction_multi(
        &self,
        operation: &str,
        versions_root: &Path,
        previous_revision: u64,
        target_revision: Option<u64>,
        target_state_sha256: String,
        versions: Vec<PendingTargetSnapshots>,
    ) -> Result<PendingSyncJournal, String> {
        if self.exists() {
            return Err(
                "An unresolved interrupted customization transaction is pending recovery; refusing to start a new sync."
                    .into(),
            );
        }
        if !is_valid_sha256_hex(&target_state_sha256) {
            return Err("Invalid target state fingerprint for pending transaction.".into());
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Invalid pending marker path.".to_string())?;
        if is_reparse_or_symlink(&self.rollback_root) {
            return Err("Pending rollback folder is a symbolic link or reparse point.".into());
        }

        let tx_id = Uuid::new_v4().to_string();
        let tx_dir = self.rollback_root.join(&tx_id);
        let mut counter: usize = 0;
        let mut version_journals = Vec::with_capacity(versions.len());

        let write_result = (|| -> Result<(), String> {
            for (version, ver_root_opt, files) in versions {
                if !valid_version_dir_name(&version) {
                    return Err(format!("Invalid Roblox version identifier '{version}'."));
                }
                let mut file_records = Vec::with_capacity(files.len());
                for (rel_path, pre_bytes_opt, target_sha256) in files {
                    if !is_allowed_roblox_rel_path(&rel_path) {
                        return Err(format!(
                            "Refusing to journal non-allowlisted path '{rel_path}'."
                        ));
                    }
                    if let Some(bytes) = pre_bytes_opt {
                        counter += 1;
                        let snap_name = format!("{counter:04}.bin");
                        let snap_path = tx_dir.join(&snap_name);
                        write_file_atomic_in(&tx_dir, &snap_path, &bytes)?;
                        file_records.push(PendingFileRecord {
                            rel_path,
                            pre_state: PendingFileState::Existing,
                            pre_sha256: Some(sha256_hex(&bytes)),
                            snapshot_file: Some(snap_name),
                            target_sha256,
                        });
                    } else {
                        file_records.push(PendingFileRecord {
                            rel_path,
                            pre_state: PendingFileState::Absent,
                            pre_sha256: None,
                            snapshot_file: None,
                            target_sha256,
                        });
                    }
                }
                version_journals.push(PendingVersionJournal {
                    version,
                    versions_root: ver_root_opt,
                    files: file_records,
                });
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = std::fs::remove_dir_all(&tx_dir);
            return Err(err);
        }

        let journal = PendingSyncJournal {
            schema: 2,
            transaction_id: tx_id,
            operation: operation.to_string(),
            versions_root: versions_root.to_string_lossy().into_owned(),
            started_at: Utc::now(),
            previous_revision,
            target_revision,
            target_state_sha256,
            versions: version_journals,
            last_recovery_error: None,
        };
        let bytes = serde_json::to_vec_pretty(&journal).map_err(|e| e.to_string())?;
        if let Err(err) = write_file_atomic_in(parent, &self.path, &bytes) {
            let _ = std::fs::remove_dir_all(&tx_dir);
            return Err(err);
        }
        Ok(journal)
    }

    pub fn read_snapshot(
        &self,
        tx_id: &str,
        snapshot_file: &str,
        expected_sha256: &str,
    ) -> Result<Vec<u8>, String> {
        if Uuid::parse_str(tx_id).is_err()
            || !is_safe_storage_basename(snapshot_file)
            || !is_valid_sha256_hex(expected_sha256)
        {
            return Err("Invalid pending rollback snapshot reference.".into());
        }
        if is_reparse_or_symlink(&self.rollback_root) {
            return Err("Pending rollback folder is a symbolic link or reparse point.".into());
        }
        let tx_dir = self.rollback_root.join(tx_id);
        if is_reparse_or_symlink(&tx_dir) {
            return Err("Pending transaction folder is a symbolic link or reparse point.".into());
        }
        let file_path = tx_dir.join(snapshot_file);
        if is_reparse_or_symlink(&file_path) || !file_path.is_file() {
            return Err(format!(
                "Pending rollback snapshot '{snapshot_file}' is missing."
            ));
        }
        let bytes = std::fs::read(&file_path).map_err(|e| {
            format!("Unable to read pending rollback snapshot '{snapshot_file}': {e}")
        })?;
        if sha256_hex(&bytes) != expected_sha256 {
            return Err(format!(
                "Pending rollback snapshot '{snapshot_file}' failed SHA-256 verification."
            ));
        }
        Ok(bytes)
    }

    pub fn record_recovery_error(&self, error: &str) {
        if let Ok(Some(mut journal)) = self.read_journal()
            && let Some(parent) = self.path.parent()
        {
            journal.last_recovery_error = Some(error.to_string());
            if let Ok(bytes) = serde_json::to_vec_pretty(&journal) {
                let _ = write_file_atomic_in(parent, &self.path, &bytes);
            }
        }
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
        if self.rollback_root.exists() && !is_reparse_or_symlink(&self.rollback_root) {
            let _ = std::fs::remove_dir_all(&self.rollback_root);
        }
    }
}
