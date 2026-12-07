//! Human-readable graphics presets projected over allowlisted FastFlags.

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DpiScalingPreset {
    #[default]
    Default,
    PreserveFullResolution,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenPreset {
    #[default]
    Default,
    ExclusiveD3D11,
    ManualBorderless,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "level", rename_all = "snake_case")]
pub enum FrmQualityPreset {
    #[default]
    Default,
    Level(u8),
    Custom,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrassPreset {
    #[default]
    Default,
    ReducedMotion,
    Hidden,
    Custom,
}

/// Complete projection of the 8 supported Basic Graphics Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsPresets {
    pub msaa: MsaaPreset,
    pub texture_quality: TextureQualityPreset,
    pub renderer: RendererPreset,
    pub dpi_scaling: DpiScalingPreset,
    pub fullscreen: FullscreenPreset,
    pub frm_quality: FrmQualityPreset,
    pub mesh_detail: MeshDetailPreset,
    pub grass: GrassPreset,
}

/// Partial update applied to a FastFlag map when a preset control changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsPresetPatch {
    pub msaa: Option<MsaaPreset>,
    pub texture_quality: Option<TextureQualityPreset>,
    pub renderer: Option<RendererPreset>,
    pub dpi_scaling: Option<DpiScalingPreset>,
    pub fullscreen: Option<FullscreenPreset>,
    pub frm_quality: Option<FrmQualityPreset>,
    pub mesh_detail: Option<MeshDetailPreset>,
    pub grass: Option<GrassPreset>,
}

impl GraphicsPresets {
    /// Derives the UI preset selections from a raw allowlisted FastFlag map.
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
                (Some("False"), None | Some("False"), None | Some("False"))
                | (None, Some("False"), None | Some("False"))
                | (None, None, Some("False")) => RendererPreset::Default,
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

/// Applies a preset patch to `flags`, handling companion flags and mutual exclusions cleanly.
pub fn apply_preset_patch(flags: &mut BTreeMap<String, String>, patch: &GraphicsPresetPatch) {
    if let Some(msaa) = patch.msaa {
        match msaa {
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

    if let Some(tex) = patch.texture_quality {
        match tex {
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

    if let Some(renderer) = patch.renderer {
        match renderer {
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

    if let Some(dpi) = patch.dpi_scaling {
        match dpi {
            DpiScalingPreset::Default => {
                flags.remove("DFFlagDisableDPIScale");
            }
            DpiScalingPreset::PreserveFullResolution => {
                flags.insert("DFFlagDisableDPIScale".into(), "True".into());
            }
            DpiScalingPreset::Custom => {}
        }
    }

    if let Some(fullscreen) = patch.fullscreen {
        match fullscreen {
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

    if let Some(frm) = patch.frm_quality {
        match frm {
            FrmQualityPreset::Default => {
                flags.remove("DFIntDebugFRMQualityLevelOverride");
            }
            FrmQualityPreset::Level(level) => {
                let clamped = level.clamp(1, 21);
                flags.insert(
                    "DFIntDebugFRMQualityLevelOverride".into(),
                    clamped.to_string(),
                );
            }
            FrmQualityPreset::Custom => {}
        }
    }

    if let Some(mesh) = patch.mesh_detail {
        let levels = match mesh {
            MeshDetailPreset::Default => None,
            MeshDetailPreset::Lowest => Some(["0", "0", "0", "0"]),
            MeshDetailPreset::Low => Some(["100", "200", "300", "400"]),
            MeshDetailPreset::Medium => Some(["250", "500", "750", "1000"]),
            MeshDetailPreset::High => Some(["500", "1000", "1500", "2000"]),
            MeshDetailPreset::Custom => Some(["", "", "", ""]),
        };
        if mesh != MeshDetailPreset::Custom {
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
    }

    if let Some(grass) = patch.grass {
        match grass {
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
}
