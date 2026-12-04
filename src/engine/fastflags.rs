//! Engine integration for allowlist-aware FastFlag management and safe ClientSettings sync.

use super::Engine;
use crate::fastflags::{
    CatalogEntryView, ConflictPolicy, FastFlagBackupSummary, FastFlagSyncStatus, GraphicsPresets,
    ImportInspection, RobloxInstallationReport, SavedFastFlags, SelectionReason, ValidationIssue,
    catalog_views, discover_installations_in, format_flags_json, inspect_import_json,
    inspect_sync_status, read_active_client_settings_raw, read_registry_player_version,
    restore_raw_disk_snapshot, synchronize_client_settings, validate_flags_strict,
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

    fn fastflag_versions_root_and_hint(&self) -> (Option<PathBuf>, Option<String>) {
        #[cfg(test)]
        if let Some((root, hint)) = self.0.fastflag_test_override.lock().unwrap().clone() {
            return (Some(root), hint);
        }
        let root = std::env::var_os("LOCALAPPDATA")
            .map(|local| PathBuf::from(local).join("Roblox").join("Versions"));
        (root, read_registry_player_version())
    }

    fn discover_fastflag_installations(&self) -> (Option<PathBuf>, RobloxInstallationReport) {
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

    fn running_roblox_count(&self) -> usize {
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
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory)
            .list()
            .unwrap_or_default();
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
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory);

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

        let persisted = self.transaction(|s| {
            if let Some(expected) = req.expected_revision
                && expected != s.database.fastflags.revision
            {
                return Err(
                    "FastFlag settings changed elsewhere; refresh before saving.".to_string(),
                );
            }
            s.database.fastflags = next_saved.clone();
            Ok(())
        });
        persisted?;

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
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory);

        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        if !current.flags.is_empty() {
            let disk_raw = root_opt.as_ref().and_then(|root| {
                read_active_client_settings_raw(root, &install)
                    .ok()
                    .flatten()
            });
            let _ = backups.create(
                "pre_reset",
                &current,
                install.active_version.as_deref(),
                disk_raw.as_deref(),
            );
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

        self.transaction(|s| {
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
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory);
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
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory);
        let record = backups.read(name)?;
        let (normalized_flags, _) =
            validate_flags_strict(&record.rolauncher_flags).map_err(|issues| {
                issues
                    .into_iter()
                    .map(|i| i.message)
                    .collect::<Vec<_>>()
                    .join(" ")
            })?;

        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        let disk_raw = root_opt.as_ref().and_then(|root| {
            read_active_client_settings_raw(root, &install)
                .ok()
                .flatten()
        });
        let _ = backups.create(
            "pre_restore",
            &current,
            install.active_version.as_deref(),
            disk_raw.as_deref(),
        );

        let raw_bytes = record
            .disk_raw_base64
            .as_deref()
            .map(|encoded| {
                STANDARD
                    .decode(encoded)
                    .map_err(|_| "Backed-up disk snapshot is corrupted.".to_string())
            })
            .transpose()?;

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
            } else if next_saved.sync_enabled || !current.managed_keys_on_disk.is_empty() {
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
        }

        self.transaction(|s| {
            s.database.fastflags = next_saved.clone();
            Ok(())
        })?;

        let (_r, refreshed_install) = self.discover_fastflag_installations();
        Ok(self.build_fastflags_view(&next_saved, root_opt.as_ref(), &refreshed_install))
    }

    /// Best-effort pre-launch sync when Roblox updated to a new `version-*` directory.
    /// Never blocks or fails account launches if sync is disabled, clean, or encounters an error.
    pub(crate) fn sync_fastflags_before_launch(&self) {
        let Ok(_sync_guard) = self.0.fastflag_sync_lock.try_lock() else {
            return;
        };
        let current = self.0.state.lock().unwrap().database.fastflags.clone();
        if !current.sync_enabled || current.flags.is_empty() {
            return;
        }
        let (Some(root), install) = self.discover_fastflag_installations() else {
            return;
        };
        let Some(active_ver) = install.active_version.as_deref() else {
            return;
        };
        if current.last_applied_version.as_deref() == Some(active_ver)
            && install.client_settings_exists
        {
            return;
        }
        let backups = crate::fastflags::FastFlagBackupStore::new(&self.0.store.directory);
        let mut next_saved = current.clone();
        match synchronize_client_settings(
            &root,
            &install,
            &backups,
            &current,
            &mut next_saved,
            ConflictPolicy::RequireClean,
        ) {
            Ok(()) => {
                let _ = self.transaction(|s| {
                    s.database.fastflags = next_saved.clone();
                    Ok(())
                });
                self.0.journal.record(
                    "fastflags_launch_synced",
                    serde_json::json!({
                        "flag_count": next_saved.flags.len(),
                    }),
                );
            }
            Err(err) => {
                self.0.journal.record(
                    "fastflags_launch_sync_skipped",
                    serde_json::json!({
                        "reason": err.to_string(),
                    }),
                );
            }
        }
    }
}
