//! Compiled allowlist of cosmetic Roblox Player asset slots and path safety rules.

use serde::{Deserialize, Serialize};

pub const MAX_CURSOR_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EMOJI_FONT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_SOUND_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetCategory {
    Cursor,
    Font,
    Emoji,
    Sound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotFormat {
    PngCursor,
    FontTtfOtf,
    EmojiTtf,
    AudioOgg,
    AudioMp3,
}

#[derive(Clone, Debug)]
pub struct SlotDefinition {
    pub id: &'static str,
    pub category: AssetCategory,
    pub label: &'static str,
    pub description: &'static str,
    pub roblox_relative_path: &'static str,
    pub accepted_extensions: &'static [&'static str],
    pub max_bytes: usize,
    pub format: SlotFormat,
    pub compatibility_note: &'static str,
    pub audio_preview_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotCatalogView {
    pub id: String,
    pub category: AssetCategory,
    pub label: String,
    pub description: String,
    pub roblox_relative_path: String,
    pub accepted_extensions: Vec<String>,
    pub max_bytes: usize,
    pub format: SlotFormat,
    pub compatibility_note: String,
    pub audio_preview_supported: bool,
}

impl From<&SlotDefinition> for SlotCatalogView {
    fn from(def: &SlotDefinition) -> Self {
        Self {
            id: def.id.to_string(),
            category: def.category,
            label: def.label.to_string(),
            description: def.description.to_string(),
            roblox_relative_path: def.roblox_relative_path.to_string(),
            accepted_extensions: def
                .accepted_extensions
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            max_bytes: def.max_bytes,
            format: def.format,
            compatibility_note: def.compatibility_note.to_string(),
            audio_preview_supported: def.audio_preview_supported,
        }
    }
}

pub const CUSTOMIZATION_CATALOG: &[SlotDefinition] = &[
    SlotDefinition {
        id: "cursor_arrow",
        category: AssetCategory::Cursor,
        label: "Mouse cursor",
        description: "Default pointer arrow shown over standard UI and world surfaces.",
        roblox_relative_path: "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
        accepted_extensions: &["png", "ico", "cur", "ani"],
        max_bytes: MAX_CURSOR_BYTES,
        format: SlotFormat::PngCursor,
        compatibility_note: "PNG, ICO, CUR, and static first-frame ANI are normalized to PNG (1x1 to 512x512 px).",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "cursor_arrow_far",
        category: AssetCategory::Cursor,
        label: "Hover cursor",
        description: "Pointer shown when hovering over interactive objects and click detectors.",
        roblox_relative_path: "content/textures/Cursors/KeyboardMouse/ArrowFarCursor.png",
        accepted_extensions: &["png", "ico", "cur", "ani"],
        max_bytes: MAX_CURSOR_BYTES,
        format: SlotFormat::PngCursor,
        compatibility_note: "PNG, ICO, CUR, and static first-frame ANI are normalized to PNG (1x1 to 512x512 px).",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "cursor_ibeam",
        category: AssetCategory::Cursor,
        label: "Text cursor",
        description: "I-beam cursor shown when hovering over chat and text input boxes.",
        roblox_relative_path: "content/textures/Cursors/KeyboardMouse/IBeamCursor.png",
        accepted_extensions: &["png", "ico", "cur", "ani"],
        max_bytes: MAX_CURSOR_BYTES,
        format: SlotFormat::PngCursor,
        compatibility_note: "PNG, ICO, CUR, and static first-frame ANI are normalized to PNG (1x1 to 512x512 px).",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "cursor_shift_lock",
        category: AssetCategory::Cursor,
        label: "Shift Lock cursor",
        description: "Center-screen reticle shown while Shift Lock mode is active.",
        roblox_relative_path: "content/textures/MouseLockedCursor.png",
        accepted_extensions: &["png", "ico", "cur", "ani"],
        max_bytes: MAX_CURSOR_BYTES,
        format: SlotFormat::PngCursor,
        compatibility_note: "PNG, ICO, CUR, and static first-frame ANI are normalized to PNG (1x1 to 512x512 px).",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "font_custom",
        category: AssetCategory::Font,
        label: "Game font",
        description: "Replaces selected or all Roblox UI font-family manifests with a custom TTF or OTF font.",
        roblox_relative_path: "content/fonts/CustomFont.ttf",
        accepted_extensions: &["ttf", "otf"],
        max_bytes: MAX_FONT_BYTES,
        format: SlotFormat::FontTtfOtf,
        compatibility_note: "Single-face TTF or OTF only. TTC font collections are rejected because Roblox family manifests target a single face.",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "emoji_font",
        category: AssetCategory::Emoji,
        label: "Emoji font",
        description: "Overrides Roblox's TwemojiMozilla.ttf fallback emoji font.",
        roblox_relative_path: "content/fonts/TwemojiMozilla.ttf",
        accepted_extensions: &["ttf"],
        max_bytes: MAX_EMOJI_FONT_BYTES,
        format: SlotFormat::EmojiTtf,
        compatibility_note: "TrueType (.ttf) only. Roblox expects COLRv0/CPAL color tables; CBDT, sbix, or COLRv1 fonts may render monochrome or fall back.",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "sound_death",
        category: AssetCategory::Sound,
        label: "Death sound",
        description: "Primary character death sound (oof.ogg).",
        roblox_relative_path: "content/sounds/oof.ogg",
        accepted_extensions: &["ogg"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioOgg,
        compatibility_note: "Ogg Vorbis (.ogg). Experiences that override character sound scripts may play their own audio.",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "sound_death_legacy",
        category: AssetCategory::Sound,
        label: "Alternate death sound",
        description: "Legacy character death sound asset (ouch.ogg).",
        roblox_relative_path: "content/sounds/ouch.ogg",
        accepted_extensions: &["ogg"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioOgg,
        compatibility_note: "Ogg Vorbis (.ogg). Used by experiences or client paths referencing ouch.ogg.",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "sound_jump",
        category: AssetCategory::Sound,
        label: "Jump sound",
        description: "Default character jump sound (action_jump.mp3).",
        roblox_relative_path: "content/sounds/action_jump.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
    SlotDefinition {
        id: "sound_landing",
        category: AssetCategory::Sound,
        label: "Landing sound",
        description: "Default character jump-landing sound (action_jump_land.mp3).",
        roblox_relative_path: "content/sounds/action_jump_land.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
    SlotDefinition {
        id: "sound_footsteps",
        category: AssetCategory::Sound,
        label: "Footstep sound",
        description: "Default character walking/running loop (action_footsteps_plastic.mp3).",
        roblox_relative_path: "content/sounds/action_footsteps_plastic.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
    SlotDefinition {
        id: "sound_falling",
        category: AssetCategory::Sound,
        label: "Falling sound",
        description: "Default character freefall wind sound (action_falling.ogg).",
        roblox_relative_path: "content/sounds/action_falling.ogg",
        accepted_extensions: &["ogg"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioOgg,
        compatibility_note: "Ogg Vorbis (.ogg) matching current Roblox Player builds.",
        audio_preview_supported: false,
    },
    SlotDefinition {
        id: "sound_get_up",
        category: AssetCategory::Sound,
        label: "Get-up sound",
        description: "Default character recovery/get-up sound (action_get_up.mp3).",
        roblox_relative_path: "content/sounds/action_get_up.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
    SlotDefinition {
        id: "sound_swim",
        category: AssetCategory::Sound,
        label: "Swimming sound",
        description: "Default character swimming sound (action_swim.mp3).",
        roblox_relative_path: "content/sounds/action_swim.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
    SlotDefinition {
        id: "sound_water_impact",
        category: AssetCategory::Sound,
        label: "Water splash sound",
        description: "Default character water entry sound (impact_water.mp3).",
        roblox_relative_path: "content/sounds/impact_water.mp3",
        accepted_extensions: &["mp3"],
        max_bytes: MAX_SOUND_BYTES,
        format: SlotFormat::AudioMp3,
        compatibility_note: "MP3 audio (.mp3). Supports in-app preview on Windows.",
        audio_preview_supported: true,
    },
];

/// Looks up a compiled customization slot definition by ID.
pub fn lookup_slot(id: &str) -> Option<&'static SlotDefinition> {
    CUSTOMIZATION_CATALOG.iter().find(|slot| slot.id == id)
}

/// Canonical lowercase file extensions permitted for persisted blobs in `AssetStore`.
pub fn allowed_stored_extensions(format: SlotFormat) -> &'static [&'static str] {
    match format {
        SlotFormat::PngCursor => &["png"],
        SlotFormat::FontTtfOtf => &["ttf", "otf"],
        SlotFormat::EmojiTtf => &["ttf"],
        SlotFormat::AudioOgg => &["ogg"],
        SlotFormat::AudioMp3 => &["mp3"],
    }
}

/// Returns serializable metadata for all allowlisted customization slots.
pub fn catalog_views() -> Vec<SlotCatalogView> {
    CUSTOMIZATION_CATALOG.iter().map(Into::into).collect()
}

/// Checks whether a filename stem (without extension) is a reserved Windows device name.
pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a Roblox font-family JSON stem such as `BuilderSans` or `GothamSSm`.
pub fn is_valid_family_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b' ')
        && !stem.starts_with(' ')
        && !stem.ends_with(' ')
        && !is_windows_reserved_name(stem)
}

/// Verifies that a relative path under a Roblox version directory belongs strictly
/// to the cosmetic customization allowlist.
pub fn is_allowed_roblox_rel_path(rel_path: &str) -> bool {
    if rel_path.is_empty()
        || rel_path.contains('\\')
        || rel_path.starts_with('/')
        || rel_path.contains("..")
        || rel_path.contains('\0')
        || rel_path.contains(':')
    {
        return false;
    }

    if CUSTOMIZATION_CATALOG
        .iter()
        .any(|slot| slot.roblox_relative_path == rel_path)
    {
        return true;
    }

    if matches!(
        rel_path,
        "content/fonts/CustomFont.ttf" | "content/fonts/CustomFont.otf"
    ) {
        return true;
    }

    if let Some(rest) = rel_path.strip_prefix("content/fonts/families/")
        && let Some(stem) = rest.strip_suffix(".json")
        && !rest.contains('/')
        && is_valid_family_stem(stem)
    {
        return true;
    }

    false
}
