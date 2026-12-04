//! Engine integration for allowlist-aware FastFlag management and safe ClientSettings sync.

use super::Engine;
use crate::fastflags::{
    CatalogEntryView, ClientSettingsRollback, ConflictPolicy, FastFlagBackupStore,
    FastFlagBackupSummary, FastFlagSyncStatus, GraphicsPresets, ImportInspection,
    RobloxInstallationReport, SavedFastFlags, SelectionReason, ValidationIssue, catalog_views,
    discover_installations_in, format_flags_json, inspect_import_json, inspect_sync_status,
    read_active_client_settings_raw, read_registry_player_version, restore_raw_disk_snapshot,
    synchronize_client_settings, validate_flags_strict,
};
use crate::platform;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RobloxInstallationView {
    pub installed_versions: Vec<String>,
    pub active_version: Option<String>,
    pub selection_reason: SelectionReason,
    pub client_settings_relative_path: Option<String>,
    pub client_settings_exists: bool,
}

impl From<&RobloxInstallationReport> for RobloxInstallationView {
    fn from(report: &RobloxInstallationReport) -> Self {
        Self {
            installed_versions: report.installed_versions.clone(),
            active_version: report.active_version.clone(),
            selection_reason: report.selection_reason,
            client_settings_relative_path: report.client_settings_relative_path.clone(),
            client_settings_exists: report.client_settings_exists,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FastFlagsView {
    pub sync_enabled: bool,
    pub flags: BTreeMap<String, String>,
    pub formatted_json: String,
    pub revision: u64,
    pub presets: GraphicsPresets,
    pub catalog: Vec<CatalogEntryView>,
    pub installation: RobloxInstallationView,
    pub sync_status: FastFlagSyncStatus,
    pub backups: Vec<FastFlagBackupSummary>,
    pub last_applied_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FastFlagsValidateRequest {
    pub json: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportValidationResponse {
    pub valid: bool,
    pub inspection: Option<ImportInspection>,
    pub formatted_supported_json: String,
    pub errors: Vec<ValidationIssue>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SaveFastFlagsRequest {
    pub sync_enabled: bool,
    pub flags: BTreeMap<String, String>,
    pub expected_revision: Option<u64>,
    #[serde(default)]
    pub conflict_policy: ConflictPolicy,
}

impl Engine {
    #[cfg(test)]
    pub fn set_fastflag_test_override(
        &self,
        versions_root: PathBuf,
        registry_hint: Option<String>,
    ) {
        *self.0.fastflag_test_override.lock().unwrap() = Some((versions_root, registry_hint));
    }

    #[cfg(test)]
    pub fn set_running_players_for_test(&mut self, count: usize) {
        let inner = std::sync::Arc::get_mut(&mut self.0)
            .expect("set_running_players_for_test requires exclusive Engine handle");
        inner.discovery_hook = Some(std::sync::Arc::new(move || {
            let players = (0..count)
                .map(|idx| platform::Player {
                    pid: 20000 + idx as u32,
                    creation_time: format!("test-start-{idx}"),
                    tracker: format!("test-tracker-{idx}"),
                })
                .collect();
            let mut scan = platform::ProcessScan::default();
            scan.players = players;
            Ok(scan)
        }));
    }

    #[cfg(test)]
    pub fn fail_next_database_save_for_test(&self) {
        self.0
            .store
            .fail_next_save
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn fail_next_fastflag_backup_for_test(&self) {
        self.0
            .fail_next_fastflag_backup
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn fastflag_backup_store(&self) -> FastFlagBackupStore {
        let store = FastFlagBackupStore::new(&self.0.store.directory);
        #[cfg(test)]
        let store = store.with_fail_next_create(self.0.fail_next_fastflag_backup.clone());
        store
    }

    fn commit_fastflags_or_rollback(
        &self,
        rollback: Option<&ClientSettingsRollback>,
        edit: impl FnOnce(&mut super::State) -> Result<(), String>,
    ) -> Result<(), String> {
        match self.transaction(edit) {
            Ok(()) => Ok(()),
            Err(persist_err) => {
                if let Some(snapshot) = rollback
                    && let Err(rollback_err) = snapshot.restore()
                {
                    self.0.journal.record(
                        "fastflags_disk_rollback_failed",
                        serde_json::json!({
                            "persist_error": persist_err,
                            "rollback_error": rollback_err.to_string(),
                        }),
                    );
                    return Err(format!(
                        "{persist_err}; failed to restore ClientAppSettings.json: {rollback_err}"
                    ));
                }
                Err(persist_err)
            }
        }
    }

    pub(super) fn fastflag_versions_root_and_hint(&self) -> (Option<PathBuf>, Option<String>) {
        #[cfg(test)]
        if let Some((root, hint)) = self.0.fastflag_test_override.lock().unwrap().clone() {
            return (Some(root), hint);
        }
        let root = std::env::var_os("LOCALAPPDATA")
            .map(|local| PathBuf::from(local).join("Roblox").join("Versions"));
        (root, read_registry_player_version())
    }

    pub(super) fn discover_fastflag_installations(
        &self,
    ) -> (Option<PathBuf>, RobloxInstallationReport) {
        let (root_opt, hint) = self.fastflag_versions_root_and_hint();
        match root_opt {
            Some(root) => {
                let report = discover_installations_in(&root, hint.as_deref());
                (Some(root), report)
            }
            None => (
                None,
                RobloxInstallationReport {
                    installed_versions: Vec::new(),
                    active_version: None,
                    selection_reason: SelectionReason::None,
                    active_version_dir: None,
                    client_settings_relative_path: None,
                    client_settings_exists: false,
                },
            ),
        }
    }

    pub(super) fn running_roblox_count(&self) -> usize {
        #[cfg(test)]
        if let Some(hook) = &self.0.discovery_hook {
            return hook().map(|scan| scan.players.len()).unwrap_or(0);
        }
        platform::players().map(|p| p.len()).unwrap_or(0)
    }

    fn build_fastflags_view(
        &self,
        saved: &SavedFastFlags,
        versions_root: Option<&PathBuf>,
        install: &RobloxInstallationReport,
    ) -> FastFlagsView {
        let backups = self.fastflag_backup_store().list().unwrap_or_default();
        let running_count = self.running_roblox_count();
        let sync_status = match versions_root {
            Some(root) => inspect_sync_status(root, install, saved, running_count),
            None => inspect_sync_status(std::path::Path::new(""), install, saved, running_count),
        };
        FastFlagsView {
            sync_enabled: saved.sync_enabled,
            flags: saved.flags.clone(),
            formatted_json: format_flags_json(&saved.flags),
            revision: saved.revision,
            presets: GraphicsPresets::from_flags(&saved.flags),
            catalog: catalog_views(),
            installation: RobloxInstallationView::from(install),
            sync_status,
            backups,
            last_applied_version: saved.last_applied_version.clone(),
        }
    }

    pub fn fastflags_view(&self) -> FastFlagsView {
        let _guard = self.0.fastflag_sync_lock.lock().unwrap();
        let saved = self.0.state.lock().unwrap().database.fastflags.clone();
        let (root_opt, install) = self.discover_fastflag_installations();
        self.build_fastflags_view(&saved, root_opt.as_ref(), &install)
    }

    pub fn validate_fastflags_input(
        &self,
        req: FastFlagsValidateRequest,
    ) -> ImportValidationResponse {
        match inspect_import_json(&req.json) {
            Ok(inspection) => {
                let valid = inspection.is_strictly_valid();
                let formatted = format_flags_json(&inspection.supported);
                let errors = inspection.issues.clone();
                ImportValidationResponse {
                    valid,
                    inspection: Some(inspection),
                    formatted_supported_json: formatted,
                    errors,
                }
            }
            Err(errors) => ImportValidationResponse {
                valid: false,
                inspection: None,
                formatted_supported_json: "{}".to_string(),
                errors,
            },
        }
    }

    pub fn save_fastflags(&self, req: SaveFastFlagsRequest) -> Result<FastFlagsView, String> {
        let (normalized_flags, _warnings) =
            validate_flags_strict(&req.flags).map_err(|issues| {
                issues
                    .into_iter()
                    .map(|i| i.message)
                    .collect::<Vec<_>>()
                    .join(" ")
            })?;

        let _sync_guard = self.0.fastflag_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let backups = self.fastflag_backup_store();

        let (current_saved, mut next_saved) = {
            let state = self.0.state.lock().unwrap();
            let current = &state.database.fastflags;
            if let Some(expected) = req.expected_revision
                && expected != current.revision
            {
                return Err(
                    "FastFlag settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            let mut next = current.clone();
            next.sync_enabled = req.sync_enabled;
            next.flags = normalized_flags;
            next.revision = current.revision.saturating_add(1);
            (current.clone(), next)
        };

        let rollback = root_opt
            .as_deref()
            .map(|root| ClientSettingsRollback::capture(root, &install))
            .transpose()
            .map_err(|e| e.to_string())?
            .flatten();

        let previous_bytes = rollback
            .as_ref()
            .and_then(ClientSettingsRollback::previous_bytes);
        let core_will_back_up = next_saved.sync_enabled
            && previous_bytes.is_some_and(|bytes| {
                current_saved.last_applied_version != install.active_version
                    || current_saved.last_applied_sha256.as_deref()
                        != Some(&crate::fastflags::sha256_hex(bytes))
            });
        if !core_will_back_up
            && (current_saved.flags != next_saved.flags
                || current_saved.sync_enabled != next_saved.sync_enabled)
        {
            let touches_disk = current_saved.sync_enabled || next_saved.sync_enabled;
            backups.create(
                "pre_save",
                &current_saved,
                install.active_version.as_deref().filter(|_| touches_disk),
                previous_bytes.filter(|_| touches_disk),
            )?;
        }

        if let Some(root) = root_opt.as_ref() {
            synchronize_client_settings(
                root,
                &install,
                &backups,
                &current_saved,
                &mut next_saved,
                req.conflict_policy,
            )
            .map_err(|e| e.to_string())?;
        } else if next_saved.sync_enabled {
            return Err(
                "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                    .to_string(),
            );
        }

        self.commit_fastflags_or_rollback(rollback.as_ref(), |s| {
            if let Some(expected) = req.expected_revision
                && expected != s.database.fastflags.revision
            {
                return Err(
                    "FastFlag settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            s.database.fastflags = next_saved.clone();
            Ok(())
        })?;

        self.0.journal.record(
            "fastflags_updated",
            serde_json::json!({
                "sync_enabled": next_saved.sync_enabled,
                "flag_count": next_saved.flags.len(),
                "revision": next_saved.revision,
                "has_active_install": install.active_version.is_some(),
            }),
        );

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_fastflags_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    pub fn reset_fastflags(&self) -> Result<FastFlagsView, String> {
        let _sync_guard = self.0.fastflag_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let backups = self.fastflag_backup_store();

        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        let rollback = root_opt
            .as_deref()
            .map(|root| ClientSettingsRollback::capture(root, &install))
            .transpose()
            .map_err(|e| e.to_string())?
            .flatten();

        if !current.flags.is_empty() || !current.managed_keys_on_disk.is_empty() {
            backups
                .create(
                    "pre_reset",
                    &current,
                    install.active_version.as_deref(),
                    rollback.as_ref().and_then(|r| r.previous_bytes()),
                )
                .map_err(|err| format!("Unable to create pre-reset FastFlag backup: {err}"))?;
        }

        let mut next_saved = current.clone();
        next_saved.flags.clear();
        next_saved.revision = next_saved.revision.saturating_add(1);

        if let Some(root) = root_opt.as_ref() {
            synchronize_client_settings(
                root,
                &install,
                &backups,
                &current,
                &mut next_saved,
                ConflictPolicy::BackupAndMerge,
            )
            .map_err(|e| e.to_string())?;
        }

        self.commit_fastflags_or_rollback(rollback.as_ref(), |s| {
            s.database.fastflags = next_saved.clone();
            Ok(())
        })?;

        self.0.journal.record(
            "fastflags_reset",
            serde_json::json!({
                "sync_enabled": next_saved.sync_enabled,
                "revision": next_saved.revision,
            }),
        );

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_fastflags_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    pub fn import_external_fastflags(&self) -> Result<ImportValidationResponse, String> {
        let _sync_guard = self.0.fastflag_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let Some(root) = root_opt.as_ref() else {
            return Err("No Roblox Player installation found.".to_string());
        };
        let Some(bytes) =
            read_active_client_settings_raw(root, &install).map_err(|e| e.to_string())?
        else {
            return Err(
                "No ClientAppSettings.json exists in the active Roblox Player folder.".to_string(),
            );
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| "Existing ClientAppSettings.json is not valid UTF-8.".to_string())?;
        Ok(self.validate_fastflags_input(FastFlagsValidateRequest { json: text }))
    }

    pub fn create_fastflag_backup(&self) -> Result<FastFlagsView, String> {
        let _sync_guard = self.0.fastflag_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let backups = self.fastflag_backup_store();
        let saved = self.0.state.lock().unwrap().database.fastflags.clone();
        let disk_raw = root_opt.as_ref().and_then(|root| {
            read_active_client_settings_raw(root, &install)
                .ok()
                .flatten()
        });
        backups.create(
            "manual",
            &saved,
            install.active_version.as_deref(),
            disk_raw.as_deref(),
        )?;
        Ok(self.build_fastflags_view(&saved, root_opt.as_ref(), &install))
    }

    pub fn restore_fastflag_backup(&self, name: &str) -> Result<FastFlagsView, String> {
        let _sync_guard = self.0.fastflag_sync_lock.lock().unwrap();
        let (root_opt, install) = self.discover_fastflag_installations();
        let backups = self.fastflag_backup_store();
        let record = backups.read(name)?;
        let (normalized_flags, _) =
            validate_flags_strict(&record.rolauncher_flags).map_err(|issues| {
                issues
                    .into_iter()
                    .map(|i| i.message)
                    .collect::<Vec<_>>()
                    .join(" ")
            })?;

        let raw_bytes = record
            .disk_raw_base64
            .as_deref()
            .map(|encoded| {
                STANDARD
                    .decode(encoded)
                    .map_err(|_| "Backed-up disk snapshot is corrupted.".to_string())
            })
            .transpose()?;

        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        let rollback = root_opt
            .as_deref()
            .map(|root| ClientSettingsRollback::capture(root, &install))
            .transpose()
            .map_err(|e| e.to_string())?
            .flatten();

        backups
            .create(
                "pre_restore",
                &current,
                install.active_version.as_deref(),
                rollback.as_ref().and_then(|r| r.previous_bytes()),
            )
            .map_err(|err| format!("Unable to create pre-restore FastFlag backup: {err}"))?;

        let mut next_saved = current.clone();
        next_saved.flags = normalized_flags;
        next_saved.sync_enabled = record.sync_enabled;
        next_saved.revision = next_saved.revision.saturating_add(1);

        if let Some(root) = root_opt.as_ref() {
            if !next_saved.sync_enabled
                && raw_bytes.is_some()
                && record.disk_version == install.active_version
            {
                restore_raw_disk_snapshot(root, &install, raw_bytes.as_deref().unwrap())
                    .map_err(|e| e.to_string())?;
                next_saved.last_applied_sha256 = None;
                next_saved.last_applied_version = None;
                next_saved.managed_keys_on_disk.clear();
                next_saved.last_applied_at = None;
            } else if next_saved.sync_enabled
                || (current.last_applied_version == install.active_version
                    && !current.managed_keys_on_disk.is_empty())
            {
                synchronize_client_settings(
                    root,
                    &install,
                    &backups,
                    &current,
                    &mut next_saved,
                    ConflictPolicy::BackupAndMerge,
                )
                .map_err(|e| e.to_string())?;
            } else if !next_saved.sync_enabled {
                next_saved.last_applied_sha256 = None;
                next_saved.last_applied_version = None;
                next_saved.managed_keys_on_disk.clear();
                next_saved.last_applied_at = None;
            }
        }

        self.commit_fastflags_or_rollback(rollback.as_ref(), |s| {
            s.database.fastflags = next_saved.clone();
            Ok(())
        })?;

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_fastflags_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    #[cfg(test)]
    pub(crate) fn sync_fastflags_before_launch(&self) {
        let _guard = self.0.fastflag_sync_lock.lock().unwrap();
        let _ = self.sync_fastflags_before_launch_locked();
    }

    /// Check the existing settings or sync a new Roblox installation.
    /// The caller keeps the lock through protocol dispatch.
    pub(super) fn sync_fastflags_before_launch_locked(&self) -> Result<(), &'static str> {
        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        if !current.sync_enabled || current.flags.is_empty() {
            return Ok(());
        }
        let (root, install) = self.discover_fastflag_installations();
        let (Some(root), Some(active_ver)) = (root, install.active_version.as_deref()) else {
            return Err("active_player_installation_unavailable");
        };
        if current.last_applied_version.as_deref() == Some(active_ver) {
            use crate::fastflags::SyncStatusKind;
            return match inspect_sync_status(&root, &install, &current, 0).kind {
                SyncStatusKind::Applied => Ok(()),
                SyncStatusKind::MalformedExternalJson => Err("malformed_external_configuration"),
                _ => Err("external_configuration"),
            };
        }
        let backups = self.fastflag_backup_store();
        let rollback = ClientSettingsRollback::capture(&root, &install)
            .map_err(|_| "configuration_snapshot_failed")?;
        let mut next_saved = current.clone();
        synchronize_client_settings(
            &root,
            &install,
            &backups,
            &current,
            &mut next_saved,
            ConflictPolicy::RequireClean,
        )
        .map_err(|err| match err {
            crate::fastflags::SyncError::ExternalModification(_) => "external_configuration",
            crate::fastflags::SyncError::MalformedExistingJson(_) => {
                "malformed_external_configuration"
            }
            _ => "configuration_sync_failed",
        })?;
        let flag_count = next_saved.flags.len();
        self.commit_fastflags_or_rollback(rollback.as_ref(), |state| {
            state.database.fastflags = next_saved;
            Ok(())
        })
        .map_err(|_| "configuration_commit_failed")?;
        self.0.journal.record(
            "fastflags_launch_synced",
            serde_json::json!({"flag_count": flag_count}),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::path::Path;

    fn create_player_dir(versions_root: &Path, version: &str) -> PathBuf {
        let dir = versions_root.join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();
        dir
    }

    #[test]
    fn fastflag_profile_switch_keeps_the_previous_applied_configuration_restorable() {
        let root = std::env::temp_dir().join(format!("ff-switch-{}", uuid::Uuid::new_v4()));
        let versions = root.join("Versions");
        let player = create_player_dir(&versions, "version-a");
        let settings = player.join("ClientSettings");
        std::fs::create_dir_all(&settings).unwrap();
        let file = settings.join("ClientAppSettings.json");
        std::fs::write(&file, br#"{"ExternalSetting":true}"#).unwrap();
        let engine =
            Engine::open(Store::new(root.join("launcher")).unwrap(), "fixture".into()).unwrap();
        engine.set_fastflag_test_override(versions, Some("version-a".into()));
        for (revision, msaa) in [(0, "1"), (1, "4")] {
            engine
                .save_fastflags(SaveFastFlagsRequest {
                    sync_enabled: true,
                    flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), msaa.into())]),
                    expected_revision: Some(revision),
                    conflict_policy: ConflictPolicy::RequireClean,
                })
                .unwrap();
        }
        let view = engine.fastflags_view();
        let backup = view
            .backups
            .iter()
            .find(|entry| entry.reason == "pre_save")
            .unwrap();
        engine.restore_fastflag_backup(&backup.name).unwrap();
        let disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(disk["FIntDebugForceMSAASamples"], "1");
        assert_eq!(disk["ExternalSetting"], true);
        drop(engine);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn database_persistence_failure_rolls_back_disk_for_save_reset_restore_and_prelaunch_sync() {
        let data_dir =
            std::env::temp_dir().join(format!("ff-engine-rb-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("ff-engine-rb-ver-{}", uuid::Uuid::new_v4()));
        let ver_a = create_player_dir(&versions_dir, "version-a");
        let settings_a = ver_a.join("ClientSettings").join("ClientAppSettings.json");

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();
        engine.set_fastflag_test_override(versions_dir.clone(), Some("version-a".into()));

        // 1. Save failure when creating a new ClientAppSettings.json removes the new file.
        engine.fail_next_database_save_for_test();
        let err = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap_err();
        assert!(err.contains("Injected"));
        assert!(!settings_a.exists());
        assert_eq!(engine.fastflags_view().revision, 0);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .revision,
            0
        );

        // Successful initial save with external key + manual backup for restore tests.
        std::fs::create_dir_all(settings_a.parent().unwrap()).unwrap();
        std::fs::write(&settings_a, br#"{"ExternalKeep":"ok"}"#).unwrap();
        let saved_v1 = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let bytes_v1 = std::fs::read(&settings_a).unwrap();
        let pre_apply_backup = saved_v1
            .backups
            .iter()
            .find(|b| b.reason == "pre_first_apply")
            .unwrap()
            .name
            .clone();
        let manual_v1_backup = engine.create_fastflag_backup().unwrap().backups[0]
            .name
            .clone();

        // 2. Save failure when updating an existing ClientAppSettings.json restores previous bytes.
        engine.fail_next_database_save_for_test();
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(saved_v1.revision),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap_err();
        assert_eq!(std::fs::read(&settings_a).unwrap(), bytes_v1);
        assert_eq!(engine.fastflags_view().revision, saved_v1.revision);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .revision,
            saved_v1.revision
        );

        // 3. Reset failure restores previous ClientAppSettings.json bytes and keeps DB intact.
        engine.fail_next_database_save_for_test();
        engine.reset_fastflags().unwrap_err();
        assert_eq!(std::fs::read(&settings_a).unwrap(), bytes_v1);
        assert_eq!(
            engine
                .fastflags_view()
                .flags
                .get("FIntDebugForceMSAASamples")
                .map(String::as_str),
            Some("2")
        );
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .revision,
            saved_v1.revision
        );

        // 4. Restore failure (raw snapshot backup with sync_enabled=false) restores previous bytes.
        engine.fail_next_database_save_for_test();
        engine
            .restore_fastflag_backup(&pre_apply_backup)
            .unwrap_err();
        assert_eq!(std::fs::read(&settings_a).unwrap(), bytes_v1);
        assert!(engine.fastflags_view().sync_enabled);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .revision,
            saved_v1.revision
        );

        // Update to v2, then test synced Restore failure (sync_enabled=true backup).
        let saved_v2 = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("DFFlagDisableDPIScale".into(), "True".into())]),
                expected_revision: Some(saved_v1.revision),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let bytes_v2 = std::fs::read(&settings_a).unwrap();

        engine.fail_next_database_save_for_test();
        engine
            .restore_fastflag_backup(&manual_v1_backup)
            .unwrap_err();
        assert_eq!(std::fs::read(&settings_a).unwrap(), bytes_v2);
        assert_eq!(engine.fastflags_view().revision, saved_v2.revision);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .revision,
            saved_v2.revision
        );

        // 5. Save failure when disabling sync (which deletes or rewrites disk) restores previous bytes.
        engine.fail_next_database_save_for_test();
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: false,
                flags: saved_v2.flags.clone(),
                expected_revision: Some(saved_v2.revision),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap_err();
        assert_eq!(std::fs::read(&settings_a).unwrap(), bytes_v2);
        assert!(engine.fastflags_view().sync_enabled);

        // 6. Pre-launch Sync failure on new version-b (no prior file) removes newly created file.
        let ver_b = create_player_dir(&versions_dir, "version-b");
        let settings_b = ver_b.join("ClientSettings").join("ClientAppSettings.json");
        engine.set_fastflag_test_override(versions_dir.clone(), Some("version-b".into()));

        engine.fail_next_database_save_for_test();
        engine.sync_fastflags_before_launch();
        assert!(!settings_b.exists());
        assert_eq!(
            engine.fastflags_view().last_applied_version.as_deref(),
            Some("version-a")
        );
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .last_applied_version
                .as_deref(),
            Some("version-a")
        );

        // 7. Pre-launch Sync failure on new version-b with pre-existing external file restores it.
        std::fs::create_dir_all(settings_b.parent().unwrap()).unwrap();
        let external_b = br#"{"ExternalB":"keep"}"#;
        std::fs::write(&settings_b, external_b).unwrap();
        engine.fail_next_database_save_for_test();
        engine.sync_fastflags_before_launch();
        assert_eq!(std::fs::read(&settings_b).unwrap(), external_b);
        assert_eq!(
            engine.fastflags_view().last_applied_version.as_deref(),
            Some("version-a")
        );

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
    }

    #[test]
    fn reset_and_restore_abort_without_modifying_disk_or_database_when_backup_fails() {
        let data_dir =
            std::env::temp_dir().join(format!("ff-engine-bk-data-{}", uuid::Uuid::new_v4()));
        let versions_dir =
            std::env::temp_dir().join(format!("ff-engine-bk-ver-{}", uuid::Uuid::new_v4()));
        let ver_a = create_player_dir(&versions_dir, "version-a");
        let settings_a = ver_a.join("ClientSettings").join("ClientAppSettings.json");

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();
        engine.set_fastflag_test_override(versions_dir.clone(), Some("version-a".into()));

        let v1 = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let backup_name = engine.create_fastflag_backup().unwrap().backups[0]
            .name
            .clone();
        let v2 = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("DFFlagDisableDPIScale".into(), "True".into())]),
                expected_revision: Some(v1.revision),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let disk_before = std::fs::read(&settings_a).unwrap();

        // Reset aborts cleanly when backup creation fails.
        engine.fail_next_fastflag_backup_for_test();
        let reset_err = engine.reset_fastflags().unwrap_err();
        assert!(reset_err.contains("pre-reset FastFlag backup"));
        assert_eq!(std::fs::read(&settings_a).unwrap(), disk_before);
        assert_eq!(engine.fastflags_view().flags, v2.flags);
        assert_eq!(engine.fastflags_view().revision, v2.revision);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .flags,
            v2.flags
        );

        // Restore aborts cleanly when backup creation fails.
        engine.fail_next_fastflag_backup_for_test();
        let restore_err = engine.restore_fastflag_backup(&backup_name).unwrap_err();
        assert!(restore_err.contains("pre-restore FastFlag backup"));
        assert_eq!(std::fs::read(&settings_a).unwrap(), disk_before);
        assert_eq!(engine.fastflags_view().flags, v2.flags);
        assert_eq!(engine.fastflags_view().revision, v2.revision);
        assert_eq!(
            Store::new(data_dir.clone())
                .unwrap()
                .load()
                .unwrap()
                .fastflags
                .flags,
            v2.flags
        );

        // Also verify real filesystem failure when fastflag-backups cannot be created as a dir.
        let backup_dir = data_dir.join("fastflag-backups");
        std::fs::remove_dir_all(&backup_dir).unwrap();
        std::fs::write(&backup_dir, b"not-a-directory").unwrap();
        let fs_reset_err = engine.reset_fastflags().unwrap_err();
        assert!(fs_reset_err.contains("pre-reset FastFlag backup"));
        assert_eq!(std::fs::read(&settings_a).unwrap(), disk_before);
        assert_eq!(engine.fastflags_view().flags, v2.flags);

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_dir_all(versions_dir).unwrap();
    }
}
