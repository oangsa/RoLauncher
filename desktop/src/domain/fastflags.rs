//! Desktop FastFlag DTOs, preset projection, and local draft helpers matching the supervisor API.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MsaaPreset {
    #[default]
    Default,
    Off1x,
    X2,
    X4,
    Custom,
}

impl MsaaPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Off1x => "off_1x",
            Self::X2 => "x2",
            Self::X4 => "x4",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "off_1x" => Self::Off1x,
            "x2" => Self::X2,
            "x4" => Self::X4,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureQualityPreset {
    #[default]
    Default,
    Lowest0,
    Low1,
    Medium2,
    High3,
    Custom,
}

#[allow(dead_code)]
impl TextureQualityPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Lowest0 => "lowest_0",
            Self::Low1 => "low_1",
            Self::Medium2 => "medium_2",
            Self::High3 => "high_3",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "lowest_0" => Self::Lowest0,
            "low_1" => Self::Low1,
            "medium_2" => Self::Medium2,
            "high_3" => Self::High3,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RendererPreset {
    #[default]
    Default,
    Direct3D11,
    Vulkan,
    OpenGL,
    Custom,
}

impl RendererPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Direct3D11 => "direct3_d11",
            Self::Vulkan => "vulkan",
            Self::OpenGL => "open_gl",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "direct3_d11" => Self::Direct3D11,
            "vulkan" => Self::Vulkan,
            "open_gl" => Self::OpenGL,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DpiScalingPreset {
    #[default]
    Default,
    PreserveFullResolution,
    Custom,
}

impl DpiScalingPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::PreserveFullResolution => "preserve_full_resolution",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "preserve_full_resolution" => Self::PreserveFullResolution,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenPreset {
    #[default]
    Default,
    ExclusiveD3D11,
    ManualBorderless,
}

impl FullscreenPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ExclusiveD3D11 => "exclusive_d3d11",
            Self::ManualBorderless => "manual_borderless",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "exclusive_d3d11" => Self::ExclusiveD3D11,
            "manual_borderless" => Self::ManualBorderless,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "level", rename_all = "snake_case")]
pub enum FrmQualityPreset {
    #[default]
    Default,
    Level(u8),
    Custom,
}

impl FrmQualityPreset {
    pub fn key(self) -> String {
        match self {
            Self::Default => "default".to_string(),
            Self::Level(n) => format!("level_{n}"),
            Self::Custom => "custom".to_string(),
        }
    }
    pub fn from_key(key: &str) -> Self {
        if let Some(rest) = key.strip_prefix("level_")
            && let Ok(n) = rest.parse::<u8>()
            && (1..=21).contains(&n)
        {
            return Self::Level(n);
        }
        Self::Default
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshDetailPreset {
    #[default]
    Default,
    Lowest,
    Low,
    Medium,
    High,
    Custom,
}

impl MeshDetailPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Lowest => "lowest",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "lowest" => Self::Lowest,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrassPreset {
    #[default]
    Default,
    ReducedMotion,
    Hidden,
    Custom,
}

impl GrassPreset {
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ReducedMotion => "reduced_motion",
            Self::Hidden => "hidden",
            Self::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key {
            "reduced_motion" => Self::ReducedMotion,
            "hidden" => Self::Hidden,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsPresetsView {
    #[serde(default)]
    pub msaa: MsaaPreset,
    #[serde(default)]
    pub texture_quality: TextureQualityPreset,
    #[serde(default)]
    pub renderer: RendererPreset,
    #[serde(default)]
    pub dpi_scaling: DpiScalingPreset,
    #[serde(default)]
    pub fullscreen: FullscreenPreset,
    #[serde(default)]
    pub frm_quality: FrmQualityPreset,
    #[serde(default)]
    pub mesh_detail: MeshDetailPreset,
    #[serde(default)]
    pub grass: GrassPreset,
}

impl GraphicsPresetsView {
    pub fn from_flags(flags: &BTreeMap<String, String>) -> Self {
        Self {
            msaa: match flags.get("FIntDebugForceMSAASamples").map(String::as_str) {
                None | Some("0") => MsaaPreset::Default,
                Some("1") => MsaaPreset::Off1x,
                Some("2") => MsaaPreset::X2,
                Some("4") => MsaaPreset::X4,
                Some(_) => MsaaPreset::Custom,
            },
            texture_quality: match (
                flags
                    .get("DFFlagTextureQualityOverrideEnabled")
                    .map(String::as_str),
                flags.get("DFIntTextureQualityOverride").map(String::as_str),
            ) {
                (None, None) => TextureQualityPreset::Default,
                (Some("True"), Some("0")) => TextureQualityPreset::Lowest0,
                (Some("True"), Some("1")) => TextureQualityPreset::Low1,
                (Some("True"), Some("2")) => TextureQualityPreset::Medium2,
                (Some("True"), Some("3")) => TextureQualityPreset::High3,
                _ => TextureQualityPreset::Custom,
            },
            renderer: match (
                flags
                    .get("FFlagDebugGraphicsPreferD3D11")
                    .map(String::as_str),
                flags
                    .get("FFlagDebugGraphicsPreferVulkan")
                    .map(String::as_str),
                flags
                    .get("FFlagDebugGraphicsPreferOpenGL")
                    .map(String::as_str),
            ) {
                (None, None, None) => RendererPreset::Default,
                (Some("True"), None | Some("False"), None | Some("False")) => {
                    RendererPreset::Direct3D11
                }
                (None | Some("False"), Some("True"), None | Some("False")) => {
                    RendererPreset::Vulkan
                }
                (None | Some("False"), None | Some("False"), Some("True")) => {
                    RendererPreset::OpenGL
                }
                _ => RendererPreset::Custom,
            },
            dpi_scaling: match flags.get("DFFlagDisableDPIScale").map(String::as_str) {
                None => DpiScalingPreset::Default,
                Some("True") => DpiScalingPreset::PreserveFullResolution,
                Some(_) => DpiScalingPreset::Custom,
            },
            fullscreen: match flags
                .get("FFlagHandleAltEnterFullscreenManually")
                .map(String::as_str)
            {
                None => FullscreenPreset::Default,
                Some("False") => FullscreenPreset::ExclusiveD3D11,
                Some("True") => FullscreenPreset::ManualBorderless,
                Some(_) => FullscreenPreset::Default,
            },
            frm_quality: match flags
                .get("DFIntDebugFRMQualityLevelOverride")
                .map(String::as_str)
            {
                None => FrmQualityPreset::Default,
                Some(raw) => match raw.parse::<u8>() {
                    Ok(level) if (1..=21).contains(&level) => FrmQualityPreset::Level(level),
                    _ => FrmQualityPreset::Custom,
                },
            },
            mesh_detail: match (
                flags
                    .get("DFIntCSGLevelOfDetailSwitchingDistance")
                    .map(String::as_str),
                flags
                    .get("DFIntCSGLevelOfDetailSwitchingDistanceL12")
                    .map(String::as_str),
                flags
                    .get("DFIntCSGLevelOfDetailSwitchingDistanceL23")
                    .map(String::as_str),
                flags
                    .get("DFIntCSGLevelOfDetailSwitchingDistanceL34")
                    .map(String::as_str),
            ) {
                (None, None, None, None) => MeshDetailPreset::Default,
                (Some("0"), Some("0"), Some("0"), Some("0")) => MeshDetailPreset::Lowest,
                (Some("100"), Some("200"), Some("300"), Some("400")) => MeshDetailPreset::Low,
                (Some("250"), Some("500"), Some("750"), Some("1000")) => MeshDetailPreset::Medium,
                (Some("500"), Some("1000"), Some("1500"), Some("2000")) => MeshDetailPreset::High,
                _ => MeshDetailPreset::Custom,
            },
            grass: match (
                flags.get("FIntFRMMinGrassDistance").map(String::as_str),
                flags.get("FIntFRMMaxGrassDistance").map(String::as_str),
                flags
                    .get("FIntGrassMovementReducedMotionFactor")
                    .map(String::as_str),
            ) {
                (None, None, None) => GrassPreset::Default,
                (None, None, Some("0")) => GrassPreset::ReducedMotion,
                (Some("0"), Some("0"), Some("0")) => GrassPreset::Hidden,
                _ => GrassPreset::Custom,
            },
        }
    }
}

pub fn apply_msaa_preset(flags: &mut BTreeMap<String, String>, preset: MsaaPreset) {
    match preset {
        MsaaPreset::Default => {
            flags.remove("FIntDebugForceMSAASamples");
        }
        MsaaPreset::Off1x => {
            flags.insert("FIntDebugForceMSAASamples".into(), "1".into());
        }
        MsaaPreset::X2 => {
            flags.insert("FIntDebugForceMSAASamples".into(), "2".into());
        }
        MsaaPreset::X4 => {
            flags.insert("FIntDebugForceMSAASamples".into(), "4".into());
        }
        MsaaPreset::Custom => {}
    }
}

pub fn apply_texture_preset(flags: &mut BTreeMap<String, String>, preset: TextureQualityPreset) {
    match preset {
        TextureQualityPreset::Default => {
            flags.remove("DFFlagTextureQualityOverrideEnabled");
            flags.remove("DFIntTextureQualityOverride");
        }
        TextureQualityPreset::Lowest0 => {
            flags.insert("DFFlagTextureQualityOverrideEnabled".into(), "True".into());
            flags.insert("DFIntTextureQualityOverride".into(), "0".into());
        }
        TextureQualityPreset::Low1 => {
            flags.insert("DFFlagTextureQualityOverrideEnabled".into(), "True".into());
            flags.insert("DFIntTextureQualityOverride".into(), "1".into());
        }
        TextureQualityPreset::Medium2 => {
            flags.insert("DFFlagTextureQualityOverrideEnabled".into(), "True".into());
            flags.insert("DFIntTextureQualityOverride".into(), "2".into());
        }
        TextureQualityPreset::High3 => {
            flags.insert("DFFlagTextureQualityOverrideEnabled".into(), "True".into());
            flags.insert("DFIntTextureQualityOverride".into(), "3".into());
        }
        TextureQualityPreset::Custom => {}
    }
}

pub fn apply_renderer_preset(flags: &mut BTreeMap<String, String>, preset: RendererPreset) {
    match preset {
        RendererPreset::Default => {
            flags.remove("FFlagDebugGraphicsPreferD3D11");
            flags.remove("FFlagDebugGraphicsPreferVulkan");
            flags.remove("FFlagDebugGraphicsPreferOpenGL");
        }
        RendererPreset::Direct3D11 => {
            flags.insert("FFlagDebugGraphicsPreferD3D11".into(), "True".into());
            flags.remove("FFlagDebugGraphicsPreferVulkan");
            flags.remove("FFlagDebugGraphicsPreferOpenGL");
        }
        RendererPreset::Vulkan => {
            flags.remove("FFlagDebugGraphicsPreferD3D11");
            flags.insert("FFlagDebugGraphicsPreferVulkan".into(), "True".into());
            flags.remove("FFlagDebugGraphicsPreferOpenGL");
        }
        RendererPreset::OpenGL => {
            flags.remove("FFlagDebugGraphicsPreferD3D11");
            flags.remove("FFlagDebugGraphicsPreferVulkan");
            flags.insert("FFlagDebugGraphicsPreferOpenGL".into(), "True".into());
        }
        RendererPreset::Custom => {}
    }
}

pub fn apply_dpi_preset(flags: &mut BTreeMap<String, String>, preset: DpiScalingPreset) {
    match preset {
        DpiScalingPreset::Default => {
            flags.remove("DFFlagDisableDPIScale");
        }
        DpiScalingPreset::PreserveFullResolution => {
            flags.insert("DFFlagDisableDPIScale".into(), "True".into());
        }
        DpiScalingPreset::Custom => {}
    }
}

pub fn apply_fullscreen_preset(flags: &mut BTreeMap<String, String>, preset: FullscreenPreset) {
    match preset {
        FullscreenPreset::Default => {
            flags.remove("FFlagHandleAltEnterFullscreenManually");
        }
        FullscreenPreset::ExclusiveD3D11 => {
            flags.insert(
                "FFlagHandleAltEnterFullscreenManually".into(),
                "False".into(),
            );
        }
        FullscreenPreset::ManualBorderless => {
            flags.insert(
                "FFlagHandleAltEnterFullscreenManually".into(),
                "True".into(),
            );
        }
    }
}

pub fn apply_frm_preset(flags: &mut BTreeMap<String, String>, preset: FrmQualityPreset) {
    match preset {
        FrmQualityPreset::Default => {
            flags.remove("DFIntDebugFRMQualityLevelOverride");
        }
        FrmQualityPreset::Level(level) => {
            flags.insert(
                "DFIntDebugFRMQualityLevelOverride".into(),
                level.clamp(1, 21).to_string(),
            );
        }
        FrmQualityPreset::Custom => {}
    }
}

pub fn apply_mesh_preset(flags: &mut BTreeMap<String, String>, preset: MeshDetailPreset) {
    let levels = match preset {
        MeshDetailPreset::Default => None,
        MeshDetailPreset::Lowest => Some(["0", "0", "0", "0"]),
        MeshDetailPreset::Low => Some(["100", "200", "300", "400"]),
        MeshDetailPreset::Medium => Some(["250", "500", "750", "1000"]),
        MeshDetailPreset::High => Some(["500", "1000", "1500", "2000"]),
        MeshDetailPreset::Custom => return,
    };
    let keys = [
        "DFIntCSGLevelOfDetailSwitchingDistance",
        "DFIntCSGLevelOfDetailSwitchingDistanceL12",
        "DFIntCSGLevelOfDetailSwitchingDistanceL23",
        "DFIntCSGLevelOfDetailSwitchingDistanceL34",
    ];
    if let Some(vals) = levels {
        for (k, v) in keys.into_iter().zip(vals) {
            flags.insert(k.into(), v.into());
        }
    } else {
        for k in keys {
            flags.remove(k);
        }
    }
}

pub fn apply_grass_preset(flags: &mut BTreeMap<String, String>, preset: GrassPreset) {
    match preset {
        GrassPreset::Default => {
            flags.remove("FIntFRMMinGrassDistance");
            flags.remove("FIntFRMMaxGrassDistance");
            flags.remove("FIntGrassMovementReducedMotionFactor");
        }
        GrassPreset::ReducedMotion => {
            flags.remove("FIntFRMMinGrassDistance");
            flags.remove("FIntFRMMaxGrassDistance");
            flags.insert("FIntGrassMovementReducedMotionFactor".into(), "0".into());
        }
        GrassPreset::Hidden => {
            flags.insert("FIntFRMMinGrassDistance".into(), "0".into());
            flags.insert("FIntFRMMaxGrassDistance".into(), "0".into());
            flags.insert("FIntGrassMovementReducedMotionFactor".into(), "0".into());
        }
        GrassPreset::Custom => {}
    }
}

pub fn format_flags_json(flags: &BTreeMap<String, String>) -> String {
    if flags.is_empty() {
        "{}".to_string()
    } else {
        serde_json::to_string_pretty(flags).unwrap_or_else(|_| "{}".to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntryView {
    pub name: String,
    pub label: String,
    pub summary: String,
    pub category: String,
    pub value_kind: String,
    pub min_value: Option<i64>,
    pub max_value: Option<i64>,
    pub allowed_values: Option<Vec<i64>>,
    pub restart_required: bool,
    pub caution: Option<String>,
    pub preset_managed: bool,
    #[serde(default)]
    pub runtime_status: String,
    #[serde(default)]
    pub status_note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobloxInstallationView {
    #[serde(default)]
    pub installed_versions: Vec<String>,
    #[serde(default)]
    pub active_version: Option<String>,
    #[serde(default)]
    pub selection_reason: String,
    #[serde(default)]
    pub client_settings_relative_path: Option<String>,
    #[serde(default)]
    pub client_settings_exists: bool,
    #[serde(default)]
    pub protocol_handler_kind: String,
    #[serde(default)]
    pub protocol_handler_exe: Option<String>,
    #[serde(default)]
    pub protocol_target_version: Option<String>,
    #[serde(default)]
    pub target_mismatch: bool,
    #[serde(default)]
    pub mismatch_reason: Option<String>,
    #[serde(default)]
    pub active_executable_path: Option<String>,
    #[serde(default)]
    pub install_root_kind: String,
    #[serde(default)]
    pub active_installation_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastFlagSyncStatusView {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub running_roblox_count: usize,
    #[serde(default)]
    pub shared_scope_notice: String,
    #[serde(default)]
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastFlagBackupSummary {
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub reason: String,
    pub flag_count: usize,
    #[serde(default)]
    pub disk_version: Option<String>,
    #[serde(default)]
    pub has_disk_snapshot: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FastFlagsView {
    #[serde(default)]
    pub sync_enabled: bool,
    #[serde(default)]
    pub flags: BTreeMap<String, String>,
    #[serde(default)]
    pub formatted_json: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub presets: GraphicsPresetsView,
    #[serde(default)]
    pub catalog: Vec<CatalogEntryView>,
    #[serde(default)]
    pub installation: RobloxInstallationView,
    #[serde(default)]
    pub sync_status: FastFlagSyncStatusView,
    #[serde(default)]
    pub backups: Vec<FastFlagBackupSummary>,
    #[serde(default)]
    pub last_applied_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssueView {
    pub code: String,
    #[serde(default)]
    pub flag: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportInspectionView {
    #[serde(default)]
    pub supported: BTreeMap<String, String>,
    #[serde(default)]
    pub unsupported: BTreeMap<String, String>,
    #[serde(default)]
    pub issues: Vec<ValidationIssueView>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportValidationResponse {
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub inspection: Option<ImportInspectionView>,
    #[serde(default)]
    pub formatted_supported_json: String,
    #[serde(default)]
    pub errors: Vec<ValidationIssueView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SaveFastFlagsRequest {
    pub sync_enabled: bool,
    pub flags: BTreeMap<String, String>,
    pub expected_revision: Option<u64>,
    pub conflict_policy: String,
}
