//! Roblox Player installation discovery, backup management, and safe ClientAppSettings.json sync.

use super::validation::{normalize_bool_value, validate_flags_strict};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;

const MAX_CLIENT_SETTINGS_BYTES: u64 = 256 * 1024;
const MAX_BACKUPS: usize = 20;

#[cfg(test)]
static FAIL_NEXT_SYNC_WRITE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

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
    Ok(())
}

/// How the active Roblox Player version directory was selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    Registry,
    NewestExecutable,
    None,
}

/// Discovered Roblox Player installations under `%LOCALAPPDATA%\Roblox\Versions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobloxInstallationReport {
    pub installed_versions: Vec<String>,
    pub active_version: Option<String>,
    pub selection_reason: SelectionReason,
    #[serde(skip)]
    pub active_version_dir: Option<PathBuf>,
    pub client_settings_relative_path: Option<String>,
    pub client_settings_exists: bool,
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
    Applied,
    RestartRequired,
    VersionUpdateDetected,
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
    pub disk_raw_base64: Option<String>,
}

/// Pure-Rust SHA-256 implementation (FIPS 180-4) returning lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}

fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn valid_version_dir_name(name: &str) -> bool {
    name.starts_with("version-")
        && name.len() > "version-".len()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reads the active Roblox Player version folder hint from HKCU Windows Registry.
#[cfg(windows)]
pub fn read_registry_player_version() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

    fn read_sz(subkey: &str, value_name: &str) -> Option<String> {
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
        let mut size_bytes: u32 = 0;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size_bytes,
            )
        };
        if rc != ERROR_SUCCESS || !(2..=2048).contains(&size_bytes) {
            return None;
        }
        let mut buf = vec![0u16; (size_bytes as usize) / 2];
        let rc2 = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size_bytes,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    read_sz(
        "Software\\ROBLOX Corporation\\Environments\\roblox-player",
        "version",
    )
    .or_else(|| {
        read_sz(
            "Software\\Classes\\roblox-player\\shell\\open\\command",
            "version",
        )
    })
}

#[cfg(not(windows))]
pub fn read_registry_player_version() -> Option<String> {
    None
}

/// Discovers installed Roblox Player versions in the default `%LOCALAPPDATA%\Roblox\Versions` directory.
pub fn discover_default_installations() -> RobloxInstallationReport {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return RobloxInstallationReport {
            installed_versions: Vec::new(),
            active_version: None,
            selection_reason: SelectionReason::None,
            active_version_dir: None,
            client_settings_relative_path: None,
            client_settings_exists: false,
        };
    };
    let root = PathBuf::from(local).join("Roblox").join("Versions");
    let reg_hint = read_registry_player_version();
    discover_installations_in(&root, reg_hint.as_deref())
}

/// Discovers installed Roblox Player versions inside `versions_root` using an optional registry version hint.
pub fn discover_installations_in(
    versions_root: &Path,
    registry_version_hint: Option<&str>,
) -> RobloxInstallationReport {
    if !versions_root.is_dir() || is_reparse_or_symlink(versions_root) {
        return RobloxInstallationReport {
            installed_versions: Vec::new(),
            active_version: None,
            selection_reason: SelectionReason::None,
            active_version_dir: None,
            client_settings_relative_path: None,
            client_settings_exists: false,
        };
    }

    let mut candidates: Vec<(String, PathBuf, SystemTime)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(versions_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_reparse_or_symlink(&path) || !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().into_string().ok() else {
                continue;
            };
            if !valid_version_dir_name(&name) {
                continue;
            }
            let exe = path.join("RobloxPlayerBeta.exe");
            if is_reparse_or_symlink(&exe) || !exe.is_file() {
                continue;
            }
            let modified = std::fs::metadata(&exe)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            candidates.push((name, path, modified));
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    let installed_versions: Vec<String> = candidates.iter().map(|c| c.0.clone()).collect();

    let (active_version, active_version_dir, selection_reason) = if let Some(hint) =
        registry_version_hint
        && let Some((name, path, _)) = candidates.iter().find(|(n, _, _)| n == hint)
    {
        (
            Some(name.clone()),
            Some(path.clone()),
            SelectionReason::Registry,
        )
    } else if let Some((name, path, _)) = candidates
        .iter()
        .max_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)))
    {
        (
            Some(name.clone()),
            Some(path.clone()),
            SelectionReason::NewestExecutable,
        )
    } else {
        (None, None, SelectionReason::None)
    };

    let client_settings_relative_path = active_version
        .as_ref()
        .map(|ver| format!("Versions\\{ver}\\ClientSettings\\ClientAppSettings.json"));
    let client_settings_exists = active_version_dir.as_ref().is_some_and(|dir| {
        dir.join("ClientSettings")
            .join("ClientAppSettings.json")
            .is_file()
    });

    RobloxInstallationReport {
        installed_versions,
        active_version,
        selection_reason,
        active_version_dir,
        client_settings_relative_path,
        client_settings_exists,
    }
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
    if FAIL_NEXT_SYNC_WRITE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err("Injected ClientAppSettings.json replacement failure".into());
    }
    crate::platform::replace_file(temp, dest)
}

#[cfg(test)]
pub fn inject_next_sync_write_failure() {
    FAIL_NEXT_SYNC_WRITE.store(true, std::sync::atomic::Ordering::SeqCst);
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

    let same_applied_version =
        previous_saved.last_applied_version.as_deref() == Some(active_ver.as_str());
    let empty_managed = BTreeSet::new();
    let previous_managed_keys = if same_applied_version {
        &previous_saved.managed_keys_on_disk
    } else {
        &empty_managed
    };

    let mut unrelated_keys: Map<String, Value> = Map::new();
    let mut disk_matches_last_apply = false;

    if let Some(bytes) = &existing_bytes {
        let disk_sha = sha256_hex(bytes);
        disk_matches_last_apply = same_applied_version
            && previous_saved.last_applied_sha256.as_deref() == Some(disk_sha.as_str());

        let parsed: Result<Value, _> = serde_json::from_slice(bytes);
        match parsed {
            Ok(Value::Object(map)) => {
                if !disk_matches_last_apply
                    && previous_saved.last_applied_sha256.is_some()
                    && same_applied_version
                    && policy == ConflictPolicy::RequireClean
                {
                    return Err(SyncError::ExternalModification(
                        "ClientAppSettings.json was modified outside RoLauncher. Import the external file or choose Back up & overwrite.".into(),
                    ));
                }
                for (k, v) in map {
                    if !previous_managed_keys.contains(&k) {
                        unrelated_keys.insert(k, v);
                    }
                }
                if saved.sync_enabled && !disk_matches_last_apply {
                    let reason =
                        if previous_saved.last_applied_sha256.is_none() || !same_applied_version {
                            "pre_first_apply"
                        } else {
                            "pre_external_overwrite"
                        };
                    backups
                        .create(reason, previous_saved, Some(active_ver), Some(bytes))
                        .map_err(SyncError::Io)?;
                }
            }
            Ok(_) | Err(_) => {
                if saved.sync_enabled {
                    if policy != ConflictPolicy::BackupAndReplace {
                        return Err(SyncError::MalformedExistingJson(
                            "Existing ClientAppSettings.json is malformed or not a JSON object. Back up & replace to overwrite it safely.".into(),
                        ));
                    }
                    backups
                        .create(
                            "pre_malformed_replace",
                            previous_saved,
                            Some(active_ver),
                            Some(bytes),
                        )
                        .map_err(SyncError::Io)?;
                } else {
                    // Sync is disabled and existing file is external/malformed: leave disk untouched.
                    saved.last_applied_sha256 = None;
                    saved.last_applied_version = None;
                    saved.managed_keys_on_disk.clear();
                    return Ok(());
                }
            }
        }
    }

    if saved.sync_enabled {
        // Unowned settings can also contain a renderer preference. Refuse to write
        // a conflicting pair while preserving those settings for the user.
        let renderers = [
            "FFlagDebugGraphicsPreferD3D11",
            "FFlagDebugGraphicsPreferVulkan",
            "FFlagDebugGraphicsPreferOpenGL",
        ];
        if let Some(selected) = renderers
            .iter()
            .find(|key| saved.flags.get(**key).is_some_and(|value| value == "True"))
            && unrelated_keys.iter().any(|(name, value)| {
                renderers
                    .iter()
                    .any(|key| key != selected && name.eq_ignore_ascii_case(key))
                    && normalize_bool_value(value).as_deref() == Some("True")
            })
        {
            return Err(SyncError::ExternalModification(
                "An external Roblox renderer preference conflicts with this configuration. Review the installation's ClientAppSettings.json before applying.".into(),
            ));
        }
        let mut merged = unrelated_keys;
        for (k, v) in &saved.flags {
            merged.insert(k.clone(), Value::String(v.clone()));
        }
        if merged.is_empty() {
            if dest.exists() {
                std::fs::remove_file(&dest).map_err(|e| {
                    SyncError::Io(format!(
                        "Unable to remove empty ClientAppSettings.json: {e}"
                    ))
                })?;
            }
            saved.last_applied_version = Some(active_ver.clone());
            saved.last_applied_sha256 = None;
            saved.managed_keys_on_disk.clear();
            saved.last_applied_at = Some(Utc::now());
            return Ok(());
        }
        let json_bytes = serde_json::to_vec_pretty(&Value::Object(merged))
            .map_err(|e| SyncError::Io(format!("Unable to encode ClientAppSettings.json: {e}")))?;
        write_atomic_json_file(&settings_dir, &dest, &json_bytes)?;
        saved.last_applied_version = Some(active_ver.clone());
        saved.last_applied_sha256 = Some(sha256_hex(&json_bytes));
        saved.managed_keys_on_disk = saved.flags.keys().cloned().collect();
        saved.last_applied_at = Some(Utc::now());
        Ok(())
    } else {
        // Sync disabled: clean up only keys RoLauncher previously wrote when disk is still clean.
        if disk_matches_last_apply && !previous_managed_keys.is_empty() {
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
        saved.last_applied_sha256 = None;
        saved.last_applied_version = None;
        saved.managed_keys_on_disk.clear();
        saved.last_applied_at = None;
        Ok(())
    }
}

/// Captures the active installation's `ClientAppSettings.json` state for transactional rollback.
#[derive(Clone, Debug)]
pub struct ClientSettingsRollback {
    versions_root: PathBuf,
    active_version_dir: PathBuf,
    settings_dir_existed: bool,
    previous_bytes: Option<Vec<u8>>,
}

impl ClientSettingsRollback {
    pub fn capture(
        versions_root: &Path,
        install: &RobloxInstallationReport,
    ) -> Result<Option<Self>, SyncError> {
        let Some(ver_dir) = &install.active_version_dir else {
            return Ok(None);
        };
        let (settings_dir, _) = verified_client_settings_paths(versions_root, ver_dir)?;
        let settings_dir_existed = settings_dir.exists();
        let previous_bytes = read_active_client_settings_raw(versions_root, install)?;
        Ok(Some(Self {
            versions_root: versions_root.to_path_buf(),
            active_version_dir: ver_dir.clone(),
            settings_dir_existed,
            previous_bytes,
        }))
    }

    pub fn previous_bytes(&self) -> Option<&[u8]> {
        self.previous_bytes.as_deref()
    }

    pub fn restore(&self) -> Result<(), SyncError> {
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

/// Computes the current synchronization status without mutating disk state.
pub fn inspect_sync_status(
    versions_root: &Path,
    install: &RobloxInstallationReport,
    saved: &SavedFastFlags,
    running_roblox_count: usize,
) -> FastFlagSyncStatus {
    let shared_scope_notice =
        "FastFlags apply globally to the active Roblox Player installation and are shared across all accounts and instances."
            .to_string();

    if install.active_version.is_none() {
        return FastFlagSyncStatus {
            kind: SyncStatusKind::RobloxMissing,
            message: "No Roblox Player installation found. You can still edit, validate, and export FastFlag JSON."
                .to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
        };
    }

    if !saved.sync_enabled {
        return FastFlagSyncStatus {
            kind: SyncStatusKind::SyncDisabled,
            message: "Local ClientSettings sync is off. Enable sync to apply saved flags on save and launch."
                .to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
        };
    }

    let active_ver = install.active_version.as_deref().unwrap_or_default();
    let disk_raw = read_active_client_settings_raw(versions_root, install);
    match disk_raw {
        Err(SyncError::MalformedExistingJson(msg)) => FastFlagSyncStatus {
            kind: SyncStatusKind::MalformedExternalJson,
            message: msg,
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
        },
        Err(err) => FastFlagSyncStatus {
            kind: SyncStatusKind::ExternalModification,
            message: err.to_string(),
            running_roblox_count,
            shared_scope_notice,
            restart_required: false,
        },
        Ok(None) => {
            if saved.flags.is_empty() {
                FastFlagSyncStatus {
                    kind: SyncStatusKind::Applied,
                    message: format!("Roblox defaults active for {active_ver}."),
                    running_roblox_count,
                    shared_scope_notice,
                    restart_required: running_roblox_count > 0,
                }
            } else if saved.last_applied_version.as_deref() != Some(active_ver) {
                FastFlagSyncStatus {
                    kind: SyncStatusKind::VersionUpdateDetected,
                    message: format!(
                        "Active Roblox version {active_ver} does not have managed FastFlags yet. Save or launch to sync."
                    ),
                    running_roblox_count,
                    shared_scope_notice,
                    restart_required: running_roblox_count > 0,
                }
            } else {
                FastFlagSyncStatus {
                    kind: SyncStatusKind::ExternalModification,
                    message: "ClientAppSettings.json was removed outside RoLauncher.".to_string(),
                    running_roblox_count,
                    shared_scope_notice,
                    restart_required: false,
                }
            }
        }
        Ok(Some(bytes)) => {
            let sha = sha256_hex(&bytes);
            if saved.last_applied_sha256.as_deref() == Some(sha.as_str())
                && saved.last_applied_version.as_deref() == Some(active_ver)
            {
                if running_roblox_count > 0 {
                    FastFlagSyncStatus {
                        kind: SyncStatusKind::RestartRequired,
                        message: format!(
                            "Synced to {active_ver}. {running_roblox_count} running Roblox client(s) keep their startup flags until restarted."
                        ),
                        running_roblox_count,
                        shared_scope_notice,
                        restart_required: true,
                    }
                } else {
                    FastFlagSyncStatus {
                        kind: SyncStatusKind::Applied,
                        message: format!("Applied to {active_ver}."),
                        running_roblox_count,
                        shared_scope_notice,
                        restart_required: false,
                    }
                }
            } else {
                match serde_json::from_slice::<Value>(&bytes) {
                    Ok(Value::Object(_)) => FastFlagSyncStatus {
                        kind: SyncStatusKind::ExternalModification,
                        message: format!(
                            "ClientAppSettings.json in {active_ver} differs from RoLauncher's last write."
                        ),
                        running_roblox_count,
                        shared_scope_notice,
                        restart_required: running_roblox_count > 0,
                    },
                    _ => FastFlagSyncStatus {
                        kind: SyncStatusKind::MalformedExternalJson,
                        message: format!(
                            "ClientAppSettings.json in {active_ver} is malformed or not a JSON object."
                        ),
                        running_roblox_count,
                        shared_scope_notice,
                        restart_required: false,
                    },
                }
            }
        }
    }
}
