//! Desktop customization DTOs and human-readable formatting helpers matching the supervisor API.

use crate::domain::fastflags::RobloxInstallationView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssetPreviewMeta {
    Image {
        width: u32,
        height: u32,
        source_format: String,
    },
    Font {
        family_name: String,
        subfamily: String,
        format: String,
        color_table: String,
    },
    Audio {
        codec: String,
        sample_rate_hz: Option<u32>,
        channels: Option<u8>,
        duration_ms: Option<u64>,
        playable_in_app: bool,
    },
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
pub struct SlotCatalogView {
    pub id: String,
    pub category: String,
    pub label: String,
    pub description: String,
    pub roblox_relative_path: String,
    pub accepted_extensions: Vec<String>,
    pub max_bytes: usize,
    pub format: String,
    pub compatibility_note: String,
    pub audio_preview_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFontFamily {
    pub family_key: String,
    pub display_name: String,
    pub face_count: usize,
    pub has_cloud_faces: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomizationSyncStatus {
    pub kind: String,
    pub message: String,
    pub running_roblox_count: usize,
    pub shared_scope_notice: String,
    pub restart_required: bool,
    #[serde(default)]
    pub conflicted_files: Vec<String>,
    #[serde(default)]
    pub owned_file_count: usize,
    #[serde(default)]
    pub pending_interrupted: bool,
    #[serde(default)]
    pub unresolved_versions: Vec<String>,
    #[serde(default)]
    pub recovery_error: Option<String>,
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
pub struct CustomizationView {
    pub sync_enabled: bool,
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    #[serde(default)]
    pub font_mapping: FontMappingConfig,
    pub revision: u64,
    pub catalog: Vec<SlotCatalogView>,
    #[serde(default)]
    pub installed_font_families: Vec<InstalledFontFamily>,
    pub installation: RobloxInstallationView,
    pub sync_status: CustomizationSyncStatus,
    #[serde(default)]
    pub backups: Vec<CustomizationBackupSummary>,
    pub last_applied_version: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SaveCustomizationRequest {
    pub sync_enabled: bool,
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    pub font_mapping: FontMappingConfig,
    pub expected_revision: Option<u64>,
    pub conflict_policy: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportAssetResponse {
    pub asset: ManagedAssetRecord,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportPackageResponse {
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    #[serde(default)]
    pub font_mapping: FontMappingConfig,
    #[serde(default)]
    pub warnings: Vec<String>,
}

pub fn format_bytes_human(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn format_duration_human(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

pub fn format_preview_summary(record: &ManagedAssetRecord) -> String {
    let size = format_bytes_human(record.size_bytes);
    match &record.preview {
        AssetPreviewMeta::Image {
            width,
            height,
            source_format,
        } => format!("{width}×{height} px · {source_format} → PNG · {size}"),
        AssetPreviewMeta::Font {
            family_name,
            subfamily,
            format,
            color_table,
        } => {
            let color_note = match color_table.as_str() {
                "colr_v0_cpal" => "COLRv0",
                "colr_v1_cpal" => "COLRv1",
                "bitmap_cbdt" => "CBDT",
                "apple_sbix" => "sbix",
                "svg_in_opentype" => "SVG",
                _ => "Standard",
            };
            format!("{family_name} ({subfamily}) · {format} · {color_note} · {size}")
        }
        AssetPreviewMeta::Audio {
            codec,
            sample_rate_hz,
            channels,
            duration_ms,
            ..
        } => {
            let sr = sample_rate_hz
                .map(|r| format!("{:.1} kHz", r as f64 / 1000.0))
                .unwrap_or_else(|| "Unknown rate".to_string());
            let ch = match channels {
                Some(1) => "Mono",
                Some(2) => "Stereo",
                _ => "Audio",
            };
            let dur = duration_ms
                .map(format_duration_human)
                .unwrap_or_else(|| "Unknown length".to_string());
            format!("{codec} · {sr} · {ch} · {dur} · {size}")
        }
    }
}
