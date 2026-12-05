//! Engine integration for the RoLauncher Roblox Bootstrapper & Client Manager.

use super::Engine;
use super::fastflags::RobloxInstallationView;
use crate::bootstrapper::deployment::{deploy_version, resolve_latest_and_official_paths};
use crate::bootstrapper::distribution::{DistributionEndpoints, normalize_channel};
use crate::bootstrapper::download::{cache_stats, clear_cache};
use crate::bootstrapper::installation::ManagedLayout;
use crate::bootstrapper::integrity::AuthenticodePolicy;
use crate::bootstrapper::protocol::{register_protocol_handler, restore_protocol_handler};
use crate::bootstrapper::repair::inspect_managed_health;
use crate::bootstrapper::update::check_for_updates;
use crate::bootstrapper::{
    BootstrapperPhase, BootstrapperProgress, BootstrapperView, InstallHealth, InstallMode,
};
use crate::roblox_install::discover_default_installations;
use chrono::Utc;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateBootstrapperRequest {
    pub install_mode: Option<InstallMode>,
    pub channel: Option<String>,
    pub auto_update: Option<bool>,
    pub max_download_concurrency: Option<usize>,
    pub protocol_registration_enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallBootstrapperRequest {
    #[serde(default = "default_true")]
    pub prefer_official_migration: bool,
}

fn default_true() -> bool {
    true
}

impl Engine {
    fn bootstrapper_http_client(&self) -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| format!("Unable to initialize bootstrapper HTTP client: {e}"))
    }

    /// Returns the current bootstrapper configuration, health, cache metrics, and progress.
    pub fn bootstrapper_view(&self) -> BootstrapperView {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let data_dir = &self.0.store.directory;
        let layout = ManagedLayout::from_data_dir(data_dir);
        let install_state = layout.load_state().unwrap_or_default();
        let (mut health, integrity) =
            inspect_managed_health(data_dir, AuthenticodePolicy::NativeWindows);
        let progress = self.0.bootstrapper_progress.lock().unwrap().clone();
        if progress.phase.is_active() {
            health = InstallHealth::InProgress;
        }
        let cache = cache_stats(&layout.downloads_dir);
        let official = discover_default_installations();
        let can_import_official = official.active_version.is_some();
        let (_root, active_install) = self.discover_fastflag_installations();

        BootstrapperView {
            install_mode: cfg.install_mode,
            channel: cfg.channel,
            auto_update: cfg.auto_update,
            max_download_concurrency: cfg.max_download_concurrency,
            protocol_registration_enabled: cfg.protocol_registration_enabled,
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

    /// Updates bootstrapper settings, including explicit install mode and opt-in protocol registration.
    pub fn update_bootstrapper_settings(
        &self,
        req: UpdateBootstrapperRequest,
    ) -> Result<BootstrapperView, String> {
        let next_channel = match req.channel {
            Some(ref raw) => Some(normalize_channel(raw)?),
            None => None,
        };
        let prev_cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let mut applied_protocol_change: Option<bool> = None;
        let mut new_backup = prev_cfg.previous_protocol_backup.clone();

        if let Some(enable_proto) = req.protocol_registration_enabled
            && enable_proto != prev_cfg.protocol_registration_enabled
        {
            if enable_proto {
                let exe = std::env::current_exe().map_err(
                    |_| "Cannot locate RoLauncher executable for protocol registration.",
                )?;
                let backup = register_protocol_handler(&exe)?;
                new_backup = Some(backup);
                applied_protocol_change = Some(true);
            } else {
                if let Some(ref backup) = prev_cfg.previous_protocol_backup {
                    restore_protocol_handler(backup)?;
                }
                new_backup = None;
                applied_protocol_change = Some(false);
            }
        }
        let rollback_backup = new_backup.clone();

        let tx_res = self.transaction(|s| {
            let b = &mut s.database.bootstrapper;
            if let Some(mode) = req.install_mode {
                b.install_mode = mode;
            }
            if let Some(ch) = next_channel {
                b.channel = ch;
            }
            if let Some(auto) = req.auto_update {
                b.auto_update = auto;
            }
            if let Some(conc) = req.max_download_concurrency {
                b.max_download_concurrency = conc.clamp(1, 8);
            }
            if let Some(proto) = req.protocol_registration_enabled {
                b.protocol_registration_enabled = proto;
                b.previous_protocol_backup = new_backup;
            }
            Ok(())
        });

        if let Err(err) = tx_res {
            // Roll back Windows protocol registry change if database persistence fails.
            if let Some(enabled) = applied_protocol_change {
                if enabled {
                    if let Some(ref backup) = rollback_backup {
                        let _ = restore_protocol_handler(backup);
                    }
                } else if let Ok(exe) = std::env::current_exe() {
                    let _ = register_protocol_handler(&exe);
                }
            }
            return Err(err);
        }

        Ok(self.bootstrapper_view())
    }

    /// Checks official Roblox endpoints for a newer WindowsPlayer build.
    pub async fn check_bootstrapper_updates(&self) -> Result<BootstrapperView, String> {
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
        let endpoints = DistributionEndpoints::default();
        check_for_updates(&self.0.store.directory, &http, &endpoints, &channel).await?;
        Ok(self.bootstrapper_view())
    }

    /// Starts an asynchronous managed Roblox install/update (or repair/reinstall) task.
    pub fn start_bootstrapper_operation(
        &self,
        prefer_official_migration: bool,
        force_reinstall: bool,
    ) -> Result<BootstrapperProgress, String> {
        {
            let current = self.0.bootstrapper_progress.lock().unwrap();
            if current.phase.is_active() {
                return Err("A bootstrapper operation is already in progress.".to_string());
            }
        }
        self.0.bootstrapper_cancel.store(false, Ordering::Release);
        {
            let mut p = self.0.bootstrapper_progress.lock().unwrap();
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
        }

        let engine = self.clone();
        let initial_progress = self.bootstrapper_progress();
        tokio::spawn(async move {
            let _op_guard = engine.0.bootstrapper_op_lock.lock().await;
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
                    let cancelled = engine.0.bootstrapper_cancel.load(Ordering::Acquire)
                        || err.to_ascii_lowercase().contains("cancelled");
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
                    p.error = if cancelled { None } else { Some(err) };
                    p.updated_at = Utc::now();
                }
            }
        });

        Ok(initial_progress)
    }

    async fn run_bootstrapper_deploy(
        &self,
        prefer_official_migration: bool,
        force_reinstall: bool,
    ) -> Result<(), String> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        let http = self.bootstrapper_http_client()?;
        let endpoints = DistributionEndpoints::default();
        let (target_info, official_root, official_dl) =
            resolve_latest_and_official_paths(&http, &endpoints, &cfg.channel).await?;

        if force_reinstall {
            let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
            let mut st = layout.load_state().unwrap_or_default();
            st.package_hashes.clear();
            let _ = layout.save_state(&st);
        }

        deploy_version(
            &self.0.store.directory,
            &http,
            &endpoints,
            &target_info,
            &cfg.channel,
            cfg.max_download_concurrency,
            prefer_official_migration && !force_reinstall,
            official_root.as_deref(),
            official_dl.as_deref(),
            AuthenticodePolicy::NativeWindows,
            &self.0.bootstrapper_cancel,
            &self.0.bootstrapper_progress,
        )
        .await?;

        // Ensure FastFlags and Client Customization deploy to the newly activated version.
        if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
            p.phase = BootstrapperPhase::PreparingConfig;
            p.message = "Deploying FastFlags and Client Customization…".to_string();
            p.cancellable = false;
            p.updated_at = Utc::now();
        }
        {
            let _ff_guard = self.0.fastflag_sync_lock.lock().unwrap();
            let _ = self.sync_fastflags_before_launch_locked();
        }
        self.sync_customization_before_launch();
        Ok(())
    }

    /// Requests cooperative cancellation of any active bootstrapper download/extraction.
    pub fn cancel_bootstrapper_operation(&self) -> BootstrapperProgress {
        self.0.bootstrapper_cancel.store(true, Ordering::Release);
        let mut p = self.0.bootstrapper_progress.lock().unwrap();
        if p.phase.is_active() && p.cancellable {
            p.message = "Cancelling…".to_string();
            p.updated_at = Utc::now();
        }
        p.clone()
    }

    /// Clears downloaded package archives not needed by the active managed version.
    pub fn clear_bootstrapper_cache(&self) -> Result<BootstrapperView, String> {
        let layout = ManagedLayout::from_data_dir(&self.0.store.directory);
        let keep = BTreeSet::new();
        let _ = clear_cache(&layout.downloads_dir, &keep)?;
        Ok(self.bootstrapper_view())
    }

    /// Prepares the launch target before `launch_one` requests an auth ticket:
    /// - `InstallMode::ExistingOfficial`: returns `Ok(None)` so installed protocol is preserved.
    /// - `InstallMode::Managed`: ensures managed install is healthy/up-to-date and returns `RobloxPlayerBeta.exe`.
    pub(super) async fn prepare_managed_launch(&self) -> Result<Option<PathBuf>, String> {
        let cfg = self.0.state.lock().unwrap().database.bootstrapper.clone();
        if cfg.install_mode == InstallMode::ExistingOfficial {
            return Ok(None);
        }

        let _op_guard = self.0.bootstrapper_op_lock.lock().await;
        let data_dir = &self.0.store.directory;
        let layout = ManagedLayout::from_data_dir(data_dir);
        let state = layout.load_state()?;
        let (health, _) = inspect_managed_health(data_dir, AuthenticodePolicy::NativeWindows);

        let check_stale = state
            .last_checked_at
            .is_none_or(|ts| Utc::now().signed_duration_since(ts) > chrono::Duration::minutes(5));
        let needs_deploy = matches!(
            health,
            InstallHealth::NotInstalled
                | InstallHealth::RepairNeeded
                | InstallHealth::UpdateAvailable
        ) || (cfg.auto_update && check_stale);

        if needs_deploy {
            let http = self.bootstrapper_http_client()?;
            let endpoints = DistributionEndpoints::default();
            let (target_info, official_root, official_dl) =
                resolve_latest_and_official_paths(&http, &endpoints, &cfg.channel).await?;
            let up_to_date = state.active_version_guid.as_deref()
                == Some(target_info.client_version_upload.as_str())
                && health == InstallHealth::Healthy;

            if up_to_date {
                let mut refreshed = state;
                refreshed.last_checked_at = Some(Utc::now());
                refreshed.latest_remote_version = Some(target_info.version);
                refreshed.latest_remote_guid = Some(target_info.client_version_upload);
                let _ = layout.save_state(&refreshed);
            } else {
                self.0.bootstrapper_cancel.store(false, Ordering::Release);
                deploy_version(
                    data_dir,
                    &http,
                    &endpoints,
                    &target_info,
                    &cfg.channel,
                    cfg.max_download_concurrency,
                    state.active_version_guid.is_none(),
                    official_root.as_deref(),
                    official_dl.as_deref(),
                    AuthenticodePolicy::NativeWindows,
                    &self.0.bootstrapper_cancel,
                    &self.0.bootstrapper_progress,
                )
                .await?;
                if let Ok(mut p) = self.0.bootstrapper_progress.lock() {
                    p.phase = BootstrapperPhase::Ready;
                    p.message = "Managed Roblox installation is ready.".to_string();
                    p.cancellable = false;
                    p.error = None;
                    p.updated_at = Utc::now();
                }
            }
        }

        let final_state = layout.load_state()?;
        let active_guid = final_state
            .active_version_guid
            .ok_or_else(|| "Managed Roblox installation has no active version.".to_string())?;
        let exe_path = layout
            .version_dir(&active_guid)
            .join("RobloxPlayerBeta.exe");
        if !exe_path.is_file() {
            return Err("Managed RobloxPlayerBeta.exe is missing after verification.".to_string());
        }
        Ok(Some(exe_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrapper::BootstrapperInstallState;
    use crate::bootstrapper::installation::APP_SETTINGS_XML;
    use crate::engine::fastflags::SaveFastFlagsRequest;
    use crate::fastflags::{ConflictPolicy, SelectionReason};
    use crate::store::Store;
    use std::collections::BTreeMap;

    #[test]
    fn managed_install_mode_unifies_fastflags_customization_and_rolls_back_db_failure() {
        let data_dir =
            std::env::temp_dir().join(format!("bs-engine-mode-{}", uuid::Uuid::new_v4()));
        let store = Store::new(data_dir.clone()).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();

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

        fn launch_managed_and_capture_log(
            exe: &std::path::Path,
            ver_dir: &std::path::Path,
            logs_dir: &std::path::Path,
            verify_platform_discovery: bool,
        ) -> (PathBuf, String) {
            let before = snapshot_player_logs(logs_dir);
            let mut child = Command::new(exe)
                .arg("--app")
                .current_dir(ver_dir)
                .spawn()
                .expect("spawn managed RobloxPlayerBeta.exe --app");
            let child_pid = child.id();
            std::thread::sleep(Duration::from_secs(4));

            if verify_platform_discovery {
                assert!(
                    crate::platform::is_valid_player_pid(child_pid),
                    "platform::valid_player_image must accept managed RobloxPlayerBeta.exe PID {child_pid}"
                );
                assert_eq!(
                    crate::platform::player_version_dir(child_pid).as_deref(),
                    ver_dir.file_name().and_then(|n| n.to_str())
                );
            }

            std::thread::sleep(Duration::from_secs(10));
            let _ = child.kill();
            let _ = child.wait();

            let mut found = None;
            for _ in 0..15 {
                let after = snapshot_player_logs(logs_dir);
                if let Some(new_log) = after.difference(&before).max().cloned() {
                    found = Some(new_log);
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            let log_path = found.expect("expected new Player log from managed launch");
            let content = std::fs::read_to_string(&log_path).expect("read new Player log");
            (log_path, content)
        }

        let data_dir = std::env::temp_dir().join(format!("bs-live-cdn-{}", uuid::Uuid::new_v4()));
        let mig_dir = std::env::temp_dir().join(format!("bs-live-mig-{}", uuid::Uuid::new_v4()));
        let _guard = CleanupGuard(vec![data_dir.clone(), mig_dir.clone()]);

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

        // 2. Verified official migration into second temp directory.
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

        let ff_saved = engine
            .save_fastflags(SaveFastFlagsRequest {
                sync_enabled: true,
                flags: BTreeMap::from([("FFlagDebugGraphicsPreferVulkan".into(), "True".into())]),
                expected_revision: Some(0),
                conflict_policy: ConflictPolicy::RequireClean,
            })
            .expect("save Vulkan FastFlag to managed install");
        assert!(matches!(
            ff_saved.sync_status.kind,
            SyncStatusKind::WrittenToDisk | SyncStatusKind::RestartRequired
        ));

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

        let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let logs_dir = local_app_data.join("Roblox").join("logs");

        let (vulkan_log_path, vulkan_log) =
            launch_managed_and_capture_log(&exe_path, &ver_dir, &logs_dir, true);
        let vulkan_log_name = vulkan_log_path.file_name().unwrap().to_string_lossy();
        println!("BOOTSTRAPPER_MANAGED_VULKAN_LOG={vulkan_log_name}");
        for line in vulkan_log.lines() {
            if line.contains("LoadClientSettingsFromLocal")
                || line.contains("Vulkan Device:")
                || line.contains("vulkan_desktop")
            {
                let redacted = line
                    .replace(data_dir.to_string_lossy().as_ref(), "<MANAGED_DATA>")
                    .replace(local_app_data.to_string_lossy().as_ref(), "%LOCALAPPDATA%");
                println!("  {redacted}");
            }
        }
        assert!(vulkan_log.contains("LoadClientSettingsFromLocal"));
        assert!(vulkan_log.contains("FFlagDebugGraphicsPreferVulkan"));
        assert!(vulkan_log.contains("Vulkan Device:"));
        assert_eq!(std::fs::read(&arrow_far_path).unwrap(), custom_png);

        // 4. Reset FastFlags + Customization and verify stock D3D11 + original cursor restore.
        engine.reset_fastflags().expect("reset FastFlags");
        engine.reset_customization().expect("reset Customization");
        assert_eq!(
            md5_bytes(&std::fs::read(&arrow_far_path).unwrap()),
            md5_bytes(&orig_cursor_bytes)
        );
        let (stock_log_path, stock_log) =
            launch_managed_and_capture_log(&exe_path, &ver_dir, &logs_dir, false);
        let stock_log_name = stock_log_path.file_name().unwrap().to_string_lossy();
        println!("BOOTSTRAPPER_MANAGED_RESET_LOG={stock_log_name}");
        assert!(!stock_log.contains("LoadClientSettingsFromLocal"));
        assert!(stock_log.contains("D3D11 Adapter:"));

        // 5. Damage RobloxPlayerBeta.dll & AppSettings.xml -> RepairNeeded -> Repair restores cleanly.
        drop(engine);
        std::fs::remove_file(ver_dir.join("RobloxPlayerBeta.dll")).unwrap();
        std::fs::write(ver_dir.join("AppSettings.xml"), b"corrupt").unwrap();
        let (damaged_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(damaged_health, InstallHealth::RepairNeeded);

        runtime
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
            .expect("repair damaged managed install");
        let (repaired_health, _) =
            inspect_managed_health(&data_dir, AuthenticodePolicy::NativeWindows);
        assert_eq!(repaired_health, InstallHealth::Healthy);
        assert!(ver_dir.join("RobloxPlayerBeta.dll").is_file());
        println!("BOOTSTRAPPER_DAMAGE_REPAIR_HEALTHY=true");
    }
}
