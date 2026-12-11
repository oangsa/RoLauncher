//! RoLauncher Free Roblox Bootstrapper & Client Manager subsystem.

pub mod deployment;
pub mod distribution;
pub mod download;
pub mod error;
pub mod installation;
pub mod integrity;
pub mod lifecycle;
pub mod manifest;
#[cfg(windows)]
pub(crate) mod official_updater;
#[cfg(windows)]
#[doc(hidden)]
pub use official_updater::run_official_updater_worker;
pub mod packages;
pub mod protocol;
pub mod recovery;
pub mod repair;
pub mod update;
pub mod version;

#[cfg(test)]
mod tests;

use crate::engine::fastflags::RobloxInstallationView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub use distribution::{DEFAULT_CHANNEL, DistributionEndpoints};
pub use download::CacheStats;
pub use installation::{BootstrapperInstallState, ManagedLayout};
pub use integrity::{AuthenticodePolicy, IntegrityReport};
pub use protocol::ProtocolBackup;

/// Selects the Roblox Player installation used for launches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMode {
    ExistingOfficial,
    #[default]
    Managed,
    External,
}

/// Tracks an in-flight HKCU protocol registration or restoration across crashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingProtocolOperation {
    Registering,
    Reapplying,
    Restoring,
}

/// Persistent user configuration for the RoLauncher bootstrapper stored in `Database`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBootstrapperConfig {
    #[serde(default = "legacy_install_mode")]
    pub install_mode: InstallMode,
    #[serde(default)]
    pub external_player_path: Option<String>,
    #[serde(default)]
    pub apply_external_configuration: bool,
    #[serde(default = "default_channel")]
    pub channel: String,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    #[serde(default = "default_concurrency")]
    pub max_download_concurrency: usize,
    #[serde(default)]
    pub protocol_registration_enabled: bool,
    #[serde(default = "default_true")]
    pub protocol_registration_explicitly_set: bool,
    #[serde(default)]
    pub previous_protocol_backup: Option<ProtocolBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) protocol_reapply_snapshot: Option<ProtocolBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) protocol_restore_after_reapply: Option<ProtocolBackup>,
    #[serde(default)]
    pub pending_protocol_operation: Option<PendingProtocolOperation>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) required_update_versions: std::collections::BTreeSet<String>,
}

fn legacy_install_mode() -> InstallMode {
    InstallMode::ExistingOfficial
}

fn default_channel() -> String {
    DEFAULT_CHANNEL.to_string()
}

fn default_true() -> bool {
    true
}

fn default_concurrency() -> usize {
    4
}

impl SavedBootstrapperConfig {
    pub(crate) fn legacy() -> Self {
        Self {
            install_mode: legacy_install_mode(),
            protocol_registration_explicitly_set: true,
            ..Self::default()
        }
    }
}

impl Default for SavedBootstrapperConfig {
    fn default() -> Self {
        Self {
            install_mode: InstallMode::default(),
            external_player_path: None,
            apply_external_configuration: false,
            channel: default_channel(),
            auto_update: true,
            max_download_concurrency: default_concurrency(),
            protocol_registration_enabled: false,
            protocol_registration_explicitly_set: false,
            previous_protocol_backup: None,
            protocol_reapply_snapshot: None,
            protocol_restore_after_reapply: None,
            pending_protocol_operation: None,
            required_update_versions: Default::default(),
        }
    }
}

/// Active phase of an asynchronous bootstrapper installation, update, or repair operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapperPhase {
    #[default]
    Idle,
    ResolvingVersion,
    CheckingDiskSpace,
    Downloading,
    Verifying,
    Extracting,
    Finalizing,
    PreparingConfig,
    Ready,
    Failed,
    Cancelled,
}

impl BootstrapperPhase {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::ResolvingVersion
                | Self::CheckingDiskSpace
                | Self::Downloading
                | Self::Verifying
                | Self::Extracting
                | Self::Finalizing
                | Self::PreparingConfig
        )
    }
}

/// Live progress snapshot exposed by `/v1/settings/bootstrapper/progress`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapperProgress {
    pub phase: BootstrapperPhase,
    pub message: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub packages_done: usize,
    pub packages_total: usize,
    pub current_package: Option<String>,
    pub cancellable: bool,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirror_rejections: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

impl Default for BootstrapperProgress {
    fn default() -> Self {
        Self {
            phase: BootstrapperPhase::Idle,
            message: "Idle".to_string(),
            bytes_downloaded: 0,
            total_bytes: 0,
            packages_done: 0,
            packages_total: 0,
            current_package: None,
            cancellable: false,
            error: None,
            mirror_rejections: Vec::new(),
            updated_at: Utc::now(),
        }
    }
}

/// Health classification for the managed Roblox installation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallHealth {
    Healthy,
    #[default]
    NotInstalled,
    UpdateAvailable,
    RepairNeeded,
    InProgress,
    Error,
}

/// Combined bootstrapper status, installation layout, cache metrics, and progress view.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapperView {
    pub install_mode: InstallMode,
    pub external_player_path: Option<String>,
    pub apply_external_configuration: bool,
    pub channel: String,
    pub auto_update: bool,
    pub max_download_concurrency: usize,
    pub protocol_registration_enabled: bool,
    pub protocol_registration_owned: Option<bool>,
    pub health: InstallHealth,
    pub installed_version_guid: Option<String>,
    pub installed_client_version: Option<String>,
    pub latest_remote_version: Option<String>,
    pub latest_remote_guid: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_verified_at: Option<DateTime<Utc>>,
    pub managed_directory: String,
    pub can_import_official: bool,
    pub official_active_version: Option<String>,
    pub integrity: Option<IntegrityReport>,
    pub cache: CacheStats,
    pub progress: BootstrapperProgress,
    pub active_installation: RobloxInstallationView,
}
