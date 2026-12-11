//! Engine integration for cosmetic Roblox client customization and safe sync.

use super::Engine;
use super::fastflags::RobloxInstallationView;
use crate::customization::{
    AssetStore, CustomizationBackupStore, CustomizationBackupSummary, CustomizationConflictPolicy,
    CustomizationSyncStatus, FontMappingConfig, InstalledFontFamily, ManagedAssetRecord,
    OriginalsStore, PendingRecoveryOutcome, PendingSyncMarker, SavedCustomization, SlotCatalogView,
    catalog_views, discover_installed_font_families, execute_sync_plan_durable, export_overlay_zip,
    export_rolauncher_package, import_rolauncher_package, inspect_customization_status,
    is_installation_state_stale, is_valid_family_stem, prepare_sync_plan,
    read_default_cursor_preview, recover_pending_sync, resolve_applied_version_entry,
    validate_asset_file,
};
use crate::fastflags::RobloxInstallationReport;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomizationView {
    pub sync_enabled: bool,
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    pub font_mapping: FontMappingConfig,
    pub revision: u64,
    pub catalog: Vec<SlotCatalogView>,
    pub installed_font_families: Vec<InstalledFontFamily>,
    pub installation: RobloxInstallationView,
    pub sync_status: CustomizationSyncStatus,
    pub backups: Vec<CustomizationBackupSummary>,
    pub last_applied_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportAssetRequest {
    pub slot_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportAssetResponse {
    pub asset: ManagedAssetRecord,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SaveCustomizationRequest {
    pub sync_enabled: bool,
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    #[serde(default)]
    pub font_mapping: FontMappingConfig,
    pub expected_revision: Option<u64>,
    #[serde(default)]
    pub conflict_policy: CustomizationConflictPolicy,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ExportPackageRequest {
    pub format: String,
    pub destination_path: String,
    #[serde(default)]
    pub slots: Option<BTreeMap<String, ManagedAssetRecord>>,
    #[serde(default)]
    pub font_mapping: Option<FontMappingConfig>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportPackageRequest {
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportPackageResponse {
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    pub font_mapping: FontMappingConfig,
    pub warnings: Vec<String>,
}

impl Engine {
    #[cfg(test)]
    pub fn fail_next_customization_backup_for_test(&self) {
        self.0
            .fail_next_customization_backup
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn fail_next_original_capture_for_test(&self) {
        self.0
            .fail_next_original_capture
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn abort_before_customization_db_commit_for_test(&self) {
        self.0
            .abort_before_customization_db_commit
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn customization_stores(
        &self,
    ) -> (
        AssetStore,
        OriginalsStore,
        CustomizationBackupStore,
        PendingSyncMarker,
    ) {
        let dir = &self.0.store.directory;
        let assets = AssetStore::new(dir);
        let originals = OriginalsStore::new(dir);
        let backups = CustomizationBackupStore::new(dir);
        let pending = PendingSyncMarker::new(dir);
        #[cfg(test)]
        let originals = originals.with_fail_next_capture(self.0.fail_next_original_capture.clone());
        #[cfg(test)]
        let backups = backups.with_fail_next_create(self.0.fail_next_customization_backup.clone());
        (assets, originals, backups, pending)
    }

    fn validate_and_canonicalize_request_slots(
        assets: &AssetStore,
        slots: &BTreeMap<String, ManagedAssetRecord>,
        font_mapping: &FontMappingConfig,
    ) -> Result<BTreeMap<String, ManagedAssetRecord>, String> {
        for fam in &font_mapping.selected_families {
            if !is_valid_family_stem(fam) {
                return Err(format!("Invalid font family name '{fam}'."));
            }
        }
        let mut canonical_slots = BTreeMap::new();
        for (slot_id, record) in slots {
            let (_bytes, canonical) = assets.verify_record_for_slot(slot_id, record)?;
            canonical_slots.insert(slot_id.clone(), canonical);
        }
        Ok(canonical_slots)
    }

    fn recover_pending_customization(&self) -> Result<PendingRecoveryOutcome, String> {
        let (_, _, _, pending) = self.customization_stores();
        let current = self.0.state.lock().unwrap().database.customization.clone();
        let outcome = recover_pending_sync(&pending, &current);
        match &outcome {
            Ok(PendingRecoveryOutcome::AlreadyCommitted) => {
                self.0.journal.record(
                    "customization_interrupted_finalized",
                    serde_json::json!({ "revision": current.revision }),
                );
            }
            Ok(PendingRecoveryOutcome::RolledBack {
                restored_files,
                removed_files,
                preserved_external,
            }) => {
                self.0.journal.record(
                    "customization_interrupted_recovered",
                    serde_json::json!({
                        "restored_files": restored_files,
                        "removed_files": removed_files,
                        "preserved_external": preserved_external,
                    }),
                );
            }
            Ok(PendingRecoveryOutcome::None) => {}
            Err(err) => {
                self.0.journal.record(
                    "customization_recovery_failed",
                    serde_json::json!({ "error": err }),
                );
            }
        }
        outcome
    }

    pub(super) fn recover_pending_customization_on_startup(&self) {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        let _ = self.recover_pending_customization();
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_and_commit_customization_sync(
        &self,
        operation: &str,
        root_opt: Option<&Path>,
        install: &RobloxInstallationReport,
        current_saved: &SavedCustomization,
        mut next_saved: SavedCustomization,
        policy: CustomizationConflictPolicy,
        expected_revision: Option<u64>,
        target_revision: Option<u64>,
    ) -> Result<SavedCustomization, String> {
        self.recover_pending_customization()?;
        let (assets, originals, backups, pending) = self.customization_stores();

        let has_pending = if let Some(root) = root_opt {
            let plan = prepare_sync_plan(
                root,
                install,
                &assets,
                &originals,
                &backups,
                current_saved,
                &next_saved,
                policy,
            )
            .map_err(|e| e.to_string())?;
            next_saved = plan.next_saved.clone();
            execute_sync_plan_durable(
                &plan,
                current_saved,
                &pending,
                operation,
                current_saved.revision,
                target_revision,
            )
            .map_err(|e| e.to_string())?
        } else if next_saved.sync_enabled && !next_saved.slots.is_empty() {
            return Err(
                "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                    .to_string(),
            );
        } else {
            next_saved.applied_versions = current_saved.applied_versions.clone();
            false
        };

        #[cfg(test)]
        if self
            .0
            .abort_before_customization_db_commit
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Simulated crash before database persistence".into());
        }

        let commit_res = self.transaction(|s| {
            if let Some(expected) = expected_revision
                && expected != s.database.customization.revision
            {
                return Err(
                    "Customization settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            s.database.customization = next_saved.clone();
            Ok(())
        });

        match commit_res {
            Ok(()) => {
                if has_pending {
                    pending.clear();
                }
                Ok(next_saved)
            }
            Err(persist_err) => {
                if has_pending
                    && let Err(rollback_err) = recover_pending_sync(&pending, current_saved)
                {
                    self.0.journal.record(
                        "customization_disk_rollback_failed",
                        serde_json::json!({
                            "persist_error": persist_err,
                            "rollback_error": rollback_err,
                        }),
                    );
                    return Err(format!(
                        "{persist_err}; failed to restore Roblox customization files (recovery state retained): {rollback_err}"
                    ));
                }
                Err(persist_err)
            }
        }
    }

    fn prune_unused_customization_assets(
        &self,
        saved: &SavedCustomization,
        backups: &CustomizationBackupStore,
    ) {
        let assets = AssetStore::new(&self.0.store.directory);
        let mut keep: BTreeSet<String> = saved
            .slots
            .values()
            .map(|r| r.storage_file.clone())
            .collect();
        keep.extend(backups.referenced_storage_files());
        assets.prune_unreferenced(&keep);
    }

    fn build_customization_view(
        &self,
        saved: &SavedCustomization,
        versions_root: Option<&std::path::PathBuf>,
        install: &RobloxInstallationReport,
    ) -> CustomizationView {
        let (_, _, backups, pending) = self.customization_stores();
        let backup_list = backups.list().unwrap_or_default();
        let running_count = self.running_roblox_count();
        let root_ref = versions_root
            .map(|p| p.as_path())
            .unwrap_or_else(|| Path::new(""));
        let sync_status =
            inspect_customization_status(root_ref, install, saved, &pending, running_count);
        let installed_font_families = versions_root
            .map(|root| discover_installed_font_families(root, install))
            .unwrap_or_default();

        CustomizationView {
            sync_enabled: saved.sync_enabled,
            slots: saved.slots.clone(),
            font_mapping: saved.font_mapping.clone(),
            revision: saved.revision,
            catalog: catalog_views(),
            installed_font_families,
            installation: RobloxInstallationView::from(install),
            sync_status,
            backups: backup_list,
            last_applied_version: saved.last_applied_version.clone(),
        }
    }

    pub fn customization_view(&self) -> CustomizationView {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        let saved = self.0.state.lock().unwrap().database.customization.clone();
        let (root_opt, install) = self.discover_fastflag_installations();
        self.build_customization_view(&saved, root_opt.as_ref(), &install)
    }

    pub fn import_customization_asset(
        &self,
        req: ImportAssetRequest,
    ) -> Result<ImportAssetResponse, String> {
        let validated = validate_asset_file(&req.slot_id, Path::new(&req.path))?;
        let (assets, _, _, _) = self.customization_stores();
        let record = assets.store_validated(&validated)?;
        Ok(ImportAssetResponse {
            warnings: record.warnings.clone(),
            asset: record,
        })
    }

    pub fn read_customization_asset_bytes(
        &self,
        storage_file: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        let assets = AssetStore::new(&self.0.store.directory);
        assets.read_by_filename(storage_file)
    }

    pub fn read_default_cursor_preview_bytes(
        &self,
        slot_id: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        let (root_opt, install) = self.discover_fastflag_installations();
        let Some(root) = root_opt.as_ref() else {
            return Ok(None);
        };
        let (_, originals, _, _) = self.customization_stores();
        read_default_cursor_preview(root, &install, &originals, slot_id)
    }

    pub fn save_customization(
        &self,
        req: SaveCustomizationRequest,
    ) -> Result<CustomizationView, String> {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        self.recover_pending_customization()?;
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, _, backups, _) = self.customization_stores();

        // Validate all referenced managed assets against slot compatibility and canonical metadata.
        let canonical_slots =
            Self::validate_and_canonicalize_request_slots(&assets, &req.slots, &req.font_mapping)?;

        let (current_saved, mut next_saved) = {
            let state = self.0.state.lock().unwrap();
            let current = &state.database.customization;
            if let Some(expected) = req.expected_revision
                && expected != current.revision
            {
                return Err(
                    "Customization settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            let mut next = current.clone();
            next.sync_enabled = req.sync_enabled;
            next.slots = canonical_slots;
            next.font_mapping = req.font_mapping;
            next.revision = current.revision.saturating_add(1);
            (current.clone(), next)
        };

        next_saved = self.execute_and_commit_customization_sync(
            "save",
            root_opt.as_deref(),
            &install,
            &current_saved,
            next_saved.clone(),
            req.conflict_policy,
            req.expected_revision,
            Some(next_saved.revision),
        )?;

        self.prune_unused_customization_assets(&next_saved, &backups);
        self.0.journal.record(
            "customization_updated",
            serde_json::json!({
                "sync_enabled": next_saved.sync_enabled,
                "slot_count": next_saved.slots.len(),
                "revision": next_saved.revision,
                "has_active_install": install.active_version.is_some(),
            }),
        );

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_customization_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    pub fn reset_customization(&self) -> Result<CustomizationView, String> {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        self.recover_pending_customization()?;
        let (root_opt, install) = self.discover_fastflag_installations();
        let (_, _, backups, _) = self.customization_stores();
        let current = self.0.state.lock().unwrap().database.customization.clone();

        if !current.slots.is_empty() || !current.applied_versions.is_empty() {
            backups
                .create(
                    "pre_reset",
                    &current,
                    install.active_version.as_deref(),
                    &BTreeMap::new(),
                )
                .map_err(|err| format!("Unable to create pre-reset customization backup: {err}"))?;
        }

        let mut next_saved = current.clone();
        next_saved.slots.clear();
        next_saved.font_mapping = FontMappingConfig::default();
        next_saved.revision = next_saved.revision.saturating_add(1);

        next_saved = self.execute_and_commit_customization_sync(
            "reset",
            root_opt.as_deref(),
            &install,
            &current,
            next_saved.clone(),
            CustomizationConflictPolicy::RequireClean,
            None,
            Some(next_saved.revision),
        )?;

        self.prune_unused_customization_assets(&next_saved, &backups);
        self.0.journal.record(
            "customization_reset",
            serde_json::json!({
                "sync_enabled": next_saved.sync_enabled,
                "revision": next_saved.revision,
            }),
        );

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_customization_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    pub fn create_customization_backup(&self) -> Result<CustomizationView, String> {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let (_, _, backups, _) = self.customization_stores();
        let saved = self.0.state.lock().unwrap().database.customization.clone();
        backups.create(
            "manual",
            &saved,
            install.active_version.as_deref(),
            &BTreeMap::new(),
        )?;
        Ok(self.build_customization_view(&saved, root_opt.as_ref(), &install))
    }

    pub fn restore_customization_backup(&self, name: &str) -> Result<CustomizationView, String> {
        let _guard = self.0.customization_sync_lock.lock().unwrap();
        self.recover_pending_customization()?;
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, _, backups, _) = self.customization_stores();
        let record = backups.read(name)?;

        let canonical_slots = Self::validate_and_canonicalize_request_slots(
            &assets,
            &record.slots,
            &record.font_mapping,
        )?;

        let current = self.0.state.lock().unwrap().database.customization.clone();
        backups
            .create(
                "pre_restore",
                &current,
                install.active_version.as_deref(),
                &BTreeMap::new(),
            )
            .map_err(|err| format!("Unable to create pre-restore customization backup: {err}"))?;

        let mut next_saved = current.clone();
        next_saved.sync_enabled = record.sync_enabled;
        next_saved.slots = canonical_slots;
        next_saved.font_mapping = record.font_mapping;
        next_saved.revision = next_saved.revision.saturating_add(1);

        next_saved = self.execute_and_commit_customization_sync(
            "restore_backup",
            root_opt.as_deref(),
            &install,
            &current,
            next_saved.clone(),
            CustomizationConflictPolicy::BackupAndApply,
            None,
            Some(next_saved.revision),
        )?;

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_customization_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    pub fn export_customization_package(
        &self,
        req: ExportPackageRequest,
    ) -> Result<String, String> {
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, _, _, _) = self.customization_stores();
        let mut saved = self.0.state.lock().unwrap().database.customization.clone();
        if let Some(mapping) = req.font_mapping {
            saved.font_mapping = mapping;
        }
        if let Some(slots) = req.slots {
            saved.slots = Self::validate_and_canonicalize_request_slots(
                &assets,
                &slots,
                &saved.font_mapping,
            )?;
        } else {
            saved.slots = Self::validate_and_canonicalize_request_slots(
                &assets,
                &saved.slots,
                &saved.font_mapping,
            )?;
        }
        let dest = Path::new(&req.destination_path);
        match req.format.as_str() {
            "rocustom" | "json" => {
                export_rolauncher_package(dest, root_opt.as_deref(), &assets, &saved)?;
                Ok("Exported RoLauncher customization package.".into())
            }
            "zip" | "overlay_zip" => {
                export_overlay_zip(dest, root_opt.as_deref(), &install, &assets, &saved)?;
                Ok("Exported Roblox content overlay ZIP.".into())
            }
            _ => Err("Unsupported export format. Use 'rocustom' or 'zip'.".into()),
        }
    }

    pub fn import_customization_package(
        &self,
        req: ImportPackageRequest,
    ) -> Result<ImportPackageResponse, String> {
        let (assets, _, _, _) = self.customization_stores();
        let imported = import_rolauncher_package(Path::new(&req.path), &assets)?;
        Ok(ImportPackageResponse {
            slots: imported.slots,
            font_mapping: imported.font_mapping,
            warnings: imported.warnings,
        })
    }

    /// Synchronizes customization for the currently active installation when running unit tests.
    #[cfg(test)]
    pub(crate) fn sync_customization_before_launch(&self) {
        let Ok(_guard) = self.0.customization_sync_lock.try_lock() else {
            return;
        };
        let (root_opt, install) = self.discover_fastflag_installations();
        if let Err(err) = self.sync_customization_for_target_locked(root_opt.as_deref(), &install) {
            self.0.journal.record(
                "customization_launch_sync_skipped",
                serde_json::json!({ "reason": err }),
            );
        }
    }

    /// Synchronizes Client Customization strictly against the caller-supplied physical installation target.
    pub(crate) fn sync_customization_for_target_locked(
        &self,
        root_opt: Option<&Path>,
        install: &RobloxInstallationReport,
    ) -> Result<(), String> {
        self.recover_pending_customization()?;
        let current = self.0.state.lock().unwrap().database.customization.clone();
        let Some(root) = root_opt else {
            return Ok(());
        };
        if install.target_mismatch {
            return Err(install
                .mismatch_reason
                .clone()
                .unwrap_or_else(|| "Roblox installation target mismatch.".to_string()));
        }
        let cleanup_needed = (!current.sync_enabled || current.slots.is_empty())
            && !current.applied_versions.is_empty();
        let apply_needed = current.sync_enabled
            && !current.slots.is_empty()
            && install.active_version.is_some()
            && resolve_applied_version_entry(root, install, &current)
                .is_none_or(|(_, state)| is_installation_state_stale(state, &current, install));
        if !cleanup_needed && !apply_needed {
            return Ok(());
        }

        let next_saved = self.execute_and_commit_customization_sync(
            "launch_sync",
            Some(root),
            install,
            &current,
            current.clone(),
            CustomizationConflictPolicy::RequireClean,
            None,
            None,
        )?;
        self.0.journal.record(
            "customization_launch_synced",
            serde_json::json!({
                "slot_count": next_saved.slots.len(),
                "applied_versions": next_saved.applied_versions.len(),
            }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fastflags::SaveFastFlagsRequest;
    use crate::store::Store;
    use std::path::PathBuf;

    fn make_png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let data: Vec<u8> = std::iter::repeat_n(px, (w * h) as usize)
            .flatten()
            .collect();
        writer.write_image_data(&data).unwrap();
        drop(writer);
        out
    }

    fn create_roblox_dir(versions_root: &Path, version: &str) -> PathBuf {
        let dir = versions_root.join(version);
        let cursors = dir.join("content/textures/Cursors/KeyboardMouse");
        std::fs::create_dir_all(&cursors).unwrap();
        std::fs::write(dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();
        std::fs::write(
            cursors.join("ArrowCursor.png"),
            make_png(16, 16, [255, 255, 255, 255]),
        )
        .unwrap();
        dir
    }

    #[test]
    fn database_persistence_failure_rolls_back_disk_and_coexists_with_fastflags() {
        let data_dir = std::env::temp_dir().join(format!("cust-eng-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-eng-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-eng-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_roblox_dir(&versions_dir, "version-a");
        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let orig_bytes = std::fs::read(&arrow_a).unwrap();

        let custom_png_path = import_dir.join("custom-arrow.png");
        let custom_bytes = make_png(32, 32, [10, 200, 30, 255]);
        std::fs::write(&custom_png_path, &custom_bytes).unwrap();

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

        // Coexist with FastFlags
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
                expected_revision: Some(0),
                conflict_policy: crate::fastflags::ConflictPolicy::RequireClean,
            })
            .unwrap();

        let imported = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();

        // 1. DB persistence failure on save rolls back ArrowCursor.png to original bytes.
        engine.fail_next_database_save_for_test();
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap_err();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_bytes);
        assert_eq!(engine.customization_view().revision, 0);

        // 2. Successful save applies custom cursor and keeps FastFlags intact.
        let saved_v1 = engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_bytes);
        assert!(
            ver_a
                .join("ClientSettings/ClientAppSettings.json")
                .is_file()
        );

        // 3. Reset backup failure aborts reset without modifying disk or DB.
        engine.fail_next_customization_backup_for_test();
        engine.reset_customization().unwrap_err();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_bytes);
        assert_eq!(engine.customization_view().revision, saved_v1.revision);

        // 4. Reset DB failure rolls back disk to custom bytes.
        engine.fail_next_database_save_for_test();
        engine.reset_customization().unwrap_err();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_bytes);

        // 5. Real reset restores original ArrowCursor.png and keeps ClientAppSettings.json intact.
        engine.reset_customization().unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_bytes);
        assert!(
            ver_a
                .join("ClientSettings/ClientAppSettings.json")
                .is_file()
        );

        // 6. Backup/restore rollback and pre_restore backup failure + pre-launch version-b sync.
        let saved_v2 = engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(engine.customization_view().revision),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        let backup_v2 = engine.create_customization_backup().unwrap().backups[0]
            .name
            .clone();
        engine.reset_customization().unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_bytes);

        engine.fail_next_customization_backup_for_test();
        engine.restore_customization_backup(&backup_v2).unwrap_err();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_bytes);

        engine.fail_next_database_save_for_test();
        engine.restore_customization_backup(&backup_v2).unwrap_err();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_bytes);

        engine.restore_customization_backup(&backup_v2).unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_bytes);
        let _ = saved_v2;

        let ver_b = create_roblox_dir(&versions_dir, "version-b");
        let arrow_b = ver_b.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let orig_b = std::fs::read(&arrow_b).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));

        engine.fail_next_database_save_for_test();
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_b).unwrap(), orig_b);

        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_b).unwrap(), custom_bytes);

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    fn create_rich_roblox_dir(versions_root: &Path, version: &str) -> PathBuf {
        let dir = create_roblox_dir(versions_root, version);
        let families = dir.join("content/fonts/families");
        std::fs::create_dir_all(&families).unwrap();
        std::fs::write(
            families.join("BuilderSans.json"),
            br#"{"name":"Builder Sans","faces":[{"name":"Regular","weight":400,"style":"normal","assetId":"rbxasset://fonts/BuilderSans-Regular.otf"}]}"#,
        )
        .unwrap();
        dir
    }

    fn make_sfnt_ttf(family: &str) -> Vec<u8> {
        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"head", vec![0u8; 54]),
            (*b"hhea", vec![0u8; 36]),
            (*b"maxp", vec![0u8; 6]),
            (*b"cmap", vec![0u8; 8]),
        ];
        let utf16_bytes: Vec<u8> = family
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        let mut name_table = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&(6u16 + 12).to_be_bytes());
        name_table.extend_from_slice(&3u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&0x0409u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&(utf16_bytes.len() as u16).to_be_bytes());
        name_table.extend_from_slice(&0u16.to_be_bytes());
        name_table.extend_from_slice(&utf16_bytes);
        tables.push((*b"name", name_table));

        let num_tables = tables.len();
        let header_len = 12 + num_tables * 16;
        let mut data_offset = header_len;
        let mut dir = Vec::new();
        let mut body = Vec::new();
        for (tag, payload) in &tables {
            dir.extend_from_slice(tag);
            dir.extend_from_slice(&0u32.to_be_bytes());
            dir.extend_from_slice(&(data_offset as u32).to_be_bytes());
            dir.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            body.extend_from_slice(payload);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            data_offset = header_len + body.len();
        }
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        out.extend_from_slice(&(num_tables as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&dir);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn interrupted_operation_recovery_survives_restart_preserves_external_and_retains_on_failure() {
        let data_dir = std::env::temp_dir().join(format!("cust-rec-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-rec-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-rec-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_rich_roblox_dir(&versions_dir, "version-a");
        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let builder_a = ver_a.join("content/fonts/families/BuilderSans.json");
        let custom_font_a = ver_a.join("content/fonts/CustomFont.ttf");
        let orig_arrow = std::fs::read(&arrow_a).unwrap();
        let orig_builder = std::fs::read(&builder_a).unwrap();

        let custom_png_path = import_dir.join("custom-arrow.png");
        let custom_arrow = make_png(32, 32, [10, 200, 30, 255]);
        std::fs::write(&custom_png_path, &custom_arrow).unwrap();

        let custom_font_path = import_dir.join("custom.ttf");
        let custom_font = make_sfnt_ttf("CrashTestFont");
        std::fs::write(&custom_font_path, &custom_font).unwrap();

        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

        let imp_cursor = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let imp_font = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "font_custom".into(),
                path: custom_font_path.to_string_lossy().into_owned(),
            })
            .unwrap();

        let slots = BTreeMap::from([
            ("cursor_arrow".into(), imp_cursor.asset.clone()),
            ("font_custom".into(), imp_font.asset.clone()),
        ]);

        // 1. Simulate crash AFTER writing Roblox files but BEFORE DB persistence.
        engine.abort_before_customization_db_commit_for_test();
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: slots.clone(),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap_err();

        // Disk has partial/uncommitted writes and durable pending-sync.json exists; DB revision is still 0.
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_arrow);
        assert!(custom_font_a.is_file());
        assert!(
            std::fs::read_to_string(&builder_a)
                .unwrap()
                .contains("rbxasset://fonts/CustomFont.ttf")
        );
        let pending_marker = PendingSyncMarker::new(&data_dir);
        assert!(pending_marker.exists());
        assert_eq!(engine.customization_view().revision, 0);
        drop(engine);

        // 2. Restart Engine: startup recovery must restore existing files and remove newly created CustomFont.ttf.
        let reopened =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        reopened.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow);
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder);
        assert!(!custom_font_a.exists());
        assert!(!pending_marker.exists());
        assert!(
            !reopened
                .customization_view()
                .sync_status
                .pending_interrupted
        );

        // 3. Apply normally, then simulate crash during Reset (which deletes CustomFont.ttf and restores ArrowCursor.png).
        let applied_view = reopened
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: slots.clone(),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert!(custom_font_a.is_file());
        reopened.abort_before_customization_db_commit_for_test();
        reopened.reset_customization().unwrap_err();
        assert!(!custom_font_a.exists());
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow);
        assert!(pending_marker.exists());
        drop(reopened);

        // Restarting recovers pre-Reset state (CustomFont.ttf and custom ArrowCursor.png restored).
        let reopened_after_reset_crash =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        reopened_after_reset_crash
            .set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert!(custom_font_a.is_file());
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_arrow);
        assert!(!pending_marker.exists());
        assert_eq!(
            reopened_after_reset_crash.customization_view().revision,
            applied_view.revision
        );

        // 4. Crash on save, make version-a unrecoverable (remove RobloxPlayerBeta.exe), and verify:
        //    - pending-sync.json is retained
        //    - recovery_error is surfaced
        //    - new save/reset/launch_sync refuse without discarding pending recovery info
        //    - external modification is preserved once recovered
        reopened_after_reset_crash.reset_customization().unwrap();
        reopened_after_reset_crash.abort_before_customization_db_commit_for_test();
        reopened_after_reset_crash
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: slots.clone(),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(reopened_after_reset_crash.customization_view().revision),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap_err();
        drop(reopened_after_reset_crash);

        let exe_a = ver_a.join("RobloxPlayerBeta.exe");
        let exe_bytes = std::fs::read(&exe_a).unwrap();
        std::fs::remove_file(&exe_a).unwrap();
        let external_arrow = make_png(8, 8, [99, 11, 22, 255]);
        std::fs::write(&arrow_a, &external_arrow).unwrap();

        let blocked_engine =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        blocked_engine
            .set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert!(pending_marker.exists());
        let blocked_view = blocked_engine.customization_view();
        assert_eq!(
            blocked_view.sync_status.kind,
            crate::customization::CustomizationSyncStatusKind::InterruptedOperation
        );
        assert!(blocked_view.sync_status.pending_interrupted);
        assert!(blocked_view.sync_status.recovery_error.is_some());

        assert!(
            blocked_engine
                .save_customization(SaveCustomizationRequest {
                    sync_enabled: true,
                    slots,
                    font_mapping: FontMappingConfig::default(),
                    expected_revision: Some(blocked_view.revision),
                    conflict_policy: CustomizationConflictPolicy::BackupAndApply,
                })
                .is_err()
        );
        assert!(blocked_engine.reset_customization().is_err());
        blocked_engine.sync_customization_before_launch();
        assert!(pending_marker.exists());
        drop(blocked_engine);

        // Restore RobloxPlayerBeta.exe and reopen: recovery succeeds, CustomFont.ttf is removed,
        // BuilderSans.json is restored, and external ArrowCursor.png is preserved.
        std::fs::write(&exe_a, exe_bytes).unwrap();
        let recovered_engine =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        recovered_engine
            .set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert!(!pending_marker.exists());
        assert!(!custom_font_a.exists());
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder);
        assert_eq!(std::fs::read(&arrow_a).unwrap(), external_arrow);

        drop(recovered_engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    #[test]
    fn cross_version_reset_and_disable_sync_restore_all_versions_and_handle_unavailable_installations()
     {
        let data_dir =
            std::env::temp_dir().join(format!("cust-xver-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-xver-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-xver-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_rich_roblox_dir(&versions_dir, "version-a");
        let ver_b = create_rich_roblox_dir(&versions_dir, "version-b");
        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let arrow_b = ver_b.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let builder_a = ver_a.join("content/fonts/families/BuilderSans.json");
        let builder_b = ver_b.join("content/fonts/families/BuilderSans.json");
        let font_a = ver_a.join("content/fonts/CustomFont.ttf");
        let font_b = ver_b.join("content/fonts/CustomFont.ttf");
        let orig_arrow_a = std::fs::read(&arrow_a).unwrap();
        let orig_arrow_b = std::fs::read(&arrow_b).unwrap();
        let orig_builder_a = std::fs::read(&builder_a).unwrap();
        let orig_builder_b = std::fs::read(&builder_b).unwrap();

        let custom_png_path = import_dir.join("custom-arrow.png");
        let custom_arrow = make_png(32, 32, [10, 200, 30, 255]);
        std::fs::write(&custom_png_path, &custom_arrow).unwrap();

        let custom_font_path = import_dir.join("custom.ttf");
        std::fs::write(&custom_font_path, make_sfnt_ttf("CrossVerFont")).unwrap();

        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        let imp_cursor = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let imp_font = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "font_custom".into(),
                path: custom_font_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let slots = BTreeMap::from([
            ("cursor_arrow".into(), imp_cursor.asset),
            ("font_custom".into(), imp_font.asset),
        ]);

        // 1. Apply customization in version-a.
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        let v1 = engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: slots.clone(),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_arrow);
        assert!(font_a.is_file());

        // 2. Activate version-b and synchronize.
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_b).unwrap(), custom_arrow);
        assert!(font_b.is_file());

        // 3. Reset from version-b.
        let reset_view = engine.reset_customization().unwrap();
        assert_eq!(
            reset_view.sync_status.kind,
            crate::customization::CustomizationSyncStatusKind::Applied
        );
        assert!(reset_view.sync_status.unresolved_versions.is_empty());

        // 4. Verify restoration for BOTH installed versions.
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow_a);
        assert_eq!(std::fs::read(&arrow_b).unwrap(), orig_arrow_b);
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder_a);
        assert_eq!(std::fs::read(&builder_b).unwrap(), orig_builder_b);
        assert!(!font_a.exists());
        assert!(!font_b.exists());

        // 5. Reactivate version-a and confirm stale customization is not retained.
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow_a);
        assert!(!font_a.exists());

        // Now repeat 1-5 for Disable Sync (`sync_enabled = false`), plus unavailable version-a handling:
        let _ = v1;
        let rev = engine.customization_view().revision;
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: slots.clone(),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(rev),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_arrow);
        assert_eq!(std::fs::read(&arrow_b).unwrap(), custom_arrow);

        // Temporarily make version-a unavailable while disabling sync from version-b.
        let exe_a = ver_a.join("RobloxPlayerBeta.exe");
        let exe_a_bytes = std::fs::read(&exe_a).unwrap();
        std::fs::remove_file(&exe_a).unwrap();

        let rev2 = engine.customization_view().revision;
        let disabled_view = engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: false,
                slots,
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(rev2),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        // version-b is restored, but version-a is unavailable so restoration is NOT reported complete.
        assert_eq!(std::fs::read(&arrow_b).unwrap(), orig_arrow_b);
        assert!(!font_b.exists());
        assert_eq!(
            disabled_view.sync_status.kind,
            crate::customization::CustomizationSyncStatusKind::CleanupPending
        );
        assert_eq!(
            disabled_view.sync_status.unresolved_versions,
            vec!["version-a".to_string()]
        );

        // Restore version-a availability, reactivate version-a, and verify pre-launch reconciliation cleans it up.
        std::fs::write(&exe_a, exe_a_bytes).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow_a);
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder_a);
        assert!(!font_a.exists());
        let final_view = engine.customization_view();
        assert_eq!(
            final_view.sync_status.kind,
            crate::customization::CustomizationSyncStatusKind::SyncDisabled
        );
        assert!(final_view.sync_status.unresolved_versions.is_empty());

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    #[test]
    fn missing_or_corrupted_original_backups_block_sync_and_reset_without_overwriting() {
        let data_dir = std::env::temp_dir().join(format!("cust-orig-eng-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-orig-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-orig-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_roblox_dir(&versions_dir, "version-a");
        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");

        let custom_png_1 = import_dir.join("cursor1.png");
        let custom_bytes_1 = make_png(32, 32, [10, 200, 30, 255]);
        std::fs::write(&custom_png_1, &custom_bytes_1).unwrap();

        let custom_png_2 = import_dir.join("cursor2.png");
        let custom_bytes_2 = make_png(32, 32, [200, 20, 30, 255]);
        std::fs::write(&custom_png_2, &custom_bytes_2).unwrap();

        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

        let imp1 = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_1.to_string_lossy().into_owned(),
            })
            .unwrap();
        let imp2 = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_2.to_string_lossy().into_owned(),
            })
            .unwrap();

        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imp1.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_bytes_1);

        // Delete the original backup file; subsequent save, disable, and reset must fail
        // and must never replace the missing backup with custom_bytes_1.
        let install_id = crate::roblox_install::installation_key(
            crate::roblox_install::InstallRootKind::Official,
            &versions_dir,
            "version-a",
        );
        let orig_backup = OriginalsStore::new(&data_dir)
            .backup_file_path(
                &install_id,
                "content/textures/Cursors/KeyboardMouse/ArrowCursor.png",
            )
            .unwrap();
        std::fs::remove_file(&orig_backup).unwrap();

        assert!(
            engine
                .save_customization(SaveCustomizationRequest {
                    sync_enabled: true,
                    slots: BTreeMap::from([("cursor_arrow".into(), imp2.asset)]),
                    font_mapping: FontMappingConfig::default(),
                    expected_revision: Some(1),
                    conflict_policy: CustomizationConflictPolicy::RequireClean,
                })
                .is_err()
        );
        assert!(engine.reset_customization().is_err());
        assert!(!orig_backup.exists());

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    #[test]
    fn recovery_finalizes_already_committed_tx_and_retains_on_inprocess_rollback_failure() {
        let data_dir =
            std::env::temp_dir().join(format!("cust-rec2-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-rec2-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-rec2-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_rich_roblox_dir(&versions_dir, "version-a");
        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let orig_arrow = std::fs::read(&arrow_a).unwrap();

        let custom_png_path = import_dir.join("custom-arrow.png");
        let custom_arrow = make_png(32, 32, [15, 25, 210, 255]);
        std::fs::write(&custom_png_path, &custom_arrow).unwrap();

        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

        let imp_cursor = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();

        // 1. In-process DB save failure + injected rollback failure retains pending-sync.json
        //    with recovery error, and subsequent Engine::open recovers cleanly.
        engine.fail_next_database_save_for_test();
        crate::customization::sync::inject_next_customization_rollback_failure();
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imp_cursor.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap_err();
        let pending_marker = PendingSyncMarker::new(&data_dir);
        assert!(pending_marker.exists());
        assert!(
            engine
                .customization_view()
                .sync_status
                .recovery_error
                .is_some()
        );
        drop(engine);

        let recovered =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        recovered.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert!(!pending_marker.exists());
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow);

        // 2. Crash AFTER DB commit before pending.clear(): startup recovery sees matching
        //    target_state_sha256, keeps committed custom files on disk, and clears pending-sync.json.
        recovered
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imp_cursor.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        let committed_saved = recovered
            .0
            .state
            .lock()
            .unwrap()
            .database
            .customization
            .clone();
        let target_fp = crate::customization::saved_state_fingerprint(&committed_saved);
        pending_marker
            .begin_transaction(
                "save",
                &versions_dir,
                0,
                Some(committed_saved.revision),
                target_fp,
                vec![(
                    "version-a".into(),
                    vec![(
                        "content/textures/Cursors/KeyboardMouse/ArrowCursor.png".into(),
                        Some(orig_arrow),
                        Some(crate::fastflags::sha256_hex(&custom_arrow)),
                    )],
                )],
            )
            .unwrap();
        drop(recovered);

        let reopened =
            Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        reopened.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert!(!pending_marker.exists());
        assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_arrow);

        drop(reopened);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    #[test]
    fn cross_version_reset_preserves_external_and_reconciles_stale_reactivated_version() {
        let data_dir =
            std::env::temp_dir().join(format!("cust-xver2-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("cust-xver2-ver-{}", uuid::Uuid::new_v4()));
        let import_dir =
            std::env::temp_dir().join(format!("cust-xver2-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&import_dir).unwrap();

        let ver_a = create_rich_roblox_dir(&versions_dir, "version-a");
        let ver_b = create_rich_roblox_dir(&versions_dir, "version-b");
        std::fs::create_dir_all(ver_a.join("content/sounds")).unwrap();
        std::fs::create_dir_all(ver_b.join("content/sounds")).unwrap();

        let arrow_a = ver_a.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let arrow_b = ver_b.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let builder_a = ver_a.join("content/fonts/families/BuilderSans.json");
        let font_a = ver_a.join("content/fonts/CustomFont.ttf");
        let jump_a = ver_a.join("content/sounds/action_jump.mp3");
        let orig_arrow_a = std::fs::read(&arrow_a).unwrap();
        let orig_arrow_b = std::fs::read(&arrow_b).unwrap();
        let orig_builder_a = std::fs::read(&builder_a).unwrap();

        let custom_png_path = import_dir.join("custom-arrow.png");
        let custom_arrow = make_png(32, 32, [10, 200, 30, 255]);
        std::fs::write(&custom_png_path, &custom_arrow).unwrap();

        let custom_font_path = import_dir.join("custom.ttf");
        std::fs::write(&custom_font_path, make_sfnt_ttf("StaleTestFont")).unwrap();

        let custom_mp3_path = import_dir.join("jump.mp3");
        let mut mp3_bytes = vec![0xFFu8, 0xFB, 0x90, 0x00];
        mp3_bytes.resize(417 * 4, 0x55);
        std::fs::write(&custom_mp3_path, &mp3_bytes).unwrap();

        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        let imp_cursor = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let imp_font = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "font_custom".into(),
                path: custom_font_path.to_string_lossy().into_owned(),
            })
            .unwrap();

        // 1. Apply cursor_arrow + font_custom in version-a.
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([
                    ("cursor_arrow".into(), imp_cursor.asset.clone()),
                    ("font_custom".into(), imp_font.asset.clone()),
                ]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();

        // 2. Activate version-b and change slots to sound_jump only (removing cursor_arrow & font_custom).
        let imp_jump = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "sound_jump".into(),
                path: custom_mp3_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("sound_jump".into(), imp_jump.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(1),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();

        // 3. Reactivate version-a: status must detect stale customization and launch sync must reconcile it.
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));
        assert_eq!(
            engine.customization_view().sync_status.kind,
            crate::customization::CustomizationSyncStatusKind::VersionUpdateDetected
        );
        engine.sync_customization_before_launch();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_arrow_a);
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder_a);
        assert!(!font_a.exists());
        assert_eq!(std::fs::read(&jump_a).unwrap(), mp3_bytes);

        // 4. Now re-import and apply cursor_arrow + font_custom to both version-a and version-b,
        //    externally edit version-a ArrowCursor.png, then Reset from version-b: external
        //    ArrowCursor.png is preserved while version-a CustomFont.ttf/BuilderSans.json and version-b are restored.
        let imp_cursor_2 = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_png_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let imp_font_2 = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "font_custom".into(),
                path: custom_font_path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let rev = engine.customization_view().revision;
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([
                    ("cursor_arrow".into(), imp_cursor_2.asset),
                    ("font_custom".into(), imp_font_2.asset),
                ]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(rev),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));
        engine.sync_customization_before_launch();

        let external_a = make_png(8, 8, [77, 88, 99, 255]);
        std::fs::write(&arrow_a, &external_a).unwrap();

        engine.reset_customization().unwrap();
        assert_eq!(std::fs::read(&arrow_a).unwrap(), external_a);
        assert_eq!(std::fs::read(&builder_a).unwrap(), orig_builder_a);
        assert!(!font_a.exists());
        assert_eq!(std::fs::read(&arrow_b).unwrap(), orig_arrow_b);

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
        std::fs::remove_dir_all(import_dir).unwrap();
    }

    #[test]
    fn customization_status_surfaces_protocol_target_mismatch() {
        let root = std::env::temp_dir().join(format!("cust-mismatch-{}", uuid::Uuid::new_v4()));
        let ver_a = root.join("version-a");
        std::fs::create_dir_all(&ver_a).unwrap();
        std::fs::write(ver_a.join("RobloxPlayerBeta.exe"), b"player").unwrap();

        let proto = crate::roblox_install::ProtocolHandlerInfo {
            kind: crate::roblox_install::ProtocolHandlerKind::ExternalBootstrapper,
            exe_path: Some(r"C:\Example\ExampleStrap.exe".into()),
            target_version: None,
            versions_root: None,
        };
        let install = crate::roblox_install::discover_installations_with_protocol(
            &root,
            Some("version-a"),
            Some(&proto),
        );
        let mut saved = SavedCustomization {
            sync_enabled: true,
            ..Default::default()
        };
        saved.slots.insert(
            "cursor_arrow".into(),
            ManagedAssetRecord {
                slot_id: "cursor_arrow".into(),
                display_name: "Custom".into(),
                storage_file: "cursor_arrow.png".into(),
                sha256: "a".repeat(64),
                extension: "png".into(),
                size_bytes: 100,
                imported_at: chrono::Utc::now(),
                preview: crate::customization::AssetPreviewMeta::Image {
                    width: 64,
                    height: 64,
                    source_format: "png".into(),
                },
                warnings: Vec::new(),
            },
        );
        let pending = PendingSyncMarker::new(&root);
        let status = inspect_customization_status(&root, &install, &saved, &pending, 0);
        assert_eq!(
            status.kind,
            crate::customization::CustomizationSyncStatusKind::InstallationMismatch
        );
        assert!(status.message.contains("ExampleStrap.exe"));

        std::fs::remove_dir_all(root).unwrap();
    }
}
