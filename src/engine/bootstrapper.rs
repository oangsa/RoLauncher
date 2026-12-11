//! Engine integration for the RoLauncher Roblox Bootstrapper & Client Manager.

use super::Engine;
use super::fastflags::RobloxInstallationView;
use crate::bootstrapper::deployment::{
    deploy_version_with_pins, official_install_paths, resolve_latest_and_official_paths,
};
use crate::bootstrapper::distribution::{
    DistributionEndpoints, fetch_client_version, normalize_channel,
};
use crate::bootstrapper::download::{cache_stats, clear_cache};
use crate::bootstrapper::error::{BootstrapperError, ErrorKind};
use crate::bootstrapper::installation::ManagedLayout;
use crate::bootstrapper::integrity::{AuthenticodePolicy, verify_installation_files};
use crate::bootstrapper::lifecycle::launch_player_executable_observed;
#[cfg(windows)]
use crate::bootstrapper::official_updater::{self, OfficialUpdater};
#[cfg(not(windows))]
use crate::bootstrapper::protocol::PROTOCOL_FRIENDLY_APP_NAME;
#[cfg(windows)]
use crate::bootstrapper::protocol::{
    CapturedRegistryValue, PROTOCOL_FRIENDLY_APP_NAME, WindowsHkcuRegistry,
    restore_protocol_handler_for_reapply_recovery_with,
};
use crate::bootstrapper::protocol::{
    PROTOCOL_HANDLING_ENV, PROTOCOL_KEYS, ProtocolBackup, ProtocolKeyBackup, ProtocolRegistryStore,
    apply_protocol_registration_with, capture_protocol_backup_with, restore_protocol_handler_with,
    validate_protocol_uri,
};
use crate::bootstrapper::recovery::recover_interrupted_installs_with_policy;
use crate::bootstrapper::repair::inspect_managed_health;
use crate::bootstrapper::update::check_for_updates;
use crate::bootstrapper::version::{ClientVersionInfo, reject_downgrade};
use crate::bootstrapper::{
    BootstrapperPhase, BootstrapperProgress, BootstrapperView, InstallHealth, InstallMode,
    PendingProtocolOperation,
};
use crate::roblox_install::{
    InstallRootKind, ProtocolHandlerKind, RobloxInstallationReport, discover_default_installations,
    discover_external_player, discover_managed_installation_with_instance, is_reparse_or_symlink,
};
use chrono::Utc;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, Instant};

// Bound how long a browser request can wait for installation or be deduplicated.
// This is RoLauncher's handoff window, independent of Roblox's ticket lifetime.
const BROWSER_HANDOFF_WINDOW: Duration = Duration::from_secs(120);
const MAX_RECENT_BROWSER_DISPATCHES: usize = 4096;
fn browser_request_expired() -> BootstrapperError {
    BootstrapperError::new(
        ErrorKind::Cancelled,
        "Roblox preparation took too long. Start a fresh launch from the browser.",
    )
}
// Keep consecutive launches on one verified metadata result during a rollout.
const LAUNCH_METADATA_TTL: Duration = Duration::from_secs(300);

pub(super) struct LaunchVersionMetadata {
    channel: String,
    fetched_at: Instant,
    version: ClientVersionInfo,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
pub(crate) enum UpdateFailureDecision {
    Retry,
    Continue,
    Cancel,
}

#[cfg(all(windows, test))]
pub(super) type ProductVersionHook = Arc<dyn Fn(&std::path::Path) -> Option<String> + Send + Sync>;
#[cfg(all(windows, test))]
pub(super) type OfficialUpdaterHook =
    Arc<dyn Fn(&std::path::Path) -> Result<(), BootstrapperError> + Send + Sync>;
#[cfg(all(windows, test))]
pub(super) type UpdateFailureDecisionHook =
    Arc<dyn Fn(&str, bool) -> UpdateFailureDecision + Send + Sync>;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateBootstrapperRequest {
    pub install_mode: Option<InstallMode>,
    pub external_player_path: Option<String>,
    pub apply_external_configuration: Option<bool>,
    pub channel: Option<String>,
    pub auto_update: Option<bool>,
    pub max_download_concurrency: Option<usize>,
    pub protocol_registration_enabled: Option<bool>,
    #[serde(default)]
    pub restore_protocol_registration: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallBootstrapperRequest {
    #[serde(default = "default_true")]
    pub prefer_official_migration: bool,
}

fn default_true() -> bool {
    true
}

/// Immutable physical Roblox installation target resolved once during launch preparation
/// and validated again before configuration sync and process dispatch.
#[derive(Clone, Debug)]
pub(super) struct PreparedLaunchTarget {
    pub install_mode: InstallMode,
    pub target_generation: u64,
    pub versions_root: Option<PathBuf>,
    pub installation: RobloxInstallationReport,
    pub executable_path: Option<PathBuf>,
    pub dispatch_direct_executable: bool,
    pub pinned_managed_version: Option<String>,
    #[cfg(windows)]
    verified_product_version: Option<String>,
}

/// Leaf-lock state tracking active launch leases and target-changing generations.
#[derive(Default)]
pub(super) struct ActiveLaunchState {
    next_pin_id: u64,
    active_pins: BTreeMap<u64, String>,
    target_generation: u64,
}

/// RAII lease holding a prepared launch target pinned until dispatch or cancellation completes.
pub(super) struct PreparedLaunchLease {
    pub target: PreparedLaunchTarget,
    engine: Engine,
    pin_id: Option<u64>,
}

impl Drop for PreparedLaunchLease {
    fn drop(&mut self) {
        if let Some(pin_id) = self.pin_id {
            let mut pins = self
                .engine
                .0
                .launch_pins
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pins.active_pins.remove(&pin_id);
        }
    }
}

// A cancelled account task drops this before releasing the installation lock.
struct LaunchDeploymentProgress<'a>(&'a std::sync::Mutex<BootstrapperProgress>);

struct BrowserRequest<'a> {
    engine: &'a Engine,
    key: u64,
}

impl Drop for BrowserRequest<'_> {
    fn drop(&mut self) {
        self.engine
            .0
            .launch_coordinator
            .lock()
            .unwrap()
            .browser_in_flight
            .remove(&self.key);
    }
}

impl Drop for LaunchDeploymentProgress<'_> {
    fn drop(&mut self) {
        let mut progress = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if progress.phase.is_active() {
            progress.phase = BootstrapperPhase::Cancelled;
            progress.message = "Launch preparation cancelled.".into();
            progress.cancellable = false;
            progress.updated_at = Utc::now();
        }
    }
}

impl Engine {
    #[cfg(not(windows))]
    pub(super) async fn prepare_interactive_launch(
        &self,
        browser: bool,
        deadline: Option<Instant>,
    ) -> Result<PreparedLaunchLease, BootstrapperError> {
        if let Some(deadline) = deadline {
            tokio::time::timeout(
                deadline.saturating_duration_since(self.now()),
                self.prepare_launch_target(browser),
            )
            .await
            .map_err(|_| browser_request_expired())?
        } else {
            self.prepare_launch_target(browser).await
        }
    }

    #[cfg(windows)]
    pub(super) async fn prepare_interactive_launch(
        &self,
        browser: bool,
        deadline: Option<Instant>,
    ) -> Result<PreparedLaunchLease, BootstrapperError> {
        loop {
            let prepared = if let Some(deadline) = deadline {
                tokio::time::timeout(
                    deadline.saturating_duration_since(self.now()),
                    self.prepare_launch_target(browser),
                )
                .await
                .map_err(|_| browser_request_expired())?
            } else {
                self.prepare_launch_target(browser).await
            };
            {
                let error = match prepared {
                    Ok(lease) => return Ok(lease),
                    Err(error) => error,
                };
                if !self.enforce_launch_product_version()
                    || !matches!(
                        error.kind,
                        ErrorKind::Network
                            | ErrorKind::Unavailable
                            | ErrorKind::Timeout
                            | ErrorKind::RateLimited
                            | ErrorKind::Contention
                            | ErrorKind::ManualUpdate
                    )
                {
                    return Err(error);
                }
                let candidate = if let Some(deadline) = deadline {
                    tokio::time::timeout(
                        deadline.saturating_duration_since(self.now()),
                        self.verified_continuation_candidate(),
                    )
                    .await
                    .map_err(|_| browser_request_expired())?
                } else {
                    self.verified_continuation_candidate().await
                };
                let installed = candidate
                    .as_ref()
                    .and_then(|lease| lease.target.verified_product_version.clone());
                let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
                let channel = if cfg.install_mode == InstallMode::Managed {
                    cfg.channel
                } else {
                    normalize_channel(
                        &crate::roblox_install::read_registry_player_channel()
                            .unwrap_or_else(|| "production".into()),
                    )?
                };
                let latest = self
                    .0
                    .launch_version_metadata
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|entry| entry.channel == channel)
                    .map(|entry| entry.version.version.clone());
                let may_continue = candidate.is_some();
                let may_retry = error.kind != ErrorKind::ManualUpdate;
                let details = format!(
                    "Installed version: {}\nLatest verified official version: {}\n\nUpdate failed: {error}\n\nAn older build may be incompatible. Roblox enforces required updates.",
                    installed.as_deref().unwrap_or("Unavailable"),
                    latest.as_deref().unwrap_or("Unavailable"),
                );
                let engine = self.clone();
                let decision = tokio::task::spawn_blocking(move || {
                    #[cfg(test)]
                    if let Some(hook) = &engine.0.update_failure_decision_hook {
                        return hook(&details, may_continue);
                    }
                    drop(engine);
                    crate::ui::update_failure_decision(&details, may_retry, may_continue)
                });
                let decision = if let Some(deadline) = deadline {
                    tokio::time::timeout(deadline.saturating_duration_since(self.now()), decision)
                        .await
                        .map_err(|_| browser_request_expired())?
                } else {
                    decision.await
                };
                if deadline.is_some_and(|deadline| self.now() >= deadline) {
                    return Err(browser_request_expired());
                }
                match decision.unwrap_or(UpdateFailureDecision::Cancel) {
                    UpdateFailureDecision::Retry if may_retry => {
                        self.invalidate_launch_version_metadata();
                        continue;
                    }
                    UpdateFailureDecision::Retry => return Err(error),
                    UpdateFailureDecision::Continue => {
                        let lease = candidate.ok_or(error)?;
                        self.revalidate_prepared_launch_target(&lease.target).map_err(|reason| {
                            match reason {
                                "official_update_in_progress" => BootstrapperError::new(
                                    ErrorKind::Contention,
                                    "Wait for the Official Roblox updater to finish, then retry.",
                                ),
                                "roblox_update_required" => BootstrapperError::new(
                                    ErrorKind::Compatibility,
                                    "Roblox requires an update for the approved installation.",
                                ),
                                _ => BootstrapperError::new(
                                    ErrorKind::Integrity,
                                    format!("The approved installation changed before launch ({reason})."),
                                ),
                            }
                        })?;
                        return Ok(lease);
                    }
                    UpdateFailureDecision::Cancel => return Err(BootstrapperError::cancelled()),
                }
            }
        }
    }

    #[cfg(windows)]
    async fn verified_continuation_candidate(&self) -> Option<PreparedLaunchLease> {
        let _operation = self.0.bootstrapper_op_lock.lock().await;
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let (root, install, recorded) = match cfg.install_mode {
            InstallMode::ExistingOfficial => {
                self.ensure_official_update_idle().ok()?;
                let (root, install) = self.discover_official_installations();
                (root?, install, None)
            }
            InstallMode::Managed => {
                self.ensure_official_update_job_idle().ok()?;
                let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
                let state = layout.load_state().ok()?;
                if state.pending_transaction.is_some() {
                    return None;
                }
                let install = discover_managed_installation_with_instance(
                    &layout.versions_dir,
                    state.active_version_guid.as_deref(),
                    state.active_instance_id.as_deref(),
                );
                (
                    layout.versions_dir,
                    install,
                    Some(state.active_client_version?),
                )
            }
            InstallMode::External => return None,
        };
        if install.target_mismatch || install.active_installation_id.is_none() {
            return None;
        }
        let path = PathBuf::from(install.active_executable_path.as_deref()?);
        let verified = self.launch_product_version(&path)?;
        if recorded
            .as_ref()
            .is_some_and(|recorded| recorded != &verified)
            || !verify_installation_files(
                install.active_version_dir.as_deref()?,
                self.bootstrapper_auth_policy(),
            )
            .healthy
        {
            return None;
        }
        let guid = install.active_version.as_deref()?;
        if cfg.required_update_versions.contains(guid) {
            return None;
        }
        let pinned = (cfg.install_mode == InstallMode::Managed).then(|| guid.to_string());
        let (pin_id, target_generation) = if let Some(guid) = pinned.as_deref() {
            let (pin_id, generation) = self.pin_managed_version(guid);
            (Some(pin_id), generation)
        } else {
            (None, self.current_launch_target_generation())
        };
        Some(PreparedLaunchLease {
            target: PreparedLaunchTarget {
                install_mode: cfg.install_mode,
                target_generation,
                versions_root: Some(root),
                installation: install,
                executable_path: Some(path),
                dispatch_direct_executable: true,
                pinned_managed_version: pinned,
                verified_product_version: Some(verified),
            },
            engine: self.clone(),
            pin_id,
        })
    }

    #[cfg(windows)]
    fn enforce_launch_product_version(&self) -> bool {
        // Unsigned process fixtures exercise launch coordination independently of PE verification.
        #[cfg(test)]
        return self.0.product_version_hook.is_some();
        #[cfg(not(test))]
        true
    }

    #[cfg(windows)]
    fn launch_product_version(&self, path: &std::path::Path) -> Option<String> {
        #[cfg(test)]
        if let Some(hook) = &self.0.product_version_hook {
            return hook(path);
        }
        crate::bootstrapper::version::player_product_version(path)
    }

    #[cfg(windows)]
    fn ensure_official_update_idle(&self) -> Result<(), BootstrapperError> {
        self.ensure_official_update_job_idle()?;
        #[cfg(test)]
        if self.0.product_version_hook.is_some() {
            return Ok(());
        }
        let scan = crate::platform::observe_all_players().map_err(|_| {
            BootstrapperError::new(
                ErrorKind::Contention,
                "Could not confirm the Official Roblox updater is idle.",
            )
        })?;
        if scan.bootstrapper_active {
            return Err(BootstrapperError::new(
                ErrorKind::Contention,
                "Wait for the Official Roblox installer to finish before launching.",
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    fn ensure_official_update_job_idle(&self) -> Result<(), BootstrapperError> {
        #[cfg(test)]
        if self.0.product_version_hook.is_some() {
            return official_updater::ensure_idle(&self.test_official_update_job_name());
        }
        official_updater::ensure_idle(official_updater::JOB_NAME)
    }

    #[cfg(all(windows, test))]
    fn test_official_update_job_name(&self) -> String {
        format!(
            r"Local\RoLauncher.LaunchTest.{}",
            self.0
                .store
                .directory
                .file_name()
                .unwrap()
                .to_string_lossy()
        )
    }

    #[cfg(windows)]
    async fn prepare_official_launch_version(
        &self,
        root: Option<&std::path::Path>,
        install: &RobloxInstallationReport,
        cfg: &crate::bootstrapper::SavedBootstrapperConfig,
    ) -> Result<(PathBuf, String, String), BootstrapperError> {
        self.ensure_official_update_idle()?;
        let (Some(root), Some(guid), Some(directory), Some(exe)) = (
            root,
            install.active_version.as_deref(),
            install.active_version_dir.as_deref(),
            install
                .active_executable_path
                .as_deref()
                .map(std::path::Path::new),
        ) else {
            return Err(BootstrapperError::new(
                ErrorKind::Compatibility,
                "No selected Official Roblox installation is available.",
            ));
        };
        if !matches!(
            install.install_root_kind,
            InstallRootKind::Official | InstallRootKind::External
        ) || install.blocks_direct_launch()
        {
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                "The Official Roblox launch target could not be verified.",
            ));
        }
        let report = verify_installation_files(directory, self.bootstrapper_auth_policy());
        let installed = self
            .launch_product_version(exe)
            .filter(|_| report.healthy)
            .ok_or_else(|| {
                BootstrapperError::new(
                    ErrorKind::Integrity,
                    "Could not verify the selected Official Roblox executable and product version.",
                )
            })?;
        let channel = normalize_channel(
            &crate::roblox_install::read_registry_player_channel()
                .unwrap_or_else(|| "production".into()),
        )?;
        let http = self.bootstrapper_http_client()?;
        let endpoints = self.bootstrapper_endpoints();
        let force_refresh = cfg.required_update_versions.contains(guid);
        let latest = self
            .launch_version_metadata_locked(
                &http,
                &endpoints,
                &channel,
                Some(&installed),
                force_refresh,
            )
            .await?;
        if guid == latest.client_version_upload && installed == latest.version {
            if cfg.required_update_versions.contains(guid) {
                return Err(BootstrapperError::new(
                    ErrorKind::Compatibility,
                    "Roblox requires an update for this installation, but no newer release is available.",
                ));
            }
            return Ok((root.into(), guid.into(), installed));
        }
        if guid == latest.client_version_upload {
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                "Official executable product version disagrees with its deployment identifier.",
            ));
        }
        if install.install_root_kind == InstallRootKind::External {
            return Err(BootstrapperError::new(
                ErrorKind::ManualUpdate,
                format!(
                    "Update the selected Roblox Player through its own launcher, then choose the updated executable. Installed: {installed}. Current: {}.",
                    latest.version
                ),
            ));
        }
        let installer = directory.join("RobloxPlayerInstaller.exe");
        let expected_root = official_install_paths().0;
        #[cfg(test)]
        let expected_root = if self.0.official_updater_hook.is_some() {
            Some(root.to_path_buf())
        } else {
            expected_root
        };
        let safely_updatable = expected_root.as_deref() == Some(root)
            && crate::bootstrapper::distribution::is_default_channel(&channel)
            && cfg.auto_update
            && official_updater::supports_handler(install.protocol_handler_kind)
            && (install.protocol_handler_kind != ProtocolHandlerKind::RoLauncher
                || cfg.protocol_registration_enabled)
            && installer.is_file()
            && !is_reparse_or_symlink(&installer);
        if !safely_updatable {
            let recovery = if cfg.auto_update {
                "RoLauncher cannot safely run the stock updater for this installation. Update through the Roblox installer."
            } else {
                "Auto-update is off. Turn it on in Roblox Client settings or update through the Roblox installer."
            };
            return Err(BootstrapperError::new(
                ErrorKind::ManualUpdate,
                format!(
                    "Installed Official Roblox version: {installed}. Newer version: {}. {recovery}",
                    latest.version
                ),
            ));
        }
        self.bootstrapper_auth_policy()
            .verify(&installer, "Roblox Corporation")
            .map_err(|error| BootstrapperError::new(ErrorKind::Integrity, error))?;
        // A non-blocking acquisition avoids waiting for the dispatch slot while holding
        // the installation lock. No Player handoff can begin while the updater runs.
        let _launch_slot = self.0.launch_slot.try_lock().map_err(|_| {
            BootstrapperError::new(
                ErrorKind::Contention,
                "Wait for Roblox startup to finish before updating the Official installation.",
            )
        })?;
        self.reconcile_account_startup(None, self.now());
        {
            let coordinator = self.0.launch_coordinator.lock().unwrap();
            if coordinator.last_dispatched.is_some() || coordinator.browser_startup.is_some() {
                return Err(BootstrapperError::new(
                    ErrorKind::Contention,
                    "Wait for Roblox startup to finish before updating the Official installation.",
                ));
            }
        }
        let update_result = self.run_verified_official_updater(&installer).await;
        if let Err(busy) = self.ensure_official_update_idle() {
            return Err(update_result.err().unwrap_or(busy));
        }
        let restore_protocol_if_enabled = || {
            if cfg.protocol_registration_enabled
                && let Err(err) = self.reapply_browser_registration(cfg, true)
            {
                self.0.journal.record(
                    "bootstrapper_protocol_reapply_failed",
                    serde_json::json!({ "error": err }),
                );
            }
        };
        let (updated_root, updated) = self.discover_official_installations();
        if updated_root.as_deref() != Some(root) || updated.target_mismatch {
            restore_protocol_if_enabled();
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                "The selected Official installation changed during the update.",
            ));
        }
        let changed = updated.active_installation_id != install.active_installation_id;
        if changed
            && (update_result.is_err()
                || updated.active_version.as_deref() != Some(latest.client_version_upload.as_str()))
        {
            restore_protocol_if_enabled();
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                "The Official updater changed the selected deployment unexpectedly. Start a fresh launch after verifying Roblox.",
            ));
        }
        if let Err(err) = update_result {
            restore_protocol_if_enabled();
            return Err(err);
        }
        if updated.active_version.as_deref() != Some(latest.client_version_upload.as_str()) {
            restore_protocol_if_enabled();
            return Err(BootstrapperError::new(
                ErrorKind::Unavailable,
                "The Official updater did not activate the expected release.",
            ));
        }
        if updated
            .active_executable_path
            .as_deref()
            .map(std::path::Path::new)
            .and_then(|path| self.launch_product_version(path))
            .as_deref()
            != Some(latest.version.as_str())
        {
            restore_protocol_if_enabled();
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                "The Official updater did not activate the verified release in the selected installation.",
            ));
        }
        self.ensure_official_update_idle()?;
        self.bump_launch_target_generation();
        restore_protocol_if_enabled();
        Ok((root.into(), latest.client_version_upload, latest.version))
    }

    #[cfg(windows)]
    async fn run_verified_official_updater(
        &self,
        installer: &std::path::Path,
    ) -> Result<(), BootstrapperError> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let store = self.protocol_registry_store()?;
        let backup = cfg
            .protocol_restore_after_reapply
            .as_ref()
            .or(cfg.previous_protocol_backup.as_ref());
        for protocol in PROTOCOL_KEYS {
            let Some(command) = store.read_value(
                &format!("Software\\Classes\\{protocol}\\shell\\open\\command"),
                "",
            )?
            else {
                continue;
            };
            let owned = cfg.protocol_registration_enabled
                && backup.is_some_and(|backup| {
                    backup.keys.iter().any(|entry| {
                        entry.protocol == *protocol
                            && entry.registered_command.as_deref().is_some_and(|expected| {
                                expected.trim().eq_ignore_ascii_case(command.data.trim())
                            })
                    })
                });
            if !owned && !self.is_verified_stock_protocol_command(&command.data) {
                return Err(BootstrapperError::new(
                    ErrorKind::ManualUpdate,
                    "A custom Roblox protocol handler is registered. Review Roblox associations in Windows Settings > Apps > Default apps, or update through the Roblox installer.",
                ));
            }
        }
        #[cfg(test)]
        if let Some(hook) = &self.0.official_updater_hook {
            return hook(installer);
        }
        let scan = crate::platform::observe_all_players().map_err(|_| {
            BootstrapperError::new(
                ErrorKind::Contention,
                "Could not confirm Roblox is idle before the Official update.",
            )
        })?;
        if !scan.players.is_empty()
            || scan.rejected > 0
            || scan.inaccessible > 0
            || scan.bootstrapper_active
        {
            return Err(BootstrapperError::new(
                ErrorKind::Contention,
                "Close Roblox and its installer before updating the Official installation.",
            ));
        }
        // The verified stock installer receives no launch URI or authentication material.
        OfficialUpdater::start(installer)?
            .wait(Duration::from_secs(90))
            .await
    }

    pub(super) fn invalidate_launch_version_metadata(&self) {
        *self.0.launch_version_metadata.lock().unwrap() = None;
    }

    fn cache_launch_version_metadata(&self, channel: &str, version: &ClientVersionInfo) {
        *self.0.launch_version_metadata.lock().unwrap() = Some(LaunchVersionMetadata {
            channel: channel.into(),
            fetched_at: self.now(),
            version: version.clone(),
        });
    }

    // The installation operation lock serializes the fetch and cache publication.
    async fn launch_version_metadata_locked(
        &self,
        http: &reqwest::Client,
        endpoints: &DistributionEndpoints,
        channel: &str,
        installed: Option<&str>,
        force_refresh: bool,
    ) -> Result<ClientVersionInfo, BootstrapperError> {
        if !force_refresh
            && let Some(cached) = self.0.launch_version_metadata.lock().unwrap().as_ref()
            && cached.channel == channel
            && self.now().saturating_duration_since(cached.fetched_at) < LAUNCH_METADATA_TTL
            && reject_downgrade(installed, &cached.version).is_ok()
        {
            return Ok(cached.version.clone());
        }
        let mut version = fetch_client_version(http, endpoints, channel).await?;
        if let Err(discrepancy) = reject_downgrade(installed, &version) {
            let mut alternate = endpoints.clone();
            std::mem::swap(
                &mut alternate.primary_version_base,
                &mut alternate.fallback_version_base,
            );
            version = fetch_client_version(http, &alternate, channel)
                .await
                .map_err(|_| discrepancy)?;
            reject_downgrade(installed, &version)?;
        }
        self.cache_launch_version_metadata(channel, &version);
        Ok(version)
    }

    fn bootstrapper_http_client(&self) -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .use_rustls_tls()
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| format!("Unable to initialize bootstrapper HTTP client: {e}"))
    }

    fn bootstrapper_endpoints(&self) -> DistributionEndpoints {
        #[cfg(test)]
        if let Some(endpoints) = self
            .0
            .bootstrapper_endpoints_override
            .lock()
            .unwrap()
            .clone()
        {
            return endpoints;
        }
        DistributionEndpoints::default()
    }

    fn bootstrapper_auth_policy(&self) -> AuthenticodePolicy {
        #[cfg(test)]
        if let Some(policy) = *self.0.bootstrapper_auth_policy_override.lock().unwrap() {
            return policy;
        }
        AuthenticodePolicy::NativeWindows
    }

    fn protocol_registry_store(&self) -> Result<Arc<dyn ProtocolRegistryStore>, String> {
        #[cfg(test)]
        if let Some(store) = self.0.protocol_registry_override.lock().unwrap().clone() {
            return Ok(store);
        }
        #[cfg(windows)]
        {
            Ok(Arc::new(WindowsHkcuRegistry))
        }
        #[cfg(not(windows))]
        {
            Err("Protocol handler registration is only supported on Windows.".to_string())
        }
    }

    pub(super) fn pinned_managed_versions(&self) -> BTreeSet<String> {
        let mut pinned: BTreeSet<_> = self
            .0
            .launch_pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_pins
            .values()
            .cloned()
            .collect();
        let coordinator = self.0.launch_coordinator.lock().unwrap();
        pinned.extend(
            coordinator
                .browser_startup
                .as_ref()
                .and_then(|pending| pending.managed_version.clone()),
        );
        pinned
    }

    pub(super) fn current_launch_target_generation(&self) -> u64 {
        self.0
            .launch_pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .target_generation
    }

    pub(super) fn bump_launch_target_generation(&self) -> u64 {
        let mut pins = self.0.launch_pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.target_generation = pins.target_generation.saturating_add(1);
        pins.target_generation
    }

    fn pin_managed_version(&self, version_guid: &str) -> (u64, u64) {
        let mut pins = self.0.launch_pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.next_pin_id = pins.next_pin_id.saturating_add(1);
        let id = pins.next_pin_id;
        pins.active_pins.insert(id, version_guid.to_string());
        (id, pins.target_generation)
    }

    #[cfg(test)]
    pub(super) fn set_protocol_registry_override_for_test(
        &self,
        store: Option<Arc<dyn ProtocolRegistryStore>>,
    ) {
        *self.0.protocol_registry_override.lock().unwrap() = store;
    }

    #[cfg(test)]
    pub(super) fn set_bootstrapper_endpoints_override_for_test(
        &self,
        endpoints: Option<DistributionEndpoints>,
    ) {
        *self.0.bootstrapper_endpoints_override.lock().unwrap() = endpoints;
    }

    #[cfg(test)]
    pub(crate) fn set_bootstrapper_auth_policy_override_for_test(
        &self,
        policy: Option<AuthenticodePolicy>,
    ) {
        *self.0.bootstrapper_auth_policy_override.lock().unwrap() = policy;
    }

    #[cfg(test)]
    pub(crate) fn set_protocol_launch_hook_for_test(
        &self,
        hook: Option<super::ProtocolLaunchHook>,
    ) {
        *self.0.protocol_launch_hook.lock().unwrap() = hook;
    }

    #[cfg(test)]
    pub(super) fn prepared_launch_target_for_test(&self) -> PreparedLaunchTarget {
        let install_mode = self
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .install_mode;
        let target_generation = self.current_launch_target_generation();
        let (versions_root, installation) = self.discover_fastflag_installations();
        let executable_path = installation
            .active_executable_path
            .as_ref()
            .map(PathBuf::from);
        let pinned_managed_version = if install_mode == InstallMode::Managed {
            installation.active_version.clone()
        } else {
            None
        };
        PreparedLaunchTarget {
            install_mode,
            target_generation,
            versions_root,
            installation,
            dispatch_direct_executable: install_mode == InstallMode::Managed
                && executable_path.is_some(),
            executable_path,
            pinned_managed_version,
            #[cfg(windows)]
            verified_product_version: None,
        }
    }

    #[cfg(test)]
    pub(super) fn launch_pin_count_for_test(&self) -> usize {
        self.0
            .launch_pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_pins
            .len()
    }

    #[cfg(test)]
    pub(super) async fn run_bootstrapper_deploy_for_test(
        &self,
        prefer_official_migration: bool,
        force_reinstall: bool,
    ) -> Result<(), String> {
        let _op_guard = self.0.bootstrapper_op_lock.lock().await;
        let res = self
            .run_bootstrapper_deploy(prefer_official_migration, force_reinstall)
            .await;
        let mut p = self.0.bootstrapper_progress.lock().unwrap();
        match &res {
            Ok(()) => {
                p.phase = BootstrapperPhase::Ready;
                p.message = "Managed Roblox installation is ready.".to_string();
                p.cancellable = false;
                p.error = None;
                p.updated_at = Utc::now();
            }
            Err(err) => {
                p.phase = BootstrapperPhase::Failed;
                p.message = "Bootstrapper operation failed.".to_string();
                p.cancellable = false;
                p.error = Some(err.to_string());
                p.updated_at = Utc::now();
            }
        }
        res.map_err(Into::into)
    }

    /// Returns the current bootstrapper configuration, health, cache metrics, and progress.
    pub fn bootstrapper_view(&self) -> BootstrapperView {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let data_dir = &self.0.store.directory;
        let layout = ManagedLayout::from_data_dir(data_dir);
        let install_state = layout.load_state().unwrap_or_default();
        let (mut health, integrity) =
            inspect_managed_health(data_dir, self.bootstrapper_auth_policy());
        let progress = self.0.bootstrapper_progress.lock().unwrap().clone();
        if progress.phase.is_active() {
            health = InstallHealth::InProgress;
        }
        let cache = cache_stats(&layout.downloads_dir);
        let official = discover_default_installations();
        let can_import_official = official.active_version.is_some();
        let (_root, active_install) = self.discover_fastflag_installations();
        let protocol_registration_owned = cfg
            .protocol_restore_after_reapply
            .as_ref()
            .or(cfg.previous_protocol_backup.as_ref())
            .filter(|_| cfg.protocol_registration_enabled)
            .and_then(|backup| {
                let store = self.protocol_registry_store().ok()?;
                let mut owned = true;
                for protocol in PROTOCOL_KEYS {
                    let expected = backup
                        .keys
                        .iter()
                        .find(|key| key.protocol == *protocol)
                        .and_then(|key| key.registered_command.as_deref());
                    let current = store
                        .read_value(
                            &format!("Software\\Classes\\{protocol}\\shell\\open\\command"),
                            "",
                        )
                        .ok()?;
                    owned &= expected
                        .zip(current.as_ref())
                        .is_some_and(|(expected, current)| {
                            current.data.trim().eq_ignore_ascii_case(expected.trim())
                        });
                }
                Some(owned)
            });

        BootstrapperView {
            install_mode: cfg.install_mode,
            external_player_path: cfg.external_player_path,
            apply_external_configuration: cfg.apply_external_configuration,
            channel: cfg.channel,
            auto_update: cfg.auto_update,
            max_download_concurrency: cfg.max_download_concurrency,
            protocol_registration_enabled: cfg.protocol_registration_enabled,
            protocol_registration_owned,
            health,
            installed_version_guid: install_state.active_version_guid,
            installed_client_version: install_state.active_client_version,
            latest_remote_version: install_state.latest_remote_version,
            latest_remote_guid: install_state.latest_remote_guid,
            last_checked_at: install_state.last_checked_at,
            last_verified_at: install_state.last_verified_at,
            managed_directory: layout.root.to_string_lossy().into_owned(),
            can_import_official,
            official_active_version: official.active_version,
            integrity,
            cache,
            progress,
            active_installation: RobloxInstallationView::from(&active_install),
        }
    }

    /// Returns the live asynchronous operation progress snapshot.
    pub fn bootstrapper_progress(&self) -> BootstrapperProgress {
        self.0.bootstrapper_progress.lock().unwrap().clone()
    }

    /// Recovers any interrupted HKCU protocol registration or restoration transaction.
    pub(super) fn recover_pending_protocol_registration(&self) -> Result<(), String> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let Some(pending) = cfg.pending_protocol_operation else {
            return Ok(());
        };
        #[cfg(windows)]
        self.ensure_official_update_idle()?;
        let store = self.protocol_registry_store()?;
        let backup = match pending {
            PendingProtocolOperation::Registering => cfg.previous_protocol_backup.as_ref(),
            PendingProtocolOperation::Reapplying => cfg.protocol_reapply_snapshot.as_ref(),
            PendingProtocolOperation::Restoring => cfg
                .protocol_restore_after_reapply
                .as_ref()
                .or(cfg.previous_protocol_backup.as_ref()),
        };
        let outcome = if let Some(backup) = backup {
            let allow_partial = pending == PendingProtocolOperation::Registering;
            #[cfg(windows)]
            let cleaned;
            #[cfg(windows)]
            let backup = if pending == PendingProtocolOperation::Restoring {
                cleaned = Self::restorable_protocol_backup(backup);
                &cleaned
            } else {
                backup
            };
            Some(if pending == PendingProtocolOperation::Reapplying {
                #[cfg(windows)]
                {
                    restore_protocol_handler_for_reapply_recovery_with(&*store, backup)?
                }
                #[cfg(not(windows))]
                {
                    restore_protocol_handler_with(&*store, backup, false)?
                }
            } else {
                restore_protocol_handler_with(&*store, backup, allow_partial)?
            })
        } else {
            None
        };
        self.transaction(|s| {
            let b = &mut s.database.bootstrapper;
            if pending != PendingProtocolOperation::Reapplying {
                b.protocol_registration_enabled = false;
                b.previous_protocol_backup = None;
                b.protocol_restore_after_reapply = None;
            }
            b.protocol_reapply_snapshot = None;
            b.pending_protocol_operation = None;
            Ok(())
        })?;
        self.bump_launch_target_generation();
        self.0.journal.record(
            "bootstrapper_protocol_recovery",
            serde_json::json!({
                "operation": match pending {
                    PendingProtocolOperation::Registering => "registering",
                    PendingProtocolOperation::Reapplying => "reapplying",
                    PendingProtocolOperation::Restoring => "restoring",
                },
                "restored": outcome.as_ref().map(|o| &o.restored_protocols),
                "preserved_external": outcome.as_ref().map(|o| &o.preserved_external_protocols),
            }),
        );
        Ok(())
    }

    #[cfg(windows)]
    fn restorable_protocol_backup(
        backup: &crate::bootstrapper::ProtocolBackup,
    ) -> crate::bootstrapper::ProtocolBackup {
        let mut restored = backup.clone();
        for entry in &mut restored.keys {
            let Some(command) = entry.command.as_deref() else {
                continue;
            };
            let handler = crate::roblox_install::parse_protocol_command(command);
            let removed_stock_executable = handler.kind == ProtocolHandlerKind::OfficialPlayer
                && handler
                    .exe_path
                    .as_deref()
                    .map(std::path::Path::new)
                    .is_none_or(|path| !path.is_file() || is_reparse_or_symlink(path));
            if removed_stock_executable {
                entry.command = None;
                entry.command_value = None;
                entry.default_icon = None;
                entry.default_icon_value = None;
            }
        }
        restored
    }

    #[cfg(windows)]
    fn is_verified_stock_protocol_command(&self, command: &str) -> bool {
        let handler = crate::roblox_install::parse_protocol_command(command);
        #[cfg(test)]
        let expected_root = self
            .0
            .fastflag_test_override
            .lock()
            .unwrap()
            .as_ref()
            .map(|(root, _)| root.clone())
            .or_else(|| official_install_paths().0);
        #[cfg(not(test))]
        let expected_root = official_install_paths().0;
        handler.kind == ProtocolHandlerKind::OfficialPlayer
            && handler
                .versions_root
                .as_deref()
                .map(crate::roblox_install::canonical_root_path_string)
                == expected_root
                    .as_deref()
                    .map(crate::roblox_install::canonical_root_path_string)
            && handler
                .exe_path
                .as_deref()
                .map(std::path::Path::new)
                .is_some_and(|path| {
                    !is_reparse_or_symlink(path)
                        && path.parent().is_some_and(|dir| !is_reparse_or_symlink(dir))
                        && self
                            .bootstrapper_auth_policy()
                            .verify(path, "Roblox Corporation")
                            .is_ok()
                })
    }

    #[cfg(windows)]
    fn is_rolauncher_protocol_command(command: &str) -> bool {
        crate::roblox_install::parse_protocol_command(command).kind
            == ProtocolHandlerKind::RoLauncher
    }

    #[cfg(windows)]
    fn backfill_legacy_display_name_backup(
        previous: &mut ProtocolKeyBackup,
        current: &ProtocolKeyBackup,
    ) -> bool {
        if !previous.existed {
            return false;
        }
        let mut updated = false;
        if previous.friendly_app_name_state() == CapturedRegistryValue::Unknown
            && current
                .shell_open_friendly_app_name_value
                .as_ref()
                .is_none_or(|v| v.data != PROTOCOL_FRIENDLY_APP_NAME)
        {
            previous
                .shell_open_friendly_app_name_value
                .clone_from(&current.shell_open_friendly_app_name_value);
            previous.shell_open_friendly_app_name_captured = true;
            updated = true;
        }
        if previous.application_name_state() == CapturedRegistryValue::Unknown
            && current
                .application_name_value
                .as_ref()
                .is_none_or(|v| v.data != PROTOCOL_FRIENDLY_APP_NAME)
        {
            previous
                .application_name_value
                .clone_from(&current.application_name_value);
            previous.application_name_captured = true;
            updated = true;
        }
        if previous.application_key_existed_state().is_none()
            && (!current.application_key_existed
                || current
                    .application_name_value
                    .as_ref()
                    .is_none_or(|v| v.data != PROTOCOL_FRIENDLY_APP_NAME))
        {
            previous.application_key_existed = current.application_key_existed;
            previous.application_key_existed_captured = true;
            updated = true;
        }
        updated
    }

    #[cfg(windows)]
    fn sanitize_rolauncher_display_names_with_prior(
        entry: &mut ProtocolKeyBackup,
        prior: Option<&ProtocolKeyBackup>,
    ) {
        let prior = prior.filter(|p| p.existed);
        if entry
            .shell_open_friendly_app_name_value
            .as_ref()
            .is_some_and(|v| v.data == PROTOCOL_FRIENDLY_APP_NAME)
        {
            if let Some(prev) = prior {
                entry
                    .shell_open_friendly_app_name_value
                    .clone_from(&prev.shell_open_friendly_app_name_value);
                entry.shell_open_friendly_app_name_captured =
                    prev.shell_open_friendly_app_name_captured;
            } else {
                entry.shell_open_friendly_app_name_value = None;
                entry.shell_open_friendly_app_name_captured = false;
            }
        }
        if entry
            .application_name_value
            .as_ref()
            .is_some_and(|v| v.data == PROTOCOL_FRIENDLY_APP_NAME)
        {
            if let Some(prev) = prior {
                entry
                    .application_name_value
                    .clone_from(&prev.application_name_value);
                entry.application_name_captured = prev.application_name_captured;
                entry.application_key_existed = prev.application_key_existed;
                entry.application_key_existed_captured = prev.application_key_existed_captured;
            } else {
                entry.application_name_value = None;
                entry.application_name_captured = false;
                entry.application_key_existed = false;
                entry.application_key_existed_captured = false;
            }
        }
    }

    #[cfg(windows)]
    fn reapply_browser_registration(
        &self,
        cfg: &crate::bootstrapper::SavedBootstrapperConfig,
        best_effort_preserve_external: bool,
    ) -> Result<(), String> {
        self.ensure_official_update_idle()?;
        let store = self.protocol_registry_store()?;
        let exe = std::env::current_exe()
            .map_err(|_| "Cannot locate RoLauncher executable for protocol registration.")?;
        let snapshot = capture_protocol_backup_with(&*store, &exe)?;
        let mut restore = if let Some(existing) = cfg
            .protocol_restore_after_reapply
            .as_ref()
            .or(cfg.previous_protocol_backup.as_ref())
        {
            existing.clone()
        } else {
            let mut keys = Vec::with_capacity(snapshot.keys.len());
            for current in &snapshot.keys {
                if let Some(cmd) = current.command.as_deref() {
                    if Self::is_rolauncher_protocol_command(cmd) {
                        keys.push(ProtocolKeyBackup {
                            protocol: current.protocol.clone(),
                            existed: false,
                            exact_schema_v2: true,
                            application_key_existed_captured: true,
                            shell_open_friendly_app_name_captured: true,
                            application_name_captured: true,
                            registered_command: current.registered_command.clone(),
                            registered_icon: current.registered_icon.clone(),
                            ..Default::default()
                        });
                        continue;
                    }
                    if !self.is_verified_stock_protocol_command(cmd) {
                        if best_effort_preserve_external {
                            self.0.journal.record(
                                "bootstrapper_protocol_external_preserved",
                                serde_json::json!({ "protocol": current.protocol }),
                            );
                            return Ok(());
                        }
                        return Err("Another application owns a Roblox protocol. Choose your preferred handler in Windows Settings > Apps > Default apps.".into());
                    }
                }
                let mut entry = current.clone();
                Self::sanitize_rolauncher_display_names_with_prior(&mut entry, None);
                keys.push(entry);
            }
            ProtocolBackup { keys }
        };

        let mut changed = false;
        for current in &snapshot.keys {
            let previous = restore
                .keys
                .iter_mut()
                .find(|entry| entry.protocol == current.protocol)
                .ok_or("The original browser registration backup is incomplete.")?;
            let still_owned = current
                .command
                .as_deref()
                .zip(previous.registered_command.as_deref())
                .is_some_and(|(current, owned)| current.trim().eq_ignore_ascii_case(owned.trim()));
            let is_other_rolauncher = !still_owned
                && current
                    .command
                    .as_deref()
                    .is_some_and(Self::is_rolauncher_protocol_command);
            if !still_owned && !is_other_rolauncher {
                if current
                    .command
                    .as_deref()
                    .is_some_and(|command| !self.is_verified_stock_protocol_command(command))
                {
                    if best_effort_preserve_external {
                        self.0.journal.record(
                            "bootstrapper_protocol_external_preserved",
                            serde_json::json!({ "protocol": current.protocol }),
                        );
                        return Ok(());
                    }
                    return Err("Another application owns a Roblox protocol. Choose your preferred handler in Windows Settings > Apps > Default apps.".into());
                }
                let prior = previous.clone();
                *previous = current.clone();
                Self::sanitize_rolauncher_display_names_with_prior(previous, Some(&prior));
                changed = true;
            } else {
                changed |= Self::backfill_legacy_display_name_backup(previous, current);
                if is_other_rolauncher {
                    changed = true;
                }
            }
            let friendly_name_matches = current
                .shell_open_friendly_app_name_value
                .as_ref()
                .is_some_and(|value| value.data == PROTOCOL_FRIENDLY_APP_NAME);
            let app_name_matches = current
                .application_name_value
                .as_ref()
                .is_some_and(|value| value.data == PROTOCOL_FRIENDLY_APP_NAME);
            let command_matches_expected = current
                .command
                .as_deref()
                .zip(current.registered_command.as_deref())
                .is_some_and(|(cur, exp)| cur.trim().eq_ignore_ascii_case(exp.trim()));
            changed |= !command_matches_expected || !friendly_name_matches || !app_name_matches;
            previous
                .registered_command
                .clone_from(&current.registered_command);
            previous
                .registered_icon
                .clone_from(&current.registered_icon);
        }
        if !changed {
            return Ok(());
        }
        self.transaction(|s| {
            let cfg = &mut s.database.bootstrapper;
            cfg.protocol_reapply_snapshot = Some(snapshot.clone());
            cfg.pending_protocol_operation = Some(PendingProtocolOperation::Reapplying);
            Ok(())
        })?;
        let result = apply_protocol_registration_with(&*store, &snapshot, &exe).and_then(|()| {
            self.transaction(|s| {
                let cfg = &mut s.database.bootstrapper;
                cfg.protocol_reapply_snapshot = None;
                if cfg.previous_protocol_backup.is_none() {
                    cfg.previous_protocol_backup = Some(restore.clone());
                }
                cfg.protocol_restore_after_reapply = Some(restore);
                cfg.pending_protocol_operation = None;
                Ok(())
            })
        });
        if result.is_err() {
            self.recover_pending_protocol_registration()?;
        }
        result?;
        self.bump_launch_target_generation();
        Ok(())
    }

    /// Best-effort startup reconciliation preserving saved browser protocol integration across updates.
    #[cfg(windows)]
    pub fn reconcile_protocol_registration_on_startup(&self) {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if !cfg.protocol_registration_enabled || cfg.pending_protocol_operation.is_some() {
            return;
        }
        let Ok(_operation) = self.0.bootstrapper_op_lock.try_lock() else {
            return;
        };
        if let Err(err) = self.reapply_browser_registration(&cfg, true) {
            self.0.journal.record(
                "bootstrapper_protocol_startup_reconcile_failed",
                serde_json::json!({ "error": err }),
            );
        }
    }

    /// Best-effort protocol registration recovery run on Engine startup.
    pub(super) fn recover_pending_protocol_registration_on_startup(&self) {
        if let Err(err) = self.recover_pending_protocol_registration() {
            self.0.journal.record(
                "bootstrapper_protocol_recovery_failed",
                serde_json::json!({ "error": err }),
            );
        }
    }

    /// Applies the installer's browser task without displacing a third-party handler.
    ///
    /// # Errors
    ///
    /// Returns an error if settings or registration could not be read or saved.
    #[cfg(windows)]
    pub fn set_installer_browser_registration(&self, enabled: bool) -> Result<(), String> {
        let repair = enabled
            && self
                .0
                .state
                .lock()
                .unwrap()
                .database
                .bootstrapper
                .protocol_registration_enabled;
        self.update_bootstrapper_settings_inner(
            UpdateBootstrapperRequest {
                protocol_registration_enabled: (!repair).then_some(enabled),
                restore_protocol_registration: repair,
                ..Default::default()
            },
            true,
        )?;
        Ok(())
    }

    /// Updates bootstrapper settings, including explicit install mode and transactional HKCU protocol registration.
    pub fn update_bootstrapper_settings(
        &self,
        req: UpdateBootstrapperRequest,
    ) -> Result<BootstrapperView, String> {
        self.update_bootstrapper_settings_inner(req, false)
    }

    fn update_bootstrapper_settings_inner(
        &self,
        req: UpdateBootstrapperRequest,
        #[cfg_attr(not(windows), allow(unused_variables))] from_installer: bool,
    ) -> Result<BootstrapperView, String> {
        if req.external_player_path.is_some()
            || req.apply_external_configuration.is_some()
            || req.install_mode == Some(InstallMode::External)
        {
            return self.update_external_client_selection(req);
        }
        let next_channel = match req.channel {
            Some(ref raw) => Some(normalize_channel(raw)?),
            None => None,
        };
        let has_pending_protocol_operation = self
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .pending_protocol_operation
            .is_some();
        #[cfg(windows)]
        let _protocol_operation = (req.protocol_registration_enabled.is_some()
            || req.restore_protocol_registration
            || has_pending_protocol_operation)
            .then(|| {
                self.0
                    .bootstrapper_op_lock
                    .try_lock()
                    .map_err(|_| "Wait for Roblox installation preparation to finish.")
            })
            .transpose()?;

        if has_pending_protocol_operation {
            self.recover_pending_protocol_registration()?;
        }

        let prev_cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if req.restore_protocol_registration {
            #[cfg(not(windows))]
            return Err("Browser registration recovery is only supported on Windows.".into());
            #[cfg(windows)]
            {
                if !prev_cfg.protocol_registration_enabled {
                    return Err(
                        "Enable browser integration before requesting registration recovery."
                            .into(),
                    );
                }
                if req.protocol_registration_enabled.is_some()
                    || req.install_mode.is_some()
                    || req.channel.is_some()
                    || req.auto_update.is_some()
                    || req.max_download_concurrency.is_some()
                {
                    return Err(
                        "Restore browser integration separately from other settings changes."
                            .into(),
                    );
                }
                self.reapply_browser_registration(&prev_cfg, from_installer)?;
                return Ok(self.bootstrapper_view());
            }
        }
        let mode_changed = req
            .install_mode
            .is_some_and(|mode| mode != prev_cfg.install_mode);
        let desired_proto = req
            .protocol_registration_enabled
            .filter(|&enable| enable != prev_cfg.protocol_registration_enabled);

        let Some(enable_proto) = desired_proto else {
            self.transaction(|s| {
                let b = &mut s.database.bootstrapper;
                if let Some(mode) = req.install_mode {
                    b.install_mode = mode;
                }
                if let Some(ref ch) = next_channel {
                    b.channel = ch.clone();
                }
                if let Some(auto) = req.auto_update {
                    b.auto_update = auto;
                }
                if let Some(conc) = req.max_download_concurrency {
                    b.max_download_concurrency = conc.clamp(1, 8);
                }
                if !from_installer && req.protocol_registration_enabled.is_some() {
                    b.protocol_registration_explicitly_set = true;
                }
                Ok(())
            })?;
            if mode_changed || next_channel.is_some() {
                self.invalidate_launch_version_metadata();
                self.bump_launch_target_generation();
            }
            return Ok(self.bootstrapper_view());
        };

        #[cfg(windows)]
        self.ensure_official_update_idle()?;
        let store = self.protocol_registry_store()?;
        if enable_proto {
            #[cfg(windows)]
            if from_installer
                && prev_cfg.protocol_registration_explicitly_set
                && !prev_cfg.protocol_registration_enabled
            {
                return Ok(self.bootstrapper_view());
            }
            let exe = std::env::current_exe().map_err(|_| {
                "Cannot locate RoLauncher executable for protocol registration.".to_string()
            })?;
            let snapshot = capture_protocol_backup_with(&*store, &exe)?;
            let mut persisted_backup = snapshot.clone();
            #[cfg(windows)]
            if from_installer
                && snapshot.keys.iter().any(|entry| {
                    entry.command.as_deref().is_some_and(|command| {
                        entry
                            .registered_command
                            .as_deref()
                            .is_none_or(|owned| !command.trim().eq_ignore_ascii_case(owned.trim()))
                            && !Self::is_rolauncher_protocol_command(command)
                            && !self.is_verified_stock_protocol_command(command)
                    })
                })
            {
                return Ok(self.bootstrapper_view());
            }
            #[cfg(windows)]
            for entry in &mut persisted_backup.keys {
                if entry
                    .command
                    .as_deref()
                    .is_some_and(Self::is_rolauncher_protocol_command)
                {
                    entry.existed = false;
                    entry.command = None;
                    entry.command_value = None;
                    entry.default_icon = None;
                    entry.default_icon_value = None;
                    entry.description = None;
                    entry.description_value = None;
                    entry.url_protocol_value = None;
                    entry.shell_open_friendly_app_name_value = None;
                    entry.shell_open_friendly_app_name_captured = true;
                    entry.application_name_value = None;
                    entry.application_name_captured = true;
                    entry.application_key_existed = false;
                    entry.application_key_existed_captured = true;
                } else {
                    Self::sanitize_rolauncher_display_names_with_prior(entry, None);
                }
            }

            // Phase 1: persist backup + Registering marker BEFORE mutating HKCU.
            self.transaction(|s| {
                let b = &mut s.database.bootstrapper;
                b.previous_protocol_backup = Some(persisted_backup.clone());
                b.pending_protocol_operation = Some(PendingProtocolOperation::Registering);
                Ok(())
            })?;

            if let Err(reg_err) = apply_protocol_registration_with(&*store, &snapshot, &exe) {
                if !reg_err.contains("rollback of partial protocol registration also failed") {
                    let _ = self.transaction(|s| {
                        let b = &mut s.database.bootstrapper;
                        b.protocol_registration_enabled = false;
                        b.previous_protocol_backup = None;
                        b.pending_protocol_operation = None;
                        Ok(())
                    });
                }
                return Err(reg_err);
            }

            // Phase 2: commit enabled state and clear pending marker.
            if let Err(db_err) = self.transaction(|s| {
                let b = &mut s.database.bootstrapper;
                if let Some(mode) = req.install_mode {
                    b.install_mode = mode;
                }
                if let Some(ref ch) = next_channel {
                    b.channel = ch.clone();
                }
                if let Some(auto) = req.auto_update {
                    b.auto_update = auto;
                }
                if let Some(conc) = req.max_download_concurrency {
                    b.max_download_concurrency = conc.clamp(1, 8);
                }
                b.protocol_registration_enabled = true;
                b.protocol_registration_explicitly_set = true;
                b.previous_protocol_backup = Some(persisted_backup.clone());
                b.pending_protocol_operation = None;
                Ok(())
            }) {
                return match restore_protocol_handler_with(&*store, &snapshot, true) {
                    Ok(_) => {
                        let _ = self.transaction(|s| {
                            let b = &mut s.database.bootstrapper;
                            b.protocol_registration_enabled = false;
                            b.previous_protocol_backup = None;
                            b.pending_protocol_operation = None;
                            Ok(())
                        });
                        Err(db_err)
                    }
                    Err(rb_err) => Err(format!(
                        "{db_err}; rollback of Windows protocol registration also failed: {rb_err}"
                    )),
                };
            }
            self.bump_launch_target_generation();
        } else {
            // Phase 1: persist Restoring intent BEFORE mutating HKCU.
            self.transaction(|s| {
                s.database.bootstrapper.pending_protocol_operation =
                    Some(PendingProtocolOperation::Restoring);
                Ok(())
            })?;

            if let Some(backup) = prev_cfg
                .protocol_restore_after_reapply
                .as_ref()
                .or(prev_cfg.previous_protocol_backup.as_ref())
            {
                #[cfg(windows)]
                let cleaned = Self::restorable_protocol_backup(backup);
                #[cfg(windows)]
                let backup = &cleaned;
                let outcome = restore_protocol_handler_with(&*store, backup, false)?;
                if !outcome.preserved_external_protocols.is_empty() {
                    self.0.journal.record(
                        "bootstrapper_protocol_external_preserved",
                        serde_json::json!({
                            "protocols": outcome.preserved_external_protocols,
                        }),
                    );
                }
            }

            // Phase 2: commit disabled state; if DB write fails, keep Restoring pending so
            // recovery completes idempotently without clobbering restored/external registry keys.
            self.transaction(|s| {
                let b = &mut s.database.bootstrapper;
                if let Some(mode) = req.install_mode {
                    b.install_mode = mode;
                }
                if let Some(ref ch) = next_channel {
                    b.channel = ch.clone();
                }
                if let Some(auto) = req.auto_update {
                    b.auto_update = auto;
                }
                if let Some(conc) = req.max_download_concurrency {
                    b.max_download_concurrency = conc.clamp(1, 8);
                }
                b.protocol_registration_enabled = false;
                b.protocol_registration_explicitly_set = !from_installer;
                b.previous_protocol_backup = None;
                b.protocol_restore_after_reapply = None;
                b.pending_protocol_operation = None;
                Ok(())
            })?;
            self.bump_launch_target_generation();
        }

        Ok(self.bootstrapper_view())
    }

    fn update_external_client_selection(
        &self,
        req: UpdateBootstrapperRequest,
    ) -> Result<BootstrapperView, String> {
        if req
            .install_mode
            .is_some_and(|mode| mode != InstallMode::External)
            || req.protocol_registration_enabled.is_some()
            || req.restore_protocol_registration
            || req.channel.is_some()
            || req.auto_update.is_some()
            || req.max_download_concurrency.is_some()
        {
            return Err("Change the external client separately from other Roblox settings.".into());
        }
        let _operation = self
            .0
            .bootstrapper_op_lock
            .try_lock()
            .map_err(|_| "Wait for Roblox launch preparation to finish.")?;
        let _customization = self.0.customization_sync_lock.lock().unwrap();
        let _fastflags = self.0.fastflag_sync_lock.lock().unwrap();
        let _dispatch = self.0.dispatch_lock.lock().unwrap();
        let prior = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if req.install_mode.is_none()
            && prior.install_mode != InstallMode::External
            && req.external_player_path.is_none()
        {
            return Err("Select an external Roblox client first.".into());
        }
        let selected = req
            .external_player_path
            .as_ref()
            .or(prior.external_player_path.as_ref());
        let (root, install) = discover_external_player(selected.map(std::path::Path::new));
        let root = root.ok_or("Choose an installed RobloxPlayerBeta.exe.")?;
        let normal = crate::roblox_install::canonical_root_path_string(&root);
        let managed = ManagedLayout::from_data_dir(&self.0.store.directory).versions_dir;
        if normal == crate::roblox_install::canonical_root_path_string(&managed)
            || official_install_paths()
                .0
                .as_deref()
                .is_some_and(|official| {
                    normal == crate::roblox_install::canonical_root_path_string(official)
                })
        {
            return Err(
                "Select Official Roblox or Managed by RoLauncher for that installation.".into(),
            );
        }
        let directory = install
            .active_version_dir
            .as_deref()
            .ok_or("Choose an installed RobloxPlayerBeta.exe.")?;
        if !verify_installation_files(directory, self.bootstrapper_auth_policy()).healthy {
            return Err("The selected installation is incomplete or its Roblox publisher signature could not be verified.".into());
        }
        let path = install.active_executable_path;
        let same_client = path == prior.external_player_path;
        #[cfg(not(test))]
        let registered_path = path.as_deref().map(PathBuf::from);
        self.transaction(|state| {
            if !same_client && prior.external_player_path.is_some()
                && (state.database.accounts.iter().any(|saved| {
                    let account = &saved.account;
                    account.desired_running || account.process.is_some() || account.tracker.is_some()
                }) || !state.database.retired_launches.is_empty())
            {
                return Err("Stop Roblox accounts and wait for pending launches before changing the external executable.".into());
            }
            let cfg = &mut state.database.bootstrapper;
            cfg.install_mode = InstallMode::External;
            cfg.external_player_path = path;
            cfg.apply_external_configuration = req
                .apply_external_configuration
                .unwrap_or(same_client && prior.apply_external_configuration);
            Ok(())
        })?;
        #[cfg(not(test))]
        crate::platform::register_verified_external_player(registered_path);
        self.bump_launch_target_generation();
        drop(_dispatch);
        drop(_fastflags);
        drop(_customization);
        Ok(self.bootstrapper_view())
    }

    /// Checks official Roblox endpoints for a newer WindowsPlayer build.
    pub async fn check_bootstrapper_updates(&self) -> Result<BootstrapperView, String> {
        let _operation = self.0.bootstrapper_op_lock.lock().await;
        let channel = self
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .channel
            .clone();
        let http = self.bootstrapper_http_client()?;
        let endpoints = self.bootstrapper_endpoints();
        let checked = check_for_updates(&self.0.store.directory, &http, &endpoints, &channel)
            .await
            .inspect_err(|_| self.invalidate_launch_version_metadata())?;
        self.cache_launch_version_metadata(
            &channel,
            &ClientVersionInfo {
                version: checked.remote_client_version,
                client_version_upload: checked.remote_version_guid,
                bootstrapper_version: String::new(),
            },
        );
        Ok(self.bootstrapper_view())
    }

    /// Starts an asynchronous managed Roblox install/update (or repair/reinstall) task.
    pub fn start_bootstrapper_operation(
        &self,
        prefer_official_migration: bool,
        force_reinstall: bool,
    ) -> Result<BootstrapperProgress, String> {
        let operation = self
            .0
            .bootstrapper_op_lock
            .clone()
            .try_lock_owned()
            .map_err(|_| "A bootstrapper operation is already in progress.".to_string())?;
        let initial_progress = {
            let mut p = self.0.bootstrapper_progress.lock().unwrap();
            self.0.bootstrapper_cancel.store(false, Ordering::Release);
            *p = BootstrapperProgress {
                phase: BootstrapperPhase::ResolvingVersion,
                message: if force_reinstall {
                    "Preparing clean Roblox reinstall…".to_string()
                } else {
                    "Resolving latest Roblox version…".to_string()
                },
                cancellable: true,
                updated_at: Utc::now(),
                ..Default::default()
            };
            p.clone()
        };

        let engine = self.clone();
        tokio::spawn(async move {
            let _op_guard = operation;
            let res = engine
                .run_bootstrapper_deploy(prefer_official_migration, force_reinstall)
                .await;
            let mut p = engine.0.bootstrapper_progress.lock().unwrap();
            match res {
                Ok(()) => {
                    p.phase = BootstrapperPhase::Ready;
                    p.message = "Managed Roblox installation is ready.".to_string();
                    p.cancellable = false;
                    p.error = None;
                    p.updated_at = Utc::now();
                }
                Err(err) => {
                    let cancelled = err.kind == ErrorKind::Cancelled
                        || engine.0.bootstrapper_cancel.load(Ordering::Acquire);
                    p.phase = if cancelled {
                        BootstrapperPhase::Cancelled
                    } else {
                        BootstrapperPhase::Failed
                    };
                    p.message = if cancelled {
                        "Operation cancelled.".to_string()
                    } else {
                        "Bootstrapper operation failed.".to_string()
                    };
                    p.cancellable = false;
                    p.error = if cancelled { None } else { Some(err.into()) };
                    p.updated_at = Utc::now();
                }
            }
        });

        Ok(initial_progress)
    }

    fn reconcile_managed_configuration(
        &self,
        active_version_guid: &str,
        active_instance_id: Option<&str>,
    ) -> Result<(), String> {
        let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
        let install = discover_managed_installation_with_instance(
            &layout.versions_dir,
            Some(active_version_guid),
            active_instance_id,
        );
        if install.active_version.as_deref() != Some(active_version_guid) {
            return Err(format!(
                "Managed Roblox version '{active_version_guid}' is unavailable after deployment."
            ));
        }

        let _cust_guard = self.0.customization_sync_lock.lock().unwrap();
        let _ff_guard = self.0.fastflag_sync_lock.lock().unwrap();

        self.sync_customization_for_target_locked(Some(&layout.versions_dir), &install)?;
        if let Err(code) =
            self.sync_fastflags_for_target_locked(Some(&layout.versions_dir), &install)
        {
            let detail = self
                .0
                .fastflag_runtime
                .lock()
                .unwrap()
                .last_sync_error
                .clone()
                .unwrap_or_else(|| code.to_string());
            return Err(format!(
                "Failed to deploy FastFlags to managed installation ({code}): {detail}"
            ));
        }
        Ok(())
    }

    async fn run_bootstrapper_deploy(
        &self,
        prefer_official_migration: bool,
        force_reinstall: bool,
    ) -> Result<(), BootstrapperError> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let auth_policy = self.bootstrapper_auth_policy();
        let endpoints = self.bootstrapper_endpoints();
        let http = self.bootstrapper_http_client()?;
        let resolved = resolve_latest_and_official_paths(&http, &endpoints, &cfg.channel).await;
        if self.0.bootstrapper_cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        let (target_info, official_root, official_dl) = resolved?;

        recover_interrupted_installs_with_policy(&self.0.store.directory, auth_policy)?;

        let pinned = self.pinned_managed_versions();
        if pinned.contains(&target_info.client_version_upload) {
            return Err(BootstrapperError::new(
                ErrorKind::Contention,
                "Close or wait for launching Roblox instances using this version before repairing or reinstalling it.",
            ));
        }

        let deployed = deploy_version_with_pins(
            &self.0.store.directory,
            &http,
            &endpoints,
            &target_info,
            &cfg.channel,
            cfg.max_download_concurrency,
            prefer_official_migration && !force_reinstall,
            official_root.as_deref(),
            official_dl.as_deref(),
            &pinned,
            auth_policy,
            &self.0.bootstrapper_cancel,
            &self.0.bootstrapper_progress,
        )
        .await
        .inspect_err(|_| self.invalidate_launch_version_metadata())?;
        self.cache_launch_version_metadata(&cfg.channel, &target_info);
        self.bump_launch_target_generation();

        let install_mode = self
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .install_mode;
        if install_mode == InstallMode::Managed {
            if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
                p.phase = BootstrapperPhase::PreparingConfig;
                p.message = "Deploying FastFlags and Client Customization…".to_string();
                p.cancellable = false;
                p.error = None;
                p.updated_at = Utc::now();
            }
            self.reconcile_managed_configuration(
                &target_info.client_version_upload,
                deployed.active_instance_id.as_deref(),
            )?;
        }
        Ok(())
    }

    /// Requests cooperative cancellation of any active bootstrapper download/extraction.
    pub fn cancel_bootstrapper_operation(&self) -> BootstrapperProgress {
        let mut p = self.0.bootstrapper_progress.lock().unwrap();
        if p.phase.is_active() && p.cancellable {
            self.0.bootstrapper_cancel.store(true, Ordering::Release);
            p.message = "Cancelling…".to_string();
            p.updated_at = Utc::now();
        }
        p.clone()
    }

    /// Clears downloaded package archives not needed by the active managed version.
    pub fn clear_bootstrapper_cache(&self) -> Result<BootstrapperView, String> {
        let _operation = self
            .0
            .bootstrapper_op_lock
            .try_lock()
            .map_err(|_| "A bootstrapper operation is already in progress.".to_string())?;
        let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
        let state = layout.load_state()?;
        let keep = state
            .package_hashes
            .into_values()
            .chain(
                state
                    .pending_transaction
                    .into_iter()
                    .flat_map(|tx| tx.target_package_hashes.into_values()),
            )
            .collect();
        let _ = clear_cache(&layout.downloads_dir, &keep)?;
        Ok(self.bootstrapper_view())
    }

    /// Resolves and pins the verified physical installation target for one launch attempt,
    /// strictly honoring `InstallMode` without silent cross-mode fallback.
    pub(super) async fn prepare_launch_target(
        &self,
        require_verified_direct_exe: bool,
    ) -> Result<PreparedLaunchLease, BootstrapperError> {
        {
            let _op_guard = self.0.bootstrapper_op_lock.lock().await;
            let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
            if cfg.install_mode == InstallMode::External {
                let (root, install) = discover_external_player(
                    cfg.external_player_path
                        .as_deref()
                        .map(std::path::Path::new),
                );
                let root = root.ok_or_else(|| BootstrapperError::new(
                    ErrorKind::Compatibility,
                    "The selected external Player is unavailable. Choose the installed RobloxPlayerBeta.exe again.",
                ))?;
                #[cfg(windows)]
                let verified_product_version = Some(
                    self.prepare_official_launch_version(Some(&root), &install, &cfg)
                        .await?
                        .2,
                );
                let executable_path = install.active_executable_path.as_ref().map(PathBuf::from);
                return Ok(PreparedLaunchLease {
                    target: PreparedLaunchTarget {
                        install_mode: InstallMode::External,
                        target_generation: self.current_launch_target_generation(),
                        versions_root: cfg.apply_external_configuration.then_some(root),
                        installation: install,
                        executable_path,
                        dispatch_direct_executable: true,
                        pinned_managed_version: None,
                        #[cfg(windows)]
                        verified_product_version,
                    },
                    engine: self.clone(),
                    pin_id: None,
                });
            }
            if cfg.install_mode == InstallMode::ExistingOfficial {
                #[allow(unused_mut)]
                let (mut root_opt, mut install) = self.discover_official_installations();
                #[cfg(windows)]
                let verified_product_version = if self.enforce_launch_product_version() {
                    let checked = self
                        .prepare_official_launch_version(root_opt.as_deref(), &install, &cfg)
                        .await?;
                    (root_opt, install) = self.discover_official_installations();
                    if root_opt.as_deref() != Some(checked.0.as_path())
                        || install.active_version.as_deref() != Some(checked.1.as_str())
                    {
                        return Err(BootstrapperError::new(
                            ErrorKind::Integrity,
                            "The selected Official installation changed during update verification.",
                        ));
                    }
                    Some(checked.2)
                } else {
                    None
                };
                let must_direct = require_verified_direct_exe
                    || cfg.protocol_registration_enabled
                    || install.protocol_handler_kind == ProtocolHandlerKind::RoLauncher;
                #[cfg(windows)]
                let must_direct = must_direct || verified_product_version.is_some();
                let (executable_path, dispatch_direct_executable) = if must_direct {
                    let (Some(_root), Some(_ver), Some(ver_dir), Some(exe_str)) = (
                        root_opt.as_ref(),
                        install.active_version.as_deref(),
                        install.active_version_dir.as_deref(),
                        install.active_executable_path.as_deref(),
                    ) else {
                        return Err(BootstrapperError::new(
                            ErrorKind::Compatibility,
                            "No verified official Roblox Player installation is available to launch.",
                        ));
                    };
                    if install.install_root_kind != InstallRootKind::Official {
                        return Err(BootstrapperError::new(
                            ErrorKind::Compatibility,
                            "Official launch mode cannot fall back to a Managed installation.",
                        ));
                    }
                    if install.blocks_direct_launch() {
                        return Err(install
                            .mismatch_reason
                            .unwrap_or_else(|| {
                                "Official Roblox installation target mismatch.".to_string()
                            })
                            .into());
                    }
                    let exe_path = PathBuf::from(exe_str);
                    if is_reparse_or_symlink(&exe_path) || !exe_path.is_file() {
                        return Err(BootstrapperError::new(
                            ErrorKind::Integrity,
                            "Official RobloxPlayerBeta.exe is missing or unsafe.",
                        ));
                    }
                    let report =
                        verify_installation_files(ver_dir, self.bootstrapper_auth_policy());
                    if !report.healthy {
                        return Err(BootstrapperError::new(
                            ErrorKind::Integrity,
                            format!(
                                "Official Roblox Player installation failed verification: {}",
                                report.summary
                            ),
                        ));
                    }
                    (Some(exe_path), true)
                } else {
                    (
                        install.active_executable_path.as_ref().map(PathBuf::from),
                        false,
                    )
                };
                let target_generation = self.current_launch_target_generation();
                return Ok(PreparedLaunchLease {
                    target: PreparedLaunchTarget {
                        install_mode: InstallMode::ExistingOfficial,
                        target_generation,
                        versions_root: root_opt,
                        installation: install,
                        executable_path,
                        dispatch_direct_executable,
                        pinned_managed_version: None,
                        #[cfg(windows)]
                        verified_product_version,
                    },
                    engine: self.clone(),
                    pin_id: None,
                });
            }

            #[cfg(windows)]
            if self.enforce_launch_product_version() {
                self.ensure_official_update_job_idle()?;
            }
            let auth_policy = self.bootstrapper_auth_policy();
            let data_dir = &self.0.store.directory;
            let layout = ManagedLayout::from_data_dir(data_dir);
            recover_interrupted_installs_with_policy(data_dir, auth_policy)?;
            let state = layout.load_state()?;
            let (health, integrity) = inspect_managed_health(data_dir, auth_policy);
            if health == InstallHealth::Error {
                let detail = integrity.map(|r| r.summary).unwrap_or_else(|| {
                    "Managed Roblox installation requires recovery.".to_string()
                });
                return Err(detail.into());
            }

            let check_stale = state.last_checked_at.is_none_or(|ts| {
                let age = Utc::now().signed_duration_since(ts);
                age < chrono::Duration::zero() || age > chrono::Duration::minutes(5)
            });
            let update_required_for_active = state
                .active_version_guid
                .as_deref()
                .is_some_and(|guid| cfg.required_update_versions.contains(guid));
            let remote_newer = state
                .latest_remote_guid
                .as_deref()
                .is_some_and(|remote| state.active_version_guid.as_deref() != Some(remote));
            #[cfg(windows)]
            let check_required = cfg.auto_update || self.enforce_launch_product_version();
            #[cfg(not(windows))]
            let check_required = cfg.auto_update;
            let needs_deploy = matches!(
                health,
                InstallHealth::NotInstalled
                    | InstallHealth::RepairNeeded
                    | InstallHealth::UpdateAvailable
            ) || update_required_for_active
                || (check_required && check_stale);

            let mut expected_deployed_guid: Option<String> = None;
            if needs_deploy {
                {
                    let mut progress = self.0.bootstrapper_progress.lock().unwrap();
                    self.0.bootstrapper_cancel.store(false, Ordering::Release);
                    *progress = BootstrapperProgress {
                        phase: BootstrapperPhase::ResolvingVersion,
                        message: "Checking the official Roblox version…".to_string(),
                        cancellable: true,
                        updated_at: Utc::now(),
                        ..Default::default()
                    };
                }
                let _progress_on_abort = LaunchDeploymentProgress(&self.0.bootstrapper_progress);
                let endpoints = self.bootstrapper_endpoints();
                let force_refresh = matches!(
                    health,
                    InstallHealth::NotInstalled
                        | InstallHealth::RepairNeeded
                        | InstallHealth::UpdateAvailable
                ) || update_required_for_active
                    || remote_newer;
                let resolved = async {
                    let http = self.bootstrapper_http_client()?;
                    let target_info = self
                        .launch_version_metadata_locked(
                            &http,
                            &endpoints,
                            &cfg.channel,
                            state.active_client_version.as_deref(),
                            force_refresh,
                        )
                        .await?;
                    let (official_root, official_dl) = official_install_paths();
                    Ok::<_, BootstrapperError>((http, target_info, official_root, official_dl))
                }
                .await;
                let resolved = if self.0.bootstrapper_cancel.load(Ordering::Acquire) {
                    Err(BootstrapperError::cancelled())
                } else {
                    resolved
                };
                let (http, target_info, official_root, official_dl) =
                    resolved.inspect_err(|error| self.finish_launch_preparation_failure(error))?;
                let up_to_date = state.active_version_guid.as_deref()
                    == Some(target_info.client_version_upload.as_str())
                    && health == InstallHealth::Healthy;
                if !cfg.auto_update
                    && matches!(
                        health,
                        InstallHealth::Healthy | InstallHealth::UpdateAvailable
                    )
                    && !up_to_date
                {
                    let error = BootstrapperError::new(
                        ErrorKind::Compatibility,
                        format!(
                            "Managed Roblox requires an update to {}. Enable automatic updates or update from Roblox Client settings.",
                            target_info.version
                        ),
                    );
                    self.finish_launch_preparation_failure(&error);
                    return Err(error);
                }

                if up_to_date {
                    let mut refreshed = state;
                    refreshed.last_checked_at = Some(Utc::now());
                    refreshed.latest_remote_version = Some(target_info.version);
                    refreshed.latest_remote_guid = Some(target_info.client_version_upload);
                    let _ = layout.save_state(&refreshed);
                } else {
                    let pinned = self.pinned_managed_versions();
                    let deployed = deploy_version_with_pins(
                        data_dir,
                        &http,
                        &endpoints,
                        &target_info,
                        &cfg.channel,
                        cfg.max_download_concurrency,
                        state.active_version_guid.is_none(),
                        official_root.as_deref(),
                        official_dl.as_deref(),
                        &pinned,
                        auth_policy,
                        &self.0.bootstrapper_cancel,
                        &self.0.bootstrapper_progress,
                    )
                    .await
                    .inspect_err(|error| {
                        // The deployment could have been withdrawn while we were fetching it.
                        self.invalidate_launch_version_metadata();
                        self.finish_launch_preparation_failure(error);
                    })?;
                    expected_deployed_guid = Some(target_info.client_version_upload.clone());
                    self.bump_launch_target_generation();
                    if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
                        p.phase = BootstrapperPhase::PreparingConfig;
                        p.message = "Deploying FastFlags and Client Customization…".to_string();
                        p.cancellable = false;
                        p.error = None;
                        p.updated_at = Utc::now();
                    }
                    if let Err(err) = self.reconcile_managed_configuration(
                        &target_info.client_version_upload,
                        deployed.active_instance_id.as_deref(),
                    ) {
                        if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
                            p.phase = BootstrapperPhase::Failed;
                            p.message = "Bootstrapper operation failed.".to_string();
                            p.cancellable = false;
                            p.error = Some(err.clone());
                            p.updated_at = Utc::now();
                        }
                        return Err(err.into());
                    }
                }
                if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
                    p.phase = BootstrapperPhase::Ready;
                    p.message = "Managed Roblox installation is ready.".to_string();
                    p.cancellable = false;
                    p.error = None;
                    p.updated_at = Utc::now();
                }
            }

            let final_state = layout.load_state()?;
            let active_guid = final_state
                .active_version_guid
                .ok_or_else(|| "Managed Roblox installation has no active version.".to_string())?;
            if expected_deployed_guid
                .as_deref()
                .is_some_and(|expected| expected != active_guid)
            {
                return Err(BootstrapperError::new(
                    ErrorKind::Integrity,
                    "Managed Roblox deployment did not activate the expected release.",
                ));
            }
            let ver_dir = layout.version_dir(&active_guid);
            #[cfg(windows)]
            if cfg.required_update_versions.contains(&active_guid) {
                return Err(BootstrapperError::new(
                    ErrorKind::Compatibility,
                    "Roblox requires an update for the installed Managed version.",
                ));
            }
            let report = verify_installation_files(&ver_dir, auth_policy);
            if !report.healthy {
                return Err(BootstrapperError::new(
                    ErrorKind::Integrity,
                    format!(
                        "Managed RobloxPlayerBeta.exe failed verification: {}",
                        report.summary
                    ),
                ));
            }
            let exe_path = ver_dir.join("RobloxPlayerBeta.exe");
            if is_reparse_or_symlink(&exe_path) || !exe_path.is_file() {
                return Err(BootstrapperError::new(
                    ErrorKind::Integrity,
                    "Managed RobloxPlayerBeta.exe is missing or unsafe after verification.",
                ));
            }
            let install = discover_managed_installation_with_instance(
                &layout.versions_dir,
                Some(&active_guid),
                final_state.active_instance_id.as_deref(),
            );
            #[cfg(windows)]
            let verified_product_version = if self.enforce_launch_product_version() {
                let actual = self.launch_product_version(&exe_path);
                if actual.is_none() || actual != final_state.active_client_version {
                    return Err(BootstrapperError::new(
                        ErrorKind::Integrity,
                        "Managed executable product version does not match the verified deployment.",
                    ));
                }
                actual
            } else {
                None
            };
            let (pin_id, target_generation) = self.pin_managed_version(&active_guid);
            Ok(PreparedLaunchLease {
                target: PreparedLaunchTarget {
                    install_mode: InstallMode::Managed,
                    target_generation,
                    versions_root: Some(layout.versions_dir),
                    installation: install,
                    executable_path: Some(exe_path),
                    dispatch_direct_executable: true,
                    pinned_managed_version: Some(active_guid),
                    #[cfg(windows)]
                    verified_product_version,
                },
                engine: self.clone(),
                pin_id: Some(pin_id),
            })
        }
    }

    fn finish_launch_preparation_failure(&self, error: &BootstrapperError) {
        if let Ok(mut progress) = self.0.bootstrapper_progress.lock() {
            let cancelled = error.kind == ErrorKind::Cancelled;
            progress.phase = if cancelled {
                BootstrapperPhase::Cancelled
            } else {
                BootstrapperPhase::Failed
            };
            progress.message = if cancelled {
                "Operation cancelled."
            } else {
                "Bootstrapper operation failed."
            }
            .to_string();
            progress.cancellable = false;
            progress.error = (!cancelled).then(|| error.to_string());
            progress.updated_at = Utc::now();
        }
    }

    /// Revalidates that `prepared` still matches the active installation mode, target generation,
    /// and on-disk physical installation immediately before configuration sync and process dispatch.
    pub(super) fn revalidate_prepared_launch_target(
        &self,
        prepared: &PreparedLaunchTarget,
    ) -> Result<(), &'static str> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if cfg.install_mode != prepared.install_mode {
            return Err("launch_target_mode_changed");
        }
        if self.current_launch_target_generation() != prepared.target_generation {
            return Err("launch_target_updated");
        }
        #[cfg(windows)]
        if prepared
            .installation
            .active_version
            .as_ref()
            .is_some_and(|guid| cfg.required_update_versions.contains(guid))
        {
            return Err("roblox_update_required");
        }
        if prepared.install_mode == InstallMode::Managed {
            let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
            let Ok(st) = layout.load_state() else {
                return Err("launch_target_missing");
            };
            if st.active_version_guid != prepared.installation.active_version
                || st.active_instance_id != prepared.installation.active_instance_id
                || prepared
                    .pinned_managed_version
                    .as_deref()
                    .is_some_and(|p| st.active_version_guid.as_deref() != Some(p))
            {
                return Err("launch_target_updated");
            }
        }
        if prepared.install_mode == InstallMode::External {
            let (root, current) = discover_external_player(
                cfg.external_player_path
                    .as_deref()
                    .map(std::path::Path::new),
            );
            if current.active_installation_id.is_none()
                || current.active_installation_id != prepared.installation.active_installation_id
                || current.active_executable_path != prepared.installation.active_executable_path
                || root.filter(|_| cfg.apply_external_configuration) != prepared.versions_root
            {
                return Err("launch_target_updated");
            }
        }
        #[cfg(windows)]
        if prepared.verified_product_version.is_some() {
            let idle = if prepared.install_mode != InstallMode::Managed {
                self.ensure_official_update_idle()
            } else {
                self.ensure_official_update_job_idle()
            };
            idle.map_err(|_| "official_update_in_progress")?;
        }
        if prepared.dispatch_direct_executable {
            let Some(ref exe) = prepared.executable_path else {
                return Err("launch_target_missing");
            };
            if !exe.is_file() || is_reparse_or_symlink(exe) {
                return Err("launch_target_missing");
            }
            #[cfg(windows)]
            if let Some(verified) = prepared.verified_product_version.as_deref() {
                if prepared.install_mode == InstallMode::ExistingOfficial {
                    let (root, current) = self.discover_official_installations();
                    if root != prepared.versions_root
                        || current.active_installation_id
                            != prepared.installation.active_installation_id
                        || current.active_executable_path
                            != prepared.installation.active_executable_path
                        || current.blocks_direct_launch()
                    {
                        return Err("launch_target_updated");
                    }
                }
                if self.launch_product_version(exe).as_deref() != Some(verified)
                    || !verify_installation_files(
                        exe.parent().ok_or("launch_target_missing")?,
                        self.bootstrapper_auth_policy(),
                    )
                    .healthy
                {
                    return Err("launch_target_integrity_changed");
                }
            }
        }
        Ok(())
    }

    pub(crate) fn pending_browser_launches(&self) -> Vec<uuid::Uuid> {
        let coordinator = self.0.launch_coordinator.lock().unwrap();
        let mut launches: Vec<_> = coordinator.browser_in_flight.values().copied().collect();
        if let Some(startup) = &coordinator.browser_startup
            && !launches.contains(&startup.launch_id)
        {
            launches.push(startup.launch_id);
        }
        launches.sort_unstable();
        launches
    }

    /// Executes the full managed/official verification, configuration synchronization, and
    /// direct process dispatch contract for an incoming `--protocol-launch` URI.
    pub async fn prepare_and_launch_protocol_uri(&self, raw_uri: &str) -> Result<(), String> {
        let recursion_env_set = std::env::var_os(PROTOCOL_HANDLING_ENV).is_some();
        self.prepare_and_launch_protocol_uri_inner(raw_uri, recursion_env_set)
            .await
    }

    async fn prepare_and_launch_protocol_uri_inner(
        &self,
        raw_uri: &str,
        recursion_env_set: bool,
    ) -> Result<(), String> {
        let uri = validate_protocol_uri(raw_uri)?;
        let received_at = self.now();
        if recursion_env_set {
            return Err(
                "Recursive RoLauncher protocol invocation detected; refusing to launch."
                    .to_string(),
            );
        }

        let launch_id = uuid::Uuid::new_v4();
        let key = {
            let mut coordinator = self.0.launch_coordinator.lock().unwrap();
            let key = coordinator
                .browser_dispatches
                .hasher()
                .hash_one(uri.as_str());
            coordinator.browser_dispatches.retain(|_, dispatched| {
                received_at.saturating_duration_since(*dispatched) < BROWSER_HANDOFF_WINDOW
            });
            if coordinator.browser_dispatches.contains_key(&key)
                || coordinator.browser_in_flight.contains_key(&key)
            {
                return Ok(());
            }
            if coordinator.browser_dispatches.len() + coordinator.browser_in_flight.len()
                >= MAX_RECENT_BROWSER_DISPATCHES
            {
                return Err(
                    "Too many recent Roblox launches. Start a fresh launch from the browser later."
                        .into(),
                );
            }
            coordinator.browser_in_flight.insert(key, launch_id);
            key
        };
        let _request = BrowserRequest { engine: self, key };
        let lease = self
            .prepare_interactive_launch(true, Some(received_at + BROWSER_HANDOFF_WINDOW))
            .await?;
        let _launch_slot = tokio::time::timeout(
            BROWSER_HANDOFF_WINDOW
                .saturating_sub(self.now().saturating_duration_since(received_at)),
            self.0.launch_slot.lock(),
        )
        .await
        .map_err(|_| "Roblox preparation took too long. Start a fresh launch from the browser.")?;
        loop {
            let now = self.now();
            if now.saturating_duration_since(received_at) >= BROWSER_HANDOFF_WINDOW {
                return Err(
                    "Roblox preparation took too long. Start a fresh launch from the browser."
                        .into(),
                );
            }
            if self.is_shutdown() || !self.0.launch_allowed.load(Ordering::Acquire) {
                return Err("Roblox launch coordination is unavailable. Open RoLauncher and check launch status.".into());
            }
            self.reconcile_account_startup(None, now);
            {
                let coordinator = self.0.launch_coordinator.lock().unwrap();
                if coordinator.last_dispatched.is_none()
                    && coordinator.browser_startup.is_none()
                    && !coordinator.bootstrapper_active
                    && coordinator.unverified_processes == 0
                    && coordinator.inaccessible_processes == 0
                    && now >= coordinator.next_allowed_at
                {
                    break;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                _ = self.0.wake.notified() => {}
            }
        }
        let cust_guard = self.0.customization_sync_lock.lock().unwrap();
        let ff_guard = self.0.fastflag_sync_lock.lock().unwrap();

        if let Err(reason) = self.revalidate_prepared_launch_target(&lease.target) {
            return Err(format!(
                "Prepared Roblox protocol launch target became invalid before dispatch ({reason})."
            ));
        }

        if let Err(err) = self.sync_customization_for_target_locked(
            lease.target.versions_root.as_deref(),
            &lease.target.installation,
        ) {
            if lease.target.install_mode == InstallMode::Managed {
                return Err(format!(
                    "Managed Roblox launch blocked by Client Customization: {err}"
                ));
            }
            self.0.journal.record(
                "customization_launch_sync_skipped",
                serde_json::json!({ "reason": err }),
            );
        }
        if let Err(reason) = self.sync_fastflags_for_target_locked(
            lease.target.versions_root.as_deref(),
            &lease.target.installation,
        ) {
            if lease.target.install_mode == InstallMode::Managed {
                return Err(format!(
                    "Managed Roblox launch blocked by FastFlags ({reason})."
                ));
            }
            self.0.journal.record(
                "fastflags_launch_sync_skipped",
                serde_json::json!({
                    "reason": reason,
                    "dispatch_policy": "use_existing_configuration",
                }),
            );
        }

        let dispatch_guard = self.0.dispatch_lock.lock().unwrap();
        if self.is_shutdown() || !self.0.launch_allowed.load(Ordering::Acquire) {
            return Err("Roblox launch coordination is unavailable. Open RoLauncher and check launch status.".to_string());
        }
        if self.now().saturating_duration_since(received_at) >= BROWSER_HANDOFF_WINDOW {
            return Err(
                "Roblox preparation took too long. Start a fresh launch from the browser."
                    .to_string(),
            );
        }
        if let Err(reason) = self.revalidate_prepared_launch_target(&lease.target) {
            return Err(format!(
                "Prepared Roblox protocol launch target changed before dispatch ({reason})."
            ));
        }

        let exe = lease
            .target
            .executable_path
            .as_deref()
            .ok_or_else(|| "Verified Roblox Player executable is unavailable.".to_string())?;

        {
            let coordinator = self.0.launch_coordinator.lock().unwrap();
            if coordinator.bootstrapper_active
                || coordinator.unverified_processes > 0
                || coordinator.inaccessible_processes > 0
            {
                return Err("Roblox startup is already in progress. Start a fresh launch from the browser when it finishes.".into());
            }
        }

        #[cfg(test)]
        let hook = self.0.protocol_launch_hook.lock().unwrap().clone();
        let launch = || {
            launch_player_executable_observed(exe, &uri, |spawned| {
                self.0.resources.record_browser_dispatch(&spawned);
                spawned
            })
        };
        #[cfg(test)]
        let res = if let Some(hook) = &hook {
            hook(exe, &uri).map(|pid| crate::bootstrapper::lifecycle::SpawnedPlayer {
                pid,
                executable: exe.to_path_buf(),
                creation_time: None,
            })
        } else {
            launch()
        };
        #[cfg(not(test))]
        let res = launch();

        if let Ok(spawned) = &res {
            let now = self.now();
            let mut coordinator = self.0.launch_coordinator.lock().unwrap();
            coordinator.browser_dispatches.insert(key, now);
            coordinator.browser_startup = Some(super::PendingBrowserStartup {
                launch_id,
                pid: spawned.pid,
                creation_time: spawned.creation_time.clone(),
                #[cfg(test)]
                fixture_pid_only: hook.is_some(),
                dispatched_at: now,
                managed_version: lease.target.pinned_managed_version.clone(),
            });
            coordinator.next_allowed_at = now + self.0.launch_spacing;
            drop(coordinator);
            self.0.wake.notify_waiters();
            self.0.journal.record(
                "protocol_launch_dispatched",
                serde_json::json!({
                    "install_mode": lease.target.install_mode,
                    "install_root_kind": lease.target.installation.install_root_kind,
                    "version": lease.target.installation.active_version,
                    "installation_id": lease.target.installation.active_installation_id,
                    "pid": spawned.pid,
                }),
            );
        }
        drop(dispatch_guard);
        drop(ff_guard);
        drop(cust_guard);
        drop(lease);
        res.map(|_| ())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::bootstrapper::BootstrapperInstallState;
    use crate::bootstrapper::installation::APP_SETTINGS_XML;
    use crate::engine::fastflags::SaveFastFlagsRequest;
    use crate::fastflags::{ConflictPolicy, SelectionReason};
    use crate::store::Store;
    use std::collections::BTreeMap;

    #[cfg(windows)]
    #[tokio::test]
    async fn selected_external_player_uses_configuration_only_after_opt_in() {
        let (mut engine, path) = super::super::tests::fixture(1);
        let root = path.join("external-versions");
        let guid = "version-external";
        let directory = root.join(guid);
        populate_complete_player_dir(&directory, b"fixture");
        populate_complete_player_dir(&root.join("version-other"), b"sibling");
        let exe = directory.join("RobloxPlayerBeta.exe");
        let settings = directory.join("ClientSettings/ClientAppSettings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let original = br#"{"ExternalFlag":true}"#;
        std::fs::write(&settings, original).unwrap();
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        let version = "0.749.0.7491426";
        Arc::get_mut(&mut engine.0).unwrap().product_version_hook =
            Some(Arc::new(move |_| Some(version.into())));
        *engine.0.launch_version_metadata.lock().unwrap() = Some(LaunchVersionMetadata {
            channel: normalize_channel(
                &crate::roblox_install::read_registry_player_channel()
                    .unwrap_or_else(|| "production".into()),
            )
            .unwrap(),
            fetched_at: engine.now(),
            version: ClientVersionInfo {
                version: version.into(),
                client_version_upload: guid.into(),
                bootstrapper_version: String::new(),
            },
        });
        engine
            .transaction(|state| {
                let flags = &mut state.database.fastflags;
                flags.sync_enabled = true;
                flags.flags =
                    BTreeMap::from([("DFIntTaskSchedulerTargetFps".into(), "120".into())]);
                Ok(())
            })
            .unwrap();

        let selected = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                external_player_path: Some(exe.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(selected.install_mode, InstallMode::External);
        assert!(!selected.apply_external_configuration);
        let lease = engine.prepare_launch_target(false).await.unwrap();
        assert_eq!(lease.target.executable_path.as_deref(), Some(exe.as_path()));
        assert!(lease.target.versions_root.is_none());
        engine
            .sync_fastflags_for_target_locked(None, &lease.target.installation)
            .unwrap();
        assert_eq!(std::fs::read(&settings).unwrap(), original);

        let opted_in = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                apply_external_configuration: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(opted_in.apply_external_configuration);
        assert!(
            engine
                .revalidate_prepared_launch_target(&lease.target)
                .is_err()
        );
        let lease = engine.prepare_launch_target(false).await.unwrap();
        assert!(
            engine
                .revalidate_prepared_launch_target(&lease.target)
                .is_ok()
        );
        engine
            .sync_fastflags_for_target_locked(
                lease.target.versions_root.as_deref(),
                &lease.target.installation,
            )
            .unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        assert_eq!(settings["ExternalFlag"], true);
        assert_eq!(settings["DFIntTaskSchedulerTargetFps"], "120");
        assert!(!root.join("version-other/ClientSettings").exists());

        engine
            .transaction(|state| {
                state.database.accounts[0].account.desired_running = true;
                Ok(())
            })
            .unwrap();
        assert!(
            engine
                .update_bootstrapper_settings(UpdateBootstrapperRequest {
                    external_player_path: Some(
                        root.join("version-other/RobloxPlayerBeta.exe")
                            .to_string_lossy()
                            .into_owned()
                    ),
                    ..Default::default()
                })
                .is_err()
        );
        assert!(
            engine
                .revalidate_prepared_launch_target(&lease.target)
                .is_ok()
        );

        std::fs::remove_file(exe).unwrap();
        assert!(engine.prepare_launch_target(false).await.is_err());
        drop(lease);
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn current_official_player_is_verified_independently_of_external_browser_handler() {
        use crate::roblox_install::{ProtocolHandlerInfo, discover_installations_with_protocol};

        let (mut engine, path) = super::super::tests::fixture(0);
        let root = path.join("official");
        let guid = "version-current";
        let installed = "0.749.0.7491426";
        let directory = root.join(guid);
        populate_complete_player_dir(&directory, b"fixture");
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        Arc::get_mut(&mut engine.0).unwrap().product_version_hook =
            Some(Arc::new(move |_| Some(installed.into())));
        let channel = normalize_channel(
            &crate::roblox_install::read_registry_player_channel()
                .unwrap_or_else(|| "production".into()),
        )
        .unwrap();
        *engine.0.launch_version_metadata.lock().unwrap() = Some(LaunchVersionMetadata {
            channel,
            fetched_at: engine.now(),
            version: ClientVersionInfo {
                version: installed.into(),
                client_version_upload: guid.into(),
                bootstrapper_version: String::new(),
            },
        });
        let cfg = crate::bootstrapper::SavedBootstrapperConfig::default();
        let external = ProtocolHandlerInfo {
            kind: ProtocolHandlerKind::ExternalBootstrapper,
            exe_path: Some("ExampleStrap.exe".into()),
            ..Default::default()
        };
        for handler in [&external, &ProtocolHandlerInfo::default()] {
            let report = discover_installations_with_protocol(&root, Some(guid), Some(handler));
            assert_eq!(
                engine
                    .prepare_official_launch_version(Some(&root), &report, &cfg)
                    .await
                    .unwrap(),
                (root.clone(), guid.into(), installed.into())
            );
        }
        let mismatch = ProtocolHandlerInfo {
            kind: ProtocolHandlerKind::OfficialPlayer,
            target_version: Some("version-stale".into()),
            ..Default::default()
        };
        let report = discover_installations_with_protocol(&root, Some(guid), Some(&mismatch));
        assert_eq!(
            engine
                .prepare_official_launch_version(Some(&root), &report, &cfg)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Integrity
        );
        let report = discover_installations_with_protocol(&root, Some(guid), Some(&external));
        {
            let mut metadata = engine.0.launch_version_metadata.lock().unwrap();
            let version = &mut metadata.as_mut().unwrap().version;
            version.version = "0.750.0.7500000".into();
            version.client_version_upload = "version-new".into();
        }
        assert_eq!(
            engine
                .prepare_official_launch_version(Some(&root), &report, &cfg)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::ManualUpdate
        );
        std::fs::remove_file(directory.join("RobloxPlayerBeta.dll")).unwrap();
        assert_eq!(
            engine
                .prepare_official_launch_version(Some(&root), &report, &cfg)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Integrity
        );
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn official_update_reservation_blocks_launch_and_invalidates_continuation() {
        let (mut engine, path) = super::super::tests::fixture(0);
        let root = path.join("official");
        let guid = "version-old";
        populate_complete_player_dir(&root.join(guid), b"fixture");
        engine.set_fastflag_test_override(root, Some(guid.into()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        Arc::get_mut(&mut engine.0).unwrap().product_version_hook =
            Some(Arc::new(|_| Some("0.749.0.7491426".into())));
        let approved = engine.verified_continuation_candidate().await.unwrap();
        let job = official_updater::reserve_job(&engine.test_official_update_job_name()).unwrap();

        let error = engine.prepare_launch_target(true).await.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Contention);
        assert!(engine.verified_continuation_candidate().await.is_none());
        assert_eq!(
            engine.revalidate_prepared_launch_target(&approved.target),
            Err("official_update_in_progress")
        );
        drop(job);
        assert!(
            engine
                .revalidate_prepared_launch_target(&approved.target)
                .is_ok()
        );
        drop(approved);
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn official_browser_version_and_update_decisions_control_dispatch() {
        use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        let browser_uri = concat!(
            "roblox-player:1+launchmode:play+gameinfo:TEST",
            "+placelauncherurl:https%3A%2F%2Fwww.roblox.com%2FGame%2FPlaceLauncher.ashx%3FplaceId%3D321",
        );
        for (choice, remote_newer, corrupt, required, dispatch, requested, prompted) in [
            (UpdateFailureDecision::Cancel, false, false, false, 0, 2, 1),
            (
                UpdateFailureDecision::Continue,
                false,
                false,
                false,
                1,
                2,
                1,
            ),
            (UpdateFailureDecision::Retry, false, false, false, 1, 3, 1),
            (UpdateFailureDecision::Continue, true, false, false, 1, 1, 1),
            (UpdateFailureDecision::Cancel, true, false, false, 0, 1, 1),
            (UpdateFailureDecision::Continue, true, false, true, 0, 1, 1),
            (UpdateFailureDecision::Continue, false, true, false, 0, 2, 1),
            (UpdateFailureDecision::Continue, false, false, true, 0, 2, 1),
        ] {
            let (mut engine, path) = super::super::tests::fixture(0);
            let root = path.join("official");
            let guid = "version-old";
            populate_complete_player_dir(&root.join(guid), b"fixture");
            engine.set_fastflag_test_override(root, Some(guid.into()));
            {
                let mut state = engine.0.state.lock().unwrap();
                let cfg = &mut state.database.bootstrapper;
                cfg.protocol_registration_enabled = remote_newer;
                cfg.auto_update = !remote_newer;
                if required {
                    cfg.required_update_versions.insert(guid.into());
                }
            }
            engine.set_bootstrapper_auth_policy_override_for_test(Some(
                AuthenticodePolicy::MockFn(test_auth_ok),
            ));
            let available = Arc::new(AtomicBool::new(remote_newer));
            let intact = Arc::new(AtomicBool::new(true));
            let requests = Arc::new(AtomicUsize::new(0));
            let dialogs = Arc::new(AtomicUsize::new(0));
            let dispatches = Arc::new(AtomicUsize::new(0));
            let inner = Arc::get_mut(&mut engine.0).unwrap();
            inner.product_version_hook = Some(Arc::new({
                let intact = intact.clone();
                move |_| {
                    intact
                        .load(Ordering::SeqCst)
                        .then(|| "0.749.0.7491426".into())
                }
            }));
            inner.update_failure_decision_hook = Some(Arc::new({
                let available = available.clone();
                let dialogs = dialogs.clone();
                move |message, eligible| {
                    dialogs.fetch_add(1, Ordering::SeqCst);
                    if eligible {
                        assert!(message.contains("0.749.0.7491426"));
                    }
                    if remote_newer {
                        assert!(message.contains("Auto-update is off"));
                        assert!(message.contains("0.750.0.7500000"));
                    }
                    assert_eq!(eligible, !required);
                    if corrupt {
                        intact.store(false, Ordering::SeqCst);
                    }
                    available.store(true, Ordering::SeqCst);
                    choice
                }
            }));
            let dispatch_count = dispatches.clone();
            engine.set_protocol_launch_hook_for_test(Some(Arc::new(move |_, uri| {
                assert_eq!(uri, browser_uri);
                dispatch_count.fetch_add(1, Ordering::SeqCst);
                Ok(42)
            })));
            let router = Router::new().route(
                "/v2/client-version/WindowsPlayer",
                get({
                    let requests = requests.clone();
                    move || {
                        let available = available.clone();
                        let requests = requests.clone();
                        async move {
                            requests.fetch_add(1, Ordering::SeqCst);
                            if !available.load(Ordering::SeqCst) {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                            let (guid, version) = if remote_newer {
                                ("version-new", "0.750.0.7500000")
                            } else {
                                (guid, "0.749.0.7491426")
                            };
                            Json(serde_json::json!({"version":version,"clientVersionUpload":guid}))
                                .into_response()
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            engine.set_bootstrapper_endpoints_override_for_test(Some(DistributionEndpoints {
                primary_version_base: endpoint.clone(),
                fallback_version_base: endpoint,
                mirrors: Vec::new(),
                allow_insecure_test_http: true,
            }));
            let result = engine
                .prepare_and_launch_protocol_uri_inner(browser_uri, false)
                .await;
            assert_eq!(result.is_ok(), dispatch == 1, "{result:?}");
            assert_eq!(dispatches.load(Ordering::SeqCst), dispatch);
            assert_eq!(requests.load(Ordering::SeqCst), requested);
            assert_eq!(dialogs.load(Ordering::SeqCst), prompted);
            server.abort();
            drop(engine);
            std::fs::remove_dir_all(path).unwrap();
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn official_browser_update_invokes_worker_and_retries_before_dispatch() {
        use axum::{Json, Router, routing::get};
        use std::sync::atomic::AtomicUsize;

        let (mut engine, path) = super::super::tests::fixture(0);
        let root = path.join("official");
        let old = root.join("version-old");
        populate_complete_player_dir(&old, b"fixture");
        let installer = old.join("RobloxPlayerInstaller.exe");
        std::fs::write(&installer, b"fixture installer").unwrap();
        engine.set_fastflag_test_override(root.clone(), Some("version-old".into()));
        engine.set_protocol_registry_override_for_test(Some(Arc::new(
            crate::bootstrapper::protocol::test_support::MemoryProtocolRegistry::default(),
        )));
        engine
            .0
            .state
            .lock()
            .unwrap()
            .database
            .bootstrapper
            .protocol_registration_enabled = true;
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        let attempts = Arc::new(AtomicUsize::new(0));
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.product_version_hook = Some(Arc::new(|exe| {
            let version = if exe.parent()?.file_name()? == "version-new" {
                "0.750.0.7500000"
            } else {
                "0.749.0.7491426"
            };
            Some(version.into())
        }));
        inner.official_updater_hook = Some(Arc::new({
            let attempts = attempts.clone();
            let updated = root.join("version-new");
            move |candidate| {
                assert_eq!(candidate, installer);
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(BootstrapperError::new(
                        ErrorKind::Network,
                        "Fixture network failure.",
                    ));
                }
                populate_complete_player_dir(&updated, b"updated fixture");
                std::fs::remove_file(old.join("RobloxPlayerBeta.exe")).unwrap();
                Ok(())
            }
        }));
        inner.update_failure_decision_hook = Some(Arc::new(|details, may_continue| {
            assert!(details.contains("Fixture network failure."));
            assert!(may_continue);
            UpdateFailureDecision::Retry
        }));
        let router = Router::new().route("/v2/client-version/WindowsPlayer", get(|| async {
            Json(serde_json::json!({"version":"0.750.0.7500000","clientVersionUpload":"version-new"}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        engine.set_bootstrapper_endpoints_override_for_test(Some(DistributionEndpoints {
            primary_version_base: endpoint.clone(),
            fallback_version_base: endpoint,
            mirrors: Vec::new(),
            allow_insecure_test_http: true,
        }));
        let lease = engine.prepare_interactive_launch(true, None).await.unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(
            lease.target.executable_path.as_deref(),
            Some(root.join("version-new/RobloxPlayerBeta.exe").as_path())
        );
        engine
            .revalidate_prepared_launch_target(&lease.target)
            .unwrap();
        drop(lease);
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn manual_deployment_cannot_reserve_while_launch_prepares_installation() {
        let data_dir = std::env::temp_dir().join(format!("bs-operation-{}", uuid::Uuid::new_v4()));
        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        let layout = ManagedLayout::from_data_dir(&data_dir);
        layout.ensure_dirs().unwrap();
        let active_hash = "0123456789abcdef0123456789abcdef";
        layout
            .save_state(&BootstrapperInstallState {
                active_version_guid: Some("version-active".into()),
                package_hashes: BTreeMap::from([("RobloxApp.zip".into(), active_hash.into())]),
                ..Default::default()
            })
            .unwrap();
        let active = layout.downloads_dir.join(active_hash);
        let staging = layout.downloads_dir.join("new-package.part.fixture");
        std::fs::write(&active, b"active").unwrap();
        std::fs::write(&staging, b"staging").unwrap();

        let preparing_launch = engine.0.bootstrapper_op_lock.lock().await;
        let phase = engine.bootstrapper_progress().phase;

        for (migrate, repair) in [(true, false), (false, false), (false, true)] {
            assert!(
                engine
                    .start_bootstrapper_operation(migrate, repair)
                    .is_err()
            );
            assert_eq!(engine.bootstrapper_progress().phase, phase);
        }
        assert!(engine.clear_bootstrapper_cache().is_err());
        assert_eq!(std::fs::read(&staging).unwrap(), b"staging");
        assert_eq!(engine.bootstrapper_progress().phase, phase);
        drop(preparing_launch);

        engine.clear_bootstrapper_cache().unwrap();
        assert_eq!(std::fs::read(&active).unwrap(), b"active");
        assert!(!staging.exists());
        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn aborted_managed_launch_clears_active_deployment_progress() {
        use std::time::Duration;

        let (runtime, _, mut endpoints, _) = start_mock_cdn("version-cancel01", b"");
        let data_dir =
            std::env::temp_dir().join(format!("bs-abort-launch-{}", uuid::Uuid::new_v4()));
        let engine = Engine::open(Store::new(data_dir.clone()).unwrap(), "fixture".into()).unwrap();
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();

        runtime.block_on(async {
            // Leave the mirror probe pending after the local version endpoint responds.
            let stalled_mirror = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            endpoints.mirrors = vec![format!("http://{}", stalled_mirror.local_addr().unwrap())];
            engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints));
            let worker = {
                let engine = engine.clone();
                tokio::spawn(async move { engine.prepare_launch_target(false).await })
            };
            tokio::time::timeout(Duration::from_secs(5), stalled_mirror.accept())
                .await
                .expect("launch preparation reached the mirror probe")
                .unwrap();
            assert!(engine.bootstrapper_progress().phase.is_active());
            worker.abort();
            assert!(matches!(worker.await, Err(error) if error.is_cancelled()));
            assert_eq!(
                engine.bootstrapper_progress().phase,
                BootstrapperPhase::Cancelled
            );
            assert!(engine.0.bootstrapper_op_lock.try_lock().is_ok());
        });

        drop(engine);
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn managed_install_mode_unifies_fastflags_customization_and_rolls_back_db_failure() {
        let data_dir =
            std::env::temp_dir().join(format!("bs-engine-mode-{}", uuid::Uuid::new_v4()));
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .unwrap();

        let layout = ManagedLayout::from_data_dir(&data_dir);
        let ver_dir = layout.version_dir("version-managed001");
        std::fs::create_dir_all(ver_dir.join("content")).unwrap();
        std::fs::create_dir_all(ver_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(ver_dir.join("ssl")).unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"MZ-managed").unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.dll"), b"MZ-managed").unwrap();
        std::fs::write(ver_dir.join("RobloxCrashHandler.exe"), b"MZ-managed").unwrap();
        std::fs::write(ver_dir.join("WebView2Loader.dll"), b"MZ-managed").unwrap();
        std::fs::write(ver_dir.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();
        layout
            .save_state(&BootstrapperInstallState {
                active_version_guid: Some("version-managed001".into()),
                active_client_version: Some("0.749.0.7491426".into()),
                ..Default::default()
            })
            .unwrap();

        // DB failure rolls back settings cleanly without mutating install_mode.
        engine.fail_next_database_save_for_test();
        assert!(
            engine
                .update_bootstrapper_settings(UpdateBootstrapperRequest {
                    install_mode: Some(InstallMode::Managed),
                    ..Default::default()
                })
                .is_err()
        );
        assert_eq!(
            engine.bootstrapper_view().install_mode,
            InstallMode::ExistingOfficial
        );

        // Switching to Managed unifies FastFlags and Customization discovery to version-managed001.
        let view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(view.install_mode, InstallMode::Managed);
        assert_eq!(
            view.active_installation.active_version.as_deref(),
            Some("version-managed001")
        );
        assert_eq!(
            view.active_installation.selection_reason,
            SelectionReason::ManagedBootstrapper
        );

        let ff = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FFlagDebugGraphicsPreferVulkan".into(), "True".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(
            ff.installation.active_version.as_deref(),
            Some("version-managed001")
        );
        assert!(
            ver_dir
                .join("ClientSettings")
                .join("ClientAppSettings.json")
                .is_file()
        );

        let cust = engine.customization_view();
        assert_eq!(
            cust.installation.active_version.as_deref(),
            Some("version-managed001")
        );
        assert_eq!(
            cust.installation.selection_reason,
            SelectionReason::ManagedBootstrapper
        );

        drop(engine);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    fn test_auth_ok(_path: &std::path::Path, _expected: &str) -> Result<(), String> {
        Ok(())
    }

    fn test_auth_fail(_path: &std::path::Path, expected: &str) -> Result<(), String> {
        Err(format!("mock untrusted signer for {expected}"))
    }

    fn make_test_png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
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

    fn build_store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let local_offset = out.len() as u32;
            let mut crc = crc32fast::Hasher::new();
            crc.update(data);
            let crc_val = crc.finalize();
            let nb = name.as_bytes();
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc_val.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc_val.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn start_mock_cdn(
        version_guid: &str,
        stock_cursor: &[u8],
    ) -> (
        tokio::runtime::Runtime,
        Arc<std::sync::Mutex<String>>,
        DistributionEndpoints,
        tokio::task::JoinHandle<()>,
    ) {
        use crate::bootstrapper::integrity::md5_bytes;
        use axum::{Router, extract::State, http::StatusCode, routing::get};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let active_guid = Arc::new(std::sync::Mutex::new(version_guid.to_string()));
        let archives = vec![
            (
                "RobloxApp.zip".to_string(),
                build_store_zip(&[
                    ("RobloxPlayerBeta.exe", b"MZ-roblox-player-beta"),
                    ("RobloxPlayerBeta.dll", b"MZ-roblox-player-dll"),
                    ("RobloxCrashHandler.exe", b"MZ-crash-handler"),
                ]),
            ),
            (
                "WebView2.zip".to_string(),
                build_store_zip(&[("WebView2Loader.dll", b"MZ-webview2")]),
            ),
            (
                "shaders.zip".to_string(),
                build_store_zip(&[("d3d11.pack", b"shader-bytes")]),
            ),
            (
                "ssl.zip".to_string(),
                build_store_zip(&[("cacert.pem", b"pem-bytes")]),
            ),
            (
                "content-textures2.zip".to_string(),
                build_store_zip(&[("Cursors/KeyboardMouse/ArrowCursor.png", stock_cursor)]),
            ),
        ];
        let mut lines = vec!["v0".to_string()];
        for (name, bytes) in &archives {
            lines.push(name.clone());
            lines.push(md5_bytes(bytes));
            lines.push(bytes.len().to_string());
            lines.push(bytes.len().to_string());
        }
        lines.push("RobloxPlayerInstaller.exe".into());
        lines.push("0123456789abcdef0123456789abcdef".into());
        lines.push("1024".into());
        lines.push("1024".into());
        let manifest = lines.join("\n");
        let map: BTreeMap<String, Vec<u8>> = archives.into_iter().collect();

        #[derive(Clone)]
        struct MockCdn {
            guid: Arc<std::sync::Mutex<String>>,
            manifest: String,
            archives: BTreeMap<String, Vec<u8>>,
        }
        let st = MockCdn {
            guid: active_guid.clone(),
            manifest,
            archives: map,
        };
        let router = Router::new()
            .route(
                "/v2/client-version/WindowsPlayer",
                get(|State(st): State<MockCdn>| async move {
                    let g = st.guid.lock().unwrap().clone();
                    axum::Json(serde_json::json!({
                        "version": "0.749.0.7491426",
                        "clientVersionUpload": g,
                        "bootstrapperVersion": ""
                    }))
                }),
            )
            .route(
                "/channel/common/{resource}",
                get(
                    |State(st): State<MockCdn>,
                     axum::extract::Path(resource): axum::extract::Path<String>| async move {
                        let g = st.guid.lock().unwrap().clone();
                        let prefix = format!("{g}-");
                        if resource == format!("{g}-rbxPkgManifest.txt") {
                            return (StatusCode::OK, st.manifest.into_bytes());
                        }
                        if let Some(pkg) = resource.strip_prefix(&prefix)
                            && let Some(bytes) = st.archives.get(pkg)
                        {
                            return (StatusCode::OK, bytes.clone());
                        }
                        (StatusCode::NOT_FOUND, Vec::new())
                    },
                ),
            )
            .with_state(st);

        let (base_url, handle) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let addr = listener.local_addr().unwrap();
            let h = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            (format!("http://{addr}"), h)
        });
        let endpoints = DistributionEndpoints {
            primary_version_base: base_url.clone(),
            fallback_version_base: base_url.clone(),
            mirrors: vec![base_url],
            allow_insecure_test_http: true,
        };
        (rt, active_guid, endpoints, handle)
    }

    pub(in crate::engine) fn populate_complete_player_dir(
        ver_dir: &std::path::Path,
        stock_cursor: &[u8],
    ) {
        let cursors = ver_dir.join("content/textures/Cursors/KeyboardMouse");
        std::fs::create_dir_all(&cursors).unwrap();
        std::fs::create_dir_all(ver_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(ver_dir.join("ssl")).unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"MZ-player").unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.dll"), b"MZ-dll").unwrap();
        std::fs::write(ver_dir.join("RobloxCrashHandler.exe"), b"MZ-crash").unwrap();
        std::fs::write(ver_dir.join("WebView2Loader.dll"), b"MZ-wv2").unwrap();
        std::fs::write(ver_dir.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();
        std::fs::write(cursors.join("ArrowCursor.png"), stock_cursor).unwrap();
    }

    #[test]
    fn p1_01_shared_version_guid_installation_identity_switching_migration_and_isolation() {
        use crate::customization::{CustomizationConflictPolicy, FontMappingConfig};
        use crate::engine::customization::{ImportAssetRequest, SaveCustomizationRequest};
        use crate::fastflags::SyncStatusKind;

        let data_dir = std::env::temp_dir().join(format!("p1-01-data-{}", uuid::Uuid::new_v4()));
        let off_root = std::env::temp_dir().join(format!("p1-01-off-{}", uuid::Uuid::new_v4()));
        let imp_dir = std::env::temp_dir().join(format!("p1-01-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&imp_dir).unwrap();

        let shared_guid = "version-shared01";
        let off_ver = off_root.join(shared_guid);
        let off_cursor_orig = make_test_png(16, 16, [255, 255, 255, 255]);
        let mgr_cursor_orig = make_test_png(16, 16, [200, 200, 200, 255]);
        let custom_cursor = make_test_png(32, 32, [10, 180, 240, 255]);
        populate_complete_player_dir(&off_ver, &off_cursor_orig);

        let custom_src = imp_dir.join("custom.png");
        std::fs::write(&custom_src, &custom_cursor).unwrap();

        // Pre-seed unrelated file & external ClientAppSettings key in Official.
        std::fs::write(off_ver.join("content/unrelated-off.txt"), b"keep-off").unwrap();
        std::fs::create_dir_all(off_ver.join("ClientSettings")).unwrap();
        std::fs::write(
            off_ver.join("ClientSettings/ClientAppSettings.json"),
            br#"{"ExternalKeep":"official"}"#,
        )
        .unwrap();

        // Managed root with the EXACT same version GUID, distinct stock cursor, unrelated key/file.
        let layout = ManagedLayout::from_data_dir(&data_dir);
        let mgr_ver = layout.version_dir(shared_guid);
        populate_complete_player_dir(&mgr_ver, &mgr_cursor_orig);
        std::fs::write(mgr_ver.join("content/unrelated-mgr.txt"), b"keep-mgr").unwrap();
        std::fs::create_dir_all(mgr_ver.join("ClientSettings")).unwrap();
        std::fs::write(
            mgr_ver.join("ClientSettings/ClientAppSettings.json"),
            br#"{"ExternalKeep":"managed"}"#,
        )
        .unwrap();
        layout
            .save_state(&BootstrapperInstallState {
                active_version_guid: Some(shared_guid.into()),
                active_client_version: Some("0.749.0.7491426".into()),
                active_instance_id: Some("inst-mgr-1".into()),
                ..Default::default()
            })
            .unwrap();

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "p1-01".into()).unwrap();
        engine.set_official_installation_fixture(off_root.clone(), Some(shared_guid.into()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        let off_view = engine.bootstrapper_view();
        let off_id = off_view
            .active_installation
            .active_installation_id
            .clone()
            .unwrap();
        assert_eq!(
            off_view.active_installation.install_root_kind,
            InstallRootKind::Official
        );

        // Save FastFlags + Customization while in Official mode.
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "2".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let imported = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_src.to_string_lossy().into_owned(),
            })
            .unwrap();
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();

        // Managed installation must remain untouched when Official was modified.
        let mgr_cursor_path =
            mgr_ver.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let off_cursor_path =
            off_ver.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        assert_eq!(std::fs::read(&off_cursor_path).unwrap(), custom_cursor);
        assert_eq!(std::fs::read(&mgr_cursor_path).unwrap(), mgr_cursor_orig);

        // Switch to Managed sharing the same version GUID -> distinct ID, detected as unsynced!
        let mgr_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();
        let mgr_id = mgr_view
            .active_installation
            .active_installation_id
            .clone()
            .unwrap();
        assert_ne!(off_id, mgr_id);
        assert_eq!(
            mgr_view.active_installation.install_root_kind,
            InstallRootKind::Managed
        );
        assert_eq!(
            engine.fastflags_view().sync_status.kind,
            SyncStatusKind::VersionUpdateDetected
        );

        // Create backup while in Managed mode (before applying, or after applying).
        let current_rev = engine.fastflags_view().revision;
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(current_rev),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let cust_rev = engine.customization_view().revision;
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset.clone())]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(cust_rev),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(std::fs::read(&mgr_cursor_path).unwrap(), custom_cursor);

        let mgr_backup_view = engine.create_fastflag_backup().unwrap();
        let mgr_backup = mgr_backup_view.backups[0].name.clone();
        let mgr_backup_rec = engine.fastflag_backup_store().read(&mgr_backup).unwrap();
        assert_eq!(
            mgr_backup_rec.disk_installation_id.as_deref(),
            Some(mgr_id.as_str())
        );

        // Capture a raw snapshot (sync_enabled = false) in Managed and verify restoring it while
        // Official is active NEVER clobbers Official's raw ClientAppSettings.json across roots.
        let cross_name = "20260101T000000000000000-crossroot.ffbackup.json";
        let mut raw_cross_root_rec = mgr_backup_rec.clone();
        raw_cross_root_rec.sync_enabled = false;
        raw_cross_root_rec.name = cross_name.into();
        let cross_rec_bytes = serde_json::to_vec_pretty(&raw_cross_root_rec).unwrap();
        std::fs::write(
            data_dir.join("fastflag-backups").join(cross_name),
            cross_rec_bytes,
        )
        .unwrap();

        // Switch back to Official: sync_fastflags_for_target_locked detects stale flags (4 vs 2) and updates Official without touching ExternalKeep.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            engine.fastflags_view().sync_status.kind,
            SyncStatusKind::VersionUpdateDetected
        );

        // Synchronize Official via pre-launch target sync: both Managed=4 flags apply to Official while ExternalKeep=official remains.
        {
            let _g = engine.0.fastflag_sync_lock.lock().unwrap();
            let (r, inst) = engine.discover_official_installations();
            engine
                .sync_fastflags_for_target_locked(r.as_deref(), &inst)
                .unwrap();
        }
        let off_json: serde_json::Value = serde_json::from_slice(
            &std::fs::read(off_ver.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        let mgr_json: serde_json::Value = serde_json::from_slice(
            &std::fs::read(mgr_ver.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(off_json["FIntDebugForceMSAASamples"], "4");
        assert_eq!(off_json["ExternalKeep"], "official");
        assert_eq!(mgr_json["FIntDebugForceMSAASamples"], "4");
        assert_eq!(mgr_json["ExternalKeep"], "managed");

        // Restoring Managed's raw-disk backup in Official mode refuses to overwrite Official with
        // Managed's raw snapshot (ExternalKeep remains "official"), while cleanup clears managed keys.
        engine.restore_fastflag_backup(cross_name).unwrap();
        let off_after_cross: serde_json::Value = serde_json::from_slice(
            &std::fs::read(off_ver.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(off_after_cross["ExternalKeep"], "official");

        // Re-enable sync with flag=4 so reset restores both roots cleanly below.
        let rev_after_cross = engine.fastflags_view().revision;
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(rev_after_cross),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();

        // Reset restores BOTH roots' independent original cursors, removes managed keys, and keeps unrelated files & external keys.
        engine.reset_fastflags().unwrap();
        engine.reset_customization().unwrap();
        assert_eq!(std::fs::read(&off_cursor_path).unwrap(), off_cursor_orig);
        assert_eq!(std::fs::read(&mgr_cursor_path).unwrap(), mgr_cursor_orig);
        assert_eq!(
            std::fs::read(off_ver.join("content/unrelated-off.txt")).unwrap(),
            b"keep-off"
        );
        assert_eq!(
            std::fs::read(mgr_ver.join("content/unrelated-mgr.txt")).unwrap(),
            b"keep-mgr"
        );
        let off_json_after: serde_json::Value = serde_json::from_slice(
            &std::fs::read(off_ver.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        let mgr_json_after: serde_json::Value = serde_json::from_slice(
            &std::fs::read(mgr_ver.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            off_json_after,
            serde_json::json!({"ExternalKeep": "official"})
        );
        assert_eq!(
            mgr_json_after,
            serde_json::json!({"ExternalKeep": "managed"})
        );

        // Legacy bare-version persisted records migrate ONLY for Official and never collide with Managed.
        let mut legacy_ff = crate::fastflags::SavedFastFlags {
            sync_enabled: true,
            last_applied_version: Some(shared_guid.into()),
            last_applied_sha256: Some("deadbeef".into()),
            managed_keys_on_disk: BTreeSet::from(["FIntDebugForceMSAASamples".into()]),
            ..Default::default()
        };
        legacy_ff
            .flags
            .insert("FIntDebugForceMSAASamples".into(), "3".into());
        let (_off_r, off_inst) = engine.discover_official_installations();
        assert!(legacy_ff.applied_state_for(&off_root, &off_inst).is_some());
        let mgr_inst = discover_managed_installation_with_instance(
            &layout.versions_dir,
            Some(shared_guid),
            Some("inst-mgr-1"),
        );
        assert!(
            legacy_ff
                .applied_state_for(&layout.versions_dir, &mgr_inst)
                .is_none()
        );

        drop(engine);
        for d in [data_dir, off_root, imp_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn p1_02_repair_and_reinstall_redeploy_active_config_and_propagate_failures() {
        use crate::customization::{CustomizationConflictPolicy, FontMappingConfig};
        use crate::engine::customization::{ImportAssetRequest, SaveCustomizationRequest};

        let data_dir = std::env::temp_dir().join(format!("p1-02-data-{}", uuid::Uuid::new_v4()));
        let imp_dir = std::env::temp_dir().join(format!("p1-02-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&imp_dir).unwrap();
        let stock_cursor = make_test_png(16, 16, [255, 255, 255, 255]);
        let custom_cursor = make_test_png(32, 32, [20, 220, 90, 255]);
        let custom_src = imp_dir.join("custom-repair.png");
        std::fs::write(&custom_src, &custom_cursor).unwrap();

        let (rt, _guid, endpoints, handle) = start_mock_cdn("version-repair01", &stock_cursor);
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "p1-02".into()).unwrap();
        engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();
        rt.block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap();

        let layout = ManagedLayout::from_data_dir(&data_dir);
        let ver_dir = layout.version_dir("version-repair01");
        let arrow_path = ver_dir.join("content/textures/Cursors/KeyboardMouse/ArrowCursor.png");
        let settings_path = ver_dir.join("ClientSettings/ClientAppSettings.json");
        let initial_instance = layout.load_state().unwrap().active_instance_id.clone();

        // Enable FastFlags + Customization and verify active deployment (do NOT reset before repair).
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();
        let imported = engine
            .import_customization_asset(ImportAssetRequest {
                slot_id: "cursor_arrow".into(),
                path: custom_src.to_string_lossy().into_owned(),
            })
            .unwrap();
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow".into(), imported.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: CustomizationConflictPolicy::RequireClean,
            })
            .unwrap();
        assert_eq!(std::fs::read(&arrow_path).unwrap(), custom_cursor);
        assert!(settings_path.is_file());

        // Same-version repair without resetting FastFlags/Customization first!
        rt.block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap();
        let repaired_instance = layout.load_state().unwrap().active_instance_id.clone();
        assert_ne!(initial_instance, repaired_instance);
        assert_eq!(std::fs::read(&arrow_path).unwrap(), custom_cursor);
        let disk_ff: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
        assert_eq!(disk_ff["FIntDebugForceMSAASamples"], "4");

        // Same-version forced reinstall also preserves/redeploys active config.
        rt.block_on(engine.run_bootstrapper_deploy_for_test(false, true))
            .unwrap();
        assert_eq!(std::fs::read(&arrow_path).unwrap(), custom_cursor);
        assert!(settings_path.is_file());

        // External modification protection remains active post-repair.
        std::fs::write(&settings_path, br#"{"FIntDebugForceMSAASamples":8}"#).unwrap();
        let rev = engine.fastflags_view().revision;
        let ext_err = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(rev),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap_err();
        assert!(ext_err.contains("modified outside RoLauncher"), "{ext_err}");
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FIntDebugForceMSAASamples".into(), "4".into())]),
                expected_revision: Some(rev),
                conflict_policy: ConflictPolicy::BackupAndReplace,
            })
            .unwrap();

        // Injected FastFlag write failure prevents start_bootstrapper_operation from reporting Ready.
        engine
            .0
            .fail_next_fastflag_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        rt.block_on(async {
            engine.start_bootstrapper_operation(false, false).unwrap();
            for _ in 0..100 {
                if !engine.bootstrapper_progress().phase.is_active() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        });
        let prog = engine.bootstrapper_progress();
        assert_eq!(prog.phase, BootstrapperPhase::Failed);
        assert!(
            prog.error
                .as_deref()
                .is_some_and(|e| e.contains("FastFlags"))
        );

        // Injected Customization original-verification/capture failure during repair also fails deploy (never Ready).
        engine
            .0
            .fail_next_original_capture
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let cust_fail = rt
            .block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap_err();
        assert!(
            cust_fail.contains("backup") || cust_fail.contains("failure"),
            "{cust_fail}"
        );

        // Reset restores stock cursor bytes cleanly even after repairs.
        engine.reset_customization().unwrap();
        assert_eq!(std::fs::read(&arrow_path).unwrap(), stock_cursor);

        handle.abort();
        drop(engine);
        for d in [data_dir, imp_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn p1_03_protocol_launch_respects_mode_verifies_target_syncs_config_and_guards_secrets() {
        let data_dir = std::env::temp_dir().join(format!("p1-03-data-{}", uuid::Uuid::new_v4()));
        let off_root = std::env::temp_dir().join(format!("p1-03-off-{}", uuid::Uuid::new_v4()));
        let stock_cursor = make_test_png(16, 16, [255, 255, 255, 255]);

        let off_ver = off_root.join("version-off03");
        populate_complete_player_dir(&off_ver, &stock_cursor);
        let layout = ManagedLayout::from_data_dir(&data_dir);
        let mgr_ver = layout.version_dir("version-mgr03");
        populate_complete_player_dir(&mgr_ver, &stock_cursor);
        layout
            .save_state(&BootstrapperInstallState {
                active_version_guid: Some("version-mgr03".into()),
                active_client_version: Some("0.749.0.7491426".into()),
                active_instance_id: Some("inst-mgr03".into()),
                last_checked_at: Some(Utc::now()),
                latest_remote_version: Some("0.749.0.7491426".into()),
                latest_remote_guid: Some("version-mgr03".into()),
                ..Default::default()
            })
            .unwrap();

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "p1-03".into()).unwrap();
        engine.set_official_installation_fixture(off_root.clone(), Some("version-off03".into()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        let launched_exe = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
        let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = dispatches.clone();
        let hook_exe = launched_exe.clone();
        engine.set_protocol_launch_hook_for_test(Some(Arc::new(move |exe, _uri| {
            count.fetch_add(1, Ordering::SeqCst);
            *hook_exe.lock().unwrap() = Some(exe.to_path_buf());
            Ok(42)
        })));

        // Save FastFlags while Official is selected.
        engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FFlagDebugGraphicsPreferVulkan".into(), "True".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let secret_uri =
            "roblox-player:1+launchmode:play+gameinfo:SECRET_TICKET_XYZ_999+placelauncherurl:abc";

        // 1. ExistingOfficial mode launches verified Official exe (never Managed).
        let (first, duplicate) = rt.block_on(async {
            tokio::join!(
                engine.prepare_and_launch_protocol_uri_inner(secret_uri, false),
                engine.prepare_and_launch_protocol_uri_inner(secret_uri, false),
            )
        });
        first.unwrap();
        duplicate.unwrap();
        assert_eq!(dispatches.load(Ordering::SeqCst), 1);
        let browser_player = crate::platform::Player {
            pid: 42,
            creation_time: "1".into(),
            tracker: String::new(),
        };
        let waiting = crate::model::Account::new("1".into(), "waiting".into());
        engine.0.launch_coordinator.lock().unwrap().next_allowed_at = engine.now();
        assert!(!engine.poll_launch_readiness(&waiting, engine.now()));
        engine.observe_startup_scan(std::slice::from_ref(&browser_player), 1, 0, true, false);
        assert!(!engine.poll_launch_readiness(&waiting, engine.now()));
        engine.observe_startup_scan(std::slice::from_ref(&browser_player), 0, 0, false, false);
        assert!(engine.poll_launch_readiness(&waiting, engine.now()));
        assert_eq!(
            launched_exe.lock().unwrap().as_deref(),
            Some(off_ver.join("RobloxPlayerBeta.exe").as_path())
        );
        // 2. Managed mode launches verified Managed exe + syncs FastFlags to Managed (never Official).
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                auto_update: Some(false),
                ..Default::default()
            })
            .unwrap();
        *launched_exe.lock().unwrap() = None;
        engine.0.launch_coordinator.lock().unwrap().next_allowed_at = Instant::now();
        let managed_uri = secret_uri.replace("XYZ_999", "MANAGED");
        rt.block_on(engine.prepare_and_launch_protocol_uri_inner(&managed_uri, false))
            .unwrap();
        engine.observe_startup_scan(&[browser_player], 0, 0, false, false);
        assert_eq!(
            launched_exe.lock().unwrap().as_deref(),
            Some(mgr_ver.join("RobloxPlayerBeta.exe").as_path())
        );
        assert!(
            mgr_ver
                .join("ClientSettings/ClientAppSettings.json")
                .is_file()
        );

        // Managed configuration failures must stop before the dispatch hook.
        *launched_exe.lock().unwrap() = None;
        engine
            .0
            .fail_next_fastflag_sync
            .store(true, Ordering::SeqCst);
        let failed_uri = secret_uri.replace("XYZ_999", "FAILURE");
        let result = rt.block_on(engine.prepare_and_launch_protocol_uri_inner(&failed_uri, false));
        assert!(result.is_err());
        assert!(launched_exe.lock().unwrap().is_none());

        // 3. Recursion guard rejects invocation when PROTOCOL_HANDLING_ENV is set.
        let rec_err = rt
            .block_on(engine.prepare_and_launch_protocol_uri_inner(secret_uri, true))
            .unwrap_err();
        assert!(rec_err.contains("Recursive"), "{rec_err}");

        // 4. Managed mode fails explicitly without silent fallback to Official when Managed is missing/damaged
        // and cannot be repaired (unreachable endpoint + removed DLL).
        engine.set_bootstrapper_endpoints_override_for_test(Some(DistributionEndpoints {
            primary_version_base: "http://127.0.0.1:9".into(),
            fallback_version_base: "http://127.0.0.1:9".into(),
            mirrors: vec!["http://127.0.0.1:9".into()],
            allow_insecure_test_http: true,
        }));
        std::fs::remove_file(mgr_ver.join("RobloxPlayerBeta.dll")).unwrap();
        let no_fallback_err = rt
            .block_on(engine.prepare_and_launch_protocol_uri_inner(&failed_uri, false))
            .unwrap_err();
        assert!(!no_fallback_err.contains("SECRET_TICKET_XYZ_999"));

        // 5. Official mode fails explicitly without silent fallback to Managed when Official fails signature verification.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .unwrap();
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_fail,
        )));
        let auth_fail_err = rt
            .block_on(engine.prepare_and_launch_protocol_uri_inner(&failed_uri, false))
            .unwrap_err();
        assert!(
            auth_fail_err.contains("failed verification"),
            "{auth_fail_err}"
        );
        assert!(!auth_fail_err.contains("SECRET_TICKET_XYZ_999"));

        // 6. Secret URI & ticket must never appear in diagnostic journal entries.
        let journal_dump = serde_json::to_string(&engine.0.journal.recent()).unwrap();
        assert!(!journal_dump.contains("SECRET_TICKET_"));
        assert!(!journal_dump.contains("gameinfo:"));

        drop(engine);
        for d in [data_dir, off_root] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn p1_05_engine_protocol_registration_db_failures_external_changes_and_restart_recovery() {
        use crate::bootstrapper::protocol::test_support::MemoryProtocolRegistry;
        use crate::bootstrapper::protocol::{
            ProtocolRegistryStore, REG_SZ_TYPE, RegistryValueBackup,
        };

        struct FailDbAfterWriteWrapper {
            inner: Arc<MemoryProtocolRegistry>,
            engine_ref: std::sync::Mutex<Option<Engine>>,
            fail_on_write_contains: String,
        }
        impl ProtocolRegistryStore for FailDbAfterWriteWrapper {
            fn key_exists(&self, subkey: &str) -> Result<bool, String> {
                self.inner.key_exists(subkey)
            }
            fn read_value(
                &self,
                subkey: &str,
                value_name: &str,
            ) -> Result<Option<RegistryValueBackup>, String> {
                self.inner.read_value(subkey, value_name)
            }
            fn write_value(
                &self,
                subkey: &str,
                value_name: &str,
                value: &RegistryValueBackup,
            ) -> Result<(), String> {
                self.inner.write_value(subkey, value_name, value)?;
                if subkey.eq_ignore_ascii_case(&self.fail_on_write_contains)
                    && let Some(ref eng) = *self.engine_ref.lock().unwrap()
                {
                    eng.fail_next_database_save_for_test();
                }
                Ok(())
            }
            fn delete_value(&self, subkey: &str, value_name: &str) -> Result<(), String> {
                self.inner.delete_value(subkey, value_name)
            }
            fn delete_tree(&self, subkey: &str) -> Result<(), String> {
                self.inner.delete_tree(subkey)
            }
            fn delete_key_if_empty(&self, subkey: &str) -> Result<(), String> {
                self.inner.delete_key_if_empty(subkey)
            }
        }

        let data_dir = std::env::temp_dir().join(format!("p1-05-eng-{}", uuid::Uuid::new_v4()));
        let mem = Arc::new(MemoryProtocolRegistry::default());
        mem.set_raw_value(
            "Software\\Classes\\roblox-player\\shell\\open\\command",
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: r#""C:\Original\RobloxPlayerBeta.exe" "%1""#.into(),
            },
        );
        mem.set_raw_value(
            "Software\\Classes\\roblox-player",
            "URL Protocol",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: String::new(),
            },
        );

        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "p1-05".into()).unwrap();
        engine.set_protocol_registry_override_for_test(Some(mem.clone()));

        // 1. DB tx 1 failure BEFORE touching registry leaves registry & DB untouched.
        engine.fail_next_database_save_for_test();
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap_err();
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);
        assert_eq!(
            mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
                .unwrap()
                .unwrap()
                .data,
            r#""C:\Original\RobloxPlayerBeta.exe" "%1""#
        );

        // 2. Partial registry write failure rolls back registry and clears DB pending state.
        mem.fail_next_write_after(5);
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap_err();
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);
        assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());
        assert_eq!(
            mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
                .unwrap()
                .unwrap()
                .data,
            r#""C:\Original\RobloxPlayerBeta.exe" "%1""#
        );

        // 3. DB tx 2 failure AFTER registry write rolls back registry cleanly.
        let trigger_store = Arc::new(FailDbAfterWriteWrapper {
            inner: mem.clone(),
            engine_ref: std::sync::Mutex::new(Some(engine.clone())),
            fail_on_write_contains: "Software\\Classes\\roblox\\shell\\open\\command".into(),
        });
        engine.set_protocol_registry_override_for_test(Some(trigger_store));
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap_err();
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);
        assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());
        assert_eq!(
            mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
                .unwrap()
                .unwrap()
                .data,
            r#""C:\Original\RobloxPlayerBeta.exe" "%1""#
        );

        // 4. Enable cleanly, simulate external update on `roblox-player`, disable preserves external change!
        engine.set_protocol_registry_override_for_test(Some(mem.clone()));
        let enabled_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(enabled_view.protocol_registration_enabled);
        assert_eq!(enabled_view.protocol_registration_owned, Some(true));

        mem.set_raw_value(
            "Software\\Classes\\roblox-player\\shell\\open\\command",
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: r#""C:\OtherBootstrapper\Other.exe" "%1""#.into(),
            },
        );
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(false)
        );
        let disabled_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(!disabled_view.protocol_registration_enabled);
        assert_eq!(
            mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
                .unwrap()
                .unwrap()
                .data,
            r#""C:\OtherBootstrapper\Other.exe" "%1""#
        );
        assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());

        // 5. Simulate interrupted Registering marker on reopen/recovery -> rolls back partial writes cleanly.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        engine
            .transaction(|s| {
                s.database.bootstrapper.pending_protocol_operation =
                    Some(PendingProtocolOperation::Registering);
                Ok(())
            })
            .unwrap();
        engine.recover_pending_protocol_registration().unwrap();
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);
        assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());
        assert_eq!(
            mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
                .unwrap()
                .unwrap()
                .data,
            r#""C:\OtherBootstrapper\Other.exe" "%1""#
        );

        drop(engine);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[cfg(windows)]
    #[test]
    fn browser_registration_reapply_preserves_original_and_recovers_after_interruption() {
        use crate::bootstrapper::protocol::{
            REG_SZ_TYPE, RegistryValueBackup, test_support::MemoryProtocolRegistry,
        };
        let (engine, path) = super::super::tests::fixture(0);
        let store = Arc::new(MemoryProtocolRegistry::default());
        engine.set_protocol_registry_override_for_test(Some(store.clone()));
        let request = || UpdateBootstrapperRequest {
            restore_protocol_registration: true,
            ..Default::default()
        };
        let command_key = "Software\\Classes\\roblox-player\\shell\\open\\command";
        let external = RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: r#""C:\Apps\Other.exe" "%1""#.into(),
        };
        let config = || engine.0.state.lock().unwrap().database.bootstrapper.clone();
        let enable = || UpdateBootstrapperRequest {
            protocol_registration_enabled: Some(true),
            ..Default::default()
        };
        store.set_raw_value(command_key, "", external.clone());
        engine.set_installer_browser_registration(true).unwrap();
        assert!(!config().protocol_registration_enabled);
        assert_eq!(
            store.read_value(command_key, "").unwrap(),
            Some(external.clone())
        );
        assert!(!store.key_exists("Software\\Classes\\roblox").unwrap());
        store.delete_value(command_key, "").unwrap();

        engine.set_installer_browser_registration(true).unwrap();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        let original = config().previous_protocol_backup.unwrap();
        store.set_raw_value(command_key, "", external.clone());
        engine.update_bootstrapper_settings(enable()).unwrap();
        assert!(engine.update_bootstrapper_settings(request()).is_err());
        engine.set_installer_browser_registration(true).unwrap();
        assert_eq!(
            store.read_value(command_key, "").unwrap(),
            Some(external.clone())
        );

        store.delete_value(command_key, "").unwrap();
        let exe = std::env::current_exe().unwrap();
        let snapshot = capture_protocol_backup_with(&*store, &exe).unwrap();
        engine
            .transaction(|s| {
                s.database.bootstrapper.protocol_reapply_snapshot = Some(snapshot.clone());
                s.database.bootstrapper.pending_protocol_operation =
                    Some(PendingProtocolOperation::Reapplying);
                Ok(())
            })
            .unwrap();
        apply_protocol_registration_with(&*store, &snapshot, &exe).unwrap();
        store.set_raw_value(command_key, "", external.clone());
        engine.recover_pending_protocol_registration().unwrap();
        assert_eq!(store.read_value(command_key, "").unwrap(), Some(external));
        let recovered = config();
        assert!(recovered.protocol_registration_enabled);
        assert_eq!(recovered.previous_protocol_backup.as_ref(), Some(&original));
        assert!(recovered.pending_protocol_operation.is_none());

        store.delete_value(command_key, "").unwrap();
        engine.set_installer_browser_registration(true).unwrap();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        assert_eq!(config().previous_protocol_backup, Some(original));
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(store.read_value(command_key, "").unwrap(), None);
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn p1_06_prepared_launch_target_pins_revalidates_mode_switches_updates_and_multi_account() {
        let data_dir = std::env::temp_dir().join(format!("p1-06-data-{}", uuid::Uuid::new_v4()));
        let off_root = std::env::temp_dir().join(format!("p1-06-off-{}", uuid::Uuid::new_v4()));
        let stock_cursor = make_test_png(16, 16, [255, 255, 255, 255]);

        let off_ver = off_root.join("version-off06");
        populate_complete_player_dir(&off_ver, &stock_cursor);

        let (rt, cdn_guid, endpoints, handle) = start_mock_cdn("version-mgrA06", &stock_cursor);
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "p1-06".into()).unwrap();
        engine.set_fastflag_test_override(off_root.clone(), Some("version-off06".into()));
        engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        // Seed 2 accounts for launch tests.
        engine
            .transaction(|s| {
                for id in ["1", "2"] {
                    let mut acc = crate::model::Account::new(id.into(), format!("acc{id}"));
                    acc.target = Some(crate::model::Target {
                        place_id: 1,
                        job_id: None,
                        private_server_link: None,
                    });
                    s.database.accounts.push(crate::model::SavedAccount {
                        account: acc,
                        encrypted_session: "enc".into(),
                    });
                }
                Ok(())
            })
            .unwrap();

        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                auto_update: Some(false),
                ..Default::default()
            })
            .unwrap();
        rt.block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap();
        let layout = ManagedLayout::from_data_dir(&data_dir);
        let mgr_a_dir = layout.version_dir("version-mgrA06");
        assert!(mgr_a_dir.is_dir());

        // 1. Prepare launch target in Managed mode -> holds active pin on version-mgrA06.
        let lease1 = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        assert_eq!(engine.launch_pin_count_for_test(), 1);
        assert_eq!(
            lease1.target.pinned_managed_version.as_deref(),
            Some("version-mgrA06")
        );

        // 2. Same-version repair while pinned is blocked cleanly without destroying pinned install.
        let repair_blocked = rt
            .block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap_err();
        assert!(repair_blocked.contains("Close or wait"), "{repair_blocked}");
        assert!(mgr_a_dir.is_dir());

        // 3. Updating to version-mgrB06 while version-mgrA06 is pinned keeps version-mgrA06 on disk!
        *cdn_guid.lock().unwrap() = "version-mgrB06".into();
        rt.block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .unwrap();
        assert!(
            mgr_a_dir.is_dir(),
            "pinned version-mgrA06 must stay on disk"
        );
        assert!(layout.version_dir("version-mgrB06").is_dir());

        // Submitting the stale lease (`lease1`) cancels/defers with `launch_target_updated` before touching config or dispatching.
        engine.command("1", "start").unwrap();
        let g1 = engine.snapshot().accounts[0].generation;
        engine
            .update("1", g1, |a| {
                a.tracker = Some("111111111111".into());
                a.ownership_deadline = Some(Utc::now() + chrono::Duration::seconds(90));
            })
            .unwrap();
        let acc1 = engine.snapshot().accounts.remove(0);
        let target1 = acc1.target.as_ref().unwrap();
        let stale_res = engine
            .submit_launch_with_wait::<()>(&acc1, target1, &lease1.target, 0, || {
                panic!("stale prepared target must never dispatch")
            })
            .unwrap_err();
        assert_eq!(
            stale_res,
            "Launch cancelled before dispatch: launch_target_updated"
        );
        // Dropping lease1 releases the pin immediately (cancellation cleanup).
        drop(lease1);
        assert_eq!(engine.launch_pin_count_for_test(), 0);

        // 4. Mode switch between preparation and dispatch cancels cleanly with `launch_target_mode_changed`.
        let lease_b = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .unwrap();
        let g1b = engine.snapshot().accounts[0].generation;
        engine
            .update("1", g1b, |a| {
                a.tracker = Some("222222222222".into());
                a.ownership_deadline = Some(Utc::now() + chrono::Duration::seconds(90));
            })
            .unwrap();
        let acc1b = engine.snapshot().accounts.remove(0);
        let mode_res = engine
            .submit_launch_with_wait::<()>(&acc1b, target1, &lease_b.target, 0, || {
                panic!("mode-changed target must never dispatch")
            })
            .unwrap_err();
        assert_eq!(
            mode_res,
            "Launch cancelled before dispatch: launch_target_mode_changed"
        );
        drop(lease_b);
        assert_eq!(engine.launch_pin_count_for_test(), 0);

        // 5. Simultaneous two-account launches in Managed mode share the exact same verified installation target cleanly.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();
        engine.command("2", "start").unwrap();
        let (lease_a, lease_c) = rt.block_on(async {
            tokio::join!(
                engine.prepare_launch_target(false),
                engine.prepare_launch_target(false)
            )
        });
        let lease_a = lease_a.unwrap();
        let lease_c = lease_c.unwrap();
        assert_eq!(engine.launch_pin_count_for_test(), 2);
        assert_eq!(
            lease_a.target.executable_path,
            lease_c.target.executable_path
        );

        let acc_all = engine.snapshot().accounts;
        for (idx, lease) in [(0usize, &lease_a), (1usize, &lease_c)] {
            let acc = &acc_all[idx];
            let tgt = acc.target.as_ref().unwrap();
            engine
                .submit_launch_with_wait(acc, tgt, &lease.target, 0, || Ok(()))
                .unwrap();
        }
        drop(lease_a);
        drop(lease_c);
        assert_eq!(engine.launch_pin_count_for_test(), 0);

        handle.abort();
        drop(engine);
        for d in [data_dir, off_root] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Live Windows bootstrapper acceptance"]
    fn live_windows_bootstrapper_install_vulkan_customization_and_repair() {
        use crate::bootstrapper::deployment::{deploy_version, resolve_latest_and_official_paths};
        use crate::bootstrapper::distribution::DistributionEndpoints;
        use crate::bootstrapper::integrity::{AuthenticodePolicy, md5_bytes};
        use crate::bootstrapper::repair::inspect_managed_health;
        use crate::bootstrapper::{BootstrapperProgress, InstallHealth};
        use crate::customization::FontMappingConfig;
        use crate::engine::customization::SaveCustomizationRequest;
        use crate::fastflags::SyncStatusKind;
        use std::collections::BTreeSet;
        use std::process::Command;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        struct CleanupGuard(Vec<PathBuf>);
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                for p in &self.0 {
                    let _ = std::fs::remove_dir_all(p);
                }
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

        fn check_player_startup(
            case: &str,
            exe: &std::path::Path,
            ver_dir: &std::path::Path,
            logs_dir: &std::path::Path,
            expect_vulkan: bool,
            launch_arg: Option<&str>,
        ) -> bool {
            let initial_scan = crate::platform::observe_all_players().expect("inspect Players");
            assert!(
                !initial_scan.bootstrapper_active
                    && initial_scan.rejected == 0
                    && initial_scan.inaccessible == 0
                    && initial_scan.players.is_empty(),
                "close other Roblox Players and installers before the isolated --app check"
            );
            let before = snapshot_player_logs(logs_dir);
            let canonical_exe = exe.canonicalize().expect("resolve control executable");
            let mut child = Command::new(exe)
                .args(launch_arg)
                .current_dir(ver_dir)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn RobloxPlayerBeta.exe");
            let child_pid = child.id();
            let started = Instant::now();
            // Keep observing past the original 14-second cutoff before stopping the Player.
            let startup_deadline = started + Duration::from_secs(75);
            let mut checked_image = false;
            let mut overlapped = false;
            let mut early_exit = None;
            let mut renderer_at = None;
            let scan_players = || {
                let scan = crate::platform::observe_all_players().expect("inspect Players");
                let mut unrelated = scan.bootstrapper_active
                    || scan.rejected > 0
                    || scan
                        .inaccessible_processes
                        .iter()
                        .any(|player| player.pid != child_pid);
                let mut owned = Vec::new();
                for player in &scan.players {
                    // The retained Child handle anchors the launch PID. Verify the image of
                    // every direct child before treating it as part of this test.
                    let from_launch =
                        player.pid == child_pid || scan.parent_pid(player.pid) == Some(child_pid);
                    let same_image = from_launch
                        && crate::platform::player_executable_path(player.pid)
                            .and_then(|path| path.canonicalize().ok())
                            .is_some_and(|path| path == canonical_exe);
                    if same_image {
                        owned.push(player.identity(uuid::Uuid::nil()));
                    } else if player.pid != child_pid {
                        unrelated = true;
                    }
                }
                (owned, unrelated)
            };
            while std::time::Instant::now() < startup_deadline {
                let (owned, unrelated) = scan_players();
                if unrelated {
                    overlapped = true;
                    break;
                }
                early_exit = child.try_wait().expect("check Managed Player exit");
                if early_exit.is_some() && owned.is_empty() {
                    break;
                }
                checked_image |= !owned.is_empty();
                let after = snapshot_player_logs(logs_dir);
                let new_logs: Vec<_> = after.difference(&before).collect();
                if let [log] = new_logs.as_slice() {
                    let content = std::fs::read_to_string(log).unwrap_or_default();
                    let renderer = if expect_vulkan {
                        "Vulkan Device:"
                    } else {
                        "D3D11 Adapter:"
                    };
                    if content.contains(renderer) {
                        renderer_at.get_or_insert_with(|| started.elapsed());
                    }
                }
                if checked_image
                    && renderer_at.is_some()
                    && started.elapsed() >= Duration::from_secs(14)
                    && owned
                        .iter()
                        .any(|player| crate::platform::test_player_has_visible_window(player.pid))
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }

            let (owned, unrelated) = scan_players();
            overlapped |= unrelated;
            let player_alive_after_observation = !owned.is_empty();
            let visible_at_close = owned
                .iter()
                .any(|player| crate::platform::test_player_has_visible_window(player.pid));
            let close_submitted = owned
                .iter()
                .filter(|identity| crate::platform::close(identity, false).is_ok())
                .count();
            let still_alive = |identity: &crate::model::ProcessIdentity| {
                crate::platform::alive(identity).unwrap_or(true)
            };
            let close_deadline = Instant::now() + Duration::from_secs(8);
            while close_submitted > 0
                && Instant::now() < close_deadline
                && owned.iter().any(still_alive)
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            let graceful_exits = owned
                .iter()
                .filter(|identity| !still_alive(identity))
                .count();
            let (remaining, unrelated) = scan_players();
            overlapped |= unrelated;
            let verified_force = remaining
                .iter()
                .filter(|identity| {
                    crate::platform::close(identity, true).is_ok() && !still_alive(identity)
                })
                .count();
            for identity in owned.iter().chain(&remaining) {
                crate::platform::unpin_close(identity);
            }
            let external_cleanup_submitted = child
                .try_wait()
                .expect("check test Player shutdown")
                .is_none()
                .then(|| child.kill().is_ok());
            let final_exit = child.wait().expect("reap owned Player test process");

            let after = snapshot_player_logs(logs_dir);
            let new_logs: Vec<_> = after.difference(&before).collect();
            let found = match new_logs.as_slice() {
                [log] => Some(*log),
                _ => None,
            };
            let content = found
                .as_ref()
                .and_then(|log| std::fs::read_to_string(log).ok())
                .unwrap_or_default();
            let log = found
                .as_ref()
                .and_then(|log| log.file_name())
                .unwrap_or_default();
            let local_settings = content.contains("LoadClientSettingsFromLocal");
            let vulkan = content.contains("Vulkan Device:")
                && content.contains("FFlagDebugGraphicsPreferVulkan");
            let d3d11 = content.contains("D3D11 Adapter:");
            let flag_fetch_seen = content.contains("FlagFetchingStarterModule");
            let flags_loaded = content.contains("Successfully loaded flags");
            let scheduler_failure = content
                .contains("Can't initialize the TaskScheduler before flags have been loaded");
            let observed_startup = if overlapped {
                "unrelated_process_interference"
            } else if scheduler_failure {
                "fatal_task_scheduler"
            } else if renderer_at.is_some() && !player_alive_after_observation {
                "renderer_observed_before_exit"
            } else if renderer_at.is_some_and(|elapsed| elapsed > Duration::from_secs(14)) {
                "slow_renderer_initialized"
            } else if renderer_at.is_some() {
                "renderer_initialized"
            } else if early_exit.is_some() && !player_alive_after_observation {
                "exit_before_renderer"
            } else {
                "renderer_unobserved_at_deadline"
            };
            println!(
                "{case} pid={child_pid} startup={observed_startup} exit={early_exit:?} \
                 image_verified={checked_image} log={log:?} local_settings={local_settings} \
                 flag_fetch_seen={flag_fetch_seen} flags_loaded={flags_loaded} \
                 vulkan={vulkan} d3d11={d3d11} \
                 scheduler_failure={scheduler_failure} renderer_at={renderer_at:?} \
                 visible_at_close={visible_at_close} close_submitted={close_submitted} \
                 test_graceful_exits={graceful_exits} test_verified_force={verified_force} \
                 external_cleanup_submitted={external_cleanup_submitted:?} \
                 final_exit={final_exit} log_candidates={}",
                new_logs.len()
            );
            assert!(
                !overlapped,
                "unrelated Roblox process interrupted the isolated startup"
            );
            assert!(
                !scheduler_failure,
                "{case} hit the fatal TaskScheduler error"
            );
            // Windows may release the executable mapping after signalling process exit.
            let release_deadline = Instant::now() + Duration::from_secs(10);
            while crate::bootstrapper::installation::is_version_executable_in_use(ver_dir) {
                assert!(
                    Instant::now() < release_deadline,
                    "Player executable stayed in use after test cleanup"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            checked_image
                && player_alive_after_observation
                && renderer_at.is_some()
                && local_settings == expect_vulkan
                && if expect_vulkan { vulkan } else { d3d11 }
        }

        let alternate_root = std::env::var_os("ROLAUNCHER_NATIVE_LOCALAPPDATA_ROOT").is_some();
        let data_parent = if alternate_root {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
        } else {
            std::env::temp_dir()
        };
        let data_dir = data_parent.join(format!("bs-live-cdn-{}", uuid::Uuid::new_v4()));
        let mig_dir = std::env::temp_dir().join(format!("bs-live-mig-{}", uuid::Uuid::new_v4()));
        let iso_off_root =
            std::env::temp_dir().join(format!("bs-live-off-{}", uuid::Uuid::new_v4()));
        let _guard = CleanupGuard(vec![
            data_dir.clone(),
            mig_dir.clone(),
            iso_off_root.clone(),
        ]);

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        let endpoints = DistributionEndpoints::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(BootstrapperProgress::default()));

        let (target_info, official_root, official_dl) = runtime
            .block_on(resolve_latest_and_official_paths(
                &http,
                &endpoints,
                "production",
            ))
            .expect("resolve official WindowsPlayer version");
        println!(
            "BOOTSTRAPPER_LIVE_VERSION version={} guid={}",
            target_info.version, target_info.client_version_upload
        );

        // 1. Fresh official CDN download + extraction + Authenticode verification.
        let installed = runtime
            .block_on(deploy_version(
                &data_dir,
                &http,
                &endpoints,
                &target_info,
                "production",
                4,
                false,
                official_root.as_deref(),
                None,
                AuthenticodePolicy::NativeWindows,
                &cancel,
                &progress,
            ))
            .expect("fresh managed CDN deploy_version");
        assert_eq!(
            installed.active_version_guid.as_deref(),
            Some(target_info.client_version_upload.as_str())
        );
        let (health, _) = inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(health, InstallHealth::Healthy);
        println!("BOOTSTRAPPER_CDN_INSTALL_HEALTHY=true");
        if std::env::var_os("ROLAUNCHER_NATIVE_CDN_ONLY").is_some() {
            return;
        }

        if !alternate_root {
            // Verify Official migration unless the run only compares the startup location.
            let migrated = runtime
                .block_on(deploy_version(
                    &mig_dir,
                    &http,
                    &endpoints,
                    &target_info,
                    "production",
                    4,
                    true,
                    official_root.as_deref(),
                    official_dl.as_deref(),
                    AuthenticodePolicy::NativeWindows,
                    &cancel,
                    &progress,
                ))
                .expect("official migration deploy_version");
            assert_eq!(
                migrated.active_version_guid.as_deref(),
                Some(target_info.client_version_upload.as_str())
            );
            let (mig_health, _) =
                inspect_managed_health(&mig_dir, AuthenticodePolicy::NativeWindows);
            assert_eq!(mig_health, InstallHealth::Healthy);
            println!("BOOTSTRAPPER_OFFICIAL_MIGRATION_HEALTHY=true");
        }

        // 3. Engine integration: Managed mode + FastFlags (Vulkan) + Client Customization (ArrowFarCursor).
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "live bootstrapper acceptance".into()).unwrap();
        let bs_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .expect("switch to InstallMode::Managed");
        assert_eq!(bs_view.install_mode, InstallMode::Managed);

        let layout = ManagedLayout::from_data_dir(&data_dir);
        let ver_dir = layout.version_dir(&target_info.client_version_upload);
        let exe_path = ver_dir.join("RobloxPlayerBeta.exe");
        let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let logs_dir = local_app_data.join("Roblox").join("logs");
        let official_dir = official_root
            .as_ref()
            .expect("same-host Official installation")
            .join(&target_info.client_version_upload);
        let official_exe = official_dir.join("RobloxPlayerBeta.exe");
        for player in [&official_exe, &exe_path] {
            assert_eq!(
                crate::bootstrapper::version::player_product_version(player).as_deref(),
                Some(target_info.version.as_str())
            );
        }
        let official_integrity =
            verify_installation_files(&official_dir, AuthenticodePolicy::NativeWindows);
        assert!(official_integrity.healthy, "{}", official_integrity.summary);
        fn inventory(root: &std::path::Path) -> BTreeMap<String, String> {
            let mut files = BTreeMap::new();
            let mut directories = vec![root.to_path_buf()];
            while let Some(directory) = directories.pop() {
                for entry in std::fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    assert!(!is_reparse_or_symlink(&path));
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    if path.is_dir() {
                        files.insert(relative, "directory".into());
                        directories.push(path);
                    } else {
                        files.insert(
                            relative,
                            crate::bootstrapper::integrity::md5_file(&path).unwrap(),
                        );
                    }
                }
            }
            files
        }
        let official_inventory = inventory(&official_dir);
        let managed_inventory = inventory(&ver_dir);
        let differences: Vec<_> = official_inventory
            .keys()
            .chain(managed_inventory.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|path| {
                let official = official_inventory.get(path);
                let managed = managed_inventory.get(path);
                (official != managed).then_some((path, official, managed))
            })
            .collect();
        let shared_changes: Vec<_> = differences
            .iter()
            .filter(|(_, official, managed)| official.is_some() && managed.is_some())
            .collect();
        let official_only = differences
            .iter()
            .filter(|(_, _, managed)| managed.is_none())
            .count();
        let managed_only = differences
            .iter()
            .filter(|(_, official, _)| official.is_none())
            .count();
        let only_xml_changed =
            shared_changes.len() == 1 && shared_changes[0].0 == "AppSettings.xml";
        println!(
            "Inventory entries Official={} Managed={}; official_only={official_only} \
             managed_only={managed_only} shared_changed={} only_xml_changed={only_xml_changed}",
            official_inventory.len(),
            managed_inventory.len(),
            shared_changes.len()
        );
        for file in ["RobloxPlayerBeta.exe", "RobloxPlayerBeta.dll"] {
            assert_eq!(
                crate::bootstrapper::integrity::md5_file(&official_dir.join(file)).unwrap(),
                crate::bootstrapper::integrity::md5_file(&ver_dir.join(file)).unwrap(),
                "fresh Managed executable or DLL differs from the same-version Official installation"
            );
        }
        assert!(
            !official_dir
                .join("ClientSettings/ClientAppSettings.json")
                .exists()
        );
        assert!(
            !ver_dir
                .join("ClientSettings/ClientAppSettings.json")
                .exists()
        );
        if std::env::var_os("ROLAUNCHER_NATIVE_INVENTORY_ONLY").is_some() {
            return;
        }
        if std::env::var_os("ROLAUNCHER_NATIVE_SETTINGS_DIR_COMPARISON").is_some() {
            let settings_dir = ver_dir.join("ClientSettings");
            assert!(!settings_dir.exists(), "expected fresh Managed directory");
            let mut all_started = true;
            for (case, empty_settings) in [
                ("Managed absent ClientSettings A1", false),
                ("Managed empty ClientSettings B1", true),
                ("Managed empty ClientSettings B2", true),
                ("Managed absent ClientSettings A2", false),
            ] {
                if empty_settings {
                    std::fs::create_dir_all(&settings_dir).unwrap();
                } else if settings_dir.exists() {
                    std::fs::remove_dir(&settings_dir).unwrap();
                }
                assert!(!settings_dir.join("ClientAppSettings.json").exists());
                all_started &= check_player_startup(
                    case,
                    &exe_path,
                    &ver_dir,
                    &logs_dir,
                    false,
                    Some("--app"),
                );
            }
            assert!(all_started, "Managed ClientSettings comparison failed");
            return;
        }
        if std::env::var_os("ROLAUNCHER_NATIVE_STARTUP_ARGUMENT_COMPARISON").is_some() {
            let with_app = check_player_startup(
                "Fresh Managed --app",
                &exe_path,
                &ver_dir,
                &logs_dir,
                false,
                Some("--app"),
            );
            let without_app = check_player_startup(
                "Fresh Managed with no arguments",
                &exe_path,
                &ver_dir,
                &logs_dir,
                false,
                None,
            );
            assert!(
                with_app && without_app,
                "Managed argument comparison: --app={with_app}, no arguments={without_app}"
            );
            return;
        }
        let stock_before = check_player_startup(
            "Official before",
            &official_exe,
            &official_dir,
            &logs_dir,
            false,
            Some("--app"),
        );
        let fresh = check_player_startup(
            "Fresh Managed",
            &exe_path,
            &ver_dir,
            &logs_dir,
            false,
            Some("--app"),
        );
        if alternate_root {
            assert!(
                stock_before && fresh,
                "isolated LOCALAPPDATA startup comparison failed"
            );
            return;
        }

        let force_vulkan = std::env::var_os("ROLAUNCHER_NATIVE_STOCK_ONLY").is_none();
        if force_vulkan {
            let ff_saved = engine
                .save_fastflags(SaveFastFlagsRequest {
                    sync_enabled: true,
                    flags: BTreeMap::from([(
                        "FFlagDebugGraphicsPreferVulkan".into(),
                        "True".into(),
                    )]),
                    expected_revision: Some(0),
                    conflict_policy: ConflictPolicy::RequireClean,
                })
                .expect("save Vulkan FastFlag to managed install");
            assert!(matches!(
                ff_saved.sync_status.kind,
                SyncStatusKind::WrittenToDisk | SyncStatusKind::RestartRequired
            ));
        }

        let arrow_far_path = ver_dir
            .join("content")
            .join("textures")
            .join("Cursors")
            .join("KeyboardMouse")
            .join("ArrowFarCursor.png");
        let orig_cursor_bytes =
            std::fs::read(&arrow_far_path).expect("read original ArrowFarCursor");

        let mut custom_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut custom_png, 64, 64);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let px: Vec<u8> = std::iter::repeat_n([255u8, 0, 200, 255], 64 * 64)
                .flatten()
                .collect();
            w.write_image_data(&px).unwrap();
        }
        let custom_cursor_src = data_dir.join("test-cursor.png");
        std::fs::write(&custom_cursor_src, &custom_png).unwrap();
        let imported = engine
            .import_customization_asset(crate::engine::customization::ImportAssetRequest {
                slot_id: "cursor_arrow_far".into(),
                path: custom_cursor_src.to_string_lossy().into_owned(),
            })
            .expect("import ArrowFarCursor");
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow_far".into(), imported.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: crate::customization::CustomizationConflictPolicy::RequireClean,
            })
            .expect("save ArrowFarCursor customization");
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);

        let vulkan = check_player_startup(
            "Managed with cursor customization",
            &exe_path,
            &ver_dir,
            &logs_dir,
            force_vulkan,
            Some("--app"),
        );
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);

        // 4. Test Official <-> Managed mode transitions with the SAME live version GUID in an isolated root
        // (host %LOCALAPPDATA%\Roblox stays completely untouched).
        let iso_off_ver = iso_off_root.join(&target_info.client_version_upload);
        std::fs::create_dir_all(iso_off_ver.join("content/textures/Cursors/KeyboardMouse"))
            .unwrap();
        std::fs::copy(&exe_path, iso_off_ver.join("RobloxPlayerBeta.exe")).unwrap();
        std::fs::write(
            iso_off_ver.join("content/textures/Cursors/KeyboardMouse/ArrowFarCursor.png"),
            &orig_cursor_bytes,
        )
        .unwrap();
        engine.set_fastflag_test_override(
            iso_off_root.clone(),
            Some(target_info.client_version_upload.clone()),
        );
        let mgr_install_id = engine
            .bootstrapper_view()
            .active_installation
            .active_installation_id
            .clone()
            .unwrap();
        let off_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .expect("switch Managed -> ExistingOfficial");
        assert_eq!(off_view.install_mode, InstallMode::ExistingOfficial);
        assert_eq!(
            off_view.active_installation.install_root_kind,
            InstallRootKind::Official
        );
        assert_ne!(
            off_view
                .active_installation
                .active_installation_id
                .as_deref(),
            Some(mgr_install_id.as_str())
        );
        let back_to_mgr = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .expect("switch ExistingOfficial -> Managed");
        assert_eq!(back_to_mgr.install_mode, InstallMode::Managed);
        assert_eq!(
            back_to_mgr.active_installation.install_root_kind,
            InstallRootKind::Managed
        );
        assert_eq!(
            back_to_mgr
                .active_installation
                .active_installation_id
                .as_deref(),
            Some(mgr_install_id.as_str())
        );
        println!("BOOTSTRAPPER_MODE_TRANSITIONS_VERIFIED=true");

        // 5. Damage only the generated settings file and repair with customization still active.
        std::fs::write(ver_dir.join("AppSettings.xml"), b"corrupt").unwrap();
        let (damaged_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(damaged_health, InstallHealth::RepairNeeded);

        runtime
            .block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .expect("repair damaged managed install with active FastFlags and Customization");
        let (repaired_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(repaired_health, InstallHealth::Healthy);
        assert!(ver_dir.join("RobloxPlayerBeta.dll").is_file());
        assert_eq!(
            ver_dir
                .join("ClientSettings/ClientAppSettings.json")
                .is_file(),
            force_vulkan
        );
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);
        println!("BOOTSTRAPPER_DAMAGE_REPAIR_WITH_ACTIVE_CONFIG_HEALTHY=true");

        // Launch repaired Managed player and confirm Vulkan + customization still work post-repair.
        let repaired = check_player_startup(
            "Managed repaired",
            &exe_path,
            &ver_dir,
            &logs_dir,
            force_vulkan,
            Some("--app"),
        );

        // 6. Reset FastFlags + Customization and verify stock D3D11 + original cursor restore.
        engine.reset_fastflags().expect("reset FastFlags");
        engine.reset_customization().expect("reset Customization");
        assert_eq!(
            md5_bytes(&std::fs::read(&arrow_far_path).unwrap()),
            md5_bytes(&orig_cursor_bytes)
        );
        assert!(
            !ver_dir
                .join("ClientSettings/ClientAppSettings.json")
                .exists()
        );
        let reset = check_player_startup(
            "Managed reset",
            &exe_path,
            &ver_dir,
            &logs_dir,
            false,
            Some("--app"),
        );
        let stock_after = check_player_startup(
            "Official after",
            &official_exe,
            &official_dir,
            &logs_dir,
            false,
            Some("--app"),
        );
        assert!(
            stock_before && fresh && vulkan && repaired && reset && stock_after,
            "startup matrix failed: official before={stock_before}, fresh Managed={fresh}, \
             Managed Vulkan={vulkan}, repaired Managed={repaired}, Managed reset={reset}, \
             official after={stock_after}"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Live Windows bootstrapper CDN, migration, mode transitions, and active-config repair"]
    fn live_windows_bootstrapper_cdn_migration_transitions_and_active_config_repair() {
        use crate::bootstrapper::deployment::{deploy_version, resolve_latest_and_official_paths};
        use crate::bootstrapper::distribution::DistributionEndpoints;
        use crate::bootstrapper::integrity::{AuthenticodePolicy, md5_bytes};
        use crate::bootstrapper::repair::inspect_managed_health;
        use crate::bootstrapper::{BootstrapperProgress, InstallHealth};
        use crate::customization::FontMappingConfig;
        use crate::engine::customization::SaveCustomizationRequest;
        use crate::fastflags::SyncStatusKind;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        struct CleanupGuard(Vec<PathBuf>);
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                for p in &self.0 {
                    let _ = std::fs::remove_dir_all(p);
                }
            }
        }

        let data_dir =
            std::env::temp_dir().join(format!("bs-nondisr-cdn-{}", uuid::Uuid::new_v4()));
        let mig_dir = std::env::temp_dir().join(format!("bs-nondisr-mig-{}", uuid::Uuid::new_v4()));
        let iso_off_root =
            std::env::temp_dir().join(format!("bs-nondisr-off-{}", uuid::Uuid::new_v4()));
        let _guard = CleanupGuard(vec![
            data_dir.clone(),
            mig_dir.clone(),
            iso_off_root.clone(),
        ]);

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        let endpoints = DistributionEndpoints::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(BootstrapperProgress::default()));

        let (target_info, official_root, official_dl) = runtime
            .block_on(resolve_latest_and_official_paths(
                &http,
                &endpoints,
                "production",
            ))
            .expect("resolve official WindowsPlayer version");
        println!(
            "BOOTSTRAPPER_LIVE_VERSION version={} guid={}",
            target_info.version, target_info.client_version_upload
        );

        // 1. Fresh CDN installation + MD5 + WinVerifyTrust Authenticode.
        let installed = runtime
            .block_on(deploy_version(
                &data_dir,
                &http,
                &endpoints,
                &target_info,
                "production",
                4,
                false,
                official_root.as_deref(),
                official_dl.as_deref(),
                AuthenticodePolicy::NativeWindows,
                &cancel,
                &progress,
            ))
            .expect("fresh managed CDN deploy_version");
        assert_eq!(
            installed.active_version_guid.as_deref(),
            Some(target_info.client_version_upload.as_str())
        );
        let (health, _) = inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(health, InstallHealth::Healthy);
        println!("BOOTSTRAPPER_CDN_INSTALL_HEALTHY=true");

        // 2. Manifest-verified Official migration (P1-07) into second temp dir.
        let migrated = runtime
            .block_on(deploy_version(
                &mig_dir,
                &http,
                &endpoints,
                &target_info,
                "production",
                4,
                true,
                official_root.as_deref(),
                official_dl.as_deref(),
                AuthenticodePolicy::NativeWindows,
                &cancel,
                &progress,
            ))
            .expect("official migration deploy_version");
        assert_eq!(
            migrated.active_version_guid.as_deref(),
            Some(target_info.client_version_upload.as_str())
        );
        let (mig_health, _) = inspect_managed_health(&mig_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(mig_health, InstallHealth::Healthy);
        println!("BOOTSTRAPPER_OFFICIAL_MIGRATION_HEALTHY=true");

        // 3. Engine integration + Official <-> Managed mode transitions sharing same live version GUID.
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "live non-disruptive acceptance".into()).unwrap();
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .unwrap();
        let layout = ManagedLayout::from_data_dir(&data_dir);
        let ver_dir = layout.version_dir(&target_info.client_version_upload);
        let exe_path = ver_dir.join("RobloxPlayerBeta.exe");
        let arrow_far_path = ver_dir
            .join("content")
            .join("textures")
            .join("Cursors")
            .join("KeyboardMouse")
            .join("ArrowFarCursor.png");
        let orig_cursor_bytes =
            std::fs::read(&arrow_far_path).expect("read original ArrowFarCursor");

        let iso_off_ver = iso_off_root.join(&target_info.client_version_upload);
        std::fs::create_dir_all(iso_off_ver.join("content/textures/Cursors/KeyboardMouse"))
            .unwrap();
        std::fs::copy(&exe_path, iso_off_ver.join("RobloxPlayerBeta.exe")).unwrap();
        std::fs::write(
            iso_off_ver.join("content/textures/Cursors/KeyboardMouse/ArrowFarCursor.png"),
            &orig_cursor_bytes,
        )
        .unwrap();
        engine.set_fastflag_test_override(
            iso_off_root.clone(),
            Some(target_info.client_version_upload.clone()),
        );

        let off_view = engine.bootstrapper_view();
        assert_eq!(off_view.install_mode, InstallMode::ExistingOfficial);
        assert_eq!(
            off_view.active_installation.install_root_kind,
            InstallRootKind::Official
        );
        let off_id = off_view
            .active_installation
            .active_installation_id
            .clone()
            .unwrap();

        let mgr_view = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .expect("switch ExistingOfficial -> Managed");
        assert_eq!(
            mgr_view.active_installation.install_root_kind,
            InstallRootKind::Managed
        );
        let mgr_id = mgr_view
            .active_installation
            .active_installation_id
            .clone()
            .unwrap();
        assert_ne!(off_id, mgr_id);

        let back_off = engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                ..Default::default()
            })
            .expect("switch Managed -> ExistingOfficial");
        assert_eq!(
            back_off
                .active_installation
                .active_installation_id
                .as_deref(),
            Some(off_id.as_str())
        );
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .expect("switch back to Managed");
        println!("BOOTSTRAPPER_MODE_TRANSITIONS_VERIFIED=true");

        // 4. Enable Vulkan FastFlag + ArrowFarCursor customization -> repair while STILL enabled!
        let ff_saved = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FFlagDebugGraphicsPreferVulkan".into(), "True".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .expect("save Vulkan FastFlag");
        assert!(matches!(
            ff_saved.sync_status.kind,
            SyncStatusKind::WrittenToDisk | SyncStatusKind::RestartRequired
        ));

        let custom_png = make_test_png(64, 64, [255, 0, 200, 255]);
        let custom_cursor_src = data_dir.join("test-cursor.png");
        std::fs::write(&custom_cursor_src, &custom_png).unwrap();
        let imported = engine
            .import_customization_asset(crate::engine::customization::ImportAssetRequest {
                slot_id: "cursor_arrow_far".into(),
                path: custom_cursor_src.to_string_lossy().into_owned(),
            })
            .expect("import ArrowFarCursor");
        engine
            .save_customization(SaveCustomizationRequest {
                sync_enabled: true,
                slots: BTreeMap::from([("cursor_arrow_far".into(), imported.asset)]),
                font_mapping: FontMappingConfig::default(),
                expected_revision: Some(0),
                conflict_policy: crate::customization::CustomizationConflictPolicy::RequireClean,
            })
            .expect("save ArrowFarCursor");
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);

        std::fs::remove_file(ver_dir.join("RobloxPlayerBeta.dll")).unwrap();
        std::fs::write(ver_dir.join("AppSettings.xml"), b"corrupt").unwrap();
        let (damaged_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(damaged_health, InstallHealth::RepairNeeded);

        runtime
            .block_on(engine.run_bootstrapper_deploy_for_test(false, false))
            .expect("repair damaged managed install with active FastFlags and Customization");
        let (repaired_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(repaired_health, InstallHealth::Healthy);
        assert!(ver_dir.join("RobloxPlayerBeta.dll").is_file());
        let repaired_ff: serde_json::Value = serde_json::from_slice(
            &std::fs::read(ver_dir.join("ClientSettings/ClientAppSettings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(repaired_ff["FFlagDebugGraphicsPreferVulkan"], "True");
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);
        println!("BOOTSTRAPPER_DAMAGE_REPAIR_WITH_ACTIVE_CONFIG_HEALTHY=true");

        // 5. Clean reset restores stock cursor bytes and removes managed FastFlags.
        engine.reset_fastflags().expect("reset FastFlags");
        engine.reset_customization().expect("reset Customization");
        assert!(
            !ver_dir
                .join("ClientSettings/ClientAppSettings.json")
                .exists()
        );
        assert_eq!(
            md5_bytes(&std::fs::read(&arrow_far_path).unwrap()),
            md5_bytes(&orig_cursor_bytes)
        );
        println!("BOOTSTRAPPER_CLEAN_RESET_VERIFIED=true");
    }

    #[cfg(windows)]
    #[test]
    fn managed_updates_after_check_and_error_280_never_dispatch_stale_version() {
        let data_dir =
            std::env::temp_dir().join(format!("bug1-mgr-update-{}", uuid::Uuid::new_v4()));
        let stock_cursor = make_test_png(16, 16, [255, 255, 255, 255]);
        let (rt, cdn_guid, endpoints, handle) = start_mock_cdn("version-old", &stock_cursor);
        let store = Store::new(data_dir.clone()).unwrap();
        let mut engine = Engine::open(store, "bug1-mgr".into()).unwrap();
        Arc::get_mut(&mut engine.0).unwrap().product_version_hook =
            Some(Arc::new(|_| Some("0.749.0.7491426".into())));
        engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        // 1. Initial launch deploys `version-old` and warms `launch_version_metadata` (5m TTL).
        let lease1 = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        assert_eq!(
            lease1.target.installation.active_version.as_deref(),
            Some("version-old")
        );
        drop(lease1);

        // 2. Server publishes `version-new`; explicit check writes `latest_remote_guid`.
        // Next automatic launch within TTL must deploy and target `version-new`, not `version-old`.
        *cdn_guid.lock().unwrap() = "version-new".into();
        let checked = rt.block_on(engine.check_bootstrapper_updates()).unwrap();
        assert_eq!(checked.latest_remote_guid.as_deref(), Some("version-new"));
        assert_eq!(checked.health, InstallHealth::UpdateAvailable);

        let lease2 = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        assert_eq!(
            lease2.target.installation.active_version.as_deref(),
            Some("version-new")
        );
        drop(lease2);

        // 3. Consecutive update + Error 280 (`required_update_versions`) within 5m `last_checked_at`:
        // must force metadata refresh and deploy `version-newer` immediately.
        *cdn_guid.lock().unwrap() = "version-newer".into();
        engine
            .transaction(|s| {
                s.database
                    .bootstrapper
                    .required_update_versions
                    .insert("version-new".into());
                Ok(())
            })
            .unwrap();
        let lease3 = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        assert_eq!(
            lease3.target.installation.active_version.as_deref(),
            Some("version-newer")
        );
        assert!(
            lease3
                .target
                .executable_path
                .as_deref()
                .is_some_and(|p| p.ends_with(r"version-newer\RobloxPlayerBeta.exe"))
        );
        drop(lease3);

        let mut broken_endpoints = engine
            .0
            .bootstrapper_endpoints_override
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let good_endpoints = broken_endpoints.clone();
        broken_endpoints.mirrors.clear();
        engine.set_bootstrapper_endpoints_override_for_test(Some(broken_endpoints));
        *cdn_guid.lock().unwrap() = "version-missing".into();
        engine
            .transaction(|s| {
                s.database
                    .bootstrapper
                    .required_update_versions
                    .insert("version-newer".into());
                Ok(())
            })
            .unwrap();
        let failed = rt.block_on(engine.prepare_launch_target(false));
        assert!(failed.is_err());
        assert!(engine.0.launch_version_metadata.lock().unwrap().is_none());

        engine.set_bootstrapper_endpoints_override_for_test(Some(good_endpoints));
        *cdn_guid.lock().unwrap() = "version-fixed".into();
        let lease4 = rt.block_on(engine.prepare_launch_target(false)).unwrap();
        assert_eq!(
            lease4.target.installation.active_version.as_deref(),
            Some("version-fixed")
        );
        drop(lease4);

        handle.abort();
        drop(engine);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn official_update_bumps_generation_and_invalidates_concurrent_lease() {
        use axum::{Json, Router, routing::get};

        let (mut engine, path) = super::super::tests::fixture(0);
        let root = path.join("official");
        let old_dir = root.join("version-old");
        populate_complete_player_dir(&old_dir, b"fixture");
        let installer = old_dir.join("RobloxPlayerInstaller.exe");
        std::fs::write(&installer, b"fixture installer").unwrap();
        engine.set_fastflag_test_override(root.clone(), Some("version-old".into()));
        engine.set_protocol_registry_override_for_test(Some(Arc::new(
            crate::bootstrapper::protocol::test_support::MemoryProtocolRegistry::default(),
        )));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.product_version_hook = Some(Arc::new(|exe| {
            let version = if exe.parent()?.file_name()? == "version-new" {
                "0.750.0.7500000"
            } else {
                "0.749.0.7491426"
            };
            Some(version.into())
        }));
        let new_dir = root.join("version-new");
        let hook_engine: Arc<std::sync::Mutex<Option<Engine>>> = Default::default();
        let hook_engine_ref = hook_engine.clone();
        let root_for_hook = root.clone();
        inner.official_updater_hook = Some(Arc::new(move |_| {
            populate_complete_player_dir(&new_dir, b"updated");
            std::fs::remove_file(old_dir.join("RobloxPlayerBeta.exe")).unwrap();
            if let Some(eng) = hook_engine_ref.lock().unwrap().as_ref() {
                eng.set_fastflag_test_override(root_for_hook.clone(), Some("version-new".into()));
            }
            Ok(())
        }));
        *hook_engine.lock().unwrap() = Some(engine.clone());

        let current_remote = Arc::new(std::sync::Mutex::new((
            "version-old".to_string(),
            "0.749.0.7491426".to_string(),
        )));
        let router = Router::new().route(
            "/v2/client-version/WindowsPlayer",
            get({
                let current_remote = current_remote.clone();
                move || {
                    let current_remote = current_remote.clone();
                    async move {
                        let (guid, ver) = current_remote.lock().unwrap().clone();
                        Json(serde_json::json!({
                            "version": ver,
                            "clientVersionUpload": guid
                        }))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        engine.set_bootstrapper_endpoints_override_for_test(Some(DistributionEndpoints {
            primary_version_base: endpoint.clone(),
            fallback_version_base: endpoint,
            mirrors: Vec::new(),
            allow_insecure_test_http: true,
        }));

        // 1. Concurrent lease prepared before the update targets `version-old`.
        let lease_old = engine.prepare_launch_target(false).await.unwrap();
        assert_eq!(
            lease_old.target.installation.active_version.as_deref(),
            Some("version-old")
        );

        // 2. Roblox publishes `version-new` and `version-old` requires update (Error 280).
        *current_remote.lock().unwrap() = ("version-new".into(), "0.750.0.7500000".into());
        engine
            .transaction(|s| {
                s.database
                    .bootstrapper
                    .required_update_versions
                    .insert("version-old".into());
                Ok(())
            })
            .unwrap();

        let lease_new = engine.prepare_launch_target(false).await.unwrap();
        assert_eq!(
            lease_new.target.installation.active_version.as_deref(),
            Some("version-new")
        );
        assert_eq!(
            engine.revalidate_prepared_launch_target(&lease_old.target),
            Err("launch_target_updated")
        );
        assert!(
            engine
                .revalidate_prepared_launch_target(&lease_new.target)
                .is_ok()
        );

        drop(lease_old);
        drop(lease_new);
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn protocol_startup_reconciliation_and_upgrade_preserve_saved_preferences() {
        use crate::bootstrapper::protocol::{
            PROTOCOL_FRIENDLY_APP_NAME, REG_SZ_TYPE, RegistryValueBackup,
            test_support::MemoryProtocolRegistry,
        };

        let (engine, path) = super::super::tests::fixture(0);
        let official_root = path.join("official");
        let old_ver = official_root.join("version-old");
        let new_ver = official_root.join("version-new");
        populate_complete_player_dir(&old_ver, b"old");
        populate_complete_player_dir(&new_ver, b"new");
        let stock_old_exe = old_ver.join("RobloxPlayerBeta.exe");
        let stock_new_exe = new_ver.join("RobloxPlayerBeta.exe");
        let stock_old_cmd = format!("\"{}\" \"%1\"", stock_old_exe.display());
        let stock_new_cmd = format!("\"{}\" \"%1\"", stock_new_exe.display());

        let store = Arc::new(MemoryProtocolRegistry::default());
        let cmd_key = "Software\\Classes\\roblox-player\\shell\\open\\command";
        let open_key = "Software\\Classes\\roblox-player\\shell\\open";
        let roblox_cmd_key = "Software\\Classes\\roblox\\shell\\open\\command";
        let roblox_open_key = "Software\\Classes\\roblox\\shell\\open";
        store.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_old_cmd.clone(),
            },
        );
        engine.set_fastflag_test_override(official_root.clone(), Some("version-old".into()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        engine.set_protocol_registry_override_for_test(Some(store.clone()));

        // 1. Disabled by default: startup reconciliation is a strict no-op.
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(cmd_key, "").unwrap().unwrap().data,
            stock_old_cmd
        );

        // 2. Enable in Settings -> registers current RoLauncher.exe and FriendlyAppName = "RoLauncher".
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store
                .read_value(open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        assert_eq!(
            store
                .read_value(roblox_open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );

        // 3. Stock Roblox update overwrites HKCU back to version-new\RobloxPlayerBeta.exe.
        // Startup reconciliation restores RoLauncher and updates the restore backup to stock_new_cmd.
        store.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_new_cmd.clone(),
            },
        );
        store.delete_value(open_key, "FriendlyAppName").unwrap();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(false)
        );
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        assert_eq!(
            store
                .read_value(open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );

        // 4. RoLauncher upgrade from an older RoLauncher path / missing FriendlyAppName updates cleanly
        // without clobbering the original stock Roblox backup.
        store.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: r#""C:\OldInstall\RoLauncher.exe" --protocol-launch "%1""#.into(),
            },
        );
        store.set_raw_value(
            open_key,
            "FriendlyAppName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "RoLauncher account mananger".into(),
            },
        );
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        assert_eq!(
            store
                .read_value(open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            store.read_value(cmd_key, "").unwrap().unwrap().data
        );

        // 5. Third-party handler selection is respected and NOT overridden by startup reconciliation.
        let custom_cmd = r#""C:\CustomHandler\ExampleBootstrap.exe" "%1""#;
        store.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: custom_cmd.into(),
            },
        );
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(cmd_key, "").unwrap().unwrap().data,
            custom_cmd
        );
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(false)
        );

        // Restore ownership before testing explicit disable + installer upgrade.
        store.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_new_cmd.clone(),
            },
        );
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );

        // 6. User disables in Settings -> restores stock_new_cmd, removes FriendlyAppName,
        // and a subsequent silent installer upgrade task does NOT re-enable it.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store.read_value(cmd_key, "").unwrap().unwrap().data,
            stock_new_cmd
        );
        assert_eq!(store.read_value(open_key, "FriendlyAppName").unwrap(), None);

        engine.set_installer_browser_registration(true).unwrap();
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);
        assert_eq!(
            store.read_value(cmd_key, "").unwrap().unwrap().data,
            stock_new_cmd
        );

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn official_update_preserves_browser_registration_and_launches_new_version() {
        use axum::{Json, Router, routing::get};

        let (mut engine, path) = super::super::tests::fixture(0);
        let root = path.join("official");
        let old_dir = root.join("version-old");
        let new_dir = root.join("version-new");
        populate_complete_player_dir(&old_dir, b"old");
        let installer = old_dir.join("RobloxPlayerInstaller.exe");
        std::fs::write(&installer, b"fixture installer").unwrap();

        let store = Arc::new(
            crate::bootstrapper::protocol::test_support::MemoryProtocolRegistry::default(),
        );
        let cmd_key = "Software\\Classes\\roblox-player\\shell\\open\\command";
        let open_key = "Software\\Classes\\roblox-player\\shell\\open";
        store.set_raw_value(
            cmd_key,
            "",
            crate::bootstrapper::protocol::RegistryValueBackup {
                reg_type: crate::bootstrapper::protocol::REG_SZ_TYPE,
                data: format!(
                    "\"{}\" \"%1\"",
                    old_dir.join("RobloxPlayerBeta.exe").display()
                ),
            },
        );

        engine.set_fastflag_test_override(root.clone(), Some("version-old".into()));
        engine.set_protocol_registry_override_for_test(Some(store.clone()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));

        let hook_engine: Arc<std::sync::Mutex<Option<Engine>>> = Default::default();
        let hook_engine_ref = hook_engine.clone();
        let store_for_hook = store.clone();
        let root_for_hook = root.clone();
        let new_dir_for_hook = new_dir.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.product_version_hook = Some(Arc::new(|exe| {
            let version = if exe.parent()?.file_name()? == "version-new" {
                "0.750.0.7500000"
            } else {
                "0.749.0.7491426"
            };
            Some(version.into())
        }));
        inner.official_updater_hook = Some(Arc::new(move |_| {
            populate_complete_player_dir(&new_dir_for_hook, b"new");
            std::fs::remove_file(old_dir.join("RobloxPlayerBeta.exe")).unwrap();
            // Simulate stock RobloxPlayerInstaller overwriting HKCU back to RobloxPlayerBeta.exe.
            store_for_hook.set_raw_value(
                cmd_key,
                "",
                crate::bootstrapper::protocol::RegistryValueBackup {
                    reg_type: crate::bootstrapper::protocol::REG_SZ_TYPE,
                    data: format!(
                        "\"{}\" \"%1\"",
                        new_dir_for_hook.join("RobloxPlayerBeta.exe").display()
                    ),
                },
            );
            store_for_hook
                .delete_value(open_key, "FriendlyAppName")
                .unwrap();
            if let Some(eng) = hook_engine_ref.lock().unwrap().as_ref() {
                eng.set_fastflag_test_override(root_for_hook.clone(), Some("version-new".into()));
            }
            Ok(())
        }));
        *hook_engine.lock().unwrap() = Some(engine.clone());

        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::ExistingOfficial),
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );

        let router = Router::new().route("/v2/client-version/WindowsPlayer", get(|| async {
            Json(serde_json::json!({"version":"0.750.0.7500000","clientVersionUpload":"version-new"}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        engine.set_bootstrapper_endpoints_override_for_test(Some(DistributionEndpoints {
            primary_version_base: endpoint.clone(),
            fallback_version_base: endpoint,
            mirrors: Vec::new(),
            allow_insecure_test_http: true,
        }));

        let lease = engine.prepare_launch_target(true).await.unwrap();
        assert_eq!(
            lease.target.executable_path.as_deref(),
            Some(new_dir.join("RobloxPlayerBeta.exe").as_path())
        );
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        assert_eq!(
            store
                .read_value(open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            crate::bootstrapper::protocol::PROTOCOL_FRIENDLY_APP_NAME
        );

        drop(lease);
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn legacy_v302_and_v2_browser_preference_migration_across_upgrades() {
        use crate::bootstrapper::protocol::{
            PROTOCOL_FRIENDLY_APP_NAME, REG_SZ_TYPE, RegistryValueBackup,
            test_support::MemoryProtocolRegistry,
        };

        let cmd_key = r"Software\Classes\roblox-player\shell\open\command";
        let open_key = r"Software\Classes\roblox-player\shell\open";
        let app_key = r"Software\Classes\roblox-player\Application";
        let stock_cmd = r#""C:\Roblox\Versions\version-legacy\RobloxPlayerBeta.exe" "%1""#;

        // 1. Serialized legacy v3.0.2 disabled profile (omits `protocol_registration_explicitly_set`).
        let legacy_disabled_dir =
            std::env::temp_dir().join(format!("p0-v302-off-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&legacy_disabled_dir).unwrap();
        let legacy_disabled_json = serde_json::json!({
            "version": 2,
            "accounts": [],
            "encrypted_api_token": "",
            "bootstrapper": {
                "install_mode": "managed",
                "channel": "production",
                "auto_update": true,
                "max_download_concurrency": 4,
                "protocol_registration_enabled": false,
                "previous_protocol_backup": null
            }
        });
        std::fs::write(
            legacy_disabled_dir.join("accounts.json"),
            serde_json::to_vec_pretty(&legacy_disabled_json).unwrap(),
        )
        .unwrap();

        let store_off = Arc::new(MemoryProtocolRegistry::default());
        store_off.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_cmd.into(),
            },
        );
        let engine_off = Engine::open(
            Store::new(legacy_disabled_dir.clone()).unwrap(),
            "legacy-disabled".into(),
        )
        .unwrap();
        engine_off.set_protocol_registry_override_for_test(Some(store_off.clone()));
        assert!(!engine_off.bootstrapper_view().protocol_registration_enabled);
        assert!(
            engine_off
                .0
                .state
                .lock()
                .unwrap()
                .database
                .bootstrapper
                .protocol_registration_explicitly_set
        );

        // Remembered installer tasks across repeated silent upgrades must keep it disabled.
        engine_off.set_installer_browser_registration(true).unwrap();
        engine_off.set_installer_browser_registration(true).unwrap();
        assert!(!engine_off.bootstrapper_view().protocol_registration_enabled);
        assert_eq!(
            store_off.read_value(cmd_key, "").unwrap().unwrap().data,
            stock_cmd
        );
        drop(engine_off);

        // Reopen is idempotent and preserves persisted `protocol_registration_explicitly_set = true`.
        let reopened_off = Engine::open(
            Store::new(legacy_disabled_dir.clone()).unwrap(),
            "legacy-disabled-reopen".into(),
        )
        .unwrap();
        reopened_off.set_protocol_registry_override_for_test(Some(store_off.clone()));
        reopened_off
            .set_installer_browser_registration(true)
            .unwrap();
        assert!(
            !reopened_off
                .bootstrapper_view()
                .protocol_registration_enabled
        );

        // Explicit Settings re-enable works and persists across subsequent upgrades.
        reopened_off
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert!(
            reopened_off
                .bootstrapper_view()
                .protocol_registration_enabled
        );
        assert_eq!(
            reopened_off.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        drop(reopened_off);
        let _ = std::fs::remove_dir_all(&legacy_disabled_dir);

        // 2. Serialized legacy v3.0.2 enabled profile (omits `protocol_registration_explicitly_set`).
        let legacy_enabled_dir =
            std::env::temp_dir().join(format!("p0-v302-on-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&legacy_enabled_dir).unwrap();
        let legacy_enabled_json = serde_json::json!({
            "version": 2,
            "accounts": [],
            "encrypted_api_token": "",
            "bootstrapper": {
                "install_mode": "existing_official",
                "channel": "production",
                "auto_update": true,
                "max_download_concurrency": 4,
                "protocol_registration_enabled": true,
                "previous_protocol_backup": {
                    "keys": [
                        {
                            "protocol": "roblox-player",
                            "existed": true,
                            "command": stock_cmd,
                            "registered_command": r#""C:\Old\RoLauncher.exe" --protocol-launch "%1""#
                        },
                        {
                            "protocol": "roblox",
                            "existed": false,
                            "registered_command": r#""C:\Old\RoLauncher.exe" --protocol-launch "%1""#
                        }
                    ]
                }
            }
        });
        std::fs::write(
            legacy_enabled_dir.join("accounts.json"),
            serde_json::to_vec_pretty(&legacy_enabled_json).unwrap(),
        )
        .unwrap();

        let store_on = Arc::new(MemoryProtocolRegistry::default());
        store_on.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: r#""C:\Old\RoLauncher.exe" --protocol-launch "%1""#.into(),
            },
        );
        let engine_on = Engine::open(
            Store::new(legacy_enabled_dir.clone()).unwrap(),
            "legacy-enabled".into(),
        )
        .unwrap();
        engine_on.set_protocol_registry_override_for_test(Some(store_on.clone()));
        engine_on.reconcile_protocol_registration_on_startup();
        assert!(engine_on.bootstrapper_view().protocol_registration_enabled);
        assert_eq!(
            engine_on.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        assert_eq!(
            store_on
                .read_value(open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        assert_eq!(
            store_on
                .read_value(app_key, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        engine_on.set_installer_browser_registration(true).unwrap();
        assert_eq!(
            engine_on.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );

        // External handler replaces RoLauncher -> preserved across upgrades.
        let external_cmd = r#""C:\CustomHandler\ExampleBootstrap.exe" "%1""#;
        store_on.set_raw_value(
            cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: external_cmd.into(),
            },
        );
        engine_on.set_installer_browser_registration(true).unwrap();
        assert_eq!(
            store_on.read_value(cmd_key, "").unwrap().unwrap().data,
            external_cmd
        );
        drop(engine_on);
        let _ = std::fs::remove_dir_all(&legacy_enabled_dir);

        // 3. Serialized v2.x profile omitting the entire `bootstrapper` block.
        let legacy_v2_dir = std::env::temp_dir().join(format!("p0-v2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&legacy_v2_dir).unwrap();
        std::fs::write(
            legacy_v2_dir.join("accounts.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "version": 1,
                "accounts": [],
                "encrypted_api_token": ""
            }))
            .unwrap(),
        )
        .unwrap();
        let store_v2 = Arc::new(MemoryProtocolRegistry::default());
        let engine_v2 =
            Engine::open(Store::new(legacy_v2_dir.clone()).unwrap(), "v2".into()).unwrap();
        engine_v2.set_protocol_registry_override_for_test(Some(store_v2.clone()));
        engine_v2.set_installer_browser_registration(true).unwrap();
        assert!(!engine_v2.bootstrapper_view().protocol_registration_enabled);
        drop(engine_v2);
        let _ = std::fs::remove_dir_all(&legacy_v2_dir);

        // 4. Genuine fresh install (no accounts.json) honors installer task, and later opt-out stays off.
        let fresh_dir = std::env::temp_dir().join(format!("p0-fresh-{}", uuid::Uuid::new_v4()));
        let store_fresh = Arc::new(MemoryProtocolRegistry::default());
        let engine_fresh =
            Engine::open(Store::new(fresh_dir.clone()).unwrap(), "fresh".into()).unwrap();
        engine_fresh.set_protocol_registry_override_for_test(Some(store_fresh.clone()));
        assert!(
            !engine_fresh
                .0
                .state
                .lock()
                .unwrap()
                .database
                .bootstrapper
                .protocol_registration_explicitly_set
        );
        engine_fresh
            .set_installer_browser_registration(true)
            .unwrap();
        assert!(
            engine_fresh
                .bootstrapper_view()
                .protocol_registration_enabled
        );
        assert_eq!(
            engine_fresh.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        engine_fresh
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(
            !engine_fresh
                .bootstrapper_view()
                .protocol_registration_enabled
        );
        engine_fresh
            .set_installer_browser_registration(true)
            .unwrap();
        assert!(
            !engine_fresh
                .bootstrapper_view()
                .protocol_registration_enabled
        );
        drop(engine_fresh);
        let _ = std::fs::remove_dir_all(&fresh_dir);
    }

    #[cfg(windows)]
    #[test]
    fn protocol_partial_changes_pending_guard_rollback_and_concurrency() {
        use crate::bootstrapper::protocol::{
            PROTOCOL_FRIENDLY_APP_NAME, REG_SZ_TYPE, RegistryValueBackup,
            test_support::MemoryProtocolRegistry,
        };

        let (engine, path) = super::super::tests::fixture(0);
        let official_root = path.join("official");
        let ver_dir = official_root.join("version-stock");
        populate_complete_player_dir(&ver_dir, b"stock");
        let stock_cmd = format!(
            "\"{}\" \"%1\"",
            ver_dir.join("RobloxPlayerBeta.exe").display()
        );
        let legacy_rolauncher_cmd = r#""C:\Legacy\RoLauncher.exe" --protocol-launch "%1""#;
        let player_cmd_key = r"Software\Classes\roblox-player\shell\open\command";
        let roblox_cmd_key = r"Software\Classes\roblox\shell\open\command";
        let roblox_open_key = r"Software\Classes\roblox\shell\open";

        let store = Arc::new(MemoryProtocolRegistry::default());
        store.set_raw_value(
            player_cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: legacy_rolauncher_cmd.into(),
            },
        );
        engine.set_fastflag_test_override(official_root.clone(), Some("version-stock".into()));
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        engine.set_protocol_registry_override_for_test(Some(store.clone()));

        // 1. Partial write failure while upgrading from legacy RoLauncher restores legacy command cleanly.
        store.fail_next_write_after(7);
        assert!(
            engine
                .update_bootstrapper_settings(UpdateBootstrapperRequest {
                    protocol_registration_enabled: Some(true),
                    ..Default::default()
                })
                .is_err()
        );
        assert_eq!(
            store.read_value(player_cmd_key, "").unwrap().unwrap().data,
            legacy_rolauncher_cmd
        );
        assert!(!store.key_exists(r"Software\Classes\roblox").unwrap());
        assert!(!engine.bootstrapper_view().protocol_registration_enabled);

        // Clean enable after failure succeeds and does not retain legacy RoLauncher in backup.
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(true)
        );
        let owned_cmd = store.read_value(player_cmd_key, "").unwrap().unwrap().data;

        // 2. Concurrent bootstrapper_op_lock held -> startup reconciliation skips cleanly without blocking.
        store.set_raw_value(
            roblox_cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_cmd.clone(),
            },
        );
        let op_guard = engine.0.bootstrapper_op_lock.try_lock().unwrap();
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            stock_cmd
        );
        drop(op_guard);

        // 3. Pending protocol operation active -> startup reconciliation is a no-op.
        engine
            .transaction(|s| {
                s.database.bootstrapper.pending_protocol_operation =
                    Some(PendingProtocolOperation::Reapplying);
                Ok(())
            })
            .unwrap();
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            stock_cmd
        );
        engine
            .transaction(|s| {
                s.database.bootstrapper.pending_protocol_operation = None;
                Ok(())
            })
            .unwrap();

        // 4. Single-protocol stock overwrite on `roblox` only -> repairs `roblox` while keeping `roblox-player`.
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            owned_cmd
        );
        assert_eq!(
            store
                .read_value(roblox_open_key, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );

        // 5. Single-protocol external overwrite on `roblox-player` only -> preserves external handler,
        // and disabling restores `roblox` cleanly while leaving external `roblox-player` untouched.
        let external_cmd = r#""C:\CustomHandler\ExampleBootstrap.exe" "%1""#;
        store.set_raw_value(
            player_cmd_key,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: external_cmd.into(),
            },
        );
        engine.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store.read_value(player_cmd_key, "").unwrap().unwrap().data,
            external_cmd
        );
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            owned_cmd
        );
        assert_eq!(
            engine.bootstrapper_view().protocol_registration_owned,
            Some(false)
        );

        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store.read_value(player_cmd_key, "").unwrap().unwrap().data,
            external_cmd
        );
        assert_eq!(
            store.read_value(roblox_cmd_key, "").unwrap().unwrap().data,
            stock_cmd
        );

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn legacy_v302_protocol_backup_upgrade_reconcile_restore_rollback_and_external_isolation() {
        use crate::bootstrapper::protocol::{
            PROTOCOL_FRIENDLY_APP_NAME, ProtocolRegistryStore, REG_EXPAND_SZ_TYPE, REG_SZ_TYPE,
            RegistryValueBackup, test_support::MemoryProtocolRegistry,
        };

        let player_base = r"Software\Classes\roblox-player";
        let player_open = r"Software\Classes\roblox-player\shell\open";
        let player_cmd = r"Software\Classes\roblox-player\shell\open\command";
        let player_app = r"Software\Classes\roblox-player\Application";
        let roblox_base = r"Software\Classes\roblox";
        let roblox_open = r"Software\Classes\roblox\shell\open";
        let roblox_cmd = r"Software\Classes\roblox\shell\open\command";
        let roblox_app = r"Software\Classes\roblox\Application";

        let exe = std::env::current_exe().unwrap();
        let current_rolauncher_cmd = format!("\"{}\" --protocol-launch \"%1\"", exe.display());
        let old_rolauncher_cmd = r#""C:\OldInstall\RoLauncher.exe" --protocol-launch "%1""#;
        let orig_app_name = "Roblox Player Original";
        let orig_friendly_name = "Roblox Launcher Original";

        let make_v302_dir = |label: &str,
                             root: &std::path::Path,
                             stock_cmd: &str,
                             two_keys: bool| {
            let dir =
                std::env::temp_dir().join(format!("p1-v302-{label}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut keys = vec![serde_json::json!({
                "protocol": "roblox-player",
                "existed": true,
                "command": stock_cmd,
                "default_icon": root.join("version-old\\RobloxPlayerBeta.exe").display().to_string(),
                "description": "URL: Roblox Protocol",
                "exact_schema_v2": true,
                "default_icon_key_existed": true,
                "shell_key_existed": true,
                "shell_open_key_existed": true,
                "shell_open_command_key_existed": true,
                "description_value": { "reg_type": REG_SZ_TYPE, "data": "URL: Roblox Protocol" },
                "url_protocol_value": { "reg_type": REG_SZ_TYPE, "data": "" },
                "default_icon_value": {
                    "reg_type": REG_SZ_TYPE,
                    "data": root.join("version-old\\RobloxPlayerBeta.exe").display().to_string()
                },
                "command_value": { "reg_type": REG_SZ_TYPE, "data": stock_cmd },
                "registered_command": old_rolauncher_cmd,
                "registered_icon": r"C:\OldInstall\RoLauncher.exe"
            })];
            if two_keys {
                keys.push(serde_json::json!({
                    "protocol": "roblox",
                    "existed": true,
                    "command": stock_cmd,
                    "default_icon": root.join("version-old\\RobloxPlayerBeta.exe").display().to_string(),
                    "description": "URL: Roblox Protocol",
                    "exact_schema_v2": true,
                    "default_icon_key_existed": true,
                    "shell_key_existed": true,
                    "shell_open_key_existed": true,
                    "shell_open_command_key_existed": true,
                    "description_value": { "reg_type": REG_SZ_TYPE, "data": "URL: Roblox Protocol" },
                    "url_protocol_value": { "reg_type": REG_SZ_TYPE, "data": "" },
                    "default_icon_value": {
                        "reg_type": REG_SZ_TYPE,
                        "data": root.join("version-old\\RobloxPlayerBeta.exe").display().to_string()
                    },
                    "command_value": { "reg_type": REG_SZ_TYPE, "data": stock_cmd },
                    "registered_command": old_rolauncher_cmd,
                    "registered_icon": r"C:\OldInstall\RoLauncher.exe"
                }));
            } else {
                keys.push(serde_json::json!({
                    "protocol": "roblox",
                    "existed": false,
                    "exact_schema_v2": true,
                    "registered_command": old_rolauncher_cmd,
                    "registered_icon": r"C:\OldInstall\RoLauncher.exe"
                }));
            }
            std::fs::write(
                dir.join("accounts.json"),
                serde_json::to_vec_pretty(&serde_json::json!({
                    "version": 2,
                    "accounts": [],
                    "encrypted_api_token": "",
                    "bootstrapper": {
                        "install_mode": "existing_official",
                        "channel": "production",
                        "auto_update": true,
                        "max_download_concurrency": 4,
                        "protocol_registration_enabled": true,
                        "previous_protocol_backup": { "keys": keys }
                    }
                }))
                .unwrap(),
            )
            .unwrap();
            dir
        };

        let official_root =
            std::env::temp_dir().join(format!("p1-v302-official-{}", uuid::Uuid::new_v4()));
        let ver_old = official_root.join("version-old");
        let ver_new = official_root.join("version-new");
        populate_complete_player_dir(&ver_old, b"old");
        populate_complete_player_dir(&ver_new, b"new");
        let stock_old_cmd = format!(
            "\"{}\" \"%1\"",
            ver_old.join("RobloxPlayerBeta.exe").display()
        );
        let stock_new_cmd = format!(
            "\"{}\" \"%1\"",
            ver_new.join("RobloxPlayerBeta.exe").display()
        );

        // Cases 1, 2, 3, 5 & 6:
        // v3.0.2 enabled profile where registry still has original ApplicationName,
        // REG_EXPAND_SZ FriendlyAppName, and unrelated Application\AppUserModelID.
        // Upgrade -> reconcile -> repeated reconcile / relocation / Official update -> disable -> verify restoration.
        let dir1 = make_v302_dir("orig-names", &official_root, &stock_old_cmd, false);
        let store1 = Arc::new(MemoryProtocolRegistry::default());
        store1.set_raw_value(
            player_base,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "URL: Roblox Protocol".into(),
            },
        );
        store1.set_raw_value(
            player_base,
            "URL Protocol",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: String::new(),
            },
        );
        store1.set_raw_value(
            player_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: old_rolauncher_cmd.into(),
            },
        );
        store1.set_raw_value(
            player_open,
            "FriendlyAppName",
            RegistryValueBackup {
                reg_type: REG_EXPAND_SZ_TYPE,
                data: orig_friendly_name.into(),
            },
        );
        store1.set_raw_value(
            player_app,
            "ApplicationName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: orig_app_name.into(),
            },
        );
        store1.set_raw_value(
            player_app,
            "AppUserModelID",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "Roblox.Client".into(),
            },
        );

        let engine1 = Engine::open(Store::new(dir1.clone()).unwrap(), "v302-orig".into()).unwrap();
        engine1.set_fastflag_test_override(official_root.clone(), Some("version-old".into()));
        engine1.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            test_auth_ok,
        )));
        engine1.set_protocol_registry_override_for_test(Some(store1.clone()));

        // Startup reconcile backfills original ApplicationName & FriendlyAppName before overwriting.
        engine1.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store1
                .read_value(player_open, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        assert_eq!(
            store1
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );

        // Repeated upgrade + reconciliation + Official Roblox overwrite preserving prior names.
        engine1.reconcile_protocol_registration_on_startup();
        store1.set_raw_value(
            player_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: r#""D:\Relocated\RoLauncher.exe" --protocol-launch "%1""#.into(),
            },
        );
        engine1.reconcile_protocol_registration_on_startup();
        store1.set_raw_value(
            player_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: stock_new_cmd.clone(),
            },
        );
        engine1.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store1.read_value(player_cmd, "").unwrap().unwrap().data,
            current_rolauncher_cmd
        );

        // Disable must restore original ApplicationName, REG_EXPAND_SZ FriendlyAppName, and AppUserModelID.
        engine1
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store1.read_value(player_cmd, "").unwrap().unwrap().data,
            stock_new_cmd
        );
        assert_eq!(
            store1
                .read_value(player_open, "FriendlyAppName")
                .unwrap()
                .unwrap(),
            RegistryValueBackup {
                reg_type: REG_EXPAND_SZ_TYPE,
                data: orig_friendly_name.into(),
            }
        );
        assert_eq!(
            store1
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap(),
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: orig_app_name.into(),
            }
        );
        assert_eq!(
            store1
                .read_value(player_app, "AppUserModelID")
                .unwrap()
                .unwrap()
                .data,
            "Roblox.Client"
        );
        assert!(!store1.key_exists(roblox_base).unwrap());
        drop(engine1);
        let _ = std::fs::remove_dir_all(&dir1);

        // Case 4 & Case 5:
        // Previously absent FriendlyAppName/ApplicationName/Application subkey -> removed cleanly on disable;
        // existing `Application` key on `roblox` with unrelated `AppUserModelID` and no `ApplicationName`
        // preserves `Application` key + unrelated value on disable.
        let dir_absent = make_v302_dir("absent-names", &official_root, &stock_old_cmd, true);
        let store_absent = Arc::new(MemoryProtocolRegistry::default());
        for (base, cmd) in [(player_base, player_cmd), (roblox_base, roblox_cmd)] {
            store_absent.set_raw_value(
                base,
                "",
                RegistryValueBackup {
                    reg_type: REG_SZ_TYPE,
                    data: "URL: Roblox Protocol".into(),
                },
            );
            store_absent.set_raw_value(
                base,
                "URL Protocol",
                RegistryValueBackup {
                    reg_type: REG_SZ_TYPE,
                    data: String::new(),
                },
            );
            store_absent.set_raw_value(
                cmd,
                "",
                RegistryValueBackup {
                    reg_type: REG_SZ_TYPE,
                    data: old_rolauncher_cmd.into(),
                },
            );
        }
        store_absent.set_raw_value(
            roblox_app,
            "AppUserModelID",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "Roblox.Client".into(),
            },
        );
        let engine_absent = Engine::open(
            Store::new(dir_absent.clone()).unwrap(),
            "v302-absent".into(),
        )
        .unwrap();
        engine_absent.set_protocol_registry_override_for_test(Some(store_absent.clone()));
        engine_absent.reconcile_protocol_registration_on_startup();
        engine_absent
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(!store_absent.key_exists(player_app).unwrap());
        assert_eq!(
            store_absent
                .read_value(player_open, "FriendlyAppName")
                .unwrap(),
            None
        );
        assert!(store_absent.key_exists(roblox_app).unwrap());
        assert_eq!(
            store_absent
                .read_value(roblox_app, "ApplicationName")
                .unwrap(),
            None
        );
        assert_eq!(
            store_absent
                .read_value(roblox_app, "AppUserModelID")
                .unwrap()
                .unwrap()
                .data,
            "Roblox.Client"
        );
        drop(engine_absent);
        let _ = std::fs::remove_dir_all(&dir_absent);

        // Case 7a & 7b: Interrupted legacy upgrade registration rollback and Reapplying crash recovery.
        let dir_rb = make_v302_dir("rollback", &official_root, &stock_old_cmd, false);
        let store_rb = Arc::new(MemoryProtocolRegistry::default());
        store_rb.set_raw_value(
            player_base,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "URL: Roblox Protocol".into(),
            },
        );
        store_rb.set_raw_value(
            player_base,
            "URL Protocol",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: String::new(),
            },
        );
        store_rb.set_raw_value(
            player_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: old_rolauncher_cmd.into(),
            },
        );
        store_rb.set_raw_value(
            player_open,
            "FriendlyAppName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: orig_friendly_name.into(),
            },
        );
        store_rb.set_raw_value(
            player_app,
            "ApplicationName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: orig_app_name.into(),
            },
        );
        let engine_rb =
            Engine::open(Store::new(dir_rb.clone()).unwrap(), "v302-rb".into()).unwrap();
        engine_rb.set_protocol_registry_override_for_test(Some(store_rb.clone()));
        // Inject write failure after writing FriendlyAppName / ApplicationName before command update completes.
        store_rb.fail_next_write_after(5);
        engine_rb.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store_rb.read_value(player_cmd, "").unwrap().unwrap().data,
            old_rolauncher_cmd
        );
        assert_eq!(
            store_rb
                .read_value(player_open, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            orig_friendly_name
        );
        assert_eq!(
            store_rb
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            orig_app_name
        );
        assert!(!store_rb.key_exists(roblox_base).unwrap());
        assert_eq!(
            engine_rb
                .0
                .state
                .lock()
                .unwrap()
                .database
                .bootstrapper
                .pending_protocol_operation,
            None
        );

        // Simulated crash mid-Reapplying (snapshot saved with original ApplicationName; HKCU partially mutated).
        let snap =
            crate::bootstrapper::protocol::capture_protocol_backup_with(&*store_rb, &exe).unwrap();
        engine_rb
            .transaction(|s| {
                s.database.bootstrapper.protocol_reapply_snapshot = Some(snap);
                s.database.bootstrapper.pending_protocol_operation =
                    Some(PendingProtocolOperation::Reapplying);
                Ok(())
            })
            .unwrap();
        store_rb.set_raw_value(
            player_app,
            "ApplicationName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: PROTOCOL_FRIENDLY_APP_NAME.into(),
            },
        );
        store_rb.set_raw_value(
            player_open,
            "FriendlyAppName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: PROTOCOL_FRIENDLY_APP_NAME.into(),
            },
        );
        engine_rb.recover_pending_protocol_registration().unwrap();
        assert_eq!(
            store_rb.read_value(player_cmd, "").unwrap().unwrap().data,
            old_rolauncher_cmd
        );
        assert_eq!(
            store_rb
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            orig_app_name
        );
        assert_eq!(
            store_rb
                .read_value(player_open, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            orig_friendly_name
        );
        assert!(!store_rb.key_exists(roblox_base).unwrap());
        drop(engine_rb);
        let _ = std::fs::remove_dir_all(&dir_rb);

        // Case 8: Partial external protocol ownership change (`roblox-player` taken over by external handler
        // while `roblox` stays owned by legacy RoLauncher with an original `ApplicationName`).
        let dir_ext = make_v302_dir("partial-ext", &official_root, &stock_old_cmd, true);
        let store_ext = Arc::new(MemoryProtocolRegistry::default());
        let ext_cmd = r#""C:\CustomHandler\ExampleBootstrap.exe" "%1""#;
        store_ext.set_raw_value(
            player_base,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "URL: Roblox Protocol".into(),
            },
        );
        store_ext.set_raw_value(
            player_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: ext_cmd.into(),
            },
        );
        store_ext.set_raw_value(
            player_open,
            "FriendlyAppName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "Example Bootstrap".into(),
            },
        );
        store_ext.set_raw_value(
            player_app,
            "ApplicationName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "Example Bootstrap".into(),
            },
        );
        store_ext.set_raw_value(
            roblox_base,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: "URL: Roblox Protocol".into(),
            },
        );
        store_ext.set_raw_value(
            roblox_base,
            "URL Protocol",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: String::new(),
            },
        );
        store_ext.set_raw_value(
            roblox_cmd,
            "",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: old_rolauncher_cmd.into(),
            },
        );
        store_ext.set_raw_value(
            roblox_app,
            "ApplicationName",
            RegistryValueBackup {
                reg_type: REG_SZ_TYPE,
                data: orig_app_name.into(),
            },
        );
        let engine_ext =
            Engine::open(Store::new(dir_ext.clone()).unwrap(), "v302-ext".into()).unwrap();
        engine_ext.set_protocol_registry_override_for_test(Some(store_ext.clone()));
        engine_ext.reconcile_protocol_registration_on_startup();
        assert_eq!(
            store_ext.read_value(player_cmd, "").unwrap().unwrap().data,
            ext_cmd
        );
        assert_eq!(
            store_ext
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            "Example Bootstrap"
        );
        // After reconcile saw an external handler on `roblox-player` (short-circuiting before `roblox`),
        // simulate `roblox` also already having migrated and then user disables: external `roblox-player`
        // must remain completely untouched.
        engine_ext
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                protocol_registration_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store_ext.read_value(player_cmd, "").unwrap().unwrap().data,
            ext_cmd
        );
        assert_eq!(
            store_ext
                .read_value(player_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            "Example Bootstrap"
        );
        assert_eq!(
            store_ext
                .read_value(player_open, "FriendlyAppName")
                .unwrap()
                .unwrap()
                .data,
            "Example Bootstrap"
        );
        assert_eq!(
            store_ext.read_value(roblox_cmd, "").unwrap().unwrap().data,
            stock_old_cmd
        );
        assert_eq!(
            store_ext
                .read_value(roblox_app, "ApplicationName")
                .unwrap()
                .unwrap()
                .data,
            orig_app_name
        );
        assert_eq!(
            store_ext
                .read_value(roblox_open, "FriendlyAppName")
                .unwrap(),
            None
        );

        drop(engine_ext);
        let _ = std::fs::remove_dir_all(&dir_ext);
        let _ = std::fs::remove_dir_all(&official_root);
    }
}
