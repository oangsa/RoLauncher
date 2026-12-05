//! Reusable allowlist-aware Roblox FastFlag core (GPUI- and Engine-independent).

pub mod catalog;
pub mod presets;
pub mod sync;
pub mod validation;

pub use catalog::{
    ALLOWLIST_CATALOG, CatalogEntry, CatalogEntryView, CompatibilitySource, FlagCategory,
    FlagRuntimeStatus, FlagValueType, catalog_views, has_valid_fastflag_syntax,
    lookup_case_insensitive, lookup_flag,
};
pub use presets::{
    DpiScalingPreset, FrmQualityPreset, FullscreenPreset, GraphicsPresetPatch, GraphicsPresets,
    GrassPreset, MeshDetailPreset, MsaaPreset, RendererPreset, TextureQualityPreset,
    apply_preset_patch,
};
pub use sync::{
    AppliedFastFlagsInstallation, ClientSettingsRollback, ConflictPolicy, FastFlagBackupRecord,
    FastFlagBackupStore, FastFlagBackupSummary, FastFlagSyncStatus, InstallRootKind,
    ProtocolHandlerInfo, ProtocolHandlerKind, RobloxInstallationReport, SavedFastFlags,
    SelectionReason, SyncError, SyncStatusKind, cleanup_other_applied_fastflag_installations,
    discover_default_installations, discover_installations_in,
    discover_installations_with_protocol, inspect_sync_status, inspect_sync_status_with_runtime,
    read_active_client_settings_raw, read_protocol_handler_info, read_registry_player_version,
    restore_raw_disk_snapshot, sha256_hex, synchronize_client_settings, validate_saved_fastflags,
};
pub use validation::{
    ImportInspection, MAX_FLAGS, MAX_JSON_BYTES, ValidationCode, ValidationIssue,
    format_flags_json, inspect_import_json, normalize_bool_value, parse_integer_value,
    validate_cross_flag_rules, validate_flags_strict, validate_json_strict,
};

#[cfg(test)]
mod tests;
