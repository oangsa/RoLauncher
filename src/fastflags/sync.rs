//! Roblox Player installation discovery, backup management, and safe ClientAppSettings.json sync.

use super::catalog::{FlagRuntimeStatus, lookup_case_insensitive, lookup_flag};
use super::validation::{normalize_bool_value, validate_flags_strict};
pub use crate::roblox_install::{
    InstallRootKind, ProtocolHandlerInfo, ProtocolHandlerKind, RobloxInstallationReport,
    SelectionReason, canonical_root_path_string, discover_default_installations,
    discover_installations_in, discover_installations_with_protocol, installation_key,
    is_reparse_or_symlink, read_protocol_handler_info, read_registry_player_version, sha256_hex,
    valid_version_dir_name,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_CLIENT_SETTINGS_BYTES: u64 = 256 * 1024;
const MAX_BACKUPS: usize = 20;

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_SYNC_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Per-physical-installation FastFlag ownership and hash tracking.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFastFlagsInstallation {
    pub version: String,
    #[serde(default)]
    pub install_root_kind: InstallRootKind,
    #[serde(default)]
    pub versions_root: Option<String>,
    #[serde(default)]
    pub last_applied_sha256: Option<String>,
    #[serde(default)]
    pub managed_keys_on_disk: BTreeSet<String>,
    #[serde(default)]
    pub applied_flags: BTreeMap<String, String>,
    #[serde(default)]
    pub last_applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub instance_token: Option<String>,
}

/// Persistent FastFlag configuration and synchronization metadata stored in `Database`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFastFlags {
    #[serde(default)]
    pub sync_enabled: bool,
    #[serde(default)]
    pub flags: BTreeMap<String, String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub last_applied_version: Option<String>,
    #[serde(default)]
    pub last_applied_sha256: Option<String>,
    #[serde(default)]
    pub managed_keys_on_disk: BTreeSet<String>,
    #[serde(default)]
    pub last_applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub applied_installations: BTreeMap<String, AppliedFastFlagsInstallation>,
    #[serde(default)]
    pub last_applied_installation_id: Option<String>,
}

impl SavedFastFlags {
    pub fn installation_id_for(
        versions_root: &Path,
        install: &RobloxInstallationReport,
    ) -> Option<String> {
        install.active_installation_id.clone().or_else(|| {
            install
                .active_version
                .as_deref()
                .map(|ver| installation_key(install.install_root_kind, versions_root, ver))
        })
    }

    /// Resolves ownership metadata for the specific physical installation `install`,
    /// safely migrating legacy bare-version records strictly for `InstallRootKind::Official`.
    pub fn applied_state_for(
        &self,
        versions_root: &Path,
        install: &RobloxInstallationReport,
    ) -> Option<(String, AppliedFastFlagsInstallation)> {
        let active_ver = install.active_version.as_deref()?;
        let install_id = Self::installation_id_for(versions_root, install)?;
        if let Some(entry) = self.applied_installations.get(&install_id) {
            if let Some(inst_id) = install.active_instance_id.as_deref()
                && entry.instance_token.as_deref() != Some(inst_id)
            {
                return None;
            }
            return Some((install_id, entry.clone()));
        }

        // Legacy migration: records written before scoped `applied_installations` existed
        // belong exclusively to the Official installation root.
        if self.applied_installations.is_empty()
            && self.last_applied_installation_id.is_none()
            && install.install_root_kind == InstallRootKind::Official
            && self.last_applied_version.as_deref() == Some(active_ver)
            && (self.last_applied_sha256.is_some()
                || !self.managed_keys_on_disk.is_empty()
                || self.last_applied_at.is_some())
        {
            return Some((
                install_id,
                AppliedFastFlagsInstallation {
                    version: active_ver.to_string(),
                    install_root_kind: InstallRootKind::Official,
                    versions_root: Some(canonical_root_path_string(versions_root)),
                    last_applied_sha256: self.last_applied_sha256.clone(),
                    managed_keys_on_disk: self.managed_keys_on_disk.clone(),
                    applied_flags: self.flags.clone(),
                    last_applied_at: self.last_applied_at,
                    instance_token: None,
                },
            ));
        }

        None
    }
}

/// Validates a `SavedFastFlags` record restored from a full database backup.
pub fn validate_saved_fastflags(saved: &mut SavedFastFlags) -> Result<(), String> {
    if let Err(issues) = validate_flags_strict(&saved.flags) {
        let first = issues
            .first()
            .map(|i| i.message.clone())
            .unwrap_or_else(|| "Invalid saved FastFlag configuration".into());
        return Err(first);
    }
    // Reset disk-tracking hashes after full database backup restore so disk state is re-verified.
    saved.last_applied_sha256 = None;
    saved.last_applied_version = None;
    saved.managed_keys_on_disk.clear();
    saved.last_applied_at = None;
    saved.applied_installations.clear();
    saved.last_applied_installation_id = None;
    Ok(())
}

/// Policy controlling how `synchronize_client_settings` handles pre-existing or externally edited files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    RequireClean,
    BackupAndMerge,
    BackupAndReplace,
}

/// Current synchronization state surfaced to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatusKind {
    RobloxMissing,
    SyncDisabled,
    #[serde(alias = "applied")]
    WrittenToDisk,
    RestartRequired,
    VersionUpdateDetected,
    SyncFailed,
    InstallationMismatch,
    ExternalModification,
    MalformedExternalJson,
}

/// Detailed synchronization status summary for UI rendering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastFlagSyncStatus {
    pub kind: SyncStatusKind,
    pub message: String,
    pub running_roblox_count: usize,
    pub shared_scope_notice: String,
    pub restart_required: bool,
    #[serde(default)]
    pub runtime_effect_verified: bool,
    #[serde(default)]
    pub last_sync_error: Option<String>,
    #[serde(default)]
    pub mismatch_reason: Option<String>,
    #[serde(default)]
    pub effective_flag_warning: Option<String>,
}

/// Structured synchronization error distinguishing external conflicts from I/O failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    MissingInstallation(String),
    ExternalModification(String),
    MalformedExistingJson(String),
    UnsafePath(String),
    Io(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingInstallation(m)
            | Self::ExternalModification(m)
            | Self::MalformedExistingJson(m)
            | Self::UnsafePath(m)
            | Self::Io(m) => f.write_str(m),
        }
    }
}

/// Snapshot summary exposed to the UI/API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastFlagBackupSummary {
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub reason: String,
    pub flag_count: usize,
    pub disk_version: Option<String>,
    #[serde(default)]
    pub disk_installation_id: Option<String>,
    pub has_disk_snapshot: bool,
}

/// Full persisted FastFlag backup record.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FastFlagBackupRecord {
    pub schema: u32,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub reason: String,
    pub rolauncher_flags: BTreeMap<String, String>,
    pub sync_enabled: bool,
    pub disk_version: Option<String>,
    #[serde(default)]
    pub disk_installation_id: Option<String>,
    pub disk_raw_base64: Option<String>,
}

fn verified_client_settings_paths(
    versions_root: &Path,
    active_version_dir: &Path,
) -> Result<(PathBuf, PathBuf), SyncError> {
    if is_reparse_or_symlink(versions_root) || is_reparse_or_symlink(active_version_dir) {
        return Err(SyncError::UnsafePath(
            "Refusing to write through a symbolic link or reparse point.".into(),
        ));
    }
    let canon_root = versions_root.canonicalize().map_err(|_| {
        SyncError::MissingInstallation("Roblox Versions directory unavailable.".into())
    })?;
    let canon_ver = active_version_dir.canonicalize().map_err(|_| {
        SyncError::MissingInstallation("Active Roblox version directory unavailable.".into())
    })?;
    if canon_ver.parent() != Some(canon_root.as_path()) {
        return Err(SyncError::UnsafePath(
            "Active Roblox version path is outside the verified Versions root.".into(),
        ));
    }
    let exe = canon_ver.join("RobloxPlayerBeta.exe");
    if !exe.is_file() || is_reparse_or_symlink(&exe) {
        return Err(SyncError::MissingInstallation(
            "RobloxPlayerBeta.exe is missing from the active version directory.".into(),
        ));
    }
    let settings_dir = canon_ver.join("ClientSettings");
    if is_reparse_or_symlink(&settings_dir) {
        return Err(SyncError::UnsafePath(
            "ClientSettings directory is a symbolic link or reparse point.".into(),
        ));
    }
    let dest = settings_dir.join("ClientAppSettings.json");
    if is_reparse_or_symlink(&dest) {
        return Err(SyncError::UnsafePath(
            "ClientAppSettings.json is a symbolic link or reparse point.".into(),
        ));
    }
    Ok((settings_dir, dest))
}

fn replace_file_atomic(temp: &Path, dest: &Path) -> Result<(), String> {
    #[cfg(test)]
    if FAIL_NEXT_SYNC_WRITE.replace(false) {
        return Err("Injected ClientAppSettings.json replacement failure".into());
    }
    crate::platform::replace_file(temp, dest)
}

#[cfg(test)]
pub fn inject_next_sync_write_failure() {
    FAIL_NEXT_SYNC_WRITE.set(true);
}

fn write_atomic_json_file(settings_dir: &Path, dest: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    std::fs::create_dir_all(settings_dir)
        .map_err(|e| SyncError::Io(format!("Unable to create ClientSettings folder: {e}")))?;
    let temp = settings_dir.join(format!(".ClientAppSettings.{}.tmp", Uuid::new_v4()));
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
        return Err(SyncError::Io(format!(
            "Unable to write temporary ClientAppSettings.json: {err}"
        )));
    }
    if let Err(err) = replace_file_atomic(&temp, dest) {
        let _ = std::fs::remove_file(&temp);
        return Err(SyncError::Io(err));
    }
    Ok(())
}

/// Manages FastFlag backups under `<data_dir>/fastflag-backups`.
#[derive(Clone, Debug)]
pub struct FastFlagBackupStore {
    directory: PathBuf,
    #[cfg(test)]
    fail_next_create: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FastFlagBackupStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("fastflag-backups"),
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
        name.ends_with(".ffbackup.json")
            && name.len() >= 30
            && name.len() <= 128
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    }

    pub fn list(&self) -> Result<Vec<FastFlagBackupSummary>, String> {
        if !self.directory.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.directory)
            .map_err(|_| "Unable to list FastFlag backups")?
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
                summaries.push(FastFlagBackupSummary {
                    name: record.name,
                    created_at: record.created_at,
                    reason: record.reason,
                    flag_count: record.rolauncher_flags.len(),
                    disk_version: record.disk_version,
                    disk_installation_id: record.disk_installation_id,
                    has_disk_snapshot: record.disk_raw_base64.is_some(),
                });
            }
        }
        Ok(summaries)
    }

    pub fn create(
        &self,
        reason: &str,
        saved: &SavedFastFlags,
        disk_version: Option<&str>,
        disk_raw_bytes: Option<&[u8]>,
    ) -> Result<FastFlagBackupSummary, String> {
        self.create_for_install(reason, saved, disk_version, None, disk_raw_bytes)
    }

    pub fn create_for_install(
        &self,
        reason: &str,
        saved: &SavedFastFlags,
        disk_version: Option<&str>,
        disk_installation_id: Option<&str>,
        disk_raw_bytes: Option<&[u8]>,
    ) -> Result<FastFlagBackupSummary, String> {
        #[cfg(test)]
        if self
            .fail_next_create
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Injected FastFlag backup creation failure".into());
        }
        std::fs::create_dir_all(&self.directory)
            .map_err(|_| "Unable to create FastFlag backup folder")?;
        let now = Utc::now();
        let name = format!(
            "{}-{}.ffbackup.json",
            now.format("%Y%m%dT%H%M%S%9f"),
            Uuid::new_v4()
        );
        let record = FastFlagBackupRecord {
            schema: 1,
            name: name.clone(),
            created_at: now,
            reason: reason.to_string(),
            rolauncher_flags: saved.flags.clone(),
            sync_enabled: saved.sync_enabled,
            disk_version: disk_version.map(str::to_string),
            disk_installation_id: disk_installation_id.map(str::to_string),
            disk_raw_base64: disk_raw_bytes.map(|b| STANDARD.encode(b)),
        };
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|_| "Unable to serialize FastFlag backup")?;
        let path = self.directory.join(&name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "Unable to create FastFlag backup")?;
        if let Err(err) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("Unable to flush FastFlag backup: {err}"));
        }

        let mut all_names = std::fs::read_dir(&self.directory)
            .map_err(|_| "Unable to list FastFlag backups")?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| Self::valid_name(n))
            .collect::<Vec<_>>();
        all_names.sort_by(|a, b| b.cmp(a));
        for old in all_names.into_iter().skip(MAX_BACKUPS) {
            let _ = std::fs::remove_file(self.directory.join(old));
        }

        Ok(FastFlagBackupSummary {
            name,
            created_at: now,
            reason: reason.to_string(),
            flag_count: saved.flags.len(),
            disk_version: disk_version.map(str::to_string),
            disk_installation_id: disk_installation_id.map(str::to_string),
            has_disk_snapshot: disk_raw_bytes.is_some(),
        })
    }

    pub fn read(&self, name: &str) -> Result<FastFlagBackupRecord, String> {
        if !Self::valid_name(name) {
            return Err("Invalid FastFlag backup filename".into());
        }
        let path = self.directory.join(name);
        let meta = std::fs::metadata(&path).map_err(|_| "FastFlag backup not found")?;
        if meta.len() > 1024 * 1024 {
            return Err("FastFlag backup exceeds size limit".into());
        }
        let raw = std::fs::read(&path).map_err(|_| "Unable to read FastFlag backup")?;
        let record: FastFlagBackupRecord =
            serde_json::from_slice(&raw).map_err(|_| "Invalid FastFlag backup contents")?;
        if record.schema != 1 {
            return Err("Unsupported FastFlag backup schema".into());
        }
        Ok(record)
    }
}

/// Reads the raw bytes of the active installation's `ClientAppSettings.json` if present.
pub fn read_active_client_settings_raw(
    versions_root: &Path,
    install: &RobloxInstallationReport,
) -> Result<Option<Vec<u8>>, SyncError> {
    let Some(ver_dir) = &install.active_version_dir else {
        return Ok(None);
    };
    let (_, dest) = verified_client_settings_paths(versions_root, ver_dir)?;
    if !dest.exists() {
        return Ok(None);
    }
    let meta = std::fs::metadata(&dest)
        .map_err(|e| SyncError::Io(format!("Unable to inspect ClientAppSettings.json: {e}")))?;
    if meta.len() > MAX_CLIENT_SETTINGS_BYTES {
        return Err(SyncError::MalformedExistingJson(
            "Existing ClientAppSettings.json exceeds 256 KiB.".into(),
        ));
    }
    let bytes = std::fs::read(&dest)
        .map_err(|e| SyncError::Io(format!("Unable to read ClientAppSettings.json: {e}")))?;
    Ok(Some(bytes))
}

/// Synchronizes `saved.flags` (or cleans up managed keys when `sync_enabled == false`) safely.
pub fn synchronize_client_settings(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    backups: &FastFlagBackupStore,
    previous_saved: &SavedFastFlags,
    saved: &mut SavedFastFlags,
    policy: ConflictPolicy,
) -> Result<(), SyncError> {
    update_client_settings(
        versions_root,
        install,
        backups,
        previous_saved,
        saved,
        SyncMode::Apply(policy),
    )
}

pub(crate) fn reset_client_settings(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    backups: &FastFlagBackupStore,
    previous_saved: &SavedFastFlags,
    saved: &mut SavedFastFlags,
    backed_up_bytes: Option<&[u8]>,
) -> Result<(), SyncError> {
    update_client_settings(
        versions_root,
        install,
        backups,
        previous_saved,
        saved,
        SyncMode::Reset(backed_up_bytes),
    )
}

enum SyncMode<'a> {
    Apply(ConflictPolicy),
    Reset(Option<&'a [u8]>),
}

fn update_client_settings(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    backups: &FastFlagBackupStore,
    previous_saved: &SavedFastFlags,
    saved: &mut SavedFastFlags,
    mode: SyncMode<'_>,
) -> Result<(), SyncError> {
    let (Some(active_ver), Some(ver_dir)) = (&install.active_version, &install.active_version_dir)
    else {
        return if saved.sync_enabled {
            Err(SyncError::MissingInstallation(
                "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                    .into(),
            ))
        } else {
            Ok(())
        };
    };

    let (settings_dir, dest) = verified_client_settings_paths(versions_root, ver_dir)?;
    let existing_bytes = read_active_client_settings_raw(versions_root, install)?;
    let policy = match mode {
        SyncMode::Apply(policy) => policy,
        SyncMode::Reset(backed_up_bytes) => {
            if existing_bytes.as_deref() != backed_up_bytes {
                return Err(SyncError::ExternalModification(
                    "ClientAppSettings.json changed during reset. Retry to back up the current file.".into(),
                ));
            }
            ConflictPolicy::BackupAndMerge
        }
    };
    let reset = matches!(mode, SyncMode::Reset(_));

    let install_id = SavedFastFlags::installation_id_for(versions_root, install)
        .unwrap_or_else(|| installation_key(install.install_root_kind, versions_root, active_ver));
    let prev_entry = previous_saved.applied_state_for(versions_root, install);
    let same_applied_install = prev_entry.is_some();
    let prev_sha = prev_entry
        .as_ref()
        .and_then(|(_, e)| e.last_applied_sha256.as_deref());
    let empty_managed = BTreeSet::new();
    let previous_managed_keys = prev_entry
        .as_ref()
        .map(|(_, e)| &e.managed_keys_on_disk)
        .unwrap_or(&empty_managed);

    let mut unrelated_keys: Map<String, Value> = Map::new();
    let mut disk_matches_last_apply = false;
    let mut removed_keys = false;

    if let Some(bytes) = &existing_bytes {
        let disk_sha = sha256_hex(bytes);
        disk_matches_last_apply = same_applied_install && prev_sha == Some(disk_sha.as_str());

        let parsed: Result<Value, _> = serde_json::from_slice(bytes);
        match parsed {
            Ok(Value::Object(map)) => {
                if !disk_matches_last_apply
                    && prev_sha.is_some()
                    && same_applied_install
                    && policy == ConflictPolicy::RequireClean
                {
                    return Err(SyncError::ExternalModification(
                        "ClientAppSettings.json was modified outside RoLauncher. Import the external file or choose Back up & overwrite.".into(),
                    ));
                }
                for (k, v) in map {
                    if previous_managed_keys.contains(&k)
                        || (reset && lookup_case_insensitive(&k).is_some())
                    {
                        removed_keys = true;
                    } else {
                        unrelated_keys.insert(k, v);
                    }
                }
                let mut renderer_conflict = false;
                if saved.sync_enabled {
                    let renderers = [
                        "FFlagDebugGraphicsPreferD3D11",
                        "FFlagDebugGraphicsPreferVulkan",
                        "FFlagDebugGraphicsPreferOpenGL",
                    ];
                    if let Some(selected) = renderers
                        .iter()
                        .find(|key| saved.flags.get(**key).is_some_and(|value| value == "True"))
                    {
                        let original_len = unrelated_keys.len();
                        unrelated_keys.retain(|name, value| {
                            !(renderers
                                .iter()
                                .any(|key| key != selected && name.eq_ignore_ascii_case(key))
                                && normalize_bool_value(value).as_deref() == Some("True"))
                        });
                        renderer_conflict = unrelated_keys.len() != original_len;
                    }
                    if renderer_conflict && policy == ConflictPolicy::RequireClean {
                        return Err(SyncError::ExternalModification(
                            "An external Roblox renderer preference conflicts with this configuration. Back up & overwrite to apply your renderer.".into(),
                        ));
                    }
                }
                if !reset && saved.sync_enabled && (!disk_matches_last_apply || renderer_conflict) {
                    let reason = if disk_matches_last_apply {
                        "pre_renderer_overwrite"
                    } else if prev_sha.is_none() || !same_applied_install {
                        "pre_first_apply"
                    } else {
                        "pre_external_overwrite"
                    };
                    backups
                        .create_for_install(
                            reason,
                            previous_saved,
                            Some(active_ver),
                            Some(&install_id),
                            Some(bytes),
                        )
                        .map_err(SyncError::Io)?;
                }
            }
            Ok(_) | Err(_) => {
                if saved.sync_enabled || reset {
                    if policy != ConflictPolicy::BackupAndReplace {
                        return Err(SyncError::MalformedExistingJson(
                            "Existing ClientAppSettings.json is malformed or not a JSON object. Back up & replace to overwrite it safely.".into(),
                        ));
                    }
                    backups
                        .create_for_install(
                            "pre_malformed_replace",
                            previous_saved,
                            Some(active_ver),
                            Some(&install_id),
                            Some(bytes),
                        )
                        .map_err(SyncError::Io)?;
                } else {
                    // Sync is disabled and existing file is external/malformed: leave disk untouched.
                    saved.applied_installations.remove(&install_id);
                    saved.last_applied_sha256 = None;
                    saved.last_applied_version = None;
                    saved.last_applied_installation_id = None;
                    saved.managed_keys_on_disk.clear();
                    saved.last_applied_at = None;
                    return Ok(());
                }
            }
        }
    }

    if saved.sync_enabled {
        let mut merged = unrelated_keys;
        for (k, v) in &saved.flags {
            merged.insert(k.clone(), Value::String(v.clone()));
        }
        let now = Utc::now();
        let root_norm = canonical_root_path_string(versions_root);
        if merged.is_empty() {
            if dest.exists() {
                std::fs::remove_file(&dest).map_err(|e| {
                    SyncError::Io(format!(
                        "Unable to remove empty ClientAppSettings.json: {e}"
                    ))
                })?;
            }
            saved.applied_installations.remove(&install_id);
            saved.last_applied_version = Some(active_ver.clone());
            saved.last_applied_installation_id = Some(install_id);
            saved.last_applied_sha256 = None;
            saved.managed_keys_on_disk.clear();
            saved.last_applied_at = Some(now);
            return Ok(());
        }
        let json_bytes = serde_json::to_vec_pretty(&Value::Object(merged))
            .map_err(|e| SyncError::Io(format!("Unable to encode ClientAppSettings.json: {e}")))?;
        write_atomic_json_file(&settings_dir, &dest, &json_bytes)?;
        let expected_sha = sha256_hex(&json_bytes);
        let readback = std::fs::read(&dest).map_err(|e| {
            SyncError::Io(format!(
                "ClientAppSettings.json readback verification failed: {e}"
            ))
        })?;
        if sha256_hex(&readback) != expected_sha {
            return Err(SyncError::Io(
                "ClientAppSettings.json readback verification mismatch.".into(),
            ));
        }
        let managed_keys: BTreeSet<String> = saved.flags.keys().cloned().collect();
        saved.applied_installations.insert(
            install_id.clone(),
            AppliedFastFlagsInstallation {
                version: active_ver.clone(),
                install_root_kind: install.install_root_kind,
                versions_root: Some(root_norm),
                last_applied_sha256: Some(expected_sha.clone()),
                managed_keys_on_disk: managed_keys.clone(),
                applied_flags: saved.flags.clone(),
                last_applied_at: Some(now),
                instance_token: install.active_instance_id.clone(),
            },
        );
        saved.last_applied_installation_id = Some(install_id);
        saved.last_applied_version = Some(active_ver.clone());
        saved.last_applied_sha256 = Some(expected_sha);
        saved.managed_keys_on_disk = managed_keys;
        saved.last_applied_at = Some(now);
        Ok(())
    } else {
        // Sync disabled: clean up only keys RoLauncher previously wrote when disk is still clean.
        if (reset && removed_keys) || (disk_matches_last_apply && !previous_managed_keys.is_empty())
        {
            if unrelated_keys.is_empty() {
                if dest.exists() {
                    std::fs::remove_file(&dest).map_err(|e| {
                        SyncError::Io(format!("Unable to remove ClientAppSettings.json: {e}"))
                    })?;
                }
            } else {
                let json_bytes = serde_json::to_vec_pretty(&Value::Object(unrelated_keys))
                    .map_err(|e| {
                        SyncError::Io(format!("Unable to encode ClientAppSettings.json: {e}"))
                    })?;
                write_atomic_json_file(&settings_dir, &dest, &json_bytes)?;
            }
        }
        saved.applied_installations.remove(&install_id);
        saved.last_applied_sha256 = None;
        saved.last_applied_version = None;
        saved.last_applied_installation_id = None;
        saved.managed_keys_on_disk.clear();
        saved.last_applied_at = None;
        Ok(())
    }
}

/// Cleans up RoLauncher-managed keys from all other tracked physical installations (e.g., Official
/// when currently in Managed mode, or vice versa) during global Reset or Disable Sync.
pub fn cleanup_other_applied_fastflag_installations(
    active_install_id: Option<&str>,
    saved: &mut SavedFastFlags,
) -> Result<(), SyncError> {
    let entries: Vec<(String, AppliedFastFlagsInstallation)> = saved
        .applied_installations
        .iter()
        .filter(|(id, _)| Some(id.as_str()) != active_install_id)
        .map(|(id, entry)| (id.clone(), entry.clone()))
        .collect();

    for (id, entry) in entries {
        let Some(root_str) = entry.versions_root.as_deref() else {
            saved.applied_installations.remove(&id);
            continue;
        };
        let root_path = Path::new(root_str);
        if is_reparse_or_symlink(root_path) {
            continue;
        }
        let ver_dir = root_path.join(&entry.version);
        if !root_path.is_dir() {
            continue;
        }
        if matches!(
            std::fs::symlink_metadata(&ver_dir),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        ) {
            saved.applied_installations.remove(&id);
            continue;
        }
        if !ver_dir.join("RobloxPlayerBeta.exe").is_file() {
            continue;
        }

        let (settings_dir, dest) = verified_client_settings_paths(root_path, &ver_dir)?;
        if dest.is_file()
            && !entry.managed_keys_on_disk.is_empty()
            && let Ok(bytes) = std::fs::read(&dest)
            && entry.last_applied_sha256.as_deref() == Some(sha256_hex(&bytes).as_str())
            && let Ok(Value::Object(mut map)) = serde_json::from_slice::<Value>(&bytes)
        {
            for managed_key in &entry.managed_keys_on_disk {
                map.remove(managed_key);
            }
            if map.is_empty() {
                std::fs::remove_file(&dest).map_err(|e| {
                    SyncError::Io(format!("Unable to remove ClientAppSettings.json: {e}"))
                })?;
            } else {
                let json_bytes = serde_json::to_vec_pretty(&Value::Object(map)).map_err(|e| {
                    SyncError::Io(format!("Unable to encode ClientAppSettings.json: {e}"))
                })?;
                write_atomic_json_file(&settings_dir, &dest, &json_bytes)?;
            }
        }
        saved.applied_installations.remove(&id);
    }

    if saved
        .last_applied_installation_id
        .as_ref()
        .is_some_and(|id| !saved.applied_installations.contains_key(id))
    {
        saved.last_applied_installation_id = None;
        saved.last_applied_version = None;
        saved.last_applied_sha256 = None;
        saved.managed_keys_on_disk.clear();
        saved.last_applied_at = None;
    }

    Ok(())
}

#[derive(Clone, Debug)]
struct SingleClientSettingsRollback {
    versions_root: PathBuf,
    active_version_dir: PathBuf,
    settings_dir_existed: bool,
    previous_bytes: Option<Vec<u8>>,
}

impl SingleClientSettingsRollback {
    fn capture_dir(versions_root: &Path, ver_dir: &Path) -> Result<Self, SyncError> {
        let (settings_dir, dest) = verified_client_settings_paths(versions_root, ver_dir)?;
        let settings_dir_existed = settings_dir.exists();
        let previous_bytes = if dest.exists() {
            let meta = std::fs::metadata(&dest).map_err(|e| {
                SyncError::Io(format!("Unable to inspect ClientAppSettings.json: {e}"))
            })?;
            if meta.len() > MAX_CLIENT_SETTINGS_BYTES {
                return Err(SyncError::MalformedExistingJson(
                    "Existing ClientAppSettings.json exceeds 256 KiB.".into(),
                ));
            }
            Some(std::fs::read(&dest).map_err(|e| {
                SyncError::Io(format!("Unable to read ClientAppSettings.json: {e}"))
            })?)
        } else {
            None
        };
        Ok(Self {
            versions_root: versions_root.to_path_buf(),
            active_version_dir: ver_dir.to_path_buf(),
            settings_dir_existed,
            previous_bytes,
        })
    }

    fn restore(&self) -> Result<(), SyncError> {
        let (settings_dir, dest) =
            verified_client_settings_paths(&self.versions_root, &self.active_version_dir)?;
        if let Some(bytes) = &self.previous_bytes {
            if dest.exists() && std::fs::read(&dest).ok().as_deref() == Some(bytes.as_slice()) {
                return Ok(());
            }
            return write_atomic_json_file(&settings_dir, &dest, bytes);
        }
        if dest.exists() {
            std::fs::remove_file(&dest).map_err(|e| {
                SyncError::Io(format!("Unable to roll back ClientAppSettings.json: {e}"))
            })?;
        }
        if !self.settings_dir_existed {
            let _ = std::fs::remove_dir(&settings_dir);
        }
        Ok(())
    }
}

/// Captures one or more installations' `ClientAppSettings.json` state for transactional rollback.
#[derive(Clone, Debug)]
pub struct ClientSettingsRollback {
    entries: Vec<SingleClientSettingsRollback>,
}

impl ClientSettingsRollback {
    pub fn capture(
        versions_root: &Path,
        install: &RobloxInstallationReport,
    ) -> Result<Option<Self>, SyncError> {
        let Some(ver_dir) = &install.active_version_dir else {
            return Ok(None);
        };
        let primary = SingleClientSettingsRollback::capture_dir(versions_root, ver_dir)?;
        Ok(Some(Self {
            entries: vec![primary],
        }))
    }

    /// Captures the active installation plus any other tracked installations that global
    /// disable/reset cleanup may touch.
    pub fn capture_all(
        versions_root: Option<&Path>,
        install: &RobloxInstallationReport,
        saved: &SavedFastFlags,
    ) -> Result<Option<Self>, SyncError> {
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        if let (Some(root), Some(ver_dir)) = (versions_root, &install.active_version_dir) {
            let single = SingleClientSettingsRollback::capture_dir(root, ver_dir)?;
            if let Ok(canon) = ver_dir.canonicalize() {
                seen.insert(canon);
            }
            entries.push(single);
        }
        for entry in saved.applied_installations.values() {
            let Some(root_str) = entry.versions_root.as_deref() else {
                continue;
            };
            let root = Path::new(root_str);
            let ver_dir = root.join(&entry.version);
            if !ver_dir.join("RobloxPlayerBeta.exe").is_file() {
                continue;
            }
            if let Ok(canon) = ver_dir.canonicalize()
                && !seen.insert(canon)
            {
                continue;
            }
            entries.push(SingleClientSettingsRollback::capture_dir(root, &ver_dir)?);
        }
        if entries.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Self { entries }))
        }
    }

    pub fn previous_bytes(&self) -> Option<&[u8]> {
        self.entries
            .first()
            .and_then(|e| e.previous_bytes.as_deref())
    }

    pub fn restore(&self) -> Result<(), SyncError> {
        for entry in &self.entries {
            entry.restore()?;
        }
        Ok(())
    }
}

/// Atomically restores a raw `ClientAppSettings.json` snapshot captured in a FastFlag backup.
pub fn restore_raw_disk_snapshot(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    raw_bytes: &[u8],
) -> Result<(), SyncError> {
    if raw_bytes.len() as u64 > MAX_CLIENT_SETTINGS_BYTES {
        return Err(SyncError::MalformedExistingJson(
            "Backed-up ClientAppSettings.json snapshot exceeds 256 KiB.".into(),
        ));
    }
    let Some(ver_dir) = &install.active_version_dir else {
        return Err(SyncError::MissingInstallation(
            "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions.".into(),
        ));
    };
    let (settings_dir, dest) = verified_client_settings_paths(versions_root, ver_dir)?;
    write_atomic_json_file(&settings_dir, &dest, raw_bytes)
}

fn effective_flag_warning_for(saved: &SavedFastFlags) -> Option<String> {
    if !saved.sync_enabled || saved.flags.is_empty() {
        return None;
    }
    let mut removed = Vec::new();
    let mut ignored = Vec::new();
    for key in saved.flags.keys() {
        if let Some(entry) = lookup_flag(key) {
            match entry.runtime_status {
                FlagRuntimeStatus::DeprecatedOrRemoved => removed.push(entry.name),
                FlagRuntimeStatus::IgnoredOnCurrentClient => ignored.push(entry.name),
                _ => {}
            }
        }
    }
    if !removed.is_empty() {
        Some(format!(
            "{} is removed in current Roblox Player and has no effect.",
            removed.join(", ")
        ))
    } else if !ignored.is_empty() {
        Some(format!(
            "{} is ignored on Windows Roblox Player and falls back to Direct3D 11.",
            ignored.join(", ")
        ))
    } else {
        None
    }
}

/// Computes the current synchronization status without mutating disk state.
pub fn inspect_sync_status(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    saved: &SavedFastFlags,
    running_roblox_count: usize,
) -> FastFlagSyncStatus {
    inspect_sync_status_with_runtime(
        versions_root,
        install,
        saved,
        running_roblox_count,
        None,
        None,
    )
}

/// Computes synchronization status including runtime sync error and launch mismatch diagnostics.
pub fn inspect_sync_status_with_runtime(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    saved: &SavedFastFlags,
    running_roblox_count: usize,
    runtime_sync_error: Option<&str>,
    launch_mismatch: Option<&str>,
) -> FastFlagSyncStatus {
    let shared_scope_notice =
        "FastFlags apply globally to the active Roblox Player installation and are shared across all accounts and instances."
            .to_string();
    let effective_flag_warning = effective_flag_warning_for(saved);

    let make = |kind: SyncStatusKind,
                message: String,
                restart_required: bool,
                last_sync_error: Option<String>,
                mismatch_reason: Option<String>| FastFlagSyncStatus {
        kind,
        message,
        running_roblox_count,
        shared_scope_notice: shared_scope_notice.clone(),
        restart_required,
        runtime_effect_verified: false,
        last_sync_error,
        mismatch_reason,
        effective_flag_warning: effective_flag_warning.clone(),
    };

    if install.active_version.is_none() {
        return make(
            SyncStatusKind::RobloxMissing,
            "No Roblox Player installation found. You can still edit, validate, and export FastFlag JSON.".to_string(),
            false,
            None,
            install.mismatch_reason.clone(),
        );
    }

    if !saved.sync_enabled {
        return make(
            SyncStatusKind::SyncDisabled,
            "Configuration saved in RoLauncher; sync is off (not written to Roblox).".to_string(),
            false,
            None,
            install.mismatch_reason.clone(),
        );
    }

    if let Some(err) = runtime_sync_error.filter(|s| !s.trim().is_empty()) {
        return make(
            SyncStatusKind::SyncFailed,
            format!("Synchronization failed: {err}"),
            false,
            Some(err.to_string()),
            install.mismatch_reason.clone(),
        );
    }

    if let Some(reason) = launch_mismatch
        .or(install.mismatch_reason.as_deref())
        .filter(|_| install.target_mismatch || launch_mismatch.is_some())
    {
        return make(
            SyncStatusKind::InstallationMismatch,
            reason.to_string(),
            running_roblox_count > 0,
            None,
            Some(reason.to_string()),
        );
    }

    let active_ver = install.active_version.as_deref().unwrap_or_default();
    let applied_entry = saved.applied_state_for(versions_root, install);
    let disk_raw = read_active_client_settings_raw(versions_root, install);
    match disk_raw {
        Err(SyncError::MalformedExistingJson(msg)) => make(
            SyncStatusKind::MalformedExternalJson,
            msg,
            false,
            None,
            None,
        ),
        Err(err) => make(
            SyncStatusKind::ExternalModification,
            err.to_string(),
            false,
            None,
            None,
        ),
        Ok(None) => {
            if saved.flags.is_empty() {
                make(
                    SyncStatusKind::WrittenToDisk,
                    format!("Roblox defaults active for {active_ver} (no local overrides)."),
                    running_roblox_count > 0,
                    None,
                    None,
                )
            } else if let Some((_, ref entry)) = applied_entry
                && entry.last_applied_sha256.is_some()
            {
                make(
                    SyncStatusKind::ExternalModification,
                    "ClientAppSettings.json was removed outside RoLauncher.".to_string(),
                    false,
                    None,
                    None,
                )
            } else {
                make(
                    SyncStatusKind::VersionUpdateDetected,
                    format!(
                        "Active Roblox version {active_ver} does not have managed FastFlags yet. Apply or launch to sync."
                    ),
                    running_roblox_count > 0,
                    None,
                    None,
                )
            }
        }
        Ok(Some(bytes)) => {
            if saved.flags.is_empty()
                && serde_json::from_slice::<Map<String, Value>>(&bytes).is_ok_and(|settings| {
                    settings
                        .keys()
                        .any(|key| lookup_case_insensitive(key).is_some())
                })
            {
                return make(
                    SyncStatusKind::WrittenToDisk,
                    "Local FastFlags remain in ClientAppSettings.json. Use Reset defaults to remove them.".to_string(),
                    running_roblox_count > 0,
                    None,
                    None,
                );
            }
            let sha = sha256_hex(&bytes);
            if let Some((_, ref entry)) = applied_entry {
                if entry.last_applied_sha256.as_deref() == Some(sha.as_str()) {
                    if entry.applied_flags != saved.flags {
                        return make(
                            SyncStatusKind::VersionUpdateDetected,
                            format!(
                                "Active Roblox version {active_ver} does not have your current FastFlags yet. Apply or launch to sync."
                            ),
                            running_roblox_count > 0,
                            None,
                            None,
                        );
                    }
                    if running_roblox_count > 0 {
                        make(
                            SyncStatusKind::RestartRequired,
                            format!(
                                "Written to {active_ver}. {running_roblox_count} running Roblox client(s) keep startup flags until restarted."
                            ),
                            true,
                            None,
                            None,
                        )
                    } else {
                        make(
                            SyncStatusKind::WrittenToDisk,
                            format!(
                                "Written to {active_ver} ClientAppSettings.json. Runtime effect is not verified by Roblox."
                            ),
                            false,
                            None,
                            None,
                        )
                    }
                } else {
                    match serde_json::from_slice::<Value>(&bytes) {
                        Ok(Value::Object(_)) => make(
                            SyncStatusKind::ExternalModification,
                            format!(
                                "ClientAppSettings.json in {active_ver} differs from RoLauncher's last write."
                            ),
                            running_roblox_count > 0,
                            None,
                            None,
                        ),
                        _ => make(
                            SyncStatusKind::MalformedExternalJson,
                            format!(
                                "ClientAppSettings.json in {active_ver} is malformed or not a JSON object."
                            ),
                            false,
                            None,
                            None,
                        ),
                    }
                }
            } else {
                match serde_json::from_slice::<Value>(&bytes) {
                    Ok(Value::Object(_)) if saved.flags.is_empty() => make(
                        SyncStatusKind::WrittenToDisk,
                        format!(
                            "No allowlisted FastFlags configured for {active_ver}. External settings file preserved."
                        ),
                        running_roblox_count > 0,
                        None,
                        None,
                    ),
                    Ok(Value::Object(_)) => make(
                        SyncStatusKind::VersionUpdateDetected,
                        format!(
                            "Active Roblox version {active_ver} does not have managed FastFlags yet. Apply or launch to sync."
                        ),
                        running_roblox_count > 0,
                        None,
                        None,
                    ),
                    _ => make(
                        SyncStatusKind::MalformedExternalJson,
                        format!(
                            "ClientAppSettings.json in {active_ver} is malformed or not a JSON object."
                        ),
                        false,
                        None,
                        None,
                    ),
                }
            }
        }
    }
}
