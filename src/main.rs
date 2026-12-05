#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "linux"))]
fn main() {
    #[cfg(windows)]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--official-updater-worker")) {
            let code = match (args.next(), args.next()) {
                (Some(installer), None) => rolauncher::bootstrapper::run_official_updater_worker(
                    std::path::Path::new(&installer),
                ),
                _ => 1,
            };
            std::process::exit(code);
        }
    }
    if let Err(error) = run() {
        rolauncher::ui::message(&error);
        std::process::exit(1);
    }
}
#[cfg(any(windows, target_os = "linux"))]
fn run() -> Result<(), String> {
    use rolauncher::{engine::Engine, platform, store::Store};
    let mut args = std::env::args().skip(1);
    let mut port = 38471;
    let mut headless = false;
    #[cfg(windows)]
    let local_app_data = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA unavailable")?,
    );
    #[cfg(windows)]
    let mut directory = rolauncher::store::default_directory(&local_app_data);
    #[cfg(target_os = "linux")]
    let mut directory = platform::data_directory()?;
    let mut diagnostic = false;
    let mut restore_backup = None;
    let mut protocol_uri: Option<String> = None;
    #[cfg(windows)]
    let mut browser_launcher_registration = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--data-dir" => directory = args.next().ok_or("--data-dir requires a folder")?.into(),
            "--port" => {
                port = args
                    .next()
                    .ok_or("--port requires a number")?
                    .parse()
                    .map_err(|_| "Invalid port")?
            }
            "--diagnose" => diagnostic = true,
            "--restore-backup" => {
                restore_backup = Some(
                    args.next()
                        .ok_or("--restore-backup requires a backup filename")?,
                )
            }
            "--protocol-launch" => {
                protocol_uri = Some(
                    args.next()
                        .ok_or("--protocol-launch requires a Roblox launch URI")?,
                )
            }
            #[cfg(windows)]
            "--register-browser-launcher" => browser_launcher_registration = Some(true),
            #[cfg(windows)]
            "--restore-browser-launcher" => browser_launcher_registration = Some(false),
            _ => {
                return Err(
                    "Arguments: --headless --data-dir FOLDER --port NUMBER --diagnose --restore-backup NAME --protocol-launch URI".into(),
                );
            }
        }
    }
    #[cfg(windows)]
    if let Some(enabled) = browser_launcher_registration {
        use rolauncher::engine::bootstrapper::UpdateBootstrapperRequest;

        let _single = platform::InstanceGuard::acquire()?;
        if !enabled && !directory.join("accounts.json").exists() {
            return Ok(());
        }
        let engine = Engine::open(
            Store::new(directory)?,
            "browser-launcher-registration".into(),
        )?;
        engine.update_bootstrapper_settings(UpdateBootstrapperRequest {
            protocol_registration_enabled: Some(enabled),
            ..Default::default()
        })?;
        return Ok(());
    }
    let protocol_uri = protocol_uri
        .map(zeroize::Zeroizing::new)
        .map(|raw| rolauncher::bootstrapper::protocol::validate_protocol_uri(&raw))
        .transpose()?;
    let reserved_instance = if let Some(uri) = &protocol_uri {
        if std::env::var_os(rolauncher::bootstrapper::protocol::PROTOCOL_HANDLING_ENV).is_some() {
            return Err(
                "Recursive RoLauncher protocol invocation detected; refusing to launch.".into(),
            );
        }
        match platform::InstanceGuard::acquire() {
            Ok(single) => Some(single),
            Err(_) => {
                use std::time::{Duration, Instant};

                let port_path = directory.join("supervisor-port.txt");
                let store = Store::new(directory)?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "Unable to initialize protocol handoff runtime")?;
                let res = runtime.block_on(async {
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .connect_timeout(Duration::from_secs(1))
                        .timeout(Duration::from_secs(180))
                        .build()
                        .map_err(|_| "Unable to connect to running RoLauncher supervisor")?;
                    let readiness_deadline = Instant::now() + Duration::from_secs(8);
                    let resp = loop {
                        let saved = store.load()?;
                        let active_port = std::fs::read_to_string(&port_path)
                            .ok()
                            .and_then(|s| s.trim().parse::<u16>().ok())
                            .filter(|&p| p > 0);
                        if let Some(active_port) = active_port
                            && !saved.encrypted_api_token.is_empty()
                        {
                            let token = platform::unprotect(&saved.encrypted_api_token)?;
                            match client
                                .post(format!(
                                    "http://127.0.0.1:{active_port}/v1/bootstrapper/protocol-launch"
                                ))
                                .bearer_auth(token.as_str())
                                .json(&serde_json::json!({ "uri": uri.as_str() }))
                                .send()
                                .await
                            {
                                Ok(response) => break response,
                                Err(err) if err.is_connect() => {}
                                Err(_) => return Err(
                                    "RoLauncher did not confirm the browser launch. Check for a Roblox window before starting a fresh browser launch.".into(),
                                ),
                            }
                        }
                        if Instant::now() >= readiness_deadline {
                            return Err("RoLauncher could not reach its running Supervisor. Open RoLauncher and start a fresh browser launch.".into());
                        }
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    };
                    if resp.status().is_success() {
                        Ok(())
                    } else {
                        let msg = resp
                            .json::<serde_json::Value>()
                            .await
                            .ok()
                            .and_then(|v| {
                                v.get("error").and_then(|e| e.as_str()).map(str::to_owned)
                            })
                            .unwrap_or_else(|| {
                                "Running RoLauncher supervisor rejected protocol launch."
                                    .to_string()
                            });
                        Err(msg)
                    }
                });
                runtime.shutdown_timeout(std::time::Duration::from_secs(3));
                return res;
            }
        }
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    platform::initialize(&directory)?;
    if diagnostic {
        let players = platform::players();
        let logs = players.as_ref().ok().map(|players| {
            let identities: Vec<_> = players
                .iter()
                .map(|player| player.identity(uuid::Uuid::nil()))
                .collect();
            platform::owned_logs(&identities)
        });
        let report = serde_json::json!({"platform":std::env::consts::OS,"memory_access":"none","metadata_available":players.is_ok(),"identified_player_count":players.as_ref().map(|p|p.len()).unwrap_or(0),"log_metadata_available":logs.as_ref().is_some_and(|logs| logs.is_ok()),"verified_log_count":logs.as_ref().and_then(|logs| logs.as_ref().ok()).map(|logs|logs.len()).unwrap_or(0),"live_account_tests":"not performed"});
        std::fs::create_dir_all(&directory).map_err(|_| "Cannot create diagnostics directory")?;
        std::fs::write(
            directory.join("compatibility.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .map_err(|_| "Cannot save diagnostics")?;
        return Ok(());
    }
    let _single = match reserved_instance {
        Some(single) => single,
        None => platform::InstanceGuard::acquire()?,
    };
    if let Some(name) = restore_backup {
        if !platform::players()?.is_empty() {
            return Err("Close Roblox clients before offline database recovery".into());
        }
        Store::new(directory)?.recover(&name)?;
        rolauncher::ui::message(
            "Backup restored. Accounts are stopped; start RoLauncher again. The API token was rotated.",
        );
        return Ok(());
    }
    let store = Store::new(directory)?;
    let saved = store.load()?;
    let multi = if saved.multi_instance_enabled {
        platform::MultiInstanceGuard::acquire().map(Some)
    } else {
        Ok(None)
    };
    // Runs under InstanceGuard, before Engine/API launch workers exist.
    #[cfg(windows)]
    let (startup_cleanup, startup_classification) =
        (|| -> (Result<usize, String>, &'static str) {
            let conflict = match if saved.multi_instance_enabled {
                Ok(multi
                    .as_ref()
                    .ok()
                    .and_then(|guard| guard.as_ref())
                    .is_some_and(|guard| {
                        !guard
                            .launch_gate()
                            .load(std::sync::atomic::Ordering::Acquire)
                    }))
            } else {
                platform::startup_launch_conflict()
            } {
                Ok(conflict) => conflict,
                Err(error) => return (Err(error), "inspection_unavailable"),
            };
            if !conflict {
                return (Ok(0), "no_conflict");
            }
            if !saved.retired_launches.is_empty()
                || saved.accounts.iter().any(|s| s.account.tracker.is_some())
            {
                return (
                Err("Startup conflict: saved launches still need inspection; waiting for launch coordination and process discovery. No external clients closed.".into()),
                "saved_launches_pending",
            );
            }
            if protocol_uri.is_some() || !saved.external_background_cleanup_enabled {
                let Err(error) = platform::close_startup_background_players(&[], false, true)
                else {
                    return (Ok(0), "no_conflict");
                };
                return (Err(error), "cleanup_disabled_conflict");
            }
            let protected: Vec<_> = saved
                .accounts
                .iter()
                .filter_map(|s| s.account.process.clone())
                .collect();
            let count = match platform::close_startup_background_players(
                &protected,
                saved.external_background_cleanup_enabled,
                conflict,
            ) {
                Ok(count) => count,
                Err(error) => return (Err(error), "inspection_unavailable"),
            };
            // A count is not a conflict verdict. The guard can acquire the mutex
            // while cleanup is scanning an already empty process list.
            let still_conflicted = if let Ok(Some(guard)) = &multi {
                let gate = guard.launch_gate();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while !gate.load(std::sync::atomic::Ordering::Acquire)
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                !gate.load(std::sync::atomic::Ordering::Acquire)
            } else {
                match platform::startup_launch_conflict() {
                    Ok(c) => c,
                    Err(error) => return (Err(error), "inspection_unavailable"),
                }
            };
            let classification = if still_conflicted {
                "still_conflicted"
            } else if count > 0 {
                "cleared_after_cleanup"
            } else {
                "cleared_on_recheck"
            };
            (
                platform::startup_cleanup_outcome(count, still_conflicted),
                classification,
            )
        })();
    #[cfg(windows)]
    let startup_closed_count = startup_cleanup.as_ref().copied().unwrap_or(0);
    #[cfg(windows)]
    let compatibility = {
        let coordination = if !saved.multi_instance_enabled {
            "Multiple instances disabled; one managed client at a time".into()
        } else if let Err(error) = &multi {
            error.clone()
        } else {
            "OS multi-instance coordination initialized; read-only RAM log fallback is best effort"
                .into()
        };
        match startup_cleanup {
            Ok(0) => coordination,
            Ok(count) => format!(
                "{coordination}; authorized startup cleanup closed {count} conflicting background clients"
            ),
            Err(error) => format!("{coordination}; {error}"),
        }
    };
    #[cfg(target_os = "linux")]
    let compatibility = match &multi {
        Ok(Some(_)) => "Linux / Sober: built-in per-account runtime/IPC isolation; concurrent game sessions and UI parity require live validation".into(),
        Ok(None) => "Multiple instances disabled; one managed Sober client at a time".into(),
        Err(error) => error.clone(),
    };
    #[cfg(windows)]
    let launch_gate = multi
        .as_ref()
        .map(|guard| {
            guard
                .as_ref()
                .map(|guard| guard.launch_gate())
                .unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)))
        })
        .unwrap_or_else(|_| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    #[cfg(target_os = "linux")]
    let launch_gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(multi.is_ok()));
    let engine = Engine::open_with_launch_gate(store, compatibility, launch_gate)?;
    #[cfg(windows)]
    engine.record_startup_conflict(startup_classification, startup_closed_count);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| "Unable to start worker runtime")?;
    let _enter = runtime.enter();
    // Reserve the loopback port before passing credentials to the desktop shell.
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind((
            std::net::Ipv4Addr::LOCALHOST,
            port,
        )))
        .map_err(|_| "Local API port is unavailable")?;
    let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    struct SupervisorPortFile(std::path::PathBuf);
    impl Drop for SupervisorPortFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let port_file_path = engine.data_directory().join("supervisor-port.txt");
    let port_tmp_path = engine.data_directory().join("supervisor-port.txt.tmp");
    let _supervisor_port_file = if std::fs::write(&port_tmp_path, bound_port.to_string()).is_ok()
        && platform::replace_file(&port_tmp_path, &port_file_path).is_ok()
    {
        Some(SupervisorPortFile(port_file_path))
    } else {
        let _ = std::fs::remove_file(&port_tmp_path);
        None
    };
    engine.spawn();
    let api_engine = engine.clone();
    runtime.spawn(async move {
        if let Err(e) = rolauncher::api::serve_on(api_engine.clone(), listener).await {
            api_engine.shutdown();
            rolauncher::ui::message(&e);
        }
    });
    if let Some(uri) = protocol_uri {
        let browser_engine = engine.clone();
        runtime.spawn(async move {
            if let Err(error) = browser_engine.prepare_and_launch_protocol_uri(&uri).await {
                rolauncher::ui::message(&error);
            }
        });
    }
    let ui_result = if headless {
        runtime.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        Ok(())
    } else {
        rolauncher::ui::run(engine.clone(), runtime.handle().clone(), port)
    };
    engine.shutdown();
    rolauncher::login::wait_closed();
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    drop(multi);
    ui_result
}
#[cfg(not(any(windows, target_os = "linux")))]
fn main() {
    eprintln!("RoLauncher requires Windows 10/11 x64 or Linux x64");
}
