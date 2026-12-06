//! Domain models and formatting helpers for Settings → Roblox → Client.

use crate::domain::fastflags::RobloxInstallationView;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BootstrapperCacheStats {
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BootstrapperIntegrityView {
    #[serde(default)]
    pub healthy: bool,
    #[serde(default)]
    pub missing_files: Vec<String>,
    #[serde(default)]
    pub missing_dirs: Vec<String>,
    #[serde(default)]
    pub damaged_files: Vec<String>,
    #[serde(default)]
    pub signature_failures: Vec<String>,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BootstrapperProgressView {
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub bytes_downloaded: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub packages_done: usize,
    #[serde(default)]
    pub packages_total: usize,
    #[serde(default)]
    pub current_package: Option<String>,
    #[serde(default)]
    pub cancellable: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

impl BootstrapperProgressView {
    pub fn is_active(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "resolving_version"
                | "checking_disk_space"
                | "downloading"
                | "verifying"
                | "extracting"
                | "finalizing"
                | "preparing_config"
        )
    }

    pub fn fraction(&self) -> f32 {
        if self.total_bytes > 0 {
            (self.bytes_downloaded as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
        } else if self.packages_total > 0 {
            (self.packages_done as f32 / self.packages_total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub struct BootstrapperView {
    #[serde(default)]
    pub install_mode: String,
    #[serde(default)]
    pub external_player_path: Option<String>,
    #[serde(default)]
    pub apply_external_configuration: bool,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default)]
    pub max_download_concurrency: usize,
    #[serde(default)]
    pub protocol_registration_enabled: bool,
    #[serde(default)]
    pub protocol_registration_owned: Option<bool>,
    #[serde(default)]
    pub health: String,
    #[serde(default)]
    pub installed_version_guid: Option<String>,
    #[serde(default)]
    pub installed_client_version: Option<String>,
    #[serde(default)]
    pub latest_remote_version: Option<String>,
    #[serde(default)]
    pub latest_remote_guid: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub managed_directory: String,
    #[serde(default)]
    pub can_import_official: bool,
    #[serde(default)]
    pub official_active_version: Option<String>,
    #[serde(default)]
    pub integrity: Option<BootstrapperIntegrityView>,
    #[serde(default)]
    pub cache: BootstrapperCacheStats,
    #[serde(default)]
    pub progress: BootstrapperProgressView,
    pub active_installation: RobloxInstallationView,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct UpdateBootstrapperRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_player_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_external_configuration: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_download_concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_registration_enabled: Option<bool>,
    pub restore_protocol_registration: bool,
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * MIB;
    if bytes as f64 >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

pub fn phase_label(phase: &str) -> &'static str {
    match phase {
        "resolving_version" => "Resolving version",
        "checking_disk_space" => "Checking disk space",
        "downloading" => "Downloading packages",
        "verifying" => "Verifying integrity & signatures",
        "extracting" => "Extracting packages",
        "finalizing" => "Activating installation",
        "preparing_config" => "Deploying configuration",
        "ready" => "Ready",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        _ => "Idle",
    }
}
