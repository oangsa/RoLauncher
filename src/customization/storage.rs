//! Managed customization asset storage, per-version original backups, and configuration state.

use super::catalog::{is_allowed_roblox_rel_path, is_valid_family_stem, lookup_slot};
use super::validation::{
    AssetPreviewMeta, ValidatedAsset, is_reparse_or_symlink, is_safe_storage_basename,
    sanitize_display_name,
};
use crate::fastflags::sha256_hex;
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
    pub last_applied_at: Option<DateTime<Utc>>,
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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
        if record.size_bytes == 0 || record.size_bytes > def.max_bytes {
            return Err("Customization asset size out of bounds in backup.".into());
        }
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

    pub fn read_verified(&self, record: &ManagedAssetRecord) -> Result<Vec<u8>, String> {
        let slot = lookup_slot(&record.slot_id)
            .ok_or_else(|| format!("Unknown slot '{}'.", record.slot_id))?;
        let path = self.resolve_safe_path(&record.storage_file)?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| "Unable to inspect managed asset file.".to_string())?;
        if meta.len() > slot.max_bytes as u64 {
            return Err("Managed asset file exceeds slot size limit.".into());
        }
        let bytes =
            std::fs::read(&path).map_err(|_| "Unable to read managed asset file.".to_string())?;
        if sha256_hex(&bytes) != record.sha256 {
            return Err(format!(
                "Managed asset '{}' failed SHA-256 integrity verification.",
                record.display_name
            ));
        }
        Ok(bytes)
    }

    pub fn read_by_filename(&self, storage_file: &str) -> Result<(Vec<u8>, &'static str), String> {
        let path = self.resolve_safe_path(storage_file)?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| "Unable to inspect managed asset file.".to_string())?;
        if meta.len() > super::catalog::MAX_EMOJI_FONT_BYTES as u64 {
            return Err("Managed asset exceeds preview size limit.".into());
        }
        let bytes =
            std::fs::read(&path).map_err(|_| "Unable to read managed asset file.".to_string())?;
        let expected_sha = storage_file.split('.').next().unwrap_or("");
        if is_valid_sha256_hex(expected_sha) && sha256_hex(&bytes) != expected_sha {
            return Err("Managed asset failed SHA-256 verification.".into());
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mime = match ext.as_str() {
            "png" => "image/png",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "ogg" => "audio/ogg",
            "mp3" => "audio/mpeg",
            _ => "application/octet-stream",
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

    fn version_dir(&self, version: &str) -> Result<PathBuf, String> {
        if !version.starts_with("version-")
            || version.len() > 64
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid Roblox version identifier.".into());
        }
        Ok(self.root.join(version))
    }

    fn load_manifest(&self, ver_dir: &Path) -> OriginalsManifest {
        let path = ver_dir.join("manifest.json");
        let Ok(bytes) = std::fs::read(&path) else {
            return OriginalsManifest {
                schema: 1,
                entries: BTreeMap::new(),
            };
        };
        serde_json::from_slice(&bytes).unwrap_or(OriginalsManifest {
            schema: 1,
            entries: BTreeMap::new(),
        })
    }

    fn save_manifest(&self, ver_dir: &Path, manifest: &OriginalsManifest) -> Result<(), String> {
        let path = ver_dir.join("manifest.json");
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|_| "Unable to serialize originals manifest.".to_string())?;
        write_file_atomic_in(ver_dir, &path, &bytes)
    }

    pub fn get_entry(&self, version: &str, rel_path: &str) -> Option<OriginalFileEntry> {
        let ver_dir = self.version_dir(version).ok()?;
        self.load_manifest(&ver_dir).entries.get(rel_path).cloned()
    }

    /// Captures the original Roblox file once for `(version, rel_path)` if not already recorded.
    pub fn ensure_captured(
        &self,
        version: &str,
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
        let ver_dir = self.version_dir(version)?;
        let mut manifest = self.load_manifest(&ver_dir);
        if let Some(existing) = manifest.entries.get(rel_path) {
            if !existing.existed {
                return Ok(existing.clone());
            }
            if let (Some(backup_rel), Some(expected_sha)) =
                (&existing.backup_rel_path, &existing.sha256)
            {
                let backup_file = ver_dir.join("files").join(backup_rel);
                if backup_file.is_file()
                    && std::fs::read(&backup_file)
                        .ok()
                        .is_some_and(|b| sha256_hex(&b) == *expected_sha)
                {
                    return Ok(existing.clone());
                }
            }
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

    pub fn read_original(
        &self,
        version: &str,
        rel_path: &str,
        expected_sha256: &str,
    ) -> Result<Vec<u8>, String> {
        if !is_allowed_roblox_rel_path(rel_path) {
            return Err("Invalid original asset relative path.".into());
        }
        let ver_dir = self.version_dir(version)?;
        let backup_file = ver_dir.join("files").join(rel_path);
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

/// Manages an interrupted-operation marker under `<data_dir>/customization/pending-sync.json`.
#[derive(Clone, Debug)]
pub struct PendingSyncMarker {
    path: PathBuf,
}

impl PendingSyncMarker {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("customization").join("pending-sync.json"),
        }
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    pub fn mark(&self, version: &str) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Invalid pending marker path.".to_string())?;
        let body = serde_json::json!({
            "version": version,
            "started_at": Utc::now().to_rfc3339(),
        });
        let bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        write_file_atomic_in(parent, &self.path, &bytes)
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
