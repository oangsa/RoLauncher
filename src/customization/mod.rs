//! Reusable cosmetic Roblox client customization core (GPUI- and Engine-independent).

pub mod catalog;
pub mod package;
pub mod storage;
pub mod sync;
pub mod validation;

pub use catalog::{
    AssetCategory, CUSTOMIZATION_CATALOG, MAX_CURSOR_BYTES, MAX_EMOJI_FONT_BYTES, MAX_FONT_BYTES,
    MAX_SOUND_BYTES, SlotCatalogView, SlotDefinition, SlotFormat, allowed_stored_extensions,
    catalog_views, is_allowed_roblox_rel_path, is_valid_family_stem, is_windows_reserved_name,
    lookup_slot,
};
pub use package::{
    ImportedPackageDraft, MAX_PACKAGE_ASSETS, MAX_PACKAGE_BYTES, RoCustomPackage,
    RoCustomPackageAsset, export_overlay_zip, export_rolauncher_package, import_rolauncher_package,
};
pub use storage::{
    AppliedFileOwnership, AppliedVersionState, AssetStore, CustomizationBackupRecord,
    CustomizationBackupStore, CustomizationBackupSummary, FontMappingConfig, FontMappingMode,
    ManagedAssetRecord, OriginalFileEntry, OriginalsStore, PendingFileRecord, PendingFileState,
    PendingSyncJournal, PendingSyncMarker, PendingTargetSnapshots, PendingVersionJournal,
    SavedCustomization, is_valid_sha256_hex, saved_state_fingerprint, validate_saved_customization,
};
pub use sync::{
    CustomizationConflictPolicy, CustomizationRollback, CustomizationSyncError,
    CustomizationSyncStatus, CustomizationSyncStatusKind, InstalledFontFamily,
    PendingRecoveryOutcome, PreparedSyncPlan, collect_candidate_paths,
    discover_installed_font_families, execute_sync_plan_durable, inspect_customization_status,
    is_installation_state_stale, is_version_state_stale, prepare_sync_plan,
    read_default_cursor_preview, recover_pending_sync, resolve_applied_version_entry,
    synchronize_customization, verified_content_target,
};
pub use validation::{
    AssetPreviewMeta, FontColorFormat, MAX_CURSOR_DIM, ValidatedAsset, decode_and_verify_png,
    is_reparse_or_symlink, is_safe_storage_basename, sanitize_display_name, validate_asset_bytes,
    validate_asset_file,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::make_sfnt_font;
