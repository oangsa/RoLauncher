//! Engine integration for cosmetic Roblox client customization and safe sync.

use super::Engine;
use super::fastflags::RobloxInstallationView;
use crate::customization::{
    AssetStore, CustomizationBackupStore, CustomizationBackupSummary, CustomizationConflictPolicy,
    CustomizationRollback, CustomizationSyncStatus, FontMappingConfig, InstalledFontFamily,
    ManagedAssetRecord, OriginalsStore, PendingSyncMarker, SavedCustomization, SlotCatalogView,
    catalog_views, collect_candidate_paths, discover_installed_font_families, export_overlay_zip,
    export_rolauncher_package, import_rolauncher_package, inspect_customization_status,
    read_default_cursor_preview, synchronize_customization, validate_asset_file,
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

    fn commit_customization_or_rollback(
        &self,
        rollback: Option<&CustomizationRollback>,
        edit: impl FnOnce(&mut super::State) -> Result<(), String>,
    ) -> Result<(), String> {
        match self.transaction(edit) {
            Ok(()) => Ok(()),
            Err(persist_err) => {
                if let Some(snapshot) = rollback
                    && let Err(rollback_err) = snapshot.restore()
                {
                    self.0.journal.record(
                        "customization_disk_rollback_failed",
                        serde_json::json!({
                            "persist_error": persist_err,
                            "rollback_error": rollback_err.to_string(),
                        }),
                    );
                    return Err(format!(
                        "{persist_err}; failed to restore Roblox customization files: {rollback_err}"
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
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, originals, backups, pending) = self.customization_stores();

        // Validate all referenced managed assets exist and pass SHA-256 verification before any changes.
        for (slot_id, record) in &req.slots {
            if record.slot_id != *slot_id {
                return Err("Mismatched customization slot ID.".into());
            }
            assets.read_verified(record)?;
        }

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
            next.slots = req.slots;
            next.font_mapping = req.font_mapping;
            next.revision = current.revision.saturating_add(1);
            (current.clone(), next)
        };

        let rollback = if let Some(root) = root_opt.as_ref() {
            let paths = collect_candidate_paths(
                root,
                &install,
                &assets,
                &originals,
                &current_saved,
                &next_saved,
            )
            .map_err(|e| e.to_string())?;
            CustomizationRollback::capture_for_paths(root, &install, &paths)
                .map_err(|e| e.to_string())?
        } else {
            None
        };

        if let Some(root) = root_opt.as_ref() {
            pending.mark(install.active_version.as_deref().unwrap_or("none"))?;
            let sync_res = synchronize_customization(
                root,
                &install,
                &assets,
                &originals,
                &backups,
                &current_saved,
                &mut next_saved,
                req.conflict_policy,
                rollback.as_ref(),
            );
            if let Err(err) = sync_res {
                pending.clear();
                return Err(err.to_string());
            }
        } else if next_saved.sync_enabled {
            return Err(
                "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                    .to_string(),
            );
        }

        let commit_res = self.commit_customization_or_rollback(rollback.as_ref(), |s| {
            if let Some(expected) = req.expected_revision
                && expected != s.database.customization.revision
            {
                return Err(
                    "Customization settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            s.database.customization = next_saved.clone();
            Ok(())
        });
        pending.clear();
        commit_res?;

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
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, originals, backups, pending) = self.customization_stores();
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

        let rollback = if let Some(root) = root_opt.as_ref() {
            let paths =
                collect_candidate_paths(root, &install, &assets, &originals, &current, &next_saved)
                    .map_err(|e| e.to_string())?;
            CustomizationRollback::capture_for_paths(root, &install, &paths)
                .map_err(|e| e.to_string())?
        } else {
            None
        };

        if let Some(root) = root_opt.as_ref() {
            pending.mark(install.active_version.as_deref().unwrap_or("none"))?;
            let sync_res = synchronize_customization(
                root,
                &install,
                &assets,
                &originals,
                &backups,
                &current,
                &mut next_saved,
                CustomizationConflictPolicy::RequireClean,
                rollback.as_ref(),
            );
            if let Err(err) = sync_res {
                pending.clear();
                return Err(err.to_string());
            }
        }

        let commit_res = self.commit_customization_or_rollback(rollback.as_ref(), |s| {
            s.database.customization = next_saved.clone();
            Ok(())
        });
        pending.clear();
        commit_res?;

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
        let (root_opt, install) = self.discover_fastflag_installations();
        let (assets, originals, backups, pending) = self.customization_stores();
        let record = backups.read(name)?;

        for asset in record.slots.values() {
            assets.read_verified(asset)?;
        }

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
        next_saved.slots = record.slots;
        next_saved.font_mapping = record.font_mapping;
        next_saved.revision = next_saved.revision.saturating_add(1);

        let rollback = if let Some(root) = root_opt.as_ref() {
            let paths =
                collect_candidate_paths(root, &install, &assets, &originals, &current, &next_saved)
                    .map_err(|e| e.to_string())?;
            CustomizationRollback::capture_for_paths(root, &install, &paths)
                .map_err(|e| e.to_string())?
        } else {
            None
        };

        if let Some(root) = root_opt.as_ref() {
            pending.mark(install.active_version.as_deref().unwrap_or("none"))?;
            let sync_res = synchronize_customization(
                root,
                &install,
                &assets,
                &originals,
                &backups,
                &current,
                &mut next_saved,
                CustomizationConflictPolicy::BackupAndApply,
                rollback.as_ref(),
            );
            if let Err(err) = sync_res {
                pending.clear();
                return Err(err.to_string());
            }
        }

        let commit_res = self.commit_customization_or_rollback(rollback.as_ref(), |s| {
            s.database.customization = next_saved.clone();
            Ok(())
        });
        pending.clear();
        commit_res?;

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
        if let Some(slots) = req.slots {
            saved.slots = slots;
        }
        if let Some(mapping) = req.font_mapping {
            saved.font_mapping = mapping;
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

    /// Best-effort pre-launch sync when Roblox updated to a new `version-*` directory.
    /// Never blocks or fails account launches if sync is disabled, clean, or encounters an error.
    pub(crate) fn sync_customization_before_launch(&self) {
        let Ok(_guard) = self.0.customization_sync_lock.try_lock() else {
            return;
        };
        let current = self.0.state.lock().unwrap().database.customization.clone();
        if !current.sync_enabled || current.slots.is_empty() {
            return;
        }
        let (Some(root), install) = self.discover_fastflag_installations() else {
            return;
        };
        let Some(active_ver) = install.active_version.as_deref() else {
            return;
        };
        if current.applied_versions.contains_key(active_ver) {
            return;
        }
        let (assets, originals, backups, pending) = self.customization_stores();
        let mut next_saved = current.clone();
        let Ok(paths) =
            collect_candidate_paths(&root, &install, &assets, &originals, &current, &next_saved)
        else {
            return;
        };
        let Ok(rollback) = CustomizationRollback::capture_for_paths(&root, &install, &paths) else {
            return;
        };

        if pending.mark(active_ver).is_err() {
            return;
        }
        let sync_res = synchronize_customization(
            &root,
            &install,
            &assets,
            &originals,
            &backups,
            &current,
            &mut next_saved,
            CustomizationConflictPolicy::RequireClean,
            rollback.as_ref(),
        );
        match sync_res {
            Ok(()) => {
                let commit_res = self.commit_customization_or_rollback(rollback.as_ref(), |s| {
                    s.database.customization = next_saved.clone();
                    Ok(())
                });
                pending.clear();
                match commit_res {
                    Ok(()) => {
                        self.0.journal.record(
                            "customization_launch_synced",
                            serde_json::json!({
                                "slot_count": next_saved.slots.len(),
                            }),
                        );
                    }
                    Err(err) => {
                        self.0.journal.record(
                            "customization_launch_sync_skipped",
                            serde_json::json!({ "reason": err }),
                        );
                    }
                }
            }
            Err(err) => {
                pending.clear();
                self.0.journal.record(
                    "customization_launch_sync_skipped",
                    serde_json::json!({ "reason": err.to_string() }),
                );
            }
        }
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
        engine.set_fastflag_test_override(versions_dir.clone(), Some("version-a".into()));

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
        engine.set_fastflag_test_override(versions_dir.clone(), Some("version-b".into()));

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
}
