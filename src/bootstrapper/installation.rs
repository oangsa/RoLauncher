//! Managed Roblox installation directory layout, state persistence, and safe version cleanup.

use super::distribution::DEFAULT_CHANNEL;
use crate::roblox_install::{is_reparse_or_symlink, valid_version_dir_name};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Stock `AppSettings.xml` required by `RobloxPlayerBeta.exe` next to the executable.
pub const APP_SETTINGS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<Settings>\r\n\t<ContentFolder>content</ContentFolder>\r\n\t<BaseUrl>http://www.roblox.com</BaseUrl>\r\n</Settings>\r\n";

/// Durable transaction marker recorded before modifying staging or active directories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInstallTransaction {
    pub operation_id: String,
    pub target_version_guid: String,
    pub staging_dir_name: String,
    pub previous_backup_dir_name: Option<String>,
    pub started_at: DateTime<Utc>,
}

/// Persistent installation metadata stored in `<data_dir>/roblox/state.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapperInstallState {
    #[serde(default)]
    pub active_version_guid: Option<String>,
    #[serde(default)]
    pub active_client_version: Option<String>,
    #[serde(default)]
    pub previous_version_guid: Option<String>,
    #[serde(default = "default_channel")]
    pub channel: String,
    #[serde(default)]
    pub package_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_transaction: Option<PendingInstallTransaction>,
    #[serde(default)]
    pub last_verified_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub latest_remote_version: Option<String>,
    #[serde(default)]
    pub latest_remote_guid: Option<String>,
}

fn default_channel() -> String {
    DEFAULT_CHANNEL.to_string()
}

/// Canonical paths for the RoLauncher-managed Roblox installation under `<data_dir>/roblox`.
#[derive(Clone, Debug)]
pub struct ManagedLayout {
    pub root: PathBuf,
    pub versions_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub state_path: PathBuf,
}

impl ManagedLayout {
    pub fn from_data_dir(data_dir: &Path) -> Self {
        let root = data_dir.join("roblox");
        Self {
            versions_dir: root.join("Versions"),
            staging_dir: root.join("Staging"),
            downloads_dir: root.join("Downloads"),
            state_path: root.join("state.json"),
            root,
        }
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        for dir in [
            &self.root,
            &self.versions_dir,
            &self.staging_dir,
            &self.downloads_dir,
        ] {
            if is_reparse_or_symlink(dir) {
                return Err(format!(
                    "Refusing to use symbolic link directory '{}'.",
                    dir.display()
                ));
            }
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("Unable to create managed Roblox folder: {e}"))?;
        }
        Ok(())
    }

    pub fn version_dir(&self, version_guid: &str) -> PathBuf {
        self.versions_dir.join(version_guid)
    }

    pub fn load_state(&self) -> Result<BootstrapperInstallState, String> {
        if !self.state_path.exists() {
            return Ok(BootstrapperInstallState {
                channel: DEFAULT_CHANNEL.to_string(),
                ..Default::default()
            });
        }
        if is_reparse_or_symlink(&self.state_path) {
            return Err("Managed Roblox state file is a symbolic link.".to_string());
        }
        let bytes = std::fs::read(&self.state_path)
            .map_err(|e| format!("Unable to read managed Roblox state: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("Managed Roblox state is corrupt: {e}"))
    }

    pub fn save_state(&self, state: &BootstrapperInstallState) -> Result<(), String> {
        self.ensure_dirs()?;
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| format!("Unable to serialize managed Roblox state: {e}"))?;
        let tmp = self
            .root
            .join(format!("state.json.tmp.{}", uuid::Uuid::new_v4()));
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| format!("Unable to stage managed Roblox state: {e}"))?;
        f.write_all(&bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("Unable to write managed Roblox state: {e}"))?;
        drop(f);
        if self.state_path.exists() {
            let _ = std::fs::remove_file(&self.state_path);
        }
        std::fs::rename(&tmp, &self.state_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Unable to commit managed Roblox state: {e}")
        })
    }
}

/// Checks whether a version directory's `RobloxPlayerBeta.exe` is currently locked by a running process.
pub fn is_version_executable_in_use(version_dir: &Path) -> bool {
    let exe = version_dir.join("RobloxPlayerBeta.exe");
    if !exe.is_file() {
        return false;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&exe)
        .is_err()
}

/// Deletes obsolete managed `version-*` directories not in `keep_versions`,
/// skipping any directory whose `RobloxPlayerBeta.exe` is currently running.
pub fn cleanup_obsolete_versions(
    versions_dir: &Path,
    keep_versions: &BTreeSet<String>,
) -> Vec<String> {
    let mut deleted = Vec::new();
    let Ok(entries) = std::fs::read_dir(versions_dir) else {
        return deleted;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_or_symlink(&path) || !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !valid_version_dir_name(&name) || keep_versions.contains(&name) {
            continue;
        }
        if is_version_executable_in_use(&path) {
            continue;
        }
        if std::fs::remove_dir_all(&path).is_ok() {
            deleted.push(name);
        }
    }
    deleted
}
