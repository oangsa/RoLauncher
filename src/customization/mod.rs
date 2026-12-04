//! Reusable cosmetic Roblox client customization core (GPUI- and Engine-independent).

pub mod catalog;
pub mod package;
pub mod storage;
pub mod sync;
pub mod validation;

pub use catalog::{
    AssetCategory, CUSTOMIZATION_CATALOG, MAX_CURSOR_BYTES, MAX_EMOJI_FONT_BYTES, MAX_FONT_BYTES,
    MAX_SOUND_BYTES, SlotCatalogView, SlotDefinition, SlotFormat, catalog_views,
    is_allowed_roblox_rel_path, is_valid_family_stem, is_windows_reserved_name, lookup_slot,
};
pub use package::{
    ImportedPackageDraft, MAX_PACKAGE_ASSETS, MAX_PACKAGE_BYTES, RoCustomPackage,
    RoCustomPackageAsset, export_overlay_zip, export_rolauncher_package, import_rolauncher_package,
};
pub use storage::{
    AppliedFileOwnership, AppliedVersionState, AssetStore, CustomizationBackupRecord,
    CustomizationBackupStore, CustomizationBackupSummary, FontMappingConfig, FontMappingMode,
    ManagedAssetRecord, OriginalFileEntry, OriginalsStore, PendingSyncMarker, SavedCustomization,
    is_valid_sha256_hex, validate_saved_customization,
};
pub use sync::{
    CustomizationConflictPolicy, CustomizationRollback, CustomizationSyncError,
    CustomizationSyncStatus, CustomizationSyncStatusKind, InstalledFontFamily,
    collect_candidate_paths, discover_installed_font_families, inspect_customization_status,
    read_default_cursor_preview, synchronize_customization, verified_content_target,
};
pub use validation::{
    AssetPreviewMeta, FontColorFormat, MAX_CURSOR_DIM, ValidatedAsset, decode_and_verify_png,
    is_reparse_or_symlink, is_safe_storage_basename, sanitize_display_name, validate_asset_bytes,
    validate_asset_file,
};

#[cfg(test)]
mod tests;
