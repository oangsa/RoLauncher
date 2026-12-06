//! Official Roblox Player local FastFlag allowlist catalog.

use serde::{Deserialize, Serialize};

/// Logical grouping matching Roblox's FastFlag Allowlist announcement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagCategory {
    Rendering,
    Geometry,
    UserInterface,
}

/// Scalar type and valid range/enum constraints for an allowlisted FastFlag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagValueType {
    Bool,
    Int {
        min: i64,
        max: i64,
        allowed: Option<&'static [i64]>,
    },
}

/// Provenance of the catalog entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilitySource {
    OfficialPlayerAllowlist,
}

/// Empirical compatibility status against the current Roblox Player client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagRuntimeStatus {
    VerifiedEffective,
    AllowlistedUnverified,
    DeprecatedOrRemoved,
    IgnoredOnCurrentClient,
}

/// Metadata for a single allowlisted Roblox Player FastFlag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub name: &'static str,
    pub label: &'static str,
    pub summary: &'static str,
    pub category: FlagCategory,
    pub value_type: FlagValueType,
    pub restart_required: bool,
    pub caution: Option<&'static str>,
    pub preset_managed: bool,
    pub compatibility: CompatibilitySource,
    pub runtime_status: FlagRuntimeStatus,
    pub status_note: Option<&'static str>,
}

/// Serializable representation of a catalog entry for API/UI consumers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntryView {
    pub name: String,
    pub label: String,
    pub summary: String,
    pub category: FlagCategory,
    pub value_kind: String,
    pub min_value: Option<i64>,
    pub max_value: Option<i64>,
    pub allowed_values: Option<Vec<i64>>,
    pub restart_required: bool,
    pub caution: Option<String>,
    pub preset_managed: bool,
    pub compatibility: CompatibilitySource,
    pub runtime_status: FlagRuntimeStatus,
    pub status_note: Option<String>,
}

impl From<&CatalogEntry> for CatalogEntryView {
    fn from(entry: &CatalogEntry) -> Self {
        let (value_kind, min_value, max_value, allowed_values) = match entry.value_type {
            FlagValueType::Bool => ("bool".to_string(), None, None, None),
            FlagValueType::Int { min, max, allowed } => (
                "int".to_string(),
                Some(min),
                Some(max),
                allowed.map(|values| values.to_vec()),
            ),
        };
        Self {
            name: entry.name.to_string(),
            label: entry.label.to_string(),
            summary: entry.summary.to_string(),
            category: entry.category,
            value_kind,
            min_value,
            max_value,
            allowed_values,
            restart_required: entry.restart_required,
            caution: entry.caution.map(str::to_string),
            preset_managed: entry.preset_managed,
            compatibility: entry.compatibility,
            runtime_status: entry.runtime_status,
            status_note: entry.status_note.map(str::to_string),
        }
    }
}

const MSAA_ALLOWED: [i64; 4] = [0, 1, 2, 4];

/// Official 18-flag Roblox Player FastFlag allowlist (DevForum #3966569).
pub const ALLOWLIST_CATALOG: [CatalogEntry; 18] = [
    CatalogEntry {
        name: "DFFlagTextureQualityOverrideEnabled",
        label: "Texture quality override enabled (removed)",
        summary: "Legacy texture mipmap override toggle. Removed from current Roblox Player 0.749.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: Some("Removed in Roblox Player 0.749; setting this flag has no effect."),
        preset_managed: false,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::DeprecatedOrRemoved,
        status_note: Some("Removed from Roblox Player 0.749 binary and FVariables."),
    },
    CatalogEntry {
        name: "DFIntTextureQualityOverride",
        label: "Texture quality level (removed)",
        summary: "Legacy texture resolution tier (0–3). Removed from current Roblox Player 0.749.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Int {
            min: 0,
            max: 3,
            allowed: None,
        },
        restart_required: true,
        caution: Some("Removed in Roblox Player 0.749; setting this flag has no effect."),
        preset_managed: false,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::DeprecatedOrRemoved,
        status_note: Some("Removed from Roblox Player 0.749 binary and FVariables."),
    },
    CatalogEntry {
        name: "FIntDebugForceMSAASamples",
        label: "Anti-aliasing (MSAA samples)",
        summary: "Overrides multisample anti-aliasing sample count (0 = automatic, 1 = off, 2 = 2x, 4 = 4x).",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Int {
            min: 0,
            max: 4,
            allowed: Some(&MSAA_ALLOWED),
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: Some("Loaded by Roblox 0.749; visual MSAA effect varies by experience."),
    },
    CatalogEntry {
        name: "DFFlagDisableDPIScale",
        label: "Disable display DPI scaling",
        summary: "Renders Roblox at native physical pixel resolution instead of scaling down on high-DPI Windows displays.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: Some("Loaded by Roblox 0.749; only observable on >100% Windows DPI displays."),
    },
    CatalogEntry {
        name: "FFlagHandleAltEnterFullscreenManually",
        label: "Handle Alt+Enter fullscreen manually",
        summary: "False enables Direct3D 11 exclusive fullscreen on Alt+Enter; True uses manual borderless fullscreen.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: Some("Loaded by Roblox 0.749; applies to D3D11 Alt+Enter mode."),
    },
    CatalogEntry {
        name: "FFlagDebugGraphicsPreferD3D11",
        label: "Prefer Direct3D 11 renderer",
        summary: "Requests Direct3D 11 graphics backend at client startup.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::VerifiedEffective,
        status_note: Some("Verified on live Roblox Player 0.749 via graphics backend logs."),
    },
    CatalogEntry {
        name: "FFlagDebugGraphicsPreferVulkan",
        label: "Prefer Vulkan renderer",
        summary: "Requests Vulkan graphics backend at client startup.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::VerifiedEffective,
        status_note: Some("Verified on live Roblox Player 0.749 (switches D3D11 to Vulkan)."),
    },
    CatalogEntry {
        name: "FFlagDebugGraphicsPreferOpenGL",
        label: "Prefer OpenGL renderer (ignored on Windows)",
        summary: "Requests OpenGL graphics backend; Windows Roblox Player 0.749 falls back to Direct3D 11.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: Some("Ignored on Windows Roblox Player 0.749 (falls back to Direct3D 11)."),
        preset_managed: false,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::IgnoredOnCurrentClient,
        status_note: Some("Loaded from JSON on Windows 0.749, but client still initializes D3D11."),
    },
    CatalogEntry {
        name: "DFIntDebugFRMQualityLevelOverride",
        label: "Rendering quality override (FRM)",
        summary: "Overrides Roblox frame-rate manager graphics quality level from 1 (lowest) to 21 (highest).",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Int {
            min: 1,
            max: 21,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: Some("Loaded by Roblox 0.749; quality scaling depends on in-game setting."),
    },
    CatalogEntry {
        name: "DFIntCSGLevelOfDetailSwitchingDistance",
        label: "Mesh LOD L0 switching distance",
        summary: "Distance in studs for highest-detail CSG mesh switching (lower reduces detail sooner).",
        category: FlagCategory::Geometry,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "DFIntCSGLevelOfDetailSwitchingDistanceL12",
        label: "Mesh LOD L1-to-L2 switching distance",
        summary: "Distance in studs for CSG mesh LOD1-to-LOD2 transition.",
        category: FlagCategory::Geometry,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "DFIntCSGLevelOfDetailSwitchingDistanceL23",
        label: "Mesh LOD L2-to-L3 switching distance",
        summary: "Distance in studs for CSG mesh LOD2-to-LOD3 transition.",
        category: FlagCategory::Geometry,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "DFIntCSGLevelOfDetailSwitchingDistanceL34",
        label: "Mesh LOD L3-to-L4 switching distance",
        summary: "Distance in studs for CSG mesh LOD3-to-LOD4 transition.",
        category: FlagCategory::Geometry,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "FIntFRMMinGrassDistance",
        label: "Minimum terrain grass distance",
        summary: "Minimum terrain grass draw distance in studs (0 disables near grass).",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "FIntFRMMaxGrassDistance",
        label: "Maximum terrain grass distance",
        summary: "Maximum terrain grass draw distance in studs (0 hides terrain grass).",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Int {
            min: 0,
            max: 100_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "FIntGrassMovementReducedMotionFactor",
        label: "Grass wind motion factor",
        summary: "Scales terrain grass sway animation (0 stops grass movement).",
        category: FlagCategory::UserInterface,
        value_type: FlagValueType::Int {
            min: 0,
            max: 10_000,
            allowed: None,
        },
        restart_required: true,
        caution: None,
        preset_managed: true,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "FFlagDebugSkyGray",
        label: "Gray skybox override",
        summary: "Replaces rendered skyboxes with flat gray where supported.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: Some("Debug rendering flag: replaces skyboxes with flat gray where supported."),
        preset_managed: false,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
    CatalogEntry {
        name: "DFFlagDebugPauseVoxelizer",
        label: "Pause voxel lighting updates",
        summary: "Stops voxel lighting grid updates after initial load.",
        category: FlagCategory::Rendering,
        value_type: FlagValueType::Bool,
        restart_required: true,
        caution: Some(
            "Debug lighting flag: pauses voxel lighting updates and may cause stale shadows or lighting artifacts.",
        ),
        preset_managed: false,
        compatibility: CompatibilitySource::OfficialPlayerAllowlist,
        runtime_status: FlagRuntimeStatus::AllowlistedUnverified,
        status_note: None,
    },
];

/// Looks up an allowlisted FastFlag by exact case-sensitive name.
pub fn lookup_flag(name: &str) -> Option<&'static CatalogEntry> {
    ALLOWLIST_CATALOG.iter().find(|entry| entry.name == name)
}

/// Looks up an allowlisted FastFlag ignoring ASCII case.
pub fn lookup_case_insensitive(name: &str) -> Option<&'static CatalogEntry> {
    ALLOWLIST_CATALOG
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(name))
}

/// Returns all catalog metadata serialized for UI and API responses.
pub fn catalog_views() -> Vec<CatalogEntryView> {
    ALLOWLIST_CATALOG
        .iter()
        .map(CatalogEntryView::from)
        .collect()
}

/// Checks whether a key matches standard Roblox FastFlag naming syntax.
pub fn has_valid_fastflag_syntax(name: &str) -> bool {
    const PREFIXES: [&str; 9] = [
        "DFFlag", "FFlag", "SFFlag", "DFInt", "FInt", "DFString", "FString", "DFLog", "FLog",
    ];
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    let Some(prefix) = PREFIXES.iter().find(|p| name.starts_with(*p)) else {
        return false;
    };
    let rest = &name[prefix.len()..];
    !rest.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
