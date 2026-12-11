//! Engine integration for allowlist-aware FastFlag management and safe ClientSettings sync.

use super::Engine;
use crate::fastflags::sync::reset_client_settings;
use crate::fastflags::{
    CatalogEntryView, ClientSettingsRollback, ConflictPolicy, FastFlagBackupStore,
    FastFlagBackupSummary, FastFlagSyncStatus, GraphicsPresets, ImportInspection, InstallRootKind,
    ProtocolHandlerKind, RobloxInstallationReport, SavedFastFlags, SelectionReason,
    ValidationIssue, catalog_views, cleanup_other_applied_fastflag_installations,
    discover_installations_with_protocol, format_flags_json, inspect_import_json,
    inspect_sync_status_with_runtime, read_active_client_settings_raw, read_protocol_handler_info,
    read_registry_player_version, restore_raw_disk_snapshot, synchronize_client_settings,
    validate_flags_strict,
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
    #[serde(default)]
    pub protocol_handler_kind: ProtocolHandlerKind,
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
    pub install_root_kind: InstallRootKind,
    #[serde(default)]
    pub active_installation_id: Option<String>,
}

impl From<&RobloxInstallationReport> for RobloxInstallationView {
    fn from(report: &RobloxInstallationReport) -> Self {
        Self {
            installed_versions: report.installed_versions.clone(),
            active_version: report.active_version.clone(),
            selection_reason: report.selection_reason,
            client_settings_relative_path: report.client_settings_relative_path.clone(),
            client_settings_exists: report.client_settings_exists,
            protocol_handler_kind: report.protocol_handler_kind,
            protocol_handler_exe: report.protocol_handler_exe.clone(),
            protocol_target_version: report.protocol_target_version.clone(),
            target_mismatch: report.target_mismatch,
            mismatch_reason: report.mismatch_reason.clone(),
            active_executable_path: report.active_executable_path.clone(),
            install_root_kind: report.install_root_kind,
            active_installation_id: report.active_installation_id.clone(),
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
    pub fn set_official_installation_fixture(
        &self,
        versions_root: PathBuf,
        registry_hint: Option<String>,
    ) {
        let mode = crate::bootstrapper::InstallMode::ExistingOfficial;
        if self
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .install_mode
            != mode
        {
            self.transaction(|state| {
                state.database.bootstrapper.install_mode = mode;
                Ok(())
            })
            .unwrap();
        }
        self.set_fastflag_test_override(versions_root, registry_hint);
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

    pub(super) fn fastflag_backup_store(&self) -> FastFlagBackupStore {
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

    fn saved_official_protocol_version_hint(&self, root: &std::path::Path) -> Option<String> {
        let cfg = &self.0.state.lock().unwrap().database.bootstrapper;
        if !cfg.protocol_registration_enabled {
            return None;
        }
        let backup = cfg
            .protocol_restore_after_reapply
            .as_ref()
            .or(cfg.previous_protocol_backup.as_ref())?;
        let command = backup
            .keys
            .iter()
            .find(|entry| entry.protocol == "roblox-player")
            .and_then(|entry| entry.command.as_deref())?;
        let parsed = crate::roblox_install::parse_protocol_command(command);
        let expected_root = crate::roblox_install::canonical_root_path_string(root);
        (parsed.kind == ProtocolHandlerKind::OfficialPlayer
            && parsed.versions_root.as_deref().is_some_and(|r| {
                crate::roblox_install::canonical_root_path_string(r) == expected_root
            }))
        .then_some(parsed.target_version)
        .flatten()
    }

    pub(super) fn discover_official_installations(
        &self,
    ) -> (Option<PathBuf>, RobloxInstallationReport) {
        #[cfg(test)]
        if let Some((root, hint)) = self.0.fastflag_test_override.lock().unwrap().clone() {
            #[allow(unused_mut)]
            let mut report = crate::fastflags::discover_installations_in(&root, hint.as_deref());
            #[cfg(windows)]
            if self.0.official_updater_hook.is_some() {
                report.protocol_handler_kind = if self
                    .0
                    .state
                    .lock()
                    .unwrap()
                    .database
                    .bootstrapper
                    .protocol_registration_enabled
                {
                    ProtocolHandlerKind::RoLauncher
                } else {
                    ProtocolHandlerKind::OfficialPlayer
                };
            }
            return (Some(root), report);
        }
        let protocol = read_protocol_handler_info();
        let (root_opt, hint) = self.fastflag_versions_root_and_hint();
        let root_resolved = match (&protocol.versions_root, root_opt) {
            (Some(proto_root), _) if proto_root.is_dir() => Some(proto_root.clone()),
            (_, Some(def)) => Some(def),
            _ => None,
        };
        match root_resolved {
            Some(root) => {
                let effective_hint = if protocol.kind == ProtocolHandlerKind::RoLauncher {
                    self.saved_official_protocol_version_hint(&root).or(hint)
                } else {
                    hint
                };
                let report = discover_installations_with_protocol(
                    &root,
                    effective_hint.as_deref(),
                    Some(&protocol),
                );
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
                    protocol_handler_kind: protocol.kind,
                    protocol_handler_exe: protocol.exe_path,
                    protocol_target_version: protocol.target_version,
                    target_mismatch: false,
                    mismatch_reason: None,
                    active_executable_path: None,
                    install_root_kind: InstallRootKind::Official,
                    versions_root_path: None,
                    active_installation_id: None,
                    active_instance_id: None,
                },
            ),
        }
    }

    pub(super) fn discover_fastflag_installations(
        &self,
    ) -> (Option<PathBuf>, RobloxInstallationReport) {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if cfg.install_mode == crate::bootstrapper::InstallMode::External {
            let (root, mut report) = crate::roblox_install::discover_external_player(
                cfg.external_player_path
                    .as_deref()
                    .map(std::path::Path::new),
            );
            if !cfg.apply_external_configuration {
                report.target_mismatch = true;
                report.mismatch_reason = Some("Enable Apply RoLauncher configuration in Roblox Client settings to make changes to this installation.".into());
            }
            return (root.filter(|_| cfg.apply_external_configuration), report);
        }
        if cfg.install_mode == crate::bootstrapper::InstallMode::Managed {
            let layout = crate::bootstrapper::ManagedLayout::from_data_dir(&self.0.store.directory);
            let st = layout.load_state().ok();
            let report = crate::roblox_install::discover_managed_installation_with_instance(
                &layout.versions_dir,
                st.as_ref().and_then(|s| s.active_version_guid.as_deref()),
                st.as_ref().and_then(|s| s.active_instance_id.as_deref()),
            );
            return (Some(layout.versions_dir), report);
        }
        self.discover_official_installations()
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
        let (runtime_err, launch_mismatch) = {
            let rt = self.0.fastflag_runtime.lock().unwrap();
            (
                rt.last_sync_error.clone(),
                rt.launch_version_mismatch.clone(),
            )
        };
        let sync_status = match versions_root {
            Some(root) => inspect_sync_status_with_runtime(
                root,
                install,
                saved,
                running_count,
                runtime_err.as_deref(),
                launch_mismatch.as_deref(),
            ),
            None => inspect_sync_status_with_runtime(
                std::path::Path::new(""),
                install,
                saved,
                running_count,
                runtime_err.as_deref(),
                launch_mismatch.as_deref(),
            ),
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

        let rollback = if !next_saved.sync_enabled || next_saved.flags.is_empty() {
            ClientSettingsRollback::capture_all(root_opt.as_deref(), &install, &current_saved)
                .map_err(|e| e.to_string())?
        } else {
            root_opt
                .as_deref()
                .map(|root| ClientSettingsRollback::capture(root, &install))
                .transpose()
                .map_err(|e| e.to_string())?
                .flatten()
        };

        let previous_bytes = rollback
            .as_ref()
            .and_then(ClientSettingsRollback::previous_bytes);
        let prev_applied_active = root_opt
            .as_deref()
            .and_then(|root| current_saved.applied_state_for(root, &install));
        let core_will_back_up = next_saved.sync_enabled
            && previous_bytes.is_some_and(|bytes| {
                prev_applied_active.as_ref().is_none_or(|(_, entry)| {
                    entry.last_applied_sha256.as_deref()
                        != Some(&crate::fastflags::sha256_hex(bytes))
                })
            });
        if !core_will_back_up
            && (current_saved.flags != next_saved.flags
                || current_saved.sync_enabled != next_saved.sync_enabled)
        {
            let touches_disk = current_saved.sync_enabled || next_saved.sync_enabled;
            backups.create_for_install(
                "pre_save",
                &current_saved,
                install.active_version.as_deref().filter(|_| touches_disk),
                install
                    .active_installation_id
                    .as_deref()
                    .filter(|_| touches_disk),
                previous_bytes.filter(|_| touches_disk),
            )?;
        }

        if let Some(root) = root_opt.as_ref() {
            if let Err(err) = synchronize_client_settings(
                root,
                &install,
                &backups,
                &current_saved,
                &mut next_saved,
                req.conflict_policy,
            ) {
                let msg = err.to_string();
                let mut rt = self.0.fastflag_runtime.lock().unwrap();
                rt.last_sync_error = Some(msg.clone());
                return Err(msg);
            }
        } else if next_saved.sync_enabled {
            let msg = "No Roblox Player installation found under %LOCALAPPDATA%\\Roblox\\Versions."
                .to_string();
            let mut rt = self.0.fastflag_runtime.lock().unwrap();
            rt.last_sync_error = Some(msg.clone());
            return Err(msg);
        }

        if (!next_saved.sync_enabled || next_saved.flags.is_empty())
            && let Err(err) = cleanup_other_applied_fastflag_installations(
                install.active_installation_id.as_deref(),
                &mut next_saved,
            )
        {
            if let Some(rb) = rollback.as_ref() {
                let _ = rb.restore();
            }
            let msg = err.to_string();
            self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(msg.clone());
            return Err(msg);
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
        {
            let mut rt = self.0.fastflag_runtime.lock().unwrap();
            rt.last_sync_error = None;
            rt.launch_version_mismatch = None;
        }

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
        let rollback = ClientSettingsRollback::capture_all(root_opt.as_deref(), &install, &current)
            .map_err(|e| e.to_string())?;
        let previous_bytes = rollback
            .as_ref()
            .and_then(ClientSettingsRollback::previous_bytes);

        if !current.flags.is_empty()
            || !current.managed_keys_on_disk.is_empty()
            || !current.applied_installations.is_empty()
            || previous_bytes.is_some()
        {
            backups
                .create_for_install(
                    "pre_reset",
                    &current,
                    install.active_version.as_deref(),
                    install.active_installation_id.as_deref(),
                    previous_bytes,
                )
                .map_err(|err| format!("Unable to create pre-reset FastFlag backup: {err}"))?;
        }

        let mut next_saved = current.clone();
        next_saved.flags.clear();
        next_saved.revision = next_saved.revision.saturating_add(1);

        if let Some(root) = root_opt.as_ref()
            && let Err(err) = reset_client_settings(
                root,
                &install,
                &backups,
                &current,
                &mut next_saved,
                previous_bytes,
            )
        {
            if !matches!(err, crate::fastflags::SyncError::ExternalModification(_))
                && let Some(rb) = rollback.as_ref()
            {
                let _ = rb.restore();
            }
            return Err(err.to_string());
        }
        if let Err(err) = cleanup_other_applied_fastflag_installations(
            install.active_installation_id.as_deref(),
            &mut next_saved,
        ) {
            if let Some(rb) = rollback.as_ref() {
                let _ = rb.restore();
            }
            return Err(err.to_string());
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
        backups.create_for_install(
            "manual",
            &saved,
            install.active_version.as_deref(),
            install.active_installation_id.as_deref(),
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
        let rollback = ClientSettingsRollback::capture_all(root_opt.as_deref(), &install, &current)
            .map_err(|e| e.to_string())?;

        backups
            .create_for_install(
                "pre_restore",
                &current,
                install.active_version.as_deref(),
                install.active_installation_id.as_deref(),
                rollback.as_ref().and_then(|r| r.previous_bytes()),
            )
            .map_err(|err| format!("Unable to create pre-restore FastFlag backup: {err}"))?;

        let mut next_saved = current.clone();
        next_saved.flags = normalized_flags;
        next_saved.sync_enabled = record.sync_enabled;
        next_saved.revision = next_saved.revision.saturating_add(1);

        let raw_snapshot_matches_target = match &record.disk_installation_id {
            Some(rec_id) => install.active_installation_id.as_deref() == Some(rec_id.as_str()),
            None => {
                install.install_root_kind == InstallRootKind::Official
                    && record.disk_version == install.active_version
            }
        };

        if let Some(root) = root_opt.as_ref() {
            let active_applied = current.applied_state_for(root, &install);
            if (!next_saved.sync_enabled || record.reason == "pre_reset")
                && raw_snapshot_matches_target
                && let Some(bytes) = raw_bytes.as_deref()
            {
                restore_raw_disk_snapshot(root, &install, bytes).map_err(|e| e.to_string())?;
                if let Some((id, _)) = active_applied {
                    next_saved.applied_installations.remove(&id);
                }
                next_saved.last_applied_sha256 = None;
                next_saved.last_applied_version = None;
                next_saved.last_applied_installation_id = None;
                next_saved.managed_keys_on_disk.clear();
                next_saved.last_applied_at = None;
            } else if next_saved.sync_enabled
                || active_applied.is_some_and(|(_, e)| !e.managed_keys_on_disk.is_empty())
            {
                if let Err(err) = synchronize_client_settings(
                    root,
                    &install,
                    &backups,
                    &current,
                    &mut next_saved,
                    ConflictPolicy::BackupAndMerge,
                ) {
                    if let Some(rb) = rollback.as_ref() {
                        let _ = rb.restore();
                    }
                    return Err(err.to_string());
                }
            } else if !next_saved.sync_enabled {
                next_saved.last_applied_sha256 = None;
                next_saved.last_applied_version = None;
                next_saved.last_applied_installation_id = None;
                next_saved.managed_keys_on_disk.clear();
                next_saved.last_applied_at = None;
            }
        }
        if (!next_saved.sync_enabled || next_saved.flags.is_empty())
            && let Err(err) = cleanup_other_applied_fastflag_installations(
                install.active_installation_id.as_deref(),
                &mut next_saved,
            )
        {
            if let Some(rb) = rollback.as_ref() {
                let _ = rb.restore();
            }
            return Err(err.to_string());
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

    pub(super) fn verify_launched_player_version(&self, pid: u32) {
        let Some(observed_exe) = platform::player_executable_path(pid) else {
            return;
        };
        self.record_launched_player_image_version(&observed_exe);
    }

    pub(super) fn record_launched_player_image_version(&self, observed_exe: &std::path::Path) {
        let Some(ver_dir) = observed_exe.parent() else {
            return;
        };
        let Some(observed_ver) = ver_dir.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if !crate::roblox_install::valid_version_dir_name(observed_ver) {
            return;
        }
        let Some(versions_root) = ver_dir.parent() else {
            return;
        };
        let observed_root_norm = crate::roblox_install::canonical_root_path_string(versions_root);
        let managed_root = platform::registered_managed_versions_root()
            .map(|p| crate::roblox_install::canonical_root_path_string(&p));
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let is_external = cfg.install_mode == crate::bootstrapper::InstallMode::External
            && cfg
                .external_player_path
                .as_deref()
                .map(std::path::Path::new)
                .and_then(|path| path.parent())
                .is_some_and(|directory| {
                    crate::roblox_install::canonical_root_path_string(directory)
                        == crate::roblox_install::canonical_root_path_string(ver_dir)
                });
        let observed_kind = if managed_root.as_deref() == Some(observed_root_norm.as_str()) {
            InstallRootKind::Managed
        } else if is_external {
            InstallRootKind::External
        } else {
            InstallRootKind::Official
        };
        let observed_install_id =
            crate::roblox_install::installation_key(observed_kind, versions_root, observed_ver);

        let saved = self.0.state.lock().unwrap().database.fastflags.clone();
        let mismatch = if saved.sync_enabled
            && !saved.flags.is_empty()
            && (!is_external || cfg.apply_external_configuration)
        {
            let matches_target =
                if let Some(last_id) = saved.last_applied_installation_id.as_deref() {
                    last_id == observed_install_id
                } else {
                    observed_kind == InstallRootKind::Official
                        && saved.last_applied_version.as_deref() == Some(observed_ver)
                };
            if !matches_target {
                let msg = format!(
                    "Launched Roblox Player ({}: {observed_ver}) differs from synced FastFlags target ({}).",
                    observed_kind.as_str(),
                    saved
                        .last_applied_installation_id
                        .as_deref()
                        .or(saved.last_applied_version.as_deref())
                        .unwrap_or("none")
                );
                self.0.journal.record(
                    "fastflags_launch_version_mismatch",
                    serde_json::json!({
                        "observed_version": observed_ver,
                        "observed_installation_id": observed_install_id,
                        "synced_version": saved.last_applied_version,
                        "synced_installation_id": saved.last_applied_installation_id,
                    }),
                );
                Some(msg)
            } else {
                None
            }
        } else {
            None
        };
        let mut rt = self.0.fastflag_runtime.lock().unwrap();
        rt.last_observed_launch_version = Some(observed_ver.to_string());
        rt.launch_version_mismatch = mismatch;
    }

    /// Check the existing settings or sync a new Roblox installation.
    /// The caller keeps the lock through protocol dispatch.
    #[cfg(test)]
    pub(super) fn sync_fastflags_before_launch_locked(&self) -> Result<(), &'static str> {
        let (root, install) = self.discover_fastflag_installations();
        self.sync_fastflags_for_target_locked(root.as_deref(), &install)
    }

    /// Synchronizes FastFlags strictly against the caller-supplied physical installation target.
    pub(super) fn sync_fastflags_for_target_locked(
        &self,
        root: Option<&std::path::Path>,
        install: &RobloxInstallationReport,
    ) -> Result<(), &'static str> {
        if install.install_root_kind == InstallRootKind::External && root.is_none() {
            return Ok(());
        }
        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        if !current.sync_enabled || current.flags.is_empty() {
            let mut rt = self.0.fastflag_runtime.lock().unwrap();
            rt.last_sync_error = None;
            rt.launch_version_mismatch = None;
            return Ok(());
        }
        #[cfg(test)]
        if self
            .0
            .fail_next_fastflag_sync
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.0.fastflag_runtime.lock().unwrap().last_sync_error =
                Some("Injected FastFlag sync write failure".into());
            return Err("sync_write_failed");
        }
        let (Some(root), Some(_active_ver)) = (root, install.active_version.as_deref()) else {
            let mut rt = self.0.fastflag_runtime.lock().unwrap();
            rt.last_sync_error = Some("Active Roblox Player installation unavailable.".into());
            return Err("active_player_installation_unavailable");
        };
        if install.target_mismatch {
            let mut rt = self.0.fastflag_runtime.lock().unwrap();
            rt.last_sync_error = install.mismatch_reason.clone();
            return Err("installation_mismatch");
        }
        if let Some((_, entry)) = current.applied_state_for(root, install)
            && entry.applied_flags == current.flags
        {
            use crate::fastflags::SyncStatusKind;
            let status = inspect_sync_status_with_runtime(root, install, &current, 0, None, None);
            return match status.kind {
                SyncStatusKind::WrittenToDisk | SyncStatusKind::RestartRequired => {
                    self.0.fastflag_runtime.lock().unwrap().last_sync_error = None;
                    Ok(())
                }
                SyncStatusKind::MalformedExternalJson => {
                    self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(status.message);
                    Err("malformed_external_configuration")
                }
                _ => {
                    self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(status.message);
                    Err("external_configuration")
                }
            };
        }
        let backups = self.fastflag_backup_store();
        let rollback = ClientSettingsRollback::capture(root, install).map_err(|err| {
            self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(err.to_string());
            "configuration_snapshot_failed"
        })?;
        let mut next_saved = current.clone();
        synchronize_client_settings(
            root,
            install,
            &backups,
            &current,
            &mut next_saved,
            ConflictPolicy::RequireClean,
        )
        .map_err(|err| {
            self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(err.to_string());
            match err {
                crate::fastflags::SyncError::ExternalModification(_) => "external_configuration",
                crate::fastflags::SyncError::MalformedExistingJson(_) => {
                    "malformed_external_configuration"
                }
                _ => "configuration_sync_failed",
            }
        })?;
        let flag_count = next_saved.flags.len();
        self.commit_fastflags_or_rollback(rollback.as_ref(), |state| {
            state.database.fastflags = next_saved;
            Ok(())
        })
        .map_err(|err| {
            self.0.fastflag_runtime.lock().unwrap().last_sync_error = Some(err);
            "configuration_commit_failed"
        })?;
        self.0.fastflag_runtime.lock().unwrap().last_sync_error = None;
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
    fn reset_clears_allowlisted_disk_flags_absent_from_the_saved_profile() {
        let root = std::env::temp_dir().join(format!("ff-reset-{}", uuid::Uuid::new_v4()));
        let versions = root.join("Versions");
        let player = create_player_dir(&versions, "version-a");
        let settings = player.join("ClientSettings");
        std::fs::create_dir_all(&settings).unwrap();
        let file = settings.join("ClientAppSettings.json");
        std::fs::write(
            &file,
            br#"{"FIntDebugForceMSAASamples":4,"ExternalSetting":true}"#,
        )
        .unwrap();
        let engine =
            Engine::open(Store::new(root.join("launcher")).unwrap(), "fixture".into()).unwrap();
        engine.set_official_installation_fixture(versions, Some("version-a".into()));
        let view = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::new(),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::BackupAndMerge,
            })
            .unwrap();
        assert!(view.sync_status.message.contains("Local FastFlags remain"));
        let before_reset = std::fs::read(&file).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&before_reset).unwrap()["FIntDebugForceMSAASamples"],
            4
        );

        let view = engine.reset_fastflags().unwrap();
        let disk =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(disk, serde_json::json!({"ExternalSetting": true}));
        let backup = view
            .backups
            .iter()
            .find(|backup| backup.reason == "pre_reset")
            .unwrap();
        engine.restore_fastflag_backup(&backup.name).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before_reset);
        drop(engine);
        std::fs::remove_dir_all(root).unwrap();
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
        engine.set_official_installation_fixture(versions, Some("version-a".into()));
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
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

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
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-b".into()));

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
        engine.set_official_installation_fixture(versions_dir.clone(), Some("version-a".into()));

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

    #[cfg(windows)]
    #[test]
    #[ignore = "Live Roblox acceptance test against installed RobloxPlayerBeta.exe"]
    fn live_roblox_fastflag_deployment_vulkan_and_clean_reset() {
        use crate::fastflags::SyncStatusKind;
        use std::collections::BTreeSet;
        use std::process::Command;
        use std::time::Duration;

        struct LiveCleanupGuard {
            settings_path: PathBuf,
            original_bytes: Option<Vec<u8>>,
            data_dir: PathBuf,
        }
        impl Drop for LiveCleanupGuard {
            fn drop(&mut self) {
                match &self.original_bytes {
                    Some(bytes) => {
                        if let Some(parent) = self.settings_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&self.settings_path, bytes);
                    }
                    None => {
                        let _ = std::fs::remove_file(&self.settings_path);
                    }
                }
                let _ = std::fs::remove_dir_all(&self.data_dir);
            }
        }

        fn snapshot_player_logs(logs_dir: &std::path::Path) -> BTreeSet<PathBuf> {
            std::fs::read_dir(logs_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        n.contains("_Player_")
                            && n.ends_with("_last.log")
                            && !n.contains("_CrashHandler_")
                    })
                })
                .collect()
        }

        fn launch_and_capture_new_log(
            exe: &std::path::Path,
            logs_dir: &std::path::Path,
        ) -> (PathBuf, String) {
            let before = snapshot_player_logs(logs_dir);
            let mut child = Command::new(exe)
                .arg("--app")
                .spawn()
                .expect("spawn RobloxPlayerBeta.exe --app");
            std::thread::sleep(Duration::from_secs(14));
            let _ = child.kill();
            let _ = child.wait();

            let mut found = None;
            for _ in 0..10 {
                let after = snapshot_player_logs(logs_dir);
                if let Some(new_log) = after.difference(&before).max().cloned() {
                    found = Some(new_log);
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            let log_path = found.expect("expected a new Player log file after launch");
            let content = std::fs::read_to_string(&log_path).expect("read new Player log");
            (log_path, content)
        }

        let data_dir =
            std::env::temp_dir().join(format!("ff-live-accept-{}", uuid::Uuid::new_v4()));
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "live acceptance".into()).unwrap();

        let initial = engine.fastflags_view();
        let active_ver = initial
            .installation
            .active_version
            .clone()
            .expect("live Roblox active_version must be present");
        let exe_path = PathBuf::from(
            initial
                .installation
                .active_executable_path
                .clone()
                .expect("live Roblox active_executable_path must be present"),
        );
        assert!(exe_path.is_file(), "RobloxPlayerBeta.exe must exist");
        assert!(
            !initial.installation.target_mismatch,
            "unexpected target mismatch: {:?}",
            initial.installation.mismatch_reason
        );

        let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let settings_path = local_app_data
            .join("Roblox")
            .join("Versions")
            .join(&active_ver)
            .join("ClientSettings")
            .join("ClientAppSettings.json");
        let logs_dir = local_app_data.join("Roblox").join("logs");
        let original_bytes = std::fs::read(&settings_path).ok();

        let _guard = LiveCleanupGuard {
            settings_path: settings_path.clone(),
            original_bytes,
            data_dir: data_dir.clone(),
        };

        let saved = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FFlagDebugGraphicsPreferVulkan".into(), "True".into())]),
                expected_revision: Some(initial.revision),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .expect("save_fastflags Vulkan");

        assert!(
            matches!(
                saved.sync_status.kind,
                SyncStatusKind::WrittenToDisk | SyncStatusKind::RestartRequired
            ),
            "unexpected sync status: {:?}",
            saved.sync_status
        );
        assert!(
            !saved.sync_status.runtime_effect_verified,
            "runtime_effect_verified must remain false after disk write"
        );
        assert!(settings_path.is_file(), "ClientAppSettings.json missing");
        let raw = std::fs::read(&settings_path).unwrap();
        let parsed: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&raw).unwrap();
        assert_eq!(
            parsed.get("FFlagDebugGraphicsPreferVulkan"),
            Some(&serde_json::json!("True"))
        );
        println!(
            "ROLAUNCHER_ACCEPTANCE_WRITE version={active_ver} bytes={} status={:?}",
            raw.len(),
            saved.sync_status.kind
        );

        let (vulkan_log_path, vulkan_log) = launch_and_capture_new_log(&exe_path, &logs_dir);
        let vulkan_log_name = vulkan_log_path.file_name().unwrap().to_string_lossy();
        println!("ROLAUNCHER_ACCEPTANCE_VULKAN_LOG={vulkan_log_name}");
        for line in vulkan_log.lines() {
            if line.contains("LoadClientSettingsFromLocal")
                || line.contains("Vulkan Device:")
                || line.contains("vulkan_desktop")
                || line.contains("D3D11 Adapter:")
            {
                let redacted =
                    line.replace(local_app_data.to_string_lossy().as_ref(), "%LOCALAPPDATA%");
                println!("  {redacted}");
            }
        }
        assert!(
            vulkan_log.contains("LoadClientSettingsFromLocal"),
            "expected LoadClientSettingsFromLocal in {vulkan_log_name}"
        );
        assert!(
            vulkan_log.contains("FFlagDebugGraphicsPreferVulkan"),
            "expected FFlagDebugGraphicsPreferVulkan in {vulkan_log_name}"
        );
        assert!(
            vulkan_log.contains("Vulkan Device:"),
            "expected Vulkan Device initialization in {vulkan_log_name}"
        );

        let reset = engine.reset_fastflags().expect("reset_fastflags");
        assert!(reset.flags.is_empty());
        assert!(
            !settings_path.exists(),
            "ClientAppSettings.json must be removed after reset"
        );

        let (stock_log_path, stock_log) = launch_and_capture_new_log(&exe_path, &logs_dir);
        let stock_log_name = stock_log_path.file_name().unwrap().to_string_lossy();
        println!("ROLAUNCHER_ACCEPTANCE_RESET_LOG={stock_log_name}");
        for line in stock_log.lines() {
            if line.contains("LoadClientSettingsFromLocal")
                || line.contains("D3D11 Adapter:")
                || line.contains("shaders from pack d3d11")
                || line.contains("Vulkan Device:")
            {
                let redacted =
                    line.replace(local_app_data.to_string_lossy().as_ref(), "%LOCALAPPDATA%");
                println!("  {redacted}");
            }
        }
        assert!(
            !stock_log.contains("LoadClientSettingsFromLocal"),
            "did not expect LoadClientSettingsFromLocal after reset in {stock_log_name}"
        );
        assert!(
            stock_log.contains("D3D11 Adapter:"),
            "expected stock D3D11 Adapter after reset in {stock_log_name}"
        );
    }
}
