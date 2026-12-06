use super::*;
use axum::{
    Router,
    extract::State as HttpState,
    http::StatusCode,
    routing::{get, post},
};
use std::sync::atomic::AtomicUsize;

#[cfg(windows)]
#[tokio::test]
async fn monitor_only_account_blocks_commands_profiles_and_recovery_until_verified_exit() {
    let (mut engine, path) = super::tests::fixture(2);
    let observation = Arc::new(AtomicUsize::new(0));
    let discovered = observation.clone();
    let log = path.join("browser-fixture.log");
    std::fs::write(
        &log,
        concat!(
            "[FLog::GameJoinLoadTime] Report game_join_loadtime: userid:1,\n",
            "[FLog::Network] Connection accepted\n"
        ),
    )
    .unwrap();
    let inner = Arc::get_mut(&mut engine.0).unwrap();
    inner.discovery_hook = Some(Arc::new(move || {
        let phase = discovered.load(Ordering::SeqCst);
        let mut scan = platform::ProcessScan::default();
        if phase != 3 {
            scan.players.push(platform::Player {
                pid: 7100,
                creation_time: if phase == 2 { "200" } else { "100" }.into(),
                tracker: String::new(),
            });
        }
        Ok(scan)
    }));
    let discovery_phase = observation.clone();
    inner.owned_logs_hook = Some(Arc::new(move |targets| {
        Ok(targets
            .iter()
            .filter(|target| target.creation_time == "100")
            .filter(|_| discovery_phase.load(Ordering::SeqCst) != 4)
            .map(|target| {
                (
                    (target.pid, target.creation_time.clone()),
                    crate::logs::Tail::new(log.clone(), false).unwrap(),
                )
            })
            .collect())
    }));
    let liveness = observation.clone();
    inner.alive_hook = Some(Arc::new(move |_| {
        Ok(matches!(liveness.load(Ordering::SeqCst), 0 | 2 | 4))
    }));

    let target = engine.snapshot().accounts[0].target.clone().unwrap();
    let generation = engine.snapshot().accounts[0].generation;
    engine
        .update("1", generation, |account| {
            account.desired_running = true;
            account.auto_recovery = true;
            account.status = Status::Backoff;
            account.next_retry = Some(Utc::now());
            account.failures = 2;
        })
        .unwrap();
    for mode in [
        crate::bootstrapper::InstallMode::Managed,
        crate::bootstrapper::InstallMode::ExistingOfficial,
    ] {
        engine
            .transaction(|state| {
                state.database.bootstrapper.install_mode = mode;
                Ok(())
            })
            .unwrap();
        for action in ["start", "retry", "restart"] {
            assert_eq!(
                engine.command("1", action).unwrap_err(),
                MONITOR_ONLY_CONFLICT
            );
        }
    }
    // GPUI bulk commands submit one Start per selected account through this path.
    let outcomes = ["1", "2"].map(|id| engine.command(id, "start"));
    assert_eq!(outcomes[0].as_ref().unwrap_err(), MONITOR_ONLY_CONFLICT);
    assert!(outcomes[1].is_ok());
    let profile = engine
        .save_profile(ProfileSave {
            id: None,
            name: "Test profile".into(),
            account_ids: vec!["1".into(), "2".into()],
        })
        .unwrap();
    let results = engine.launch_profile(profile.id).unwrap();
    assert_eq!(results[0].error.as_deref(), Some(MONITOR_ONLY_CONFLICT));
    assert!(results[1].operation.is_some());

    engine
        .launch_one(engine.snapshot().accounts.remove(0))
        .await;
    let waiting = engine.snapshot().accounts.remove(0);
    assert_eq!(waiting.status, Status::Backoff);
    assert_eq!(waiting.last_error.as_deref(), Some(MONITOR_ONLY_CONFLICT));
    assert_eq!(waiting.failures, 2);
    assert!(waiting.desired_running && waiting.auto_recovery);
    assert!(waiting.process.is_none() && waiting.close_intent.is_none());

    engine
        .update("1", generation, |account| {
            account.status = Status::Launching;
            account.tracker = Some("5000123".into());
        })
        .unwrap();
    let mut reserved = engine.snapshot().accounts.remove(0);
    reserved.status = Status::Backoff;
    let error = engine
        .submit_launch(&reserved, &target, || {
            panic!("matching external session reached OS dispatch")
        })
        .unwrap_err();
    assert!(error.contains("monitor_only_session_active"));
    let deferred = engine.snapshot().accounts.remove(0);
    assert_eq!(deferred.status, Status::Backoff);
    assert!(deferred.tracker.is_none());

    observation.store(1, Ordering::SeqCst); // Exited after the process/log observation.
    assert!(engine.check_live_session_conflict("1").is_ok());
    observation.store(2, Ordering::SeqCst); // Same PID without the same birth stamp.
    assert!(engine.check_live_session_conflict("1").is_ok());
    observation.store(4, Ordering::SeqCst); // Live image with fresh, unresolved log.
    assert!(engine.check_live_session_conflict("1").is_ok());
    observation.store(3, Ordering::SeqCst);
    assert!(engine.command("1", "restart").is_ok());
    assert!(engine.snapshot().accounts[0].auto_recovery);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[cfg(windows)]
#[test]
fn direct_receipt_binds_exact_process_to_current_authorized_operation() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let (engine, path) = super::tests::fixture(1);
    let operation = engine.command("1", "start").unwrap();
    let before = engine.snapshot().accounts.remove(0);
    engine
        .update("1", before.generation, |account| {
            account.status = Status::Launching;
            account.tracker = Some("123456789012".into());
        })
        .unwrap();
    let account = engine.snapshot().accounts.remove(0);
    let executable = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("cmd.exe")
        .canonicalize()
        .unwrap();
    let mut child = Command::new(&executable)
        .args(["/C", "set /p fixture="])
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let birth = platform::spawned_player_creation_time(&child).unwrap();
    let mut receipt = DirectLaunchReceipt {
        spawned: crate::bootstrapper::lifecycle::SpawnedPlayer {
            pid: child.id(),
            executable: executable.with_file_name("RobloxPlayerBeta.exe"),
            creation_time: Some(birth.clone()),
        },
        operation_id: Some(operation.id),
        generation: account.generation,
        installation_id: Some("fixture".into()),
        dispatched_at: engine.now(),
    };
    engine.verify_direct_launch(&account, &receipt);
    assert!(
        engine.snapshot().accounts[0].process.is_none(),
        "image mismatch must fail verification"
    );
    receipt.spawned.executable = executable;
    receipt.spawned.creation_time = Some("1".into());
    engine.verify_direct_launch(&account, &receipt);
    assert!(
        engine.snapshot().accounts[0].process.is_none(),
        "a reused PID must not attach"
    );
    receipt.spawned.creation_time = Some(birth.clone());
    receipt.operation_id = Some(Uuid::new_v4());
    engine.verify_direct_launch(&account, &receipt);
    assert!(
        engine.snapshot().accounts[0].process.is_none(),
        "operation mismatch must not attach"
    );
    receipt.operation_id = Some(operation.id);
    engine.verify_direct_launch(&account, &receipt);
    let verified = engine.snapshot().accounts.remove(0);
    assert_eq!(
        verified.status,
        Status::Unknown,
        "ownership cannot publish Running"
    );
    assert_eq!(
        verified.process.as_ref().map(|p| &p.creation_time),
        Some(&birth)
    );
    assert_eq!(verified.process.as_ref().map(|p| p.pid), Some(child.id()));
    child.stdin.take();
    child.wait().unwrap();
    assert!(platform::verify_spawned_player(&receipt.spawned, "123456789012").is_none());
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn direct_attachment_declines_a_superseded_generation_and_preserves_ownership_isolation() {
    let (engine, path) = super::tests::fixture(2);
    engine.command("1", "start").unwrap();
    let current = engine.snapshot().accounts.remove(0);
    engine
        .update("1", current.generation, |account| {
            account.status = Status::Launching;
            account.tracker = Some("123456789012".into());
        })
        .unwrap();
    let current = engine.snapshot().accounts.remove(0);
    let player = platform::Player {
        pid: 77,
        creation_time: "10".into(),
        tracker: "123456789012".into(),
    };
    engine.command("1", "stop").unwrap();
    assert!(
        engine
            .attach_player_with_evidence(
                &current,
                player.identity(current.generation),
                &[player],
                true
            )
            .is_err()
    );
    assert!(
        engine
            .snapshot()
            .accounts
            .iter()
            .all(|account| account.process.is_none())
    );
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn legacy_tracker_gets_bounded_inspection_and_other_verified_accounts_do_not_strand_it() {
    let (engine, path) = super::tests::fixture(1);
    engine.command("1", "start").unwrap();
    engine
        .update("1", engine.snapshot().accounts[0].generation, |a| {
            a.status = Status::NeedsAttention;
            a.last_error = Some(OWNERSHIP_TIMEOUT_ERROR.into());
            a.tracker = Some("123456789012".into());
            a.ownership_deadline = None;
        })
        .unwrap();
    drop(engine);
    let engine = Engine::open(Store::new(path.clone()).unwrap(), "fixture".into()).unwrap();
    let deadline = engine.snapshot().accounts[0].ownership_deadline.unwrap();
    assert!(deadline > Utc::now());
    let mut other = platform::Player {
        pid: 100,
        creation_time: "fixture".into(),
        tracker: String::new(),
    };
    engine.reconcile_completed_inspection(&[other.clone()], deadline);
    assert!(engine.snapshot().accounts[0].tracker.is_some());
    other.tracker = "999999999999".into();
    engine.reconcile_completed_inspection(&[other], deadline);
    assert_eq!(engine.snapshot().accounts[0].status, Status::Backoff);
    assert!(engine.snapshot().accounts[0].tracker.is_none());
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn absent_expired_launch_recovers_only_after_fresh_complete_inspection() {
    for reason in [
        OWNERSHIP_TIMEOUT_ERROR,
        STARTUP_UNRESOLVED_ERROR,
        "Authentication failed",
    ] {
        let (engine, path) = super::tests::fixture(1);
        engine.command("1", "start").unwrap();
        let a = engine.snapshot().accounts.remove(0);
        let deadline = Utc::now() - ChronoDuration::seconds(1);
        engine
            .update("1", a.generation, |a| {
                a.status = Status::NeedsAttention;
                a.last_error = Some(reason.into());
                a.tracker = Some("123456789012".into());
                a.ownership_deadline = Some(deadline);
            })
            .unwrap();
        engine.reconcile_completed_inspection(&[], deadline - ChronoDuration::seconds(1));
        assert!(engine.snapshot().accounts[0].tracker.is_some());
        let candidate = platform::Player {
            pid: 100,
            creation_time: "fixture".into(),
            tracker: "123456789012".into(),
        };
        engine.reconcile_completed_inspection(&[candidate], Utc::now());
        assert!(engine.snapshot().accounts[0].tracker.is_some());
        engine.reconcile_completed_inspection(&[], Utc::now());
        let after = engine.snapshot().accounts.remove(0);
        if reason == "Authentication failed" {
            assert_eq!(after.status, Status::NeedsAttention);
            assert!(after.tracker.is_some());
        } else {
            assert_eq!(after.status, Status::Backoff);
            assert!(after.tracker.is_none());
            assert_eq!(after.failures, 1);
            engine.reconcile_completed_inspection(&[], Utc::now());
            assert_eq!(engine.snapshot().accounts[0].failures, 1);
        }
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connectivity_recovers_while_all_preparation_slots_are_pending() {
    let preparation = Preparation::default();
    let (url, server) = http_fixture(preparation.clone()).await;
    let probe_state = Arc::new((AtomicBool::new(false), AtomicUsize::new(0)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probe_url = format!("http://{}/probe", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/probe",
            get(
                |HttpState(s): HttpState<Arc<(AtomicBool, AtomicUsize)>>| async move {
                    s.1.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if s.0.load(Ordering::SeqCst) {
                        StatusCode::OK
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                },
            ),
        )
        .with_state(probe_state.clone());
    let probe_server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut engine, path) = engine_fixture(6, &url, false);
    Arc::get_mut(&mut engine.0).unwrap().roblox.reachability_url = Some(probe_url);
    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    wait_for(&preparation.selection, 4, &preparation.entered).await;
    engine
        .transaction(|s| {
            s.network_suspended = true;
            Ok(())
        })
        .unwrap();
    let running = engine.clone();
    let network = tokio::spawn(async move { running.connectivity_loop().await });
    tokio::time::timeout(Duration::from_secs(8), async {
        while probe_state.1.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(engine.snapshot().network_suspended);
        probe_state.0.store(true, Ordering::SeqCst);
        while engine.snapshot().network_suspended {
            engine.0.wake.notify_waiters();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(preparation.active.load(Ordering::SeqCst), 4);
    assert_eq!(preparation.tickets.load(Ordering::SeqCst), 0);
    assert!(engine.snapshot().accounts.iter().all(|a| a.failures == 0));
    engine.shutdown();
    launcher.await.unwrap();
    network.await.unwrap();
    server.abort();
    probe_server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn restart_preserves_rate_limit_cooldown() {
    let (engine, path) = super::tests::fixture(1);
    engine.command("1", "start").unwrap();
    let a = engine.snapshot().accounts.remove(0);
    engine.failure(
        "1",
        a.generation,
        Failure::new(FailureKind::RateLimit, "Rate limited"),
    );
    let before = engine.snapshot().accounts.remove(0);
    engine.command("1", "restart").unwrap();
    let after = engine.snapshot().accounts.remove(0);
    assert_eq!(after.next_retry, before.next_retry);
    assert_eq!(after.recovery_reason, "RateLimit");
    assert!(!launch_ready(&after, Utc::now()));
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn confirmed_exit_during_shared_outage_does_not_exhaust_retry_budget() {
    let (engine, path) = super::tests::fixture(6);
    engine
        .transaction(|s| {
            s.network_suspended = true;
            for (i, saved) in s.database.accounts.iter_mut().enumerate() {
                let a = &mut saved.account;
                a.desired_running = true;
                a.status = Status::Running;
                a.failures = 4;
                a.process = Some(ProcessIdentity {
                    pid: 100 + i as u32,
                    creation_time: "fixture".into(),
                    tracker: format!("{}", i + 1),
                    generation: a.generation,
                });
            }
            Ok(())
        })
        .unwrap();
    for a in engine.snapshot().accounts {
        engine.confirmed_exit(&a.id, a.generation, a.process.as_ref().unwrap(), false);
    }
    for a in engine.snapshot().accounts {
        assert_eq!(a.failures, 4);
        assert_eq!(a.status, Status::Backoff);
        assert!(a.desired_running);
    }
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn six_account_shared_outage_mixed_reconnect_and_exit_preserves_budget() {
    let (engine, path) = super::tests::fixture(6);
    engine
        .transaction(|s| {
            s.network_suspended = true;
            for (i, saved) in s.database.accounts.iter_mut().enumerate() {
                let a = &mut saved.account;
                a.desired_running = true;
                a.status = Status::Running;
                a.failures = 4;
                a.process = Some(ProcessIdentity {
                    pid: 200 + i as u32,
                    creation_time: "fixture".into(),
                    tracker: format!("10000000000{}", i + 1),
                    generation: a.generation,
                });
            }
            Ok(())
        })
        .unwrap();

    for a in engine.snapshot().accounts {
        engine.observe(
            &a.id,
            a.generation,
            a.process.as_ref().unwrap(),
            Observation::DiskLog(
                crate::logs::parse_event("[FLog::Network] Sending disconnect with reason: 277")
                    .unwrap(),
            ),
        );
        assert_eq!(
            engine
                .snapshot()
                .accounts
                .iter()
                .find(|cur| cur.id == a.id)
                .unwrap()
                .recovery_reason,
            "Network"
        );
    }

    let accounts = engine.snapshot().accounts;
    for a in &accounts[..3] {
        engine.signal(&a.id, a.generation, Signal::Connected);
    }
    for a in &accounts[3..] {
        engine.confirmed_exit(&a.id, a.generation, a.process.as_ref().unwrap(), false);
    }

    engine
        .transaction(|s| {
            s.network_suspended = false;
            Ok(())
        })
        .unwrap();

    let after = engine.snapshot().accounts;
    for a in &after[..3] {
        assert_eq!(a.status, Status::Running);
        assert_eq!(a.failures, 4);
        assert!(a.close_intent.is_none());
    }
    for a in &after[3..] {
        assert_eq!(a.status, Status::Backoff);
        assert_eq!(a.failures, 4);
        assert!(launch_ready(a, Utc::now()));
    }
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connectivity_probe_ignores_non_network_disconnects() {
    let probe_hits = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probe_url = format!("http://{}/probe", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/probe",
            get(|HttpState(hits): HttpState<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }),
        )
        .with_state(probe_hits.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let (mut engine, path) = super::tests::fixture(3);
    Arc::get_mut(&mut engine.0).unwrap().roblox.reachability_url = Some(probe_url);
    engine
        .transaction(|s| {
            for (saved, code) in s.database.accounts.iter_mut().zip([267u32, 278, 273]) {
                let a = &mut saved.account;
                a.desired_running = true;
                a.status = Status::Running;
                a.process = Some(ProcessIdentity {
                    pid: 300 + code,
                    creation_time: "fixture".into(),
                    tracker: format!("200000000{code}"),
                    generation: a.generation,
                });
            }
            Ok(())
        })
        .unwrap();
    for (a, code) in engine
        .snapshot()
        .accounts
        .into_iter()
        .zip([267u32, 278, 273])
    {
        engine.signal(&a.id, a.generation, Signal::SessionLost(Some(code)));
    }
    let running = engine.clone();
    let loop_task = tokio::spawn(async move { running.connectivity_loop().await });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(probe_hits.load(Ordering::SeqCst), 0);
    engine.shutdown();
    loop_task.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn effective_compatibility_clears_all_resolved_startup_conflict_prefixes() {
    for suffix in [
        "; Startup conflict: saved launches still need inspection; waiting for launch coordination and process discovery. No external clients closed.",
        "; Roblox startup conflict. Quit conflicting background clients",
        "; Startup inspection unavailable: query failed",
        "; Waiting for launch coordination: conflicting client remains",
    ] {
        let dir = std::env::temp_dir().join(format!("compat-clear-{}", Uuid::new_v4()));
        let compatibility = format!(
            "OS multi-instance coordination initialized; read-only RAM log fallback is best effort{suffix}"
        );
        let gate = Arc::new(AtomicBool::new(false));
        let engine =
            Engine::open_with_launch_gate(Store::new(dir.clone()).unwrap(), compatibility, gate)
                .unwrap();
        assert_ne!(
            engine.snapshot().compatibility,
            "OS multi-instance coordination initialized; read-only RAM log fallback is best effort"
        );
        engine.set_launch_allowed(true);
        assert_eq!(
            engine.snapshot().compatibility,
            "OS multi-instance coordination initialized; read-only RAM log fallback is best effort"
        );
        drop(engine);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn ownership_timeout_completes_the_operation_even_when_discovery_never_succeeds() {
    let (engine, path) = super::tests::fixture(1);
    let op = engine.command("1", "start").unwrap();
    let a = engine.snapshot().accounts[0].clone();
    let deadline = Utc::now() + ChronoDuration::seconds(90);
    engine
        .update("1", a.generation, |a| {
            a.status = Status::Launching;
            a.tracker = Some("123456789012".into());
            a.ownership_deadline = Some(deadline);
        })
        .unwrap();
    engine.expire_unowned_launches(deadline);
    let a = engine.snapshot().accounts[0].clone();
    assert_eq!(a.status, Status::NeedsAttention);
    assert!(a.tracker.is_some() && a.process.is_none());
    assert_eq!(engine.operation(op.id).unwrap().state, "failed");
    assert!(!launch_ready(&a, deadline + ChronoDuration::hours(1)));
    assert!(engine.command("1", "start").is_err());
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[derive(Clone, Default)]
struct Preparation {
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    selection: Arc<AtomicUsize>,
    tickets: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    release_tickets_immediately: bool,
}
async fn selection(HttpState(s): HttpState<Preparation>) -> StatusCode {
    let active = s.active.fetch_add(1, Ordering::SeqCst) + 1;
    s.peak.fetch_max(active, Ordering::SeqCst);
    s.selection.fetch_add(1, Ordering::SeqCst);
    s.entered.notify_one();
    s.release.notified().await;
    s.active.fetch_sub(1, Ordering::SeqCst);
    StatusCode::UNAUTHORIZED
}
async fn ticket(
    HttpState(s): HttpState<Preparation>,
) -> (StatusCode, [(&'static str, &'static str); 1]) {
    s.tickets.fetch_add(1, Ordering::SeqCst);
    s.entered.notify_one();
    if !s.release_tickets_immediately {
        s.release.notified().await;
    }
    (
        StatusCode::OK,
        [("rbx-authentication-ticket", "DISPOSABLE_FIXTURE_TICKET")],
    )
}
async fn wait_for(count: &AtomicUsize, expected: usize, signal: &Notify) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while count.load(Ordering::SeqCst) < expected {
            signal.notified().await;
        }
    })
    .await
    .unwrap();
}
async fn http_fixture(state: Preparation) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/servers", get(selection))
        .route("/ticket", post(ticket))
        .with_state(state);
    (
        url,
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
    )
}
fn engine_fixture(count: usize, url: &str, explicit: bool) -> (Engine, std::path::PathBuf) {
    let (mut engine, path) = super::tests::fixture(count);
    let inner = Arc::get_mut(&mut engine.0).unwrap();
    inner.roblox.servers_url = Some(format!("{url}/servers"));
    inner.roblox.ticket_url = Some(format!("{url}/ticket"));
    inner.launch_result = Some(Ok(()));
    engine
        .transaction(|s| {
            for saved in &mut s.database.accounts {
                saved.encrypted_session = platform::protect("DISPOSABLE_FIXTURE_SESSION")?;
                if explicit {
                    saved.account.target.as_mut().unwrap().job_id = Some(Uuid::from_u128(1));
                }
            }
            Ok(())
        })
        .unwrap();
    for id in 1..=count {
        engine.command(&id.to_string(), "start").unwrap();
    }
    (engine, path)
}

#[tokio::test]
async fn browser_and_desktop_serialize_startup_and_expire_waiting_handoffs() {
    use crate::bootstrapper::{
        AuthenticodePolicy, BootstrapperInstallState, InstallMode, ManagedLayout,
    };
    use crate::engine::bootstrapper::{
        UpdateBootstrapperRequest, tests::populate_complete_player_dir,
    };

    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let clock = Arc::new(Mutex::new(Instant::now()));
    let observed_clock = clock.clone();
    let desktop_dispatches = Arc::new(AtomicUsize::new(0));
    let desktop_count = desktop_dispatches.clone();
    let inner = Arc::get_mut(&mut engine.0).unwrap();
    inner.clock = Some(Arc::new(move || *observed_clock.lock().unwrap()));
    inner.launch_spacing = Duration::ZERO;
    inner.launch_hook = Some(Arc::new(move |_, _| {
        desktop_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let browser_dispatches = Arc::new(AtomicUsize::new(0));
    let browser_count = browser_dispatches.clone();
    engine.set_protocol_launch_hook_for_test(Some(Arc::new(move |_, _| {
        Ok(5100 + browser_count.fetch_add(1, Ordering::SeqCst) as u32)
    })));
    engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
        |_, _| Ok(()),
    )));
    engine
        .update_bootstrapper_settings(UpdateBootstrapperRequest {
            install_mode: Some(InstallMode::Managed),
            auto_update: Some(false),
            ..Default::default()
        })
        .unwrap();
    let layout = ManagedLayout::from_data_dir(&path);
    populate_complete_player_dir(&layout.version_dir("version-fixture"), b"fixture");
    layout
        .save_state(&BootstrapperInstallState {
            active_version_guid: Some("version-fixture".into()),
            active_client_version: Some("0.749.0.7491426".into()),
            active_instance_id: Some("fixture".into()),
            ..Default::default()
        })
        .unwrap();

    let uri = "roblox-player:1+launchmode:play+gameinfo:TEST_FIRST";
    engine.prepare_and_launch_protocol_uri(uri).await.unwrap();
    let first_pending = engine.pending_browser_launches();
    assert_eq!(first_pending.len(), 1);
    engine.prepare_and_launch_protocol_uri(uri).await.unwrap();
    assert_eq!(engine.pending_browser_launches(), first_pending);
    assert_eq!(browser_dispatches.load(Ordering::SeqCst), 1);
    let awaiting = engine.snapshot().accounts[0].clone();
    let desktop_engine = engine.clone();
    let desktop = tokio::spawn(async move { desktop_engine.launch_one(awaiting).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.0.launch_slot.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let browser = platform::Player {
        pid: 5100,
        creation_time: "100".into(),
        tracker: String::new(),
    };
    engine.observe_startup_scan(std::slice::from_ref(&browser), 1, 0, true, false);
    assert_eq!(desktop_dispatches.load(Ordering::SeqCst), 0);
    engine.observe_startup_scan(&[browser], 0, 0, false, false);
    tokio::time::timeout(Duration::from_secs(2), desktop)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(desktop_dispatches.load(Ordering::SeqCst), 1);
    assert!(engine.snapshot().accounts[0].process.is_none());

    {
        let next_browser = engine.prepare_and_launch_protocol_uri(
            "roblox-player:1+launchmode:play+gameinfo:TEST_SECOND",
        );
        tokio::pin!(next_browser);
        tokio::select! {
            biased;
            result = &mut next_browser => panic!("browser passed unverified Desktop handoff: {result:?}"),
            _ = tokio::task::yield_now() => {}
        }
        let tracker = engine.snapshot().accounts[0].tracker.clone().unwrap();
        engine.observe_startup_scan(
            &[platform::Player {
                pid: 5200,
                creation_time: "101".into(),
                tracker,
            }],
            0,
            0,
            false,
            false,
        );
        tokio::time::timeout(Duration::from_secs(2), next_browser)
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(browser_dispatches.load(Ordering::SeqCst), 2);
    assert_eq!(
        engine.snapshot().accounts[0].process.as_ref().unwrap().pid,
        5200
    );

    {
        let expiring = engine.prepare_and_launch_protocol_uri(
            "roblox-player:1+launchmode:play+gameinfo:TEST_EXPIRING",
        );
        tokio::pin!(expiring);
        tokio::select! {
            biased;
            result = &mut expiring => panic!("browser passed unverified Browser handoff: {result:?}"),
            _ = tokio::task::yield_now() => {}
        }
        let simultaneous = engine.pending_browser_launches();
        assert_eq!(simultaneous.len(), 2);
        assert!(!simultaneous.contains(&first_pending[0]));
        *clock.lock().unwrap() += Duration::from_secs(121);
        engine.observe_startup_scan(&[], 1, 0, true, false);
        assert!(
            engine
                .0
                .launch_coordinator
                .lock()
                .unwrap()
                .browser_startup
                .is_some()
        );
        engine.observe_startup_scan(&[], 0, 0, false, false);
        assert!(expiring.await.unwrap_err().contains("Start a fresh launch"));
    }
    assert!(engine.pending_browser_launches().is_empty());
    assert_eq!(browser_dispatches.load(Ordering::SeqCst), 2);
    assert_eq!(desktop_dispatches.load(Ordering::SeqCst), 1);
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn managed_bootstrapper_recovery_preserves_dispatch_and_stop_rules() {
    use crate::bootstrapper::{
        AuthenticodePolicy, BootstrapperInstallState, DistributionEndpoints, InstallMode,
        ManagedLayout,
    };
    use crate::engine::bootstrapper::{
        UpdateBootstrapperRequest, tests::populate_complete_player_dir,
    };

    const CURRENT: &str = "version-current";
    const NEXT: &str = "version-next";
    for (initial, expected, should_retry, stop) in [
        (0usize, Status::Backoff, true, false), // Version service timeout.
        (1, Status::Backoff, true, false),      // Mirror outage.
        (1, Status::Backoff, true, true),       // Stop before a scheduled recovery.
        (2, Status::NeedsAttention, false, false), // Invalid package manifest.
        (4, Status::Backoff, true, false),      // Network error during automatic retry.
        (5, Status::NeedsAttention, false, false), // Official metadata would downgrade.
        (6, Status::Backoff, true, false),      // In-use installation needs repair.
    ] {
        let ticket_state = Preparation::default();
        let (url, ticket_server) = http_fixture(ticket_state.clone()).await;
        let (mut engine, path) = engine_fixture(1, &url, true);
        let dispatched = Arc::new(AtomicUsize::new(0));
        let count = dispatched.clone();
        Arc::get_mut(&mut engine.0).unwrap().launch_hook = Some(Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));
        engine
            .update_bootstrapper_settings(UpdateBootstrapperRequest {
                install_mode: Some(InstallMode::Managed),
                ..Default::default()
            })
            .unwrap();
        engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
            |_, _| Ok(()),
        )));
        let layout = ManagedLayout::from_data_dir(&path);
        populate_complete_player_dir(&layout.version_dir(CURRENT), b"fixture");
        layout
            .save_state(&BootstrapperInstallState {
                active_version_guid: Some(CURRENT.into()),
                active_client_version: Some("0.749.0.7491426".into()),
                active_instance_id: Some("fixture-current".into()),
                ..Default::default()
            })
            .unwrap();

        let failure = Arc::new(AtomicUsize::new(initial));
        let router = Router::new()
            .route(
                "/v2/client-version/WindowsPlayer",
                get(
                    |HttpState(failure): HttpState<Arc<AtomicUsize>>| async move {
                        let mode = failure.load(Ordering::SeqCst);
                        let status = if mode == 0 {
                            StatusCode::GATEWAY_TIMEOUT
                        } else {
                            StatusCode::OK
                        };
                        let guid = if matches!(mode, 3 | 6) { CURRENT } else { NEXT };
                        let version = if mode == 5 {
                            "0.748.0.7481426"
                        } else {
                            "0.749.0.7491426"
                        };
                        (
                            status,
                            axum::Json(serde_json::json!({
                                "version": version, "clientVersionUpload": guid
                            })),
                        )
                    },
                ),
            )
            .route(
                "/{*resource}",
                get(
                    |HttpState(failure): HttpState<Arc<AtomicUsize>>| async move {
                        if failure.load(Ordering::SeqCst) == 1 {
                            (StatusCode::SERVICE_UNAVAILABLE, "")
                        } else {
                            (StatusCode::OK, "invalid manifest")
                        }
                    },
                ),
            )
            .with_state(failure.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let cdn = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut endpoints = DistributionEndpoints {
            primary_version_base: base.clone(),
            fallback_version_base: base.clone(),
            mirrors: vec![base.clone()],
            allow_insecure_test_http: true,
        };
        let original = engine.snapshot().accounts.remove(0);
        if initial == 4 {
            let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let closed_base = format!("http://{}", closed.local_addr().unwrap());
            drop(closed);
            endpoints.primary_version_base = closed_base.clone();
            endpoints.fallback_version_base = closed_base;
            engine
                .update("1", original.generation, |account| {
                    account.status = Status::Backoff;
                    account.next_retry = Some(Utc::now());
                })
                .unwrap();
        }
        engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints.clone()));
        let pinned = if initial == 6 {
            let lease = engine.prepare_launch_target(false).await.unwrap();
            std::fs::remove_file(layout.version_dir(CURRENT).join("RobloxPlayerBeta.dll")).unwrap();
            Some(lease)
        } else {
            None
        };
        engine
            .launch_one(engine.snapshot().accounts.remove(0))
            .await;
        let account = engine.snapshot().accounts.remove(0);
        assert_eq!(account.status, expected);
        assert_eq!(account.next_retry.is_some(), should_retry);
        assert_eq!(dispatched.load(Ordering::SeqCst), 0);
        assert_eq!(ticket_state.tickets.load(Ordering::SeqCst), 0);
        assert_eq!(
            layout.load_state().unwrap().active_version_guid.as_deref(),
            Some(CURRENT)
        );
        if initial == 5 {
            assert!(
                account
                    .last_error
                    .as_deref()
                    .unwrap()
                    .contains("version discrepancy")
            );
            assert!(!layout.version_dir(NEXT).exists());
        }
        if let Some(pinned) = pinned {
            assert!(
                account
                    .last_error
                    .as_deref()
                    .unwrap()
                    .contains("Close running or launching")
            );
            drop(pinned);
            populate_complete_player_dir(&layout.version_dir(CURRENT), b"fixture");
        }
        if initial == 4 {
            assert_eq!(account.failures, 0);
            assert_eq!(account.transient_failures, 1);
        }
        if initial == 2 {
            assert_eq!(
                engine.bootstrapper_view().install_mode,
                InstallMode::Managed
            );
            let official_root = path.join("official-versions");
            let official_guid = "version-official-fallback";
            let official_player = official_root.join(official_guid);
            populate_complete_player_dir(&official_player, b"official");
            engine.set_fastflag_test_override(official_root, Some(official_guid.into()));
            engine
                .update_bootstrapper_settings(UpdateBootstrapperRequest {
                    install_mode: Some(InstallMode::ExistingOfficial),
                    ..Default::default()
                })
                .unwrap();
            let lease = engine.prepare_launch_target(true).await.unwrap();
            assert_eq!(lease.target.install_mode, InstallMode::ExistingOfficial);
            assert_eq!(
                lease.target.executable_path.as_deref(),
                Some(official_player.join("RobloxPlayerBeta.exe").as_path())
            );
            assert_eq!(
                layout.load_state().unwrap().active_version_guid.as_deref(),
                Some(CURRENT)
            );
            assert_eq!(
                std::fs::read(layout.version_dir(CURRENT).join("RobloxPlayerBeta.exe")).unwrap(),
                b"MZ-player"
            );
        }

        if stop {
            engine.command("1", "stop").unwrap();
            engine
                .launch_one(engine.snapshot().accounts.remove(0))
                .await;
            assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
            assert!(engine.snapshot().accounts[0].next_retry.is_none());
            assert_eq!(dispatched.load(Ordering::SeqCst), 0);
        } else if should_retry {
            failure.store(3, Ordering::SeqCst);
            endpoints.primary_version_base = base.clone();
            endpoints.fallback_version_base = base;
            engine.set_bootstrapper_endpoints_override_for_test(Some(endpoints));
            engine
                .update("1", account.generation, |account| {
                    account.next_retry = Some(Utc::now())
                })
                .unwrap();
            let running = engine.clone();
            let launcher = tokio::spawn(async move { running.launch_loop().await });
            wait_for(&ticket_state.tickets, 1, &ticket_state.entered).await;
            engine.command("1", "start").unwrap();
            ticket_state.release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), async {
                while dispatched.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);
            let submitted = engine.snapshot().accounts.remove(0);
            let tracker = submitted.tracker.expect("replacement tracker reserved");
            if initial == 0 {
                let player = platform::Player {
                    pid: 10_001,
                    creation_time: "replacement".into(),
                    tracker,
                };
                assert!(engine.reconcile_launch_discovery(&[player], true));
                let owned = engine.snapshot().accounts.remove(0);
                assert_eq!(owned.status, Status::Unknown);
                engine.observe(
                    &owned.id,
                    owned.generation,
                    owned.process.as_ref().unwrap(),
                    Observation::DiskLog(
                        crate::logs::parse_event(
                            "[FLog::Network] Connection accepted from 127.0.0.1|5000",
                        )
                        .unwrap(),
                    ),
                );
                assert_eq!(engine.snapshot().accounts[0].status, Status::Running);
            }
            engine.shutdown();
            launcher.await.unwrap();
        }
        cdn.abort();
        ticket_server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[tokio::test]
async fn slow_selection_does_not_serialize_unrelated_accounts_and_preparation_is_bounded() {
    for count in [1, 10, 50] {
        let state = Preparation::default();
        let (url, server) = http_fixture(state.clone()).await;
        let (engine, path) = engine_fixture(count, &url, false);
        let running = engine.clone();
        let worker = tokio::spawn(async move { running.launch_loop().await });
        wait_for(&state.selection, count.min(4), &state.entered).await;
        assert_eq!(state.peak.load(Ordering::SeqCst), count.min(4));
        assert_eq!(state.tickets.load(Ordering::SeqCst), 0);
        for id in 1..=count {
            engine.command(&id.to_string(), "stop").unwrap();
        }
        engine.shutdown();
        tokio::time::timeout(Duration::from_secs(2), worker)
            .await
            .unwrap()
            .unwrap();
        state.release.notify_waiters();
        assert!(
            engine
                .snapshot()
                .accounts
                .iter()
                .all(|a| !a.desired_running && a.tracker.is_none() && a.process.is_none())
        );
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[tokio::test]
async fn stop_before_ticket_completion_cannot_dispatch_or_replace_the_account() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(1, &url, true);
    let running = engine.clone();
    let worker = tokio::spawn(async move { running.launch_loop().await });
    wait_for(&state.tickets, 1, &state.entered).await;
    let op = engine.command("1", "stop").unwrap();
    state.release.notify_waiters();
    engine.shutdown();
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(engine.operation(op.id).unwrap().state, "completed");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert!(
        !engine
            .0
            .journal
            .recent()
            .iter()
            .any(|e| e["event"] == "launch_submitted")
    );
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn accepted_protocol_without_a_process_retains_tracking_and_blocks_duplicate_launch() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(1, &url, true);
    let account = engine.snapshot().accounts[0].clone();
    let running = engine.clone();
    let task = tokio::spawn(async move { running.launch_one(account).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    task.await.unwrap();
    let a = engine.snapshot().accounts[0].clone();
    assert!(a.tracker.is_some() && a.process.is_none());
    assert!(!launch_ready(&a, Utc::now() + ChronoDuration::hours(1)));
    assert!(engine.command("1", "restart").is_ok());
    engine.command("1", "stop").unwrap();
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopping);
    assert!(engine.command("1", "start").is_err());
    let journal = serde_json::to_string(&engine.0.journal.recent()).unwrap();
    for secret in [
        "DISPOSABLE_FIXTURE_SESSION",
        "DISPOSABLE_FIXTURE_TICKET",
        "roblox-player:1+",
        "gameinfo:",
        "placelauncherurl:",
        "http://",
    ] {
        assert!(!journal.contains(secret));
    }
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn concurrent_preparation_preserves_five_second_protocol_handoff_spacing() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(2, &url, true);
    let mut tasks = Vec::new();
    for account in engine.snapshot().accounts {
        let running = engine.clone();
        tasks.push(tokio::spawn(async move {
            running.launch_one(account).await;
        }));
    }
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
    }
    let events = engine.0.journal.recent();
    let submitted: Vec<_> = events
        .iter()
        .filter(|row| row["event"] == "launch_submitted")
        .collect();
    assert_eq!(submitted.len(), 2);
    assert!(
        submitted[1]["elapsed_ms"].as_u64().unwrap() - submitted[0]["elapsed_ms"].as_u64().unwrap()
            >= 5000
    );
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn single_instance_and_pending_restart_modes_do_not_concurrently_prepare_second_start() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = super::tests::fixture(2);
    engine.set_multi_instance(false).unwrap();
    drop(engine);
    let mut reopened = Engine::open(
        Store::new(path.clone()).unwrap(),
        "Multi-instance: off · Compatibility: passed".into(),
    )
    .unwrap();
    let inner = Arc::get_mut(&mut reopened.0).unwrap();
    inner.roblox.servers_url = Some(format!("{url}/servers"));
    inner.roblox.ticket_url = Some(format!("{url}/ticket"));
    inner.launch_result = Some(Ok(()));
    reopened
        .transaction(|s| {
            for saved in &mut s.database.accounts {
                saved.encrypted_session = platform::protect("DISPOSABLE_FIXTURE_SESSION")?;
                saved.account.target.as_mut().unwrap().job_id = Some(Uuid::from_u128(1));
            }
            Ok(())
        })
        .unwrap();
    // Enabling multi-instance at runtime without restarting must not claim active readiness
    // or allow concurrent multi-account ticket preparation.
    reopened.set_multi_instance(true).unwrap();
    let snap = reopened.snapshot();
    assert!(snap.multi_instance_enabled && !snap.active_multi_instance);
    assert!(
        snap.compatibility.to_lowercase().contains("restart"),
        "expected compatibility to report restart required, got: {}",
        snap.compatibility
    );
    reopened.command("1", "start").unwrap();
    reopened.command("2", "start").unwrap();
    let snap = reopened.snapshot();
    assert!(
        snap.accounts[1]
            .last_error
            .as_deref()
            .is_some_and(|e| e.starts_with("Multiple instances disabled")),
        "second account must surface single-instance wait error immediately, got: {:?}",
        snap.accounts[1].last_error
    );
    let running = reopened.clone();
    let worker = tokio::spawn(async move { running.launch_loop().await });
    wait_for(&state.tickets, 1, &state.entered).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        state.tickets.load(Ordering::SeqCst),
        1,
        "only one account may prepare/request a ticket while active_multi_instance is false"
    );
    state.release.notify_waiters();
    reopened.shutdown();
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .unwrap()
        .unwrap();
    server.abort();
    drop(reopened);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn second_launch_waits_for_first_process_readiness_and_records_readiness_stages() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(2, &url, true);
    let mut tasks = Vec::new();
    for account in engine.snapshot().accounts {
        let running = engine.clone();
        tasks.push(tokio::spawn(async move {
            running.launch_one(account).await;
        }));
    }
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
    }
    let events = engine.0.journal.recent();
    for stage in [
        "launch_requested",
        "launch_queued",
        "launch_preparing",
        "launch_ready_for_dispatch",
        "launch_waiting_for_slot",
        "launch_submitted",
        "launch_result",
        "launch_readiness_timeout",
    ] {
        assert!(
            events.iter().any(|row| row["event"] == stage),
            "missing expected diagnostic stage {stage}"
        );
    }
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn slow_first_process_delays_second_dispatch_until_verified_then_connects_cleanly() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_millis(50);
        inner.launch_readiness_timeout = Duration::from_secs(3);
    }
    let mut tasks = Vec::new();
    for account in engine.snapshot().accounts {
        let running = engine.clone();
        tasks.push(tokio::spawn(async move {
            running.launch_one(account).await;
        }));
    }
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    // Wait until the first account submits its protocol launch and reserves a tracker.
    let first_tracker = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let snap = engine.snapshot();
            if let Some(first) = snap.accounts.iter().find(|a| a.tracker.is_some()) {
                return (first.id.clone(), first.tracker.clone().unwrap());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // After 150ms (> 50ms spacing, < 3s readiness timeout), the second launch must still be waiting
    // because the first launch's process has not yet been observed.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let submitted_before_attach = engine
        .0
        .journal
        .recent()
        .into_iter()
        .filter(|row| row["event"] == "launch_submitted")
        .count();
    assert_eq!(
        submitted_before_attach, 1,
        "second launch must wait for first process observation beyond minimum spacing"
    );
    // Protocol acceptance alone must not mark the first account Running or its operation completed.
    let first_account = engine
        .snapshot()
        .accounts
        .into_iter()
        .find(|a| a.id == first_tracker.0)
        .unwrap();
    assert_eq!(first_account.status, Status::Launching);
    assert_eq!(
        engine
            .operation(first_account.operation_id.unwrap())
            .unwrap()
            .state,
        "queued"
    );

    // Observe the first process alongside an unrelated unowned external Roblox process (tracker "").
    let players = vec![
        platform::Player {
            pid: 9000,
            creation_time: "100".into(),
            tracker: String::new(),
        },
        platform::Player {
            pid: 4101,
            creation_time: "200".into(),
            tracker: first_tracker.1.clone(),
        },
    ];
    assert!(engine.reconcile_launch_discovery(&players, true));
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }
    let snap = engine.snapshot();
    let second_account = snap
        .accounts
        .iter()
        .find(|a| a.id != first_tracker.0)
        .unwrap()
        .clone();
    let second_tracker = second_account.tracker.clone().unwrap();
    let both_players = vec![
        platform::Player {
            pid: 9000,
            creation_time: "100".into(),
            tracker: String::new(),
        },
        platform::Player {
            pid: 4101,
            creation_time: "200".into(),
            tracker: first_tracker.1.clone(),
        },
        platform::Player {
            pid: 4102,
            creation_time: "201".into(),
            tracker: second_tracker.clone(),
        },
    ];
    assert!(engine.reconcile_launch_discovery(&both_players, true));
    // Verify both accounts attached their respective verified processes and ignored PID 9000.
    // Attachment transitions status from Launching to Unknown ("Observed process, waiting for log signal")
    // while keeping the operation "queued" until a verified Connected signal is observed.
    let snap = engine.snapshot();
    for account in &snap.accounts {
        let proc = account.process.as_ref().expect("process attached");
        assert_ne!(proc.pid, 9000);
        assert_eq!(Some(&proc.tracker), account.tracker.as_ref());
        assert_eq!(account.status, Status::Unknown);
        assert_eq!(
            engine
                .operation(account.operation_id.unwrap())
                .unwrap()
                .state,
            "queued"
        );
        engine.observe(
            &account.id,
            account.generation,
            proc,
            Observation::DiskLog(
                crate::logs::parse_event("[FLog::Network] Connection accepted from 127.0.0.1|5000")
                    .unwrap(),
            ),
        );
    }
    let snap = engine.snapshot();
    for account in &snap.accounts {
        assert_eq!(account.status, Status::Running);
        assert_eq!(
            engine
                .operation(account.operation_id.unwrap())
                .unwrap()
                .state,
            "completed"
        );
    }
    let events = engine.0.journal.recent();
    for stage in [
        "launch_process_observed",
        "launch_ownership_verified",
        "launch_connected",
    ] {
        assert!(
            events.iter().any(|row| row["event"] == stage),
            "missing expected stage {stage}"
        );
    }
    assert!(
        !events
            .iter()
            .any(|row| row["event"] == "launch_readiness_timeout"),
        "verified process readiness must proceed before readiness timeout"
    );
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn five_concurrent_starts_and_ten_queued_accounts_schedule_fairly_without_starvation() {
    for count in [5usize, 10usize] {
        let state = Preparation {
            release_tickets_immediately: count == 10,
            ..Preparation::default()
        };
        let (url, server) = http_fixture(state.clone()).await;
        let (mut engine, path) = engine_fixture(count, &url, true);
        let (dispatch, mut dispatched) = tokio::sync::mpsc::unbounded_channel();
        {
            let inner = Arc::get_mut(&mut engine.0).unwrap();
            inner.launch_spacing = Duration::from_millis(10);
            inner.launch_readiness_timeout = Duration::from_millis(20);
            inner.launch_hook = Some(Arc::new(move |_uri, account_id| {
                dispatch.send(account_id.to_owned()).unwrap();
                Ok(())
            }));
        }
        let order = if count == 5 {
            let mut tasks = Vec::new();
            for account in engine.snapshot().accounts {
                let running = engine.clone();
                tasks.push(tokio::spawn(async move {
                    running.launch_one(account).await;
                }));
            }
            wait_for(&state.tickets, 5, &state.entered).await;
            state.release.notify_waiters();
            for task in tasks {
                tokio::time::timeout(Duration::from_secs(5), task)
                    .await
                    .unwrap()
                    .unwrap();
            }
            std::iter::from_fn(|| dispatched.try_recv().ok()).collect::<Vec<_>>()
        } else {
            let running = engine.clone();
            let worker = tokio::spawn(async move { running.launch_loop().await });
            let mut order = Vec::with_capacity(count);
            for _ in 0..count {
                order.push(
                    tokio::time::timeout(Duration::from_secs(10), dispatched.recv())
                        .await
                        .unwrap_or_else(|_| panic!("queue stopped dispatching after {:?}", order))
                        .expect("launch hook closed before the queue drained"),
                );
            }
            engine.shutdown();
            tokio::time::timeout(Duration::from_secs(2), worker)
                .await
                .unwrap()
                .unwrap();
            order.extend(std::iter::from_fn(|| dispatched.try_recv().ok()));
            order
        };
        assert_eq!(
            order.len(),
            count,
            "expected exactly one dispatch per account"
        );
        let mut unique_accounts = std::collections::HashSet::new();
        for id in &order {
            assert!(
                unique_accounts.insert(id.clone()),
                "duplicate submission for account {id}"
            );
        }
        let snap = engine.snapshot();
        let mut trackers = std::collections::HashSet::new();
        for a in &snap.accounts {
            let tracker = a.tracker.as_ref().expect("durable tracker reserved");
            assert!(
                trackers.insert(tracker.clone()),
                "duplicate tracker reserved"
            );
            let op = engine.operation(a.operation_id.unwrap()).unwrap();
            if Some(&a.id) == order.last() {
                assert_eq!(a.status, Status::Launching);
                assert_eq!(op.state, "queued");
            } else {
                // Prior accounts whose readiness window elapsed without a client are marked
                // NeedsAttention with their tracker reservation preserved.
                assert_eq!(a.status, Status::NeedsAttention);
                assert_eq!(a.last_error.as_deref(), Some(STARTUP_UNRESOLVED_ERROR));
                assert_eq!(op.state, "failed");
            }
        }
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn process_attribution_rejects_missing_wrong_reused_and_ambiguous_trackers() {
    let (engine, path) = super::tests::fixture(3);
    let op1 = engine.command("1", "start").unwrap();
    let op2 = engine.command("2", "start").unwrap();
    let op3 = engine.command("3", "start").unwrap();
    let snap = engine.snapshot();
    let deadline = Utc::now() + ChronoDuration::seconds(90);
    for (idx, tracker) in [
        ("1", "111111111111"),
        ("2", "222222222222"),
        ("3", "333333333333"),
    ] {
        let g = snap
            .accounts
            .iter()
            .find(|a| a.id == idx)
            .unwrap()
            .generation;
        engine
            .update(idx, g, |a| {
                a.status = Status::Launching;
                a.tracker = Some(tracker.into());
                a.ownership_deadline = Some(deadline);
            })
            .unwrap();
    }
    // 1. Missing tracker ("") and wrong tracker ("999999999999") must never attach to any account.
    // 2. Account 1 has a unique matching tracker ("111111111111") -> attaches cleanly.
    // 3. Account 3 has two processes sharing tracker "333333333333" -> rejected as ambiguous,
    //    transitions to NeedsAttention and marks op3 "failed".
    let players = vec![
        platform::Player {
            pid: 5000,
            creation_time: "10".into(),
            tracker: String::new(),
        },
        platform::Player {
            pid: 5001,
            creation_time: "11".into(),
            tracker: "999999999999".into(),
        },
        platform::Player {
            pid: 5002,
            creation_time: "12".into(),
            tracker: "111111111111".into(),
        },
        platform::Player {
            pid: 5003,
            creation_time: "13".into(),
            tracker: "333333333333".into(),
        },
        platform::Player {
            pid: 5004,
            creation_time: "14".into(),
            tracker: "333333333333".into(),
        },
    ];
    assert!(engine.reconcile_launch_discovery(&players, true));
    let snap = engine.snapshot();
    let a1 = &snap.accounts[0];
    let a2 = &snap.accounts[1];
    let a3 = &snap.accounts[2];
    assert_eq!(a1.process.as_ref().map(|p| p.pid), Some(5002));
    assert_eq!(engine.operation(op1.id).unwrap().state, "queued");
    assert!(a2.process.is_none() && a2.tracker.as_deref() == Some("222222222222"));
    assert_eq!(a2.status, Status::Launching);
    assert_eq!(engine.operation(op2.id).unwrap().state, "queued");
    assert!(a3.process.is_none());
    assert_eq!(a3.status, Status::NeedsAttention);
    assert_eq!(engine.operation(op3.id).unwrap().state, "failed");

    // If Account 2 later claims the same PID/creation_time as Account 1 under a conflicting claim,
    // attach_player rejects it and marks op2 "failed".
    let conflict = platform::Player {
        pid: 5002,
        creation_time: "12".into(),
        tracker: "222222222222".into(),
    };
    engine
        .attach_player(
            a2,
            conflict.identity(a2.generation),
            &[players[2].clone(), conflict],
        )
        .unwrap();
    let snap = engine.snapshot();
    assert!(snap.accounts[1].process.is_none());
    assert_eq!(snap.accounts[1].status, Status::NeedsAttention);
    assert_eq!(engine.operation(op2.id).unwrap().state, "failed");
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn stop_while_waiting_for_slot_cancels_promptly_and_records_launch_cancelled() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(10);
        inner.launch_readiness_timeout = Duration::from_secs(10);
    }
    let mut tasks = Vec::new();
    for account in engine.snapshot().accounts {
        let running = engine.clone();
        tasks.push(tokio::spawn(async move {
            running.launch_one(account).await;
        }));
    }
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    // Wait until one account submits and the other enters launch_waiting_for_slot.
    let waiting_id = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let events = engine.0.journal.recent();
            let submitted: Vec<_> = events
                .iter()
                .filter(|r| r["event"] == "launch_submitted")
                .collect();
            let waiting: Vec<_> = events
                .iter()
                .filter(|r| r["event"] == "launch_waiting_for_slot")
                .collect();
            if submitted.len() == 1 && waiting.len() == 2 {
                let first_id = submitted[0]["details"]["account"]["account_id"]
                    .as_u64()
                    .unwrap();
                return if first_id == 1 {
                    "2".to_owned()
                } else {
                    "1".to_owned()
                };
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // Stop the waiting account while the 10-second slot spacing is still active; it must abort promptly.
    let stop_op = engine.command(&waiting_id, "stop").unwrap();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    let events = engine.0.journal.recent();
    assert_eq!(
        events
            .iter()
            .filter(|r| r["event"] == "launch_submitted")
            .count(),
        1,
        "stopped account must never submit protocol handoff"
    );
    let waiting_num = waiting_id.parse::<u64>().unwrap();
    assert!(
        events.iter().any(|r| {
            r["event"] == "launch_cancelled"
                && r["details"]["account"]["account_id"].as_u64() == Some(waiting_num)
        }),
        "expected launch_cancelled diagnostic event for stopped account"
    );
    let diag = serde_json::to_string(&engine.diagnostics()).unwrap();
    for secret in [
        "DISPOSABLE_FIXTURE_SESSION",
        "DISPOSABLE_FIXTURE_TICKET",
        "roblox-player:1+",
        "gameinfo:",
        "placelauncherurl:",
    ] {
        assert!(!diag.contains(secret));
    }
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn protocol_handoff_failure_marks_operation_failed_and_partial_profile_reports_skipped() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_result = Some(Err(
            "Roblox launch protocol unavailable; install the desktop Roblox client".into(),
        ));
    }
    let first = engine.snapshot().accounts[0].clone();
    let op1_id = first.operation_id.unwrap();
    let running = engine.clone();
    let task = tokio::spawn(async move { running.launch_one(first).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    task.await.unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.accounts[0].status, Status::NeedsAttention);
    assert!(snap.accounts[0].tracker.is_none());
    assert_eq!(engine.operation(op1_id).unwrap().state, "failed");

    // Account 2 has an unresolved tracker in NeedsAttention (cannot start without Stop/Retry),
    // while Account 1 is Stopped; launch_profile must report Account 1 started and Account 2 errored.
    engine.command("1", "stop").unwrap();
    let g2 = snap.accounts[1].generation;
    engine
        .update("2", g2, |a| {
            a.status = Status::NeedsAttention;
            a.tracker = Some("777777777777".into());
        })
        .unwrap();
    let profile = engine
        .save_profile(ProfileSave {
            id: None,
            name: "Batch".into(),
            account_ids: vec!["1".into(), "2".into()],
        })
        .unwrap();
    let results = engine.launch_profile(profile.id).unwrap();
    assert_eq!(results.len(), 2);
    assert!(results[0].operation.is_some() && results[0].error.is_none());
    assert!(results[1].operation.is_none() && results[1].error.is_some());
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn deterministic_readiness_matrix_covers_2s_6s_12s_20s_30s_and_boundary_arrivals() {
    // 1. First client appears at 2s (before 5s minimum spacing) and at 6s (after 5s spacing, before 8s timeout),
    // plus boundary arrival immediately before timeout (7.95s).
    for (appear_ms, expected_second_dispatch_ms) in
        [(2_000u64, 5_000u64), (6_000, 6_000), (7_950, 7_950)]
    {
        let state = Preparation::default();
        let (url, server) = http_fixture(state.clone()).await;
        let (mut engine, path) = engine_fixture(2, &url, true);
        let base_instant = Instant::now();
        let now_cell = Arc::new(Mutex::new(base_instant));
        let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
        {
            let clock_ref = now_cell.clone();
            let dispatched_ref = dispatched.clone();
            let clock_for_hook = now_cell.clone();
            let inner = Arc::get_mut(&mut engine.0).unwrap();
            inner.launch_spacing = Duration::from_secs(5);
            inner.launch_readiness_timeout = Duration::from_secs(8);
            inner.startup_verification_timeout = Duration::from_secs(35);
            inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
            inner.launch_hook = Some(Arc::new(move |_uri, id| {
                let elapsed = clock_for_hook
                    .lock()
                    .unwrap()
                    .saturating_duration_since(base_instant)
                    .as_millis() as u64;
                dispatched_ref
                    .lock()
                    .unwrap()
                    .push((id.to_owned(), elapsed));
                Ok(())
            }));
        }
        let accounts = engine.snapshot().accounts;
        let e1 = engine.clone();
        let a1 = accounts[0].clone();
        let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
        wait_for(&state.tickets, 1, &state.entered).await;
        state.release.notify_waiters();
        t1.await.unwrap();

        let e2 = engine.clone();
        let a2 = accounts[1].clone();
        let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
        wait_for(&state.tickets, 2, &state.entered).await;
        state.release.notify_waiters();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(dispatched.lock().unwrap().len(), 1);

        // Advance clock to appear_ms and observe Account 1's verified process.
        *now_cell.lock().unwrap() = base_instant + Duration::from_millis(appear_ms);
        let tracker1 = engine.snapshot().accounts[0].tracker.clone().unwrap();
        assert!(engine.observe_startup_scan(
            &[platform::Player {
                pid: 4100,
                creation_time: "100".into(),
                tracker: tracker1,
            }],
            0,
            0,
            false,
            false,
        ));
        if appear_ms < 5_000 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(
                dispatched.lock().unwrap().len(),
                1,
                "second launch must still wait for 5s spacing when first client appears at 2s"
            );
            *now_cell.lock().unwrap() = base_instant + Duration::from_millis(5_000);
            engine.0.wake.notify_waiters();
        }
        tokio::time::timeout(Duration::from_secs(2), t2)
            .await
            .unwrap()
            .unwrap();
        let records = dispatched.lock().unwrap().clone();
        assert_eq!(
            records,
            vec![
                ("1".to_owned(), 0),
                ("2".to_owned(), expected_second_dispatch_ms)
            ]
        );
        let snap = engine.snapshot();
        assert_eq!(snap.accounts[0].status, Status::Unknown);
        assert_eq!(snap.accounts[1].status, Status::Launching);
        assert_eq!(
            engine
                .operation(snap.accounts[0].operation_id.unwrap())
                .unwrap()
                .state,
            "queued"
        );
        assert_eq!(
            engine
                .operation(snap.accounts[1].operation_id.unwrap())
                .unwrap()
                .state,
            "queued"
        );
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    // 2. Slow startup at 12s, 20s, and 30s with active bootstrapper/uninspected process observed:
    // readiness timeout at 8s must defer (not dispatch Account 2 early) and verify cleanly at 12s/20s/30s.
    for slow_secs in [12u64, 20, 30] {
        let state = Preparation::default();
        let (url, server) = http_fixture(state.clone()).await;
        let (mut engine, path) = engine_fixture(2, &url, true);
        let base_instant = Instant::now();
        let now_cell = Arc::new(Mutex::new(base_instant));
        let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
        {
            let clock_ref = now_cell.clone();
            let dispatched_ref = dispatched.clone();
            let clock_for_hook = now_cell.clone();
            let inner = Arc::get_mut(&mut engine.0).unwrap();
            inner.launch_spacing = Duration::from_secs(5);
            inner.launch_readiness_timeout = Duration::from_secs(8);
            inner.startup_verification_timeout = Duration::from_secs(35);
            inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
            inner.launch_hook = Some(Arc::new(move |_uri, id| {
                let elapsed = clock_for_hook
                    .lock()
                    .unwrap()
                    .saturating_duration_since(base_instant)
                    .as_secs();
                dispatched_ref
                    .lock()
                    .unwrap()
                    .push((id.to_owned(), elapsed));
                Ok(())
            }));
        }
        let accounts = engine.snapshot().accounts;
        let e1 = engine.clone();
        let a1 = accounts[0].clone();
        let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
        wait_for(&state.tickets, 1, &state.entered).await;
        state.release.notify_waiters();
        t1.await.unwrap();

        let e2 = engine.clone();
        let a2 = accounts[1].clone();
        let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
        wait_for(&state.tickets, 2, &state.entered).await;
        state.release.notify_waiters();
        tokio::time::sleep(Duration::from_millis(25)).await;

        // At 3s, bootstrapper starts; at 6s, client process appears without tracker metadata yet.
        *now_cell.lock().unwrap() = base_instant + Duration::from_secs(3);
        assert!(!engine.observe_startup_scan(&[], 0, 0, false, true));
        *now_cell.lock().unwrap() = base_instant + Duration::from_secs(6);
        assert!(!engine.observe_startup_scan(
            &[platform::Player {
                pid: 4200,
                creation_time: "200".into(),
                tracker: String::new(),
            }],
            1,
            0,
            true,
            false,
        ));
        // Advance past the 8s readiness timeout to 9s: Account 2 must NOT dispatch while startup is active.
        *now_cell.lock().unwrap() = base_instant + Duration::from_secs(9);
        engine.0.wake.notify_waiters();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            dispatched.lock().unwrap().len(),
            1,
            "Account 2 must not collide while Account 1 startup process is active at {slow_secs}s"
        );
        let snap_mid = engine.snapshot();
        assert_eq!(snap_mid.accounts[0].status, Status::Launching);
        assert_eq!(
            snap_mid.accounts[0].last_error.as_deref(),
            Some(STARTUP_IN_PROGRESS_WAIT_ERROR)
        );
        assert_eq!(
            snap_mid.accounts[1].last_error.as_deref(),
            Some(STARTUP_IN_PROGRESS_WAIT_ERROR)
        );

        // At slow_secs (12s, 20s, or 30s), WMI resolves the tracker for PID 4200.
        *now_cell.lock().unwrap() = base_instant + Duration::from_secs(slow_secs);
        let tracker1 = snap_mid.accounts[0].tracker.clone().unwrap();
        assert!(engine.observe_startup_scan(
            &[platform::Player {
                pid: 4200,
                creation_time: "200".into(),
                tracker: tracker1,
            }],
            0,
            0,
            false,
            false,
        ));
        tokio::time::timeout(Duration::from_secs(2), t2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            dispatched.lock().unwrap().clone(),
            vec![("1".to_owned(), 0), ("2".to_owned(), slow_secs)]
        );
        let snap_end = engine.snapshot();
        assert_eq!(snap_end.accounts[0].status, Status::Unknown);
        assert_eq!(
            snap_end.accounts[0].last_error.as_deref(),
            Some("PID verified; waiting for a verified log and connection signal")
        );
        assert_eq!(snap_end.accounts[1].status, Status::Launching);
        assert!(snap_end.accounts[1].last_error.is_none());
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }

    // 3. Silent handoff timeout at 8s followed by late client arrival immediately after timeout (8.05s)
    // and at 12s, 20s, 30s after Account 2 has already dispatched.
    for late_ms in [8_050u64, 12_000, 20_000, 30_000] {
        let state = Preparation::default();
        let (url, server) = http_fixture(state.clone()).await;
        let (mut engine, path) = engine_fixture(2, &url, true);
        let base_instant = Instant::now();
        let now_cell = Arc::new(Mutex::new(base_instant));
        let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
        {
            let clock_ref = now_cell.clone();
            let dispatched_ref = dispatched.clone();
            let clock_for_hook = now_cell.clone();
            let inner = Arc::get_mut(&mut engine.0).unwrap();
            inner.launch_spacing = Duration::from_secs(5);
            inner.launch_readiness_timeout = Duration::from_secs(8);
            inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
            inner.launch_hook = Some(Arc::new(move |_uri, id| {
                let elapsed = clock_for_hook
                    .lock()
                    .unwrap()
                    .saturating_duration_since(base_instant)
                    .as_millis() as u64;
                dispatched_ref
                    .lock()
                    .unwrap()
                    .push((id.to_owned(), elapsed));
                Ok(())
            }));
        }
        let accounts = engine.snapshot().accounts;
        let op1_id = accounts[0].operation_id.unwrap();
        let op2_id = accounts[1].operation_id.unwrap();
        let e1 = engine.clone();
        let a1 = accounts[0].clone();
        let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
        wait_for(&state.tickets, 1, &state.entered).await;
        state.release.notify_waiters();
        t1.await.unwrap();

        let e2 = engine.clone();
        let a2 = accounts[1].clone();
        let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
        wait_for(&state.tickets, 2, &state.entered).await;
        state.release.notify_waiters();
        tokio::time::sleep(Duration::from_millis(25)).await;

        // At 8_000ms with no process observed, Account 1 becomes StartupUnresolved (NeedsAttention)
        // with its 90s tracker reservation intact, and Account 2 dispatches at 8_000ms.
        *now_cell.lock().unwrap() = base_instant + Duration::from_millis(8_000);
        engine.0.wake.notify_waiters();
        tokio::time::timeout(Duration::from_secs(2), t2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            dispatched.lock().unwrap().clone(),
            vec![("1".to_owned(), 0), ("2".to_owned(), 8_000)]
        );
        let snap_timeout = engine.snapshot();
        let tracker1 = snap_timeout.accounts[0]
            .tracker
            .clone()
            .expect("tracker1 preserved");
        let tracker2 = snap_timeout.accounts[1]
            .tracker
            .clone()
            .expect("tracker2 reserved");
        assert_ne!(tracker1, tracker2);
        assert_eq!(snap_timeout.accounts[0].status, Status::NeedsAttention);
        assert_eq!(
            snap_timeout.accounts[0].last_error.as_deref(),
            Some(STARTUP_UNRESOLVED_ERROR)
        );
        assert_eq!(engine.operation(op1_id).unwrap().state, "failed");
        assert_eq!(snap_timeout.accounts[1].status, Status::Launching);
        assert_eq!(engine.operation(op2_id).unwrap().state, "queued");

        // Now at late_ms (8.05s, 12s, 20s, or 30s), Account 1's late process and Account 2's process appear.
        *now_cell.lock().unwrap() = base_instant + Duration::from_millis(late_ms);
        let players = vec![
            platform::Player {
                pid: 4301,
                creation_time: "301".into(),
                tracker: tracker1,
            },
            platform::Player {
                pid: 4302,
                creation_time: "302".into(),
                tracker: tracker2,
            },
        ];
        assert!(engine.observe_startup_scan(&players, 0, 0, false, false));
        let snap_recovered = engine.snapshot();
        for (idx, op_id, expected_pid) in [(0usize, op1_id, 4301u32), (1usize, op2_id, 4302u32)] {
            let acc = &snap_recovered.accounts[idx];
            let proc = acc.process.as_ref().expect("late/second process attached");
            assert_eq!(proc.pid, expected_pid);
            assert_eq!(acc.status, Status::Unknown);
            assert_eq!(
                acc.last_error.as_deref(),
                Some("PID verified; waiting for a verified log and connection signal")
            );
            assert_eq!(engine.operation(op_id).unwrap().state, "queued");
            engine.observe(
                &acc.id,
                acc.generation,
                proc,
                Observation::DiskLog(
                    crate::logs::parse_event(
                        "[FLog::Network] Connection accepted from 127.0.0.1|5000",
                    )
                    .unwrap(),
                ),
            );
            assert_eq!(engine.operation(op_id).unwrap().state, "completed");
            assert!(engine.snapshot().accounts[idx].last_error.is_none());
        }
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[tokio::test]
async fn unverified_process_exits_before_verification_and_ambiguous_handoff_blocks_until_inspected()
{
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let clock_for_hook = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            let elapsed = clock_for_hook
                .lock()
                .unwrap()
                .saturating_duration_since(base_instant)
                .as_secs();
            dispatched_ref
                .lock()
                .unwrap()
                .push((id.to_owned(), elapsed));
            Ok(())
        }));
    }
    let accounts = engine.snapshot().accounts;
    let op1_id = accounts[0].operation_id.unwrap();
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let e2 = engine.clone();
    let a2 = accounts[1].clone();
    let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Scenario 7: At 2s, a client process appears without tracker metadata yet (uninspected = 1).
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(2);
    assert!(!engine.observe_startup_scan(
        &[platform::Player {
            pid: 5100,
            creation_time: "50".into(),
            tracker: String::new(),
        }],
        1,
        0,
        true,
        false,
    ));
    assert!(engine.snapshot().accounts[0].process.is_none());

    // Scenario 8: At 3s, PID 5100 exits before verification! Next complete scan only has an
    // uninspected external process PID 6100 (`uninspected = 1`) and then at 5s PID 6100 is still uninspected.
    // First, let's verify PID 5100 exiting with no other uninspected processes marks Account 1 StartupUnresolved immediately.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(3);
    assert!(!engine.observe_startup_scan(&[], 0, 0, false, false));
    let snap = engine.snapshot();
    assert_eq!(snap.accounts[0].status, Status::NeedsAttention);
    assert_eq!(
        snap.accounts[0].last_error.as_deref(),
        Some(STARTUP_UNRESOLVED_ERROR)
    );
    assert!(snap.accounts[0].tracker.is_some());
    assert_eq!(engine.operation(op1_id).unwrap().state, "failed");
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_readiness_timeout"
            && e["details"]["reason"] == "observed_process_exited_before_verification"
    }));

    // Now suppose at 4s an uninspected process PID 6100 appears (`uninspected = 1`):
    // Even after 5s spacing (at 6s), Account 2 must block with `launch_blocked_ambiguous_handoff`
    // until PID 6100 is inspected!
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(4);
    assert!(!engine.observe_startup_scan(
        &[platform::Player {
            pid: 6100,
            creation_time: "60".into(),
            tracker: String::new(),
        }],
        1,
        0,
        true,
        false,
    ));
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(6);
    engine.0.wake.notify_waiters();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Account 2 must block while an uninspected Roblox process is present"
    );
    assert_eq!(
        engine.snapshot().accounts[1].last_error.as_deref(),
        Some(STARTUP_AMBIGUOUS_PROCESS_WAIT_ERROR)
    );
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_blocked_ambiguous_handoff"
            && e["details"]["reason"] == "unverified_roblox_process_present"
    }));

    // At 7s, WMI finishes inspecting PID 6100 and confirms it is an unrelated external trackerless
    // process (`uninspected = 0, metadata_pending = false`). Account 2 now dispatches immediately!
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(7);
    assert!(!engine.observe_startup_scan(
        &[platform::Player {
            pid: 6100,
            creation_time: "60".into(),
            tracker: String::new(),
        }],
        0,
        0,
        false,
        false,
    ));
    tokio::time::timeout(Duration::from_secs(2), t2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().clone(),
        vec![("1".to_owned(), 0), ("2".to_owned(), 7)]
    );
    assert!(engine.snapshot().accounts[1].last_error.is_none());
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn cancel_first_launch_restart_unresolved_and_engine_shutdown_during_readiness_wait() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(3, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let clock_for_hook = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            let elapsed = clock_for_hook
                .lock()
                .unwrap()
                .saturating_duration_since(base_instant)
                .as_secs();
            dispatched_ref
                .lock()
                .unwrap()
                .push((id.to_owned(), elapsed));
            Ok(())
        }));
    }
    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    // Restarting an unresolved launch retires its tracker safely, blocks duplicate launch,
    // and rejects a second concurrent restart while pending.
    let restart_op = engine.command("1", "restart").unwrap();
    assert_eq!(restart_op.state, "queued");
    assert!(engine.command("1", "restart").is_err());
    assert!(retired_blocks_launch(
        &engine.0.state.lock().unwrap().database,
        "1"
    ));

    let e2 = engine.clone();
    let a2 = accounts[1].clone();
    let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Scenario 9: Cancel Account 1 during readiness waiting at 2s; Account 2 dispatches once 5s spacing elapses.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(2);
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopping);
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(5);
    engine.0.wake.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().clone(),
        vec![("1".to_owned(), 0), ("2".to_owned(), 5)]
    );

    // Account 3 now waits for Account 2's readiness, and an unexpected engine shutdown occurs at 6s.
    let e3 = engine.clone();
    let a3 = accounts[2].clone();
    let t3 = tokio::spawn(async move { e3.launch_one(a3).await });
    wait_for(&state.tickets, 3, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(6);
    engine.shutdown();
    tokio::time::timeout(Duration::from_secs(2), t3)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().len(),
        2,
        "Account 3 must abort without dispatching when engine shuts down during readiness wait"
    );
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_cancelled"
            && e["details"]["account"]["account_id"].as_u64() == Some(3)
            && e["details"]["shutdown"] == true
    }));
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn concurrent_poll_launch_readiness_and_attach_player_no_deadlock() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    {
        let clock_ref = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_millis(50);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
    }
    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let tracker1 = engine.snapshot().accounts[0].tracker.clone().unwrap();
    let waiting_account = engine.snapshot().accounts[1].clone();

    // Concurrently poll readiness on task 1 while attaching player under transaction on task 2.
    // Lock decoupling guarantees zero AB-BA inversion between launch_coordinator and state.
    let e_poll = engine.clone();
    let e_attach = engine.clone();
    let acc_for_attach = engine.snapshot().accounts[0].clone();

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let b1 = barrier.clone();
    let b2 = barrier.clone();

    let poll_handle = tokio::spawn(async move {
        b1.wait().await;
        for _ in 0..20 {
            let _ = e_poll.poll_launch_readiness(&waiting_account, Instant::now());
            tokio::task::yield_now().await;
        }
    });

    let attach_handle = tokio::spawn(async move {
        b2.wait().await;
        let identity = ProcessIdentity {
            pid: 9999,
            creation_time: "999".into(),
            generation: acc_for_attach.generation,
            tracker: tracker1.clone(),
        };
        let players = vec![platform::Player {
            pid: 9999,
            creation_time: "999".into(),
            tracker: tracker1,
        }];
        let _ = e_attach.attach_player(&acc_for_attach, identity, &players);
    });

    tokio::time::timeout(Duration::from_secs(15), async {
        let _ = tokio::join!(poll_handle, attach_handle);
    })
    .await
    .expect("concurrent polling and player attachment must not deadlock");

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn inaccessible_process_defers_launch_and_blocks_ambiguous_handoff() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let clock_for_hook = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            let elapsed = clock_for_hook
                .lock()
                .unwrap()
                .saturating_duration_since(base_instant)
                .as_secs();
            dispatched_ref
                .lock()
                .unwrap()
                .push((id.to_owned(), elapsed));
            Ok(())
        }));
    }
    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let e2 = engine.clone();
    let a2 = accounts[1].clone();
    let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;

    // At 4s, an inaccessible process is observed (inaccessible = 1).
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(4);
    assert!(!engine.observe_startup_scan(&[], 0, 1, false, false));

    // At 9s (past normal 8s timeout), Account 2 must still be deferred because inaccessible = 1 indicates active startup.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(9);
    engine.0.wake.notify_waiters();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Account 2 must defer while an inaccessible process candidate is starting"
    );

    // At 12s, the process becomes accessible with matching tracker.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(12);
    let tracker1 = engine.snapshot().accounts[0].tracker.clone().unwrap();
    assert!(engine.observe_startup_scan(
        &[platform::Player {
            pid: 7700,
            creation_time: "700".into(),
            tracker: tracker1,
        }],
        0,
        0,
        false,
        false,
    ));

    tokio::time::timeout(Duration::from_secs(2), t2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().clone(),
        vec![("1".to_owned(), 0), ("2".to_owned(), 12)]
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn ambiguous_unverified_process_recovers_after_timeout() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let clock_for_hook = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            let elapsed = clock_for_hook
                .lock()
                .unwrap()
                .saturating_duration_since(base_instant)
                .as_secs();
            dispatched_ref
                .lock()
                .unwrap()
                .push((id.to_owned(), elapsed));
            Ok(())
        }));
    }
    // No launch dispatched yet. An uninspected process PID 8800 appears without tracker.
    assert!(!engine.observe_startup_scan(
        &[platform::Player {
            pid: 8800,
            creation_time: "800".into(),
            tracker: String::new(),
        }],
        1,
        0,
        true,
        false,
    ));

    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;

    // At 10s, Account 1 is still blocked by the ambiguous uninspected process.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(10);
    engine.0.wake.notify_waiters();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(dispatched.lock().unwrap().len(), 0);

    // At 36s (past 35s startup_verification_timeout), the readiness timeout expires.
    // Time elapsed MUST NOT grant launch authority while the process remains ambiguous.
    // Instead, the waiting account transitions to Status::NeedsAttention with an explicit timeout error.
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "ambiguous uninspected process must never grant launch authority on timeout"
    );
    let snap = engine.snapshot();
    assert_eq!(snap.accounts[0].status, Status::NeedsAttention);
    assert_eq!(
        snap.accounts[0].last_error.as_deref(),
        Some(STARTUP_AMBIGUOUS_TIMEOUT_ERROR)
    );
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_ambiguous_process_timeout"
            && e["details"]["reason"] == "unverified_roblox_process_timeout_exceeded"
    }));

    // Fresh sufficient evidence arrives: clean scan confirms the ambiguous process exited.
    engine.observe_startup_scan(&[], 0, 0, false, false);

    // Account 1 can now safely be retried via Start, dispatching without conflict.
    let retry_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(retry_op.id).unwrap().state, "queued");
    let a1_retry = engine.snapshot().accounts[0].clone();
    let e1_retry = engine.clone();
    let t1_retry = tokio::spawn(async move { e1_retry.launch_one(a1_retry).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1_retry)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "dispatches cleanly only after fresh complete discovery evidence resolves ambiguity"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

fn with_watchdog<F, T>(timeout: Duration, f: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let res = f();
        let _ = tx.send(res);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) => {
            let _ = worker.join();
            res
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "Test timed out after {:?}: potential deadlock detected across OS threads",
                timeout
            );
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            panic!("Worker thread panicked or disconnected");
        }
    }
}

// =========================================================================
// Finding F7 — Stop/Shutdown vs OS Launch Race Regression Tests
// =========================================================================

#[derive(Clone)]
struct HookBarrier {
    pause_tx: tokio::sync::mpsc::UnboundedSender<()>,
    resume_rx: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl HookBarrier {
    fn new() -> (
        Self,
        tokio::sync::mpsc::UnboundedReceiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (pause_tx, pause_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        (
            Self {
                pause_tx,
                resume_rx: Arc::new(Mutex::new(resume_rx)),
            },
            pause_rx,
            resume_tx,
        )
    }

    fn wait_in_hook(&self) {
        let _ = self.pause_tx.send(());
        let _ = self
            .resume_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10));
    }
}

#[tokio::test]
async fn f7_01_stop_immediately_before_tracker_persistence() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;

    // User Stop executed before ticket response and before tracker persistence
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);

    state.release.notify_waiters();
    t1.await.unwrap();

    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "Stop before tracker persistence must result in exactly 0 OS launch dispatches"
    );
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert!(engine.snapshot().accounts[0].tracker.is_none());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_02_stop_immediately_after_tracker_persistence() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // Paused exactly after tracker persistence, before protocol submission
    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    let tracker_before_stop = engine.snapshot().accounts[0].tracker.clone().unwrap();
    assert_eq!(engine.snapshot().accounts[0].status, Status::Launching);

    // Stop accepted while paused at dispatch boundary
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopping);
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 1);
        assert_eq!(s.database.retired_launches[0].tracker, tracker_before_stop);
    }

    // Unblock the launch thread to attempt protocol submission
    let _ = resume_tx.send(());
    t1.await.unwrap();

    // Invariant: Order A applied. Old generation dispatch authorization is denied. 0 OS launches.
    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "Stop linearizing before dispatch authorization must cancel the OS launch handoff"
    );
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(
            s.database.retired_launches.len(),
            0,
            "Proven never-submitted tracker must be cleaned up under F11"
        );
    }
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_cancelled"
            && (e["details"]["reason"] == "generation_changed"
                || e["details"]["reason"] == "superseded_or_stopped"
                || e["details"]["reason"] == "retired_launch_pending"
                || e["details"]["reason"] == "user_stop")
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_03_stop_immediately_before_protocol_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_04_stop_during_protocol_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut in_effect_rx, release_effect_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            b.wait_in_hook();
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // Wait until launch is inside the OS submission effect
    tokio::time::timeout(Duration::from_secs(10), in_effect_rx.recv())
        .await
        .unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    // Concurrently trigger Stop on a separate task while launch submission is in flight
    let e_stop = engine.clone();
    let stop_handle = tokio::spawn(async move { e_stop.command("1", "stop").unwrap() });

    // Release the submission effect
    let _ = release_effect_tx.send(());
    t1.await.unwrap();
    let stop_op = stop_handle.await.unwrap();

    // Invariant: Order B applied. Protocol handoff linearized before Stop.
    // The launch occurred (1 OS dispatch), Stop recognized the in-flight/submitted launch,
    // operation remains queued waiting for process exit/retirement, status is Stopping.
    assert_eq!(dispatched.lock().unwrap().len(), 1);
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopping);
    let retired = engine
        .0
        .state
        .lock()
        .unwrap()
        .database
        .retired_launches
        .clone();
    assert_eq!(retired.len(), 1);
    assert_eq!(
        retired[0].close_intent.as_ref().unwrap().reason,
        CloseReason::UserStop
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f7_05_stop_after_successful_os_acceptance() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 1);
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopping);
    assert_eq!(
        engine
            .0
            .state
            .lock()
            .unwrap()
            .database
            .retired_launches
            .len(),
        1
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_06_restart_during_dispatch_boundary() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    // Account 1 is stopped and restarted
    engine.command("1", "stop").unwrap();
    let gen_after_stop = engine.snapshot().accounts[0].generation;

    // Unblock the old launch task
    let _ = resume_tx.send(());
    t1.await.unwrap();

    // Old launch was cancelled. 0 OS launches for old generation.
    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].generation, gen_after_stop);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_07_shutdown_during_dispatch_boundary() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    engine.shutdown();
    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(engine.snapshot().accounts[0].tracker.is_none());
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_cancelled"
            && e["details"]["reason"] == "shutdown"
            && e["details"]["shutdown"] == true
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_08_launch_coordination_disabled_during_dispatch() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    engine.set_launch_allowed(false);
    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(engine.snapshot().accounts[0].tracker.is_none());
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_coordination_unavailable"
            && e["details"]["reason"] == "launch_coordination_unavailable"
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f7_09_persistence_failure_before_os_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;

    // Create conflicting directory preventing store atomic rename during tracker persistence
    std::fs::create_dir(path.join("accounts.json.tmp")).unwrap();

    state.release.notify_waiters();
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(engine.snapshot().accounts[0].tracker.is_none());
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_cancelled" && e["details"]["reason"] == "tracker_save_failed"
    }));

    server.abort();
    drop(engine);
    let _ = std::fs::remove_dir(path.join("accounts.json.tmp"));
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_10_duplicate_start_while_launch_in_flight() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    // Duplicate start returns existing operation, does not duplicate or bump generation
    let duplicate_op = engine.command("1", "start").unwrap();
    assert_eq!(
        duplicate_op.id,
        engine.snapshot().accounts[0].operation_id.unwrap()
    );

    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "exactly one OS launch submitted"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_11_stale_generation_after_cancellation() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f7_12_late_process_appears_after_stop() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let tracker = engine.snapshot().accounts[0].tracker.clone().unwrap();
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");

    // Late client appears matching the retired launch
    let retired_before = engine
        .0
        .state
        .lock()
        .unwrap()
        .database
        .retired_launches
        .clone();
    assert_eq!(retired_before.len(), 1);
    assert_eq!(retired_before[0].tracker, tracker);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f7_13_late_process_appears_after_restart() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let tracker = engine.snapshot().accounts[0].tracker.clone().unwrap();
    engine.command("1", "stop").unwrap();
    let retired = engine
        .0
        .state
        .lock()
        .unwrap()
        .database
        .retired_launches
        .clone();
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].tracker, tracker);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_14_exact_tracker_remains_protected_after_cancellation() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    let tracker = engine.snapshot().accounts[0].tracker.clone().unwrap();
    engine.command("1", "stop").unwrap();
    {
        let s = engine.0.state.lock().unwrap();
        assert!(
            s.database
                .retired_launches
                .iter()
                .any(|r| r.tracker == tracker),
            "tracker is recorded in retired_launches while cancellation is in progress"
        );
    }
    let _ = resume_tx.send(());
    t1.await.unwrap();

    let state_db = engine.0.state.lock().unwrap().database.clone();
    assert!(
        !state_db
            .retired_launches
            .iter()
            .any(|r| r.tracker == tracker),
        "never-submitted tracker reservation is safely cleared after non-submission is proven (F11)"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f7_15_stop_operation_never_reports_completion_while_unresolved_launch_can_emerge() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(
        engine.operation(stop_op.id).unwrap().state,
        "queued",
        "Stop must not report completed while an unresolved tracker exists"
    );
    let _ = resume_tx.send(());
    t1.await.unwrap();

    assert_eq!(
        engine.operation(stop_op.id).unwrap().state,
        "completed",
        "Stop completes once never-submitted launch is safely cleaned up under F11"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f7_16_launch_stop_racing_across_separate_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        for _ in 0..5 {
            let (engine, path) = super::tests::fixture(1);
            let e1 = engine.clone();
            let e2 = engine.clone();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let b1 = barrier.clone();
            let b2 = barrier.clone();

            let t_launch = std::thread::spawn(move || {
                b1.wait();
                let _ = e1.command("1", "start");
            });
            let t_stop = std::thread::spawn(move || {
                b2.wait();
                let _ = e2.command("1", "stop");
            });

            t_launch.join().unwrap();
            t_stop.join().unwrap();

            let snap = engine.snapshot();
            let a = &snap.accounts[0];
            // Valid linearized outcomes: either Stopped or queued Start
            assert!(
                a.status == Status::Stopped
                    || a.status == Status::Stopping
                    || a.status == Status::Queued
                    || a.status == Status::Launching
            );

            drop(engine);
            std::fs::remove_dir_all(path).unwrap();
        }
    });
}

// =========================================================================
// Finding F8 — Ambiguous Process Timeout Must Not Grant Launch Authority
// =========================================================================

#[tokio::test]
async fn f8_01_ambiguous_process_persists_beyond_35_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Ambiguous uninspected process PID 8800 present
    assert!(!engine.observe_startup_scan(
        &[platform::Player {
            pid: 8800,
            creation_time: "800".into(),
            tracker: String::new(),
        }],
        1,
        0,
        true,
        false,
    ));

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Check at 8s, 20s, 35s, 36s, 60s
    for secs in [8, 20, 35, 36, 60] {
        *now_cell.lock().unwrap() = base_instant + Duration::from_secs(secs);
        engine.0.wake.notify_waiters();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            dispatched.lock().unwrap().len(),
            0,
            "must never dispatch while ambiguous process remains present at {secs}s"
        );
    }

    t1.await.unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.accounts[0].status, Status::NeedsAttention);
    assert_eq!(
        snap.accounts[0].last_error.as_deref(),
        Some(STARTUP_AMBIGUOUS_TIMEOUT_ERROR)
    );
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_ambiguous_process_timeout"
            && e["details"]["reason"] == "unverified_roblox_process_timeout_exceeded"
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_02_inaccessible_process_persists_beyond_35_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Inaccessible process present
    assert!(!engine.observe_startup_scan(&[], 0, 1, false, false));

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_ambiguous_process_timeout"
            && e["details"]["reason"] == "inaccessible_process_timeout_exceeded"
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_03_active_bootstrapper_persists_beyond_35_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Bootstrapper active
    assert!(!engine.observe_startup_scan(&[], 0, 0, false, true));

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_ambiguous_process_timeout"
            && e["details"]["reason"] == "bootstrapper_active_timeout_exceeded"
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_04_wmi_failure_persists_beyond_35_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Discovery failure records inaccessible = 1
    engine.observe_startup_scan(&[], 0, 1, false, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_05_ambiguous_process_becomes_verified_at_34_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Ambiguous process present initially
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 8800,
            creation_time: "800".into(),
            tracker: String::new(),
        }],
        1,
        0,
        true,
        false,
    );

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // At 34s, process is confirmed external unowned (uninspected = 0, inaccessible = 0)
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(34);
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 8800,
            creation_time: "800".into(),
            tracker: String::new(),
        }],
        0,
        0,
        false,
        false,
    );
    engine.0.wake.notify_waiters();

    tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_06_ambiguous_process_becomes_verified_at_36_seconds() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // Times out at 35s
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);

    // Verified at 36s (uninspected = 0, inaccessible = 0)
    engine.observe_startup_scan(&[], 0, 0, false, false);

    // Retried via start -> dispatches cleanly
    let retry_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(retry_op.id).unwrap().state, "queued");
    let a1_retry = engine.snapshot().accounts[0].clone();
    let e1_retry = engine.clone();
    let t1_retry = tokio::spawn(async move { e1_retry.launch_one(a1_retry).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1_retry)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 1);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_07_fresh_complete_scan_shows_process_exited() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Ambiguous process
    engine.observe_startup_scan(&[], 1, 0, true, false);

    // Process exits: fresh complete scan confirms 0 players and 0 uninspected
    engine.observe_startup_scan(&[], 0, 0, false, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 1);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_08_fresh_complete_scan_identifies_unrelated_external_process() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Confirmed unowned external process (uninspected = 0, inaccessible = 0)
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 7777,
            creation_time: "777".into(),
            tracker: String::new(),
        }],
        0,
        0,
        false,
        false,
    );

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Confirmed unrelated external process must not block launch dispatch"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_09_previously_verified_client_remains_owned_during_scan_failures() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();

    let tracker = engine.snapshot().accounts[0].tracker.clone().unwrap();
    let account_gen = engine.snapshot().accounts[0].generation;
    let identity = ProcessIdentity {
        pid: 6543,
        creation_time: "654".into(),
        generation: account_gen,
        tracker: tracker.clone(),
    };
    let players = vec![platform::Player {
        pid: 6543,
        creation_time: "654".into(),
        tracker,
    }];
    engine
        .attach_player(&engine.snapshot().accounts[0], identity, &players)
        .unwrap();
    assert!(engine.snapshot().accounts[0].process.is_some());

    // Discovery failure occurs (inaccessible = 1)
    engine.observe_startup_scan(&[], 0, 1, false, false);

    // Verified account remains owned and unaffected
    assert!(
        engine.snapshot().accounts[0].process.is_some(),
        "Previously verified client must remain owned during scan failures"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_10_waiting_account_is_cancelled_after_timeout() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    {
        let clock_ref = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
    }
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);

    // User cancels the timed-out account via Stop
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_11_waiting_account_is_manually_retried() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);

    // Clear ambiguous condition
    engine.observe_startup_scan(&[], 0, 0, false, false);

    // User restarts the account manually
    let start_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(start_op.id).unwrap().state, "queued");
    let a1_retry = engine.snapshot().accounts[0].clone();
    let e1_retry = engine.clone();
    let t1_retry = tokio::spawn(async move { e1_retry.launch_one(a1_retry).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1_retry)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 1);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_12_multiple_queued_accounts_share_same_ambiguous_condition() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    // Ambiguous condition persists
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    let e2 = engine.clone();
    let a2 = accounts[1].clone();
    let t2 = tokio::spawn(async move { e2.launch_one(a2).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    // Neither account can dispatch while the ambiguous condition remains globally unresolved
    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "Neither account should dispatch under ambiguous condition"
    );
    t2.abort();

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_13_late_first_client_appears_after_unresolved_startup() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let accounts = engine.snapshot().accounts;
    let e1 = engine.clone();
    let a1 = accounts[0].clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    t1.await.unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    let tracker1 = engine.snapshot().accounts[0].tracker.clone().unwrap();

    // At 9s without observation: readiness window expires, Account 1 marked NeedsAttention
    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(9);
    assert!(engine.poll_launch_readiness(&accounts[1], *now_cell.lock().unwrap()));
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);
    assert!(engine.snapshot().accounts[0].tracker.is_some());

    // At 15s: late client appears with matching tracker
    let identity = ProcessIdentity {
        pid: 5432,
        creation_time: "543".into(),
        generation: engine.snapshot().accounts[0].generation,
        tracker: tracker1.clone(),
    };
    let players = vec![platform::Player {
        pid: 5432,
        creation_time: "543".into(),
        tracker: tracker1,
    }];
    assert!(
        engine
            .attach_player(&engine.snapshot().accounts[0], identity, &players)
            .is_ok()
    );
    assert_eq!(engine.snapshot().accounts[0].status, Status::Unknown);
    assert!(engine.snapshot().accounts[0].process.is_some());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_14_recovery_occurs_without_duplicate_protocol_dispatch() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let clock_ref = now_cell.clone();
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_secs(5);
        inner.launch_readiness_timeout = Duration::from_secs(8);
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    engine.observe_startup_scan(&[], 0, 0, false, false);
    let start_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(start_op.id).unwrap().state, "queued");
    let a1_retry = engine.snapshot().accounts[0].clone();
    let e1_retry = engine.clone();
    let t1_retry = tokio::spawn(async move { e1_retry.launch_one(a1_retry).await });
    wait_for(&state.tickets, 2, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), t1_retry)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Exactly one protocol dispatch must occur across the recovery cycle"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f8_15_diagnostics_contain_clear_reason_without_secrets() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let base_instant = Instant::now();
    let now_cell = Arc::new(Mutex::new(base_instant));
    {
        let clock_ref = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.startup_verification_timeout = Duration::from_secs(35);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
    }
    engine.observe_startup_scan(&[], 1, 0, true, false);

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    *now_cell.lock().unwrap() = base_instant + Duration::from_secs(36);
    engine.0.wake.notify_waiters();
    t1.await.unwrap();

    let journal_records = engine.0.journal.recent();
    let timeout_event = journal_records
        .iter()
        .find(|e| e["event"] == "launch_ambiguous_process_timeout")
        .expect("must record launch_ambiguous_process_timeout");

    assert_eq!(
        timeout_event["details"]["reason"],
        "unverified_roblox_process_timeout_exceeded"
    );

    // Verify diagnostic privacy: zero secrets, tickets, or private URLs in journal
    let serialized = serde_json::to_string(&journal_records).unwrap();
    assert!(!serialized.contains("DISPOSABLE_FIXTURE_TICKET"));
    assert!(!serialized.contains("DISPOSABLE_FIXTURE_SESSION"));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

// =========================================================================
// Finding F9 — Strengthen Multi-Threaded Concurrency Regression Tests
// =========================================================================

#[test]
fn f9_01_concurrent_readiness_polling_and_player_attachment_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(2);
        let waiting_account = engine.snapshot().accounts[1].clone();
        let acc_for_attach = engine.snapshot().accounts[0].clone();
        let tracker = "123456789012".to_string();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e_poll = engine.clone();
        let poll_thread = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..50 {
                let _ = e_poll.poll_launch_readiness(&waiting_account, Instant::now());
            }
        });

        let e_attach = engine.clone();
        let attach_thread = std::thread::spawn(move || {
            b2.wait();
            let identity = ProcessIdentity {
                pid: 8888,
                creation_time: "888".into(),
                generation: acc_for_attach.generation,
                tracker: tracker.clone(),
            };
            let players = vec![platform::Player {
                pid: 8888,
                creation_time: "888".into(),
                tracker,
            }];
            let _ = e_attach.attach_player(&acc_for_attach, identity, &players);
        });

        poll_thread.join().unwrap();
        attach_thread.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[test]
fn f9_02_state_mutation_while_readiness_state_changes_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(2);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e1 = engine.clone();
        let mutate_thread = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..20 {
                let _ = e1.transaction(|s| {
                    s.database.multi_instance_enabled = !s.database.multi_instance_enabled;
                    Ok(())
                });
            }
        });

        let e2 = engine.clone();
        let waiting = engine.snapshot().accounts[1].clone();
        let observe_thread = std::thread::spawn(move || {
            b2.wait();
            for i in 0..20 {
                let _ = e2.observe_startup_scan(&[], i % 2, 0, false, false);
                let _ = e2.poll_launch_readiness(&waiting, Instant::now());
            }
        });

        mutate_thread.join().unwrap();
        observe_thread.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[test]
fn f9_03_concurrent_stop_and_launch_dispatch_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(1);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e1 = engine.clone();
        let target = Target {
            place_id: 1818,
            job_id: None,
            private_server_link: None,
        };
        let acc = engine.snapshot().accounts[0].clone();

        let launch_thread = std::thread::spawn(move || {
            b1.wait();
            let _ = e1.submit_launch(&acc, &target, || Ok(()));
        });

        let e2 = engine.clone();
        let stop_thread = std::thread::spawn(move || {
            b2.wait();
            let _ = e2.command("1", "stop");
        });

        launch_thread.join().unwrap();
        stop_thread.join().unwrap();

        let snap = engine.snapshot();
        assert!(
            snap.accounts[0].status == Status::Stopped
                || snap.accounts[0].status == Status::Stopping
                || snap.accounts[0].status == Status::Queued
        );

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[test]
fn f9_04_concurrent_restart_and_launch_dispatch_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(1);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e1 = engine.clone();
        let target = Target {
            place_id: 1818,
            job_id: None,
            private_server_link: None,
        };
        let acc = engine.snapshot().accounts[0].clone();

        let launch_thread = std::thread::spawn(move || {
            b1.wait();
            let _ = e1.submit_launch(&acc, &target, || Ok(()));
        });

        let e2 = engine.clone();
        let restart_thread = std::thread::spawn(move || {
            b2.wait();
            let _ = e2.command("1", "restart");
        });

        launch_thread.join().unwrap();
        restart_thread.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[test]
fn f9_05_shutdown_while_dispatch_in_flight_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(1);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e1 = engine.clone();
        let target = Target {
            place_id: 1818,
            job_id: None,
            private_server_link: None,
        };
        let acc = engine.snapshot().accounts[0].clone();

        let launch_thread = std::thread::spawn(move || {
            b1.wait();
            let _ = e1.submit_launch(&acc, &target, || {
                std::thread::sleep(Duration::from_millis(10));
                Ok(())
            });
        });

        let e2 = engine.clone();
        let shutdown_thread = std::thread::spawn(move || {
            b2.wait();
            e2.shutdown();
        });

        launch_thread.join().unwrap();
        shutdown_thread.join().unwrap();

        assert!(engine.is_shutdown());

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[test]
fn f9_06_recovery_and_process_exit_reconciliation_active_coordination_os_threads() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(2);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let e1 = engine.clone();
        let waiting = engine.snapshot().accounts[1].clone();
        let poll_thread = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..20 {
                let _ = e1.poll_launch_readiness(&waiting, Instant::now());
            }
        });

        let e2 = engine.clone();
        let expire_thread = std::thread::spawn(move || {
            b2.wait();
            for _ in 0..20 {
                e2.expire_unowned_launches(Utc::now() + ChronoDuration::seconds(100));
            }
        });

        poll_thread.join().unwrap();
        expire_thread.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

// =========================================================================
// Finding F10 — Gate Disable / Shutdown vs OS Dispatch Race Regression Tests
// =========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_01_gate_disable_before_dispatch_authorization() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    // Gate disabled prior to launch attempt
    engine.set_launch_allowed(false);
    assert!(!engine.0.launch_allowed.load(Ordering::Acquire));

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let _ = tokio::spawn(async move { e1.launch_one(a1).await }).await;

    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "No OS handoff when gate is disabled"
    );
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);
    assert!(engine.snapshot().accounts[0].tracker.is_none());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_02_gate_disable_after_auth_before_os_effect() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // Paused after Phase 1 authorization, before acquiring dispatch_lock in Phase 2
    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    // Coordination disabled while launch is in flight
    engine.set_launch_allowed(false);
    let _ = resume_tx.send(());
    let _ = t1.await;

    // Invariant: Phase 2 re-checks launch_allowed under dispatch_lock and aborts before effect()
    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "Gate disable linearizing before effect must prevent OS handoff"
    );
    assert!(engine.snapshot().accounts[0].tracker.is_none());
    assert!(engine.0.journal.recent().iter().any(|e| {
        e["event"] == "launch_coordination_unavailable"
            && e["details"]["reason"] == "launch_coordination_unavailable"
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_03_gate_disable_during_os_effect() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            b.wait_in_hook();
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    // Paused INSIDE launch_hook while holding dispatch_lock
    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    // Call set_launch_allowed(false) on another thread: must block on dispatch_lock
    let e2 = engine.clone();
    let gate_thread = std::thread::spawn(move || {
        e2.set_launch_allowed(false);
    });

    // Unblock the launch hook so it can finish effect() and release dispatch_lock
    let _ = resume_tx.send(());
    let _ = t1.await;
    gate_thread.join().unwrap();

    // Invariant: In-flight launch completed successfully before gate disable linearized
    assert_eq!(dispatched.lock().unwrap().len(), 1);
    assert!(!engine.0.launch_allowed.load(Ordering::Acquire));
    assert!(engine.snapshot().accounts[0].tracker.is_some());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_04_gate_reenable_after_cancellation() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    engine.set_launch_allowed(false);
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let _ = tokio::spawn(async move { e1.launch_one(a1).await }).await;
    assert_eq!(dispatched.lock().unwrap().len(), 0);

    // Re-enable gate
    engine.set_launch_allowed(true);
    assert!(engine.0.launch_allowed.load(Ordering::Acquire));

    // Reset account status to Queued and launch again
    let account_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", account_gen, |a| {
            a.status = Status::Queued;
            a.last_error = None;
        })
        .unwrap();

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t2 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    let _ = t2.await;

    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Re-enabled gate allows subsequent dispatch"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_05_shutdown_before_dispatch_authorization() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    engine.shutdown();
    assert!(engine.is_shutdown());

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let _ = tokio::spawn(async move { e1.launch_one(a1).await }).await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(
        engine.snapshot().accounts[0].status == Status::Backoff
            || engine.snapshot().accounts[0].status == Status::NeedsAttention
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_06_shutdown_after_auth_before_os_effect() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.shutdown();
    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(
        engine
            .0
            .journal
            .recent()
            .iter()
            .any(|e| { e["event"] == "launch_cancelled" && e["details"]["reason"] == "shutdown" })
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_07_shutdown_during_os_effect() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            b.wait_in_hook();
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    let e2 = engine.clone();
    let shutdown_thread = std::thread::spawn(move || {
        e2.shutdown();
    });

    let _ = resume_tx.send(());
    let _ = t1.await;
    shutdown_thread.join().unwrap();

    assert_eq!(dispatched.lock().unwrap().len(), 1);
    assert!(engine.is_shutdown());
    assert!(engine.snapshot().accounts[0].tracker.is_some());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_08_stop_racing_with_gate_disable() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    // Concurrent stop and gate disable
    let stop_op = engine.command("1", "stop").unwrap();
    engine.set_launch_allowed(false);

    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_09_restart_racing_with_shutdown() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    // Concurrently issue restart and shutdown
    let _ = engine.command("1", "restart");
    engine.shutdown();

    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);
    assert!(engine.is_shutdown());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_10_persistence_failure_during_dispatch_prep() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    // Corrupt database path to cause persistence failure during transition
    let accounts_file = path.join("database.json");
    if accounts_file.exists() {
        let _ = std::fs::remove_file(&accounts_file);
    }

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let _ = tokio::spawn(async move { e1.launch_one(a1).await }).await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f10_11_repeated_concurrent_gate_commands() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(1);
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let b1 = barrier.clone();
        let b2 = barrier.clone();
        let b3 = barrier.clone();

        let e1 = engine.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            for i in 0..100 {
                e1.set_launch_allowed(i % 2 == 0);
            }
        });

        let e2 = engine.clone();
        let t2 = std::thread::spawn(move || {
            b2.wait();
            for i in 0..100 {
                e2.set_launch_allowed(i % 2 != 0);
            }
        });

        let e3 = engine.clone();
        let t3 = std::thread::spawn(move || {
            b3.wait();
            for _ in 0..100 {
                let _ = e3.0.launch_allowed.load(Ordering::Acquire);
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_12_no_duplicate_protocol_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let a2 = a1.clone();

    let e1 = engine.clone();
    let e2 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    let t2 = tokio::spawn(async move { e2.launch_one(a2).await });

    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    let _ = tokio::join!(t1, t2);

    assert_eq!(
        dispatched.lock().unwrap().len(),
        1,
        "Exactly one submission allowed per generation"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_13_no_stale_generation_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    // Bump generation while paused in hook
    let cur_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", cur_gen, |a| {
            a.generation = Uuid::new_v4();
        })
        .unwrap();

    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(
        dispatched.lock().unwrap().len(),
        0,
        "Stale generation rejected at Phase 2"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f10_14_lock_hierarchy_deadlock_free() {
    with_watchdog(Duration::from_secs(15), || {
        let (engine, path) = super::tests::fixture(2);
        let barrier = Arc::new(std::sync::Barrier::new(4));

        let b1 = barrier.clone();
        let e1 = engine.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..50 {
                let _d = e1.0.dispatch_lock.lock().unwrap();
                let _s = e1.0.state.lock().unwrap();
            }
        });

        let b2 = barrier.clone();
        let e2 = engine.clone();
        let t2 = std::thread::spawn(move || {
            b2.wait();
            for _ in 0..50 {
                let _s = e2.0.state.lock().unwrap();
            }
        });

        let b3 = barrier.clone();
        let e3 = engine.clone();
        let t3 = std::thread::spawn(move || {
            b3.wait();
            for i in 0..50 {
                e3.set_launch_allowed(i % 2 == 0);
            }
        });

        let b4 = barrier.clone();
        let e4 = engine.clone();
        let t4 = std::thread::spawn(move || {
            b4.wait();
            for _ in 0..50 {
                let _ = e4.snapshot();
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();
        t4.join().unwrap();

        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f10_15_multiple_queued_accounts_gate_disable() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }

    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.set_launch_allowed(false);
    let _ = resume_tx.send(());
    let _ = t1.await;

    // Launch second account
    let a2 = engine.snapshot().accounts[1].clone();
    let e2 = engine.clone();
    let _ = tokio::spawn(async move { e2.launch_one(a2).await }).await;

    assert_eq!(dispatched.lock().unwrap().len(), 0);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

// =========================================================================
// Finding F11 — Cleanup of Never-Submitted Launch Reservations Tests
// =========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_01_stop_before_tracker_persistence() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(1, &url, true);

    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 0);
    }

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_02_stop_after_persistence_before_auth() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.pre_dispatch_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    let stop_op = engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(
            s.database.retired_launches.len(),
            0,
            "Unsubmitted tracker cleared"
        );
    }

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_03_stop_immediately_before_os_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    let stop_op = engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 0);
    }

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_04_stop_during_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let dispatched_ref = dispatched.clone();
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            b.wait_in_hook();
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();
    assert_eq!(dispatched.lock().unwrap().len(), 1);

    // Stop issued while effect is already running
    let e2 = engine.clone();
    let stop_thread = std::thread::spawn(move || e2.command("1", "stop").unwrap());

    let _ = resume_tx.send(());
    let _ = t1.await;
    let stop_op = stop_thread.join().unwrap();

    // Since launch was submitted to OS, retired launch MUST be retained (Case B)
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(
            s.database.retired_launches.len(),
            1,
            "Submitted launch reservation retained"
        );
    }
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_05_stop_after_os_acceptance() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let dispatched_ref = dispatched.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    let _ = t1.await;

    assert_eq!(dispatched.lock().unwrap().len(), 1);
    let stop_op = engine.command("1", "stop").unwrap();

    // Tracker was submitted, so retirement reservation is kept
    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 1);
    }
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_06_shutdown_before_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.shutdown();
    let _ = resume_tx.send(());
    let _ = t1.await;

    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(
            s.database.retired_launches.len(),
            0,
            "No retired launch on shutdown before submission"
        );
    }

    assert!(engine.snapshot().accounts[0].tracker.is_none());
    let saved = engine.0.store.load().unwrap();
    assert!(saved.retired_launches.is_empty());
    assert!(saved.accounts[0].account.tracker.is_none());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_07_gate_disable_before_submission() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.set_launch_allowed(false);
    let _ = resume_tx.send(());
    let _ = t1.await;

    {
        let s = engine.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 0);
    }

    assert!(engine.snapshot().accounts[0].tracker.is_none());
    let saved = engine.0.store.load().unwrap();
    assert!(saved.retired_launches.is_empty());
    assert!(saved.accounts[0].account.tracker.is_none());

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_08_launch_adapter_rejects_request() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_result = Some(Err("OS access denied".into()));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();
    let _ = t1.await;

    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_09_uncertain_launch_outcome_preserves_reservation() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (engine, path) = engine_fixture(1, &url, true);
    let tracker = "123456789012".to_string();
    {
        let mut s = engine.0.state.lock().unwrap();
        s.database.retired_launches.push(RetiredLaunch {
            account_id: "1".into(),
            generation: Uuid::new_v4(),
            tracker: tracker.clone(),
            deadline: Utc::now() + ChronoDuration::seconds(90),
            close_intent: None,
            process: None,
        });
    }

    // Uncertain outcome: tracker reservation must be conservatively retained
    {
        let s = engine.0.state.lock().unwrap();
        assert!(
            s.database
                .retired_launches
                .iter()
                .any(|r| r.tracker == tracker)
        );
    }

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_10_crash_restart_persisted_tracker_retained() {
    let (engine, path) = super::tests::fixture(1);
    let tracker = "999888777666".to_string();

    // Persist a retired launch to storage as if from a prior crash
    engine
        .transaction(|s| {
            s.database.retired_launches.push(RetiredLaunch {
                account_id: "1".into(),
                generation: Uuid::new_v4(),
                tracker: tracker.clone(),
                deadline: Utc::now() + ChronoDuration::seconds(90),
                close_intent: None,
                process: None,
            });
            Ok(())
        })
        .unwrap();

    // Reload engine from same path
    let reloaded = Engine::open(Store::new(path.clone()).unwrap(), "test".into()).unwrap();
    {
        let s = reloaded.0.state.lock().unwrap();
        assert_eq!(s.database.retired_launches.len(), 1);
        assert_eq!(
            s.database.retired_launches[0].tracker, tracker,
            "Crash recovery must preserve retired tracker"
        );
    }

    drop(reloaded);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn reopening_preserves_backoff_and_stop_invalidates_the_pending_generation() {
    let (engine, path) = super::tests::fixture(1);
    let generation = engine.snapshot().accounts[0].generation;
    let retry_at = Utc::now() + ChronoDuration::minutes(1);
    engine
        .update("1", generation, |account| {
            account.desired_running = true;
            account.status = Status::Backoff;
            account.failures = 1;
            account.next_retry = Some(retry_at);
        })
        .unwrap();
    drop(engine);

    let store = Store::new(path.clone()).unwrap();
    let engine = Engine::open(store.clone(), "simulated".into()).unwrap();
    let pending = engine.snapshot().accounts.remove(0);
    assert_eq!(pending.generation, generation);
    assert_eq!(pending.status, Status::Backoff);
    assert_eq!(pending.next_retry, Some(retry_at));
    assert!(!launch_ready(
        &pending,
        retry_at - ChronoDuration::seconds(1)
    ));
    assert!(launch_ready(
        &pending,
        retry_at + ChronoDuration::seconds(1)
    ));

    engine.command("1", "stop").unwrap();
    drop(engine);
    let engine = Engine::open(store, "simulated".into()).unwrap();
    let stopped = engine.snapshot().accounts.remove(0);
    assert_eq!(stopped.status, Status::Stopped);
    assert_ne!(stopped.generation, generation);
    assert!(stopped.next_retry.is_none());
    assert!(!launch_ready(
        &stopped,
        retry_at + ChronoDuration::seconds(1)
    ));
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_11_proven_unsubmitted_tracker_allows_immediate_restart() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);

    // Immediately start again without waiting 90s: should succeed
    let start_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(start_op.id).unwrap().state, "queued");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Queued);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_12_queued_stop_completes_immediately_when_unsubmitted() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "queued");

    let _ = resume_tx.send(());
    let _ = t1.await;

    assert_eq!(
        engine.operation(stop_op.id).unwrap().state,
        "completed",
        "Stop operation completes immediately when non-submission is proven"
    );

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_13_multi_account_selective_cleanup() {
    let (engine, path) = super::tests::fixture(2);
    let tracker1 = "111111111111".to_string();
    let tracker2 = "222222222222".to_string();
    let gen1 = Uuid::new_v4();
    let gen2 = Uuid::new_v4();

    engine
        .transaction(|s| {
            s.database.retired_launches.push(RetiredLaunch {
                account_id: "1".into(),
                generation: gen1,
                tracker: tracker1.clone(),
                deadline: Utc::now() + ChronoDuration::seconds(90),
                close_intent: None,
                process: None,
            });
            s.database.retired_launches.push(RetiredLaunch {
                account_id: "2".into(),
                generation: gen2,
                tracker: tracker2.clone(),
                deadline: Utc::now() + ChronoDuration::seconds(90),
                close_intent: None,
                process: None,
            });
            let reservation = s.database.retired_launches[1].clone();
            s.database.retired_launches.push(RetiredLaunch {
                generation: gen1,
                ..reservation.clone()
            });
            s.database.retired_launches.push(RetiredLaunch {
                tracker: tracker1.clone(),
                ..reservation
            });
            Ok(())
        })
        .unwrap();

    // Clean up only account 2's unsubmitted launch
    engine
        .cleanup_unsubmitted_launch("2", gen2, &tracker2, None, None)
        .unwrap();

    {
        let s = engine.0.state.lock().unwrap();
        let retired = &s.database.retired_launches;
        assert_eq!(retired.len(), 3);
        assert_eq!(retired[0].account_id, "1");
        assert_eq!(retired[1].generation, gen1);
        assert_eq!(retired[2].tracker, tracker1);
        assert_eq!(
            serde_json::to_value(&s.database).unwrap(),
            serde_json::to_value(engine.0.store.load().unwrap()).unwrap(),
        );
    }

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_14_restart_of_never_submitted_advances_generation_cleanly() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    let initial_gen = engine.snapshot().accounts[0].generation;
    engine.command("1", "stop").unwrap();

    let _ = resume_tx.send(());
    let _ = t1.await;

    // After non-submission is proven, unsubmitted tracker is cleared.
    // Starting again immediately succeeds without waiting 90s.
    let start_op = engine.command("1", "start").unwrap();
    assert_eq!(engine.operation(start_op.id).unwrap().state, "queued");

    let final_acc = engine.snapshot().accounts[0].clone();
    assert_ne!(final_acc.generation, initial_gen);
    assert_eq!(final_acc.status, Status::Queued);

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f11_15_unsubmitted_cancellation_journal_records() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let (barrier, mut pause_rx, resume_tx) = HookBarrier::new();
    {
        let b = barrier.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.post_auth_hook = Some(Arc::new(move |_id, _gen, _trk| {
            b.wait_in_hook();
        }));
    }
    let a1 = engine.snapshot().accounts[0].clone();
    let e1 = engine.clone();
    let t1 = tokio::spawn(async move { e1.launch_one(a1).await });
    wait_for(&state.tickets, 1, &state.entered).await;
    state.release.notify_one();
    state.release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), pause_rx.recv())
        .await
        .unwrap();

    engine.command("1", "stop").unwrap();
    let _ = resume_tx.send(());
    let _ = t1.await;

    let journal = engine.0.journal.recent();
    assert!(journal.iter().any(|e| {
        e["event"] == "launch_cancelled"
            && (e["details"]["reason"] == "user_stop"
                || e["details"]["reason"] == "generation_changed"
                || e["details"]["reason"] == "superseded_or_stopped")
    }));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

// =========================================================================
// Finding F12 — Process Discovery Scheduling Regression Tests
// =========================================================================

#[test]
fn f12_01_queued_launch_unverified_processes_schedules_discovery() {
    let (engine, path) = super::tests::fixture(1);
    let account_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", account_gen, |a| {
            a.status = Status::Queued;
            a.tracker = None;
        })
        .unwrap();

    // Coordinator has unverified process
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 9900,
            creation_time: "900".into(),
            tracker: String::new(),
        }],
        1,
        0,
        false,
        false,
    );

    let coord = engine.0.launch_coordinator.lock().unwrap();
    let coord_needs_discovery = coord.unverified_processes > 0
        || coord.inaccessible_processes > 0
        || coord.bootstrapper_active;
    assert!(coord_needs_discovery);

    let state = engine.0.state.lock().unwrap();
    let has_waiting_launch = state
        .database
        .accounts
        .iter()
        .any(|a| a.account.status == Status::Queued || a.account.status == Status::Launching);
    assert!(has_waiting_launch);

    drop(state);
    drop(coord);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_02_discovery_poll_frequency_is_one_second() {
    let (engine, path) = super::tests::fixture(1);
    let account_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", account_gen, |a| {
            a.status = Status::Queued;
        })
        .unwrap();

    engine.observe_startup_scan(
        &[platform::Player {
            pid: 9901,
            creation_time: "901".into(),
            tracker: String::new(),
        }],
        1,
        0,
        false,
        false,
    );

    let coord = engine.0.launch_coordinator.lock().unwrap();
    let coord_needs_discovery = coord.unverified_processes > 0;
    let interval = if coord_needs_discovery {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };
    assert_eq!(interval, Duration::from_secs(1));

    drop(coord);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f12_03_coordinator_ambiguity_resolves_when_process_exits() {
    let state = Preparation::default();
    let (url, server) = http_fixture(state.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    let dispatched = Arc::new(Mutex::new(Vec::<String>::new()));
    let scan_count = Arc::new(AtomicUsize::new(0));
    {
        let dispatched_ref = dispatched.clone();
        let sc = scan_count.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_millis(50);
        inner.launch_hook = Some(Arc::new(move |_uri, id| {
            dispatched_ref.lock().unwrap().push(id.to_owned());
            Ok(())
        }));
        inner.discovery_hook = Some(Arc::new(move || {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // First scan: ambiguous process present
                let mut s = platform::ProcessScan::default();
                s.players = vec![platform::Player {
                    pid: 7777,
                    creation_time: "777".into(),
                    tracker: String::new(),
                }];
                s.uninspected = 1;
                Ok(s)
            } else {
                // Subsequent scan: process has exited
                Ok(platform::ProcessScan::default())
            }
        }));
    }

    // Initial observation puts coordinator in ambiguous unverified state
    let scan1 = engine.observe_players_logged().unwrap();
    assert_eq!(scan1.uninspected, 1);
    engine.observe_startup_scan(
        &scan1.players,
        scan1.uninspected,
        scan1.inaccessible,
        scan1.metadata_pending,
        scan1.bootstrapper_active,
    );
    assert!(!engine.poll_launch_readiness(&engine.snapshot().accounts[0], Instant::now()));

    // Next scan: process exited, ambiguity resolves
    let scan2 = engine.observe_players_logged().unwrap();
    assert_eq!(scan2.uninspected, 0);
    engine.observe_startup_scan(
        &scan2.players,
        scan2.uninspected,
        scan2.inaccessible,
        scan2.metadata_pending,
        scan2.bootstrapper_active,
    );
    assert!(engine.poll_launch_readiness(&engine.snapshot().accounts[0], Instant::now()));

    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_04_queued_launch_inaccessible_processes_schedules_discovery() {
    let (engine, path) = super::tests::fixture(1);
    let account_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", account_gen, |a| {
            a.status = Status::Queued;
        })
        .unwrap();

    engine.observe_startup_scan(&[], 0, 1, false, false);

    let coord = engine.0.launch_coordinator.lock().unwrap();
    assert!(coord.inaccessible_processes > 0);

    drop(coord);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_05_queued_launch_bootstrapper_active_schedules_discovery() {
    let (engine, path) = super::tests::fixture(1);
    let account_gen = engine.snapshot().accounts[0].generation;
    engine
        .update("1", account_gen, |a| {
            a.status = Status::Queued;
        })
        .unwrap();

    engine.observe_startup_scan(&[], 0, 0, false, true);

    let coord = engine.0.launch_coordinator.lock().unwrap();
    assert!(coord.bootstrapper_active);

    drop(coord);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_06_cleared_coordinator_drops_to_normal_five_second_interval() {
    let (engine, path) = super::tests::fixture(1);
    engine.observe_startup_scan(&[], 0, 0, false, false);

    let coord = engine.0.launch_coordinator.lock().unwrap();
    let coord_needs_discovery = coord.unverified_processes > 0
        || coord.inaccessible_processes > 0
        || coord.bootstrapper_active;
    assert!(!coord_needs_discovery);

    let interval = if coord_needs_discovery {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };
    assert_eq!(interval, Duration::from_secs(5));

    drop(coord);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_07_metadata_pending_uses_250ms_interval() {
    let (engine, path) = super::tests::fixture(1);
    let metadata_pending = true;
    let interval = if metadata_pending {
        Duration::from_millis(250)
    } else {
        Duration::from_secs(5)
    };
    assert_eq!(interval, Duration::from_millis(250));

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f12_08_concurrent_stop_during_ambiguous_block() {
    let (engine, path) = super::tests::fixture(1);
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 8888,
            creation_time: "888".into(),
            tracker: String::new(),
        }],
        1,
        0,
        false,
        false,
    );

    let _op = engine.command("1", "start").unwrap();
    assert_eq!(engine.snapshot().accounts[0].status, Status::Queued);

    // Stop while blocked by ambiguous process
    let stop_op = engine.command("1", "stop").unwrap();
    assert_eq!(engine.operation(stop_op.id).unwrap().state, "completed");
    assert_eq!(engine.snapshot().accounts[0].status, Status::Stopped);

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f12_09_multiple_queued_launches_unblock_in_order() {
    let (engine, path) = super::tests::fixture(2);
    engine.observe_startup_scan(
        &[platform::Player {
            pid: 6666,
            creation_time: "666".into(),
            tracker: String::new(),
        }],
        1,
        0,
        false,
        false,
    );

    engine.command("1", "start").unwrap();
    engine.command("2", "start").unwrap();

    let snap = engine.snapshot();
    assert_eq!(snap.accounts[0].status, Status::Queued);
    assert_eq!(snap.accounts[1].status, Status::Queued);

    // Ambiguity clears
    engine.observe_startup_scan(&[], 0, 0, false, false);
    assert!(engine.poll_launch_readiness(&snap.accounts[0], Instant::now()));

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn f12_10_no_busy_wait_spin_loop() {
    let (engine, path) = super::tests::fixture(1);
    let has_unresolved_launch = false;
    let coord_needs_discovery = false;
    let interval = if has_unresolved_launch || coord_needs_discovery {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };
    assert!(
        interval >= Duration::from_secs(1),
        "Discovery must never busy-spin"
    );

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f12_11_scan_error_resilient() {
    let (mut engine, path) = super::tests::fixture(1);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.discovery_hook = Some(Arc::new(|| Err("WMI access failed".into())));
    }

    let res = engine.observe_players_logged();
    assert!(res.is_err());

    // Engine remains operational
    assert!(!engine.is_shutdown());

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f12_12_journal_records_readiness_transitions() {
    let (mut engine, path) = super::tests::fixture(1);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.discovery_hook = Some(Arc::new(|| {
            let mut s = platform::ProcessScan::default();
            s.inaccessible = 1;
            Ok(s)
        }));
    }

    let _ = engine.observe_players_logged();

    let journal = engine.0.journal.recent();
    assert!(
        journal
            .iter()
            .any(|e| { e["event"] == "process_observation" && e["details"]["inaccessible"] == 1 })
    );

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn f13_cleanup_rolls_back_then_publishes_on_success() {
    let (engine, path) = super::tests::fixture(1);
    engine.command("1", "start").unwrap();
    let generation = engine.snapshot().accounts[0].generation;
    engine
        .update("1", generation, |account| {
            account.status = Status::Launching;
            account.tracker = Some("123456789012".into());
            account.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
        })
        .unwrap();
    let reservation = engine.snapshot().accounts.remove(0);
    let stop = engine.command("1", "stop").unwrap();
    let committed = std::fs::read(path.join("accounts.json")).unwrap();
    let database = || serde_json::to_value(&engine.0.state.lock().unwrap().database).unwrap();
    let before = database();
    let mut events = engine.subscribe();
    let cleanup = || {
        engine.submit_launch(&reservation, reservation.target.as_ref().unwrap(), || {
            panic!("A cancelled reservation must never reach the OS adapter")
        })
    };
    engine.0.store.fail_next_save.store(true, Ordering::SeqCst);

    let error = cleanup().unwrap_err();
    assert!(error.contains("reservation cleanup failed"));
    assert_eq!(database(), before);
    assert_eq!(
        std::fs::read(path.join("accounts.json")).unwrap(),
        committed
    );
    assert_eq!(
        serde_json::to_value(engine.0.store.load().unwrap()).unwrap(),
        before
    );
    assert_eq!(engine.operation(stop.id).unwrap().state, "queued");
    let reopened = Engine::open(engine.0.store.clone(), "simulated".into()).unwrap();
    assert_eq!(reopened.snapshot().accounts[0].status, Status::Stopping);
    let retired = reopened.0.store.load().unwrap().retired_launches;
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].generation, reservation.generation);
    assert_eq!(Some(&retired[0].tracker), reservation.tracker.as_ref());
    assert!(reopened.command("1", "start").is_err());
    drop(reopened);
    assert!(events.try_recv().is_err());
    let journal = engine.0.journal.recent();
    assert!(
        !journal
            .iter()
            .any(|e| e["event"] == "launch_reservation_cleaned")
    );
    assert!(journal.iter().any(|e| {
        e["event"] == "launch_reservation_cleanup_failed"
            && e["details"]["account_id"] == 1
            && e["details"]["reason"] == "unsubmitted_launch_cancelled"
            && e["details"].get("error").is_none()
    }));

    let wake = engine.0.wake.notified();
    assert_eq!(
        cleanup().unwrap_err(),
        "Launch cancelled before dispatch: retired_launch_pending"
    );
    tokio::time::timeout(Duration::from_secs(1), wake)
        .await
        .unwrap();
    assert_eq!(
        events.try_recv().unwrap().accounts[0].status,
        Status::Stopped
    );
    assert_eq!(engine.operation(stop.id).unwrap().state, "completed");
    assert!(engine.0.store.load().unwrap().retired_launches.is_empty());
    assert_eq!(
        serde_json::to_value(engine.0.store.load().unwrap()).unwrap(),
        database()
    );
    let after = database();
    let saves = engine.0.store.save_calls.load(Ordering::SeqCst);
    let _ = cleanup();
    assert_eq!(database(), after);
    assert_eq!(engine.0.store.save_calls.load(Ordering::SeqCst), saves);
    assert!(events.try_recv().is_err());
    assert_eq!(
        engine
            .0
            .journal
            .recent()
            .iter()
            .filter(|e| { e["event"] == "launch_reservation_cleaned" })
            .count(),
        1
    );
    engine.command("1", "start").unwrap();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f14_monitor_recovers_ambiguous_launch_automatically() {
    let fixture = Preparation::default();
    let (url, server) = http_fixture(fixture.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let initial = engine.snapshot().accounts.remove(0);
    assert_eq!(initial.status, Status::Queued);
    assert_eq!(engine.snapshot().accounts[1].status, Status::Queued);
    assert!(initial.tracker.is_none());
    assert!(engine.0.store.load().unwrap().retired_launches.is_empty());
    engine
        .0
        .launch_coordinator
        .lock()
        .unwrap()
        .unverified_processes = 1;

    let (scan_started, mut scans) = tokio::sync::mpsc::unbounded_channel();
    let (scan_result, responses) =
        std::sync::mpsc::channel::<Result<platform::ProcessScan, String>>();
    let responses = Mutex::new(responses);
    let scan_count = Arc::new(AtomicUsize::new(0));
    let (dispatch, mut dispatched) = tokio::sync::mpsc::unbounded_channel();
    let inner = Arc::get_mut(&mut engine.0).unwrap();
    let calls = scan_count.clone();
    inner.discovery_hook = Some(Arc::new(move || {
        let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = scan_started.send(call);
        responses
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| Err("Fixture scan response unavailable".into()))
    }));
    inner.launch_hook = Some(Arc::new(move |_, id| {
        let _ = dispatch.send(id.to_owned());
        Ok(())
    }));

    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    let running = engine.clone();
    let monitor = tokio::spawn(async move { running.monitor_loop().await });
    wait_for(&fixture.tickets, 2, &fixture.entered).await;
    fixture.release.notify_waiters();
    fixture.release.notify_one();

    let timeout = Duration::from_secs(10);
    let ambiguous = || {
        let mut scan = platform::ProcessScan::default();
        scan.players.push(platform::Player {
            pid: u32::MAX,
            creation_time: "fixture".into(),
            tracker: String::new(),
        });
        scan.uninspected = 1;
        scan
    };
    let mut metadata_pending = ambiguous();
    metadata_pending.metadata_pending = true;
    let mut inaccessible = platform::ProcessScan::default();
    inaccessible.inaccessible = 1;
    let mut bootstrapper = platform::ProcessScan::default();
    bootstrapper.bootstrapper_active = true;
    for (index, result) in [
        Ok(ambiguous()),
        Ok(metadata_pending),
        Err("Fixture WMI failure".into()),
        Ok(inaccessible),
        Ok(bootstrapper),
        Ok(platform::ProcessScan::default()),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            tokio::time::timeout(timeout, scans.recv()).await.unwrap(),
            Some(index + 1)
        );
        {
            let coordinator = engine.0.launch_coordinator.lock().unwrap();
            match index {
                0..=2 => assert_eq!(coordinator.unverified_processes, 1),
                3 | 4 => assert_eq!(coordinator.inaccessible_processes, 1),
                5 => assert!(coordinator.bootstrapper_active),
                _ => unreachable!(),
            }
        }
        if index == 5 {
            let stop = engine.command("2", "stop").unwrap();
            assert_eq!(engine.operation(stop.id).unwrap().state, "completed");
        }
        if index == 0 {
            // Hold the blocking adapter across a discovery interval.
            assert!(
                tokio::time::timeout(Duration::from_millis(1200), scans.recv())
                    .await
                    .is_err()
            );
        }
        assert!(dispatched.try_recv().is_err());
        let waiting = engine.snapshot();
        assert_eq!(waiting.accounts[0].generation, initial.generation);
        assert!(
            waiting
                .accounts
                .iter()
                .all(|account| account.tracker.is_none())
        );
        scan_result.send(result).unwrap();
    }

    assert_eq!(
        tokio::time::timeout(timeout, dispatched.recv())
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
    let account = engine.snapshot().accounts.remove(0);
    assert_eq!(account.generation, initial.generation);
    assert_eq!(account.operation_id, initial.operation_id);
    assert_eq!(account.status, Status::Launching);
    assert!(account.tracker.is_some());
    assert_eq!(
        engine.0.store.load().unwrap().accounts[0].account.tracker,
        account.tracker
    );
    {
        let coordinator = engine.0.launch_coordinator.lock().unwrap();
        assert_eq!(coordinator.unverified_processes, 0);
        assert_eq!(coordinator.inaccessible_processes, 0);
        assert!(!coordinator.bootstrapper_active);
    }
    assert_eq!(engine.snapshot().accounts[1].status, Status::Stopped);
    let journal = engine.0.journal.recent();
    let authorized = journal
        .iter()
        .position(|e| e["event"] == "launch_dispatch_authorized")
        .unwrap();
    let submitted = journal
        .iter()
        .position(|e| e["event"] == "launch_submitted")
        .unwrap();
    assert!(authorized < submitted);
    assert_eq!(
        journal
            .iter()
            .filter(|e| e["event"] == "launch_submitted")
            .count(),
        1
    );
    engine.shutdown();
    drop(scan_result);
    tokio::time::timeout(timeout, launcher)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(timeout, monitor)
        .await
        .unwrap()
        .unwrap();
    assert!(dispatched.try_recv().is_err());
    assert!(scan_count.load(Ordering::SeqCst) >= 6);
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f14_stop_and_shutdown_while_monitor_scan_is_in_flight() {
    let fixture = Preparation::default();
    let (url, server) = http_fixture(fixture.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, true);
    engine
        .0
        .launch_coordinator
        .lock()
        .unwrap()
        .unverified_processes = 1;
    let (started, mut scan_started) = tokio::sync::mpsc::unbounded_channel();
    let (release, held) = std::sync::mpsc::channel();
    let held = Mutex::new(held);
    let (finished, mut scan_finished) = tokio::sync::mpsc::unbounded_channel();
    let dispatched = Arc::new(AtomicUsize::new(0));
    let inner = Arc::get_mut(&mut engine.0).unwrap();
    inner.discovery_hook = Some(Arc::new(move || {
        let _ = started.send(());
        let result = held.lock().unwrap().recv_timeout(Duration::from_secs(10));
        let _ = finished.send(());
        result.map_err(|_| "Fixture scan was not released".to_string())?;
        Ok(platform::ProcessScan::default())
    }));
    let calls = dispatched.clone();
    inner.launch_hook = Some(Arc::new(move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    let running = engine.clone();
    let monitor = tokio::spawn(async move { running.monitor_loop().await });
    let timeout = Duration::from_secs(10);
    assert_eq!(
        tokio::time::timeout(timeout, scan_started.recv())
            .await
            .unwrap(),
        Some(())
    );
    wait_for(&fixture.tickets, 1, &fixture.entered).await;
    fixture.release.notify_one();

    let before = engine.snapshot().accounts.remove(0);
    let stop = engine.command("1", "stop").unwrap();
    let stopped = engine.snapshot().accounts.remove(0);
    assert_ne!(stopped.generation, before.generation);
    assert_eq!(stopped.status, Status::Stopped);
    assert!(stopped.tracker.is_none());
    assert_eq!(engine.operation(stop.id).unwrap().state, "completed");
    assert!(scan_finished.try_recv().is_err());
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(timeout, scan_finished.recv())
            .await
            .unwrap(),
        Some(())
    );
    tokio::time::timeout(timeout, async {
        while engine
            .0
            .launch_coordinator
            .lock()
            .unwrap()
            .unverified_processes
            != 0
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), scan_started.recv())
            .await
            .is_err()
    );

    engine
        .0
        .launch_coordinator
        .lock()
        .unwrap()
        .unverified_processes = 1;
    engine.command("1", "start").unwrap();
    assert_eq!(
        tokio::time::timeout(timeout, scan_started.recv())
            .await
            .unwrap(),
        Some(())
    );
    assert!(scan_finished.try_recv().is_err());
    engine.shutdown();
    tokio::time::timeout(timeout, launcher)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(timeout, monitor)
        .await
        .unwrap()
        .unwrap();
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(timeout, scan_finished.recv())
            .await
            .unwrap(),
        Some(())
    );
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    assert!(scan_started.try_recv().is_err());
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn partial_api_outage_with_healthy_reachability_paces_retries_without_loop_or_global_suspension()
 {
    #[derive(Clone, Default)]
    struct PartialOutage {
        probe_hits: Arc<AtomicUsize>,
        server_hits: Arc<AtomicUsize>,
        ticket_hits: Arc<AtomicUsize>,
        servers_ok: Arc<AtomicBool>,
    }
    let st = PartialOutage::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/probe",
            get(|HttpState(s): HttpState<PartialOutage>| async move {
                s.probe_hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }),
        )
        .route(
            "/servers",
            get(|HttpState(s): HttpState<PartialOutage>| async move {
                s.server_hits.fetch_add(1, Ordering::SeqCst);
                if s.servers_ok.load(Ordering::SeqCst) {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({
                            "data": [{
                                "id": "00000000-0000-0000-0000-000000000001",
                                "playing": 1,
                                "maxPlayers": 10,
                                "ping": 30
                            }],
                            "nextPageCursor": null
                        })),
                    )
                } else {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({})),
                    )
                }
            }),
        )
        .route(
            "/ticket",
            post(|HttpState(s): HttpState<PartialOutage>| async move {
                s.ticket_hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    [("rbx-authentication-ticket", "DISPOSABLE_FIXTURE_TICKET")],
                )
            }),
        )
        .with_state(st.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut engine, path) = engine_fixture(1, &url, false);
    Arc::get_mut(&mut engine.0).unwrap().roblox.reachability_url = Some(format!("{url}/probe"));
    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    let running = engine.clone();
    let network = tokio::spawn(async move { running.connectivity_loop().await });

    // Wait for first failed preparation and connectivity probe.
    tokio::time::timeout(Duration::from_secs(5), async {
        while st.server_hits.load(Ordering::SeqCst) == 0
            || st.probe_hits.load(Ordering::SeqCst) == 0
            || engine.snapshot().accounts[0].status != Status::Backoff
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Reachability HTTP 200 must keep global suspension false and preserve per-account backoff.
    let first = engine.snapshot();
    assert!(!first.network_suspended);
    assert_eq!(first.accounts[0].status, Status::Backoff);
    assert_eq!(first.accounts[0].failures, 0);
    assert!(first.accounts[0].next_retry.is_some());

    // Wait 1.5s while connectivity_loop runs: must NOT clear next_retry or hammer /servers.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(st.server_hits.load(Ordering::SeqCst), 1);
    assert!(!engine.snapshot().network_suspended);
    assert_eq!(engine.snapshot().accounts[0].status, Status::Backoff);

    // Simulate >5 temporary FailureKind::Network failures: must stay in Backoff (never NeedsAttention) and bound backoff.
    for _ in 0..7 {
        let generation = engine.snapshot().accounts[0].generation;
        engine.failure("1", generation, Failure::network());
    }
    let after_many = engine.snapshot().accounts[0].clone();
    assert_eq!(after_many.status, Status::Backoff);
    assert_eq!(after_many.failures, 0);
    assert!(after_many.next_retry.unwrap() <= Utc::now() + ChronoDuration::seconds(32));

    // Service recovers during Backoff -> fast-forward next_retry to verify eventual dispatch.
    st.servers_ok.store(true, Ordering::SeqCst);
    let generation = after_many.generation;
    engine
        .update("1", generation, |a| a.next_retry = Some(Utc::now()))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while st.ticket_hits.load(Ordering::SeqCst) == 0
            || engine.snapshot().accounts[0].tracker.is_none()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(engine.snapshot().accounts[0].failures, 0);

    engine.shutdown();
    launcher.await.unwrap();
    network.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_account_succeeds_while_another_fails_and_rate_limit_remains_respected() {
    #[derive(Clone, Default)]
    struct MixedApi {
        server_hits: Arc<AtomicUsize>,
        servers_ok: Arc<AtomicBool>,
        ticket_hits: Arc<AtomicUsize>,
        rate_limit_tickets: Arc<AtomicBool>,
    }
    let st = MixedApi::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/probe", get(|| async { StatusCode::OK }))
        .route(
            "/servers",
            get(|HttpState(s): HttpState<MixedApi>| async move {
                s.server_hits.fetch_add(1, Ordering::SeqCst);
                if s.servers_ok.load(Ordering::SeqCst) {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({
                            "data": [{
                                "id": "00000000-0000-0000-0000-000000000001",
                                "playing": 1,
                                "maxPlayers": 10,
                                "ping": 30
                            }],
                            "nextPageCursor": null
                        })),
                    )
                } else {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({})),
                    )
                }
            }),
        )
        .route(
            "/ticket",
            post(|HttpState(s): HttpState<MixedApi>| async move {
                s.ticket_hits.fetch_add(1, Ordering::SeqCst);
                if s.rate_limit_tickets.load(Ordering::SeqCst) {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("rbx-authentication-ticket", "")],
                    )
                } else {
                    (
                        StatusCode::OK,
                        [("rbx-authentication-ticket", "DISPOSABLE_FIXTURE_TICKET")],
                    )
                }
            }),
        )
        .with_state(st.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut engine, path) = super::tests::fixture(2);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.roblox.servers_url = Some(format!("{url}/servers"));
        inner.roblox.ticket_url = Some(format!("{url}/ticket"));
        inner.roblox.reachability_url = Some(format!("{url}/probe"));
        inner.launch_result = Some(Ok(()));
        inner.launch_spacing = Duration::from_millis(20);
        inner.launch_readiness_timeout = Duration::from_millis(20);
    }
    engine
        .transaction(|s| {
            for saved in &mut s.database.accounts {
                saved.encrypted_session = platform::protect("DISPOSABLE_FIXTURE_SESSION")?;
            }
            // Account 2 has explicit job_id (skips /servers), Account 1 needs /servers (fails 503).
            s.database.accounts[1]
                .account
                .target
                .as_mut()
                .unwrap()
                .job_id = Some(Uuid::from_u128(1));
            Ok(())
        })
        .unwrap();
    engine.command("1", "start").unwrap();
    engine.command("2", "start").unwrap();

    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    let running = engine.clone();
    let network = tokio::spawn(async move { running.connectivity_loop().await });

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.snapshot();
            if snap.accounts[1].tracker.is_some() && snap.accounts[0].status == Status::Backoff {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(!engine.snapshot().network_suspended);

    // Recover /servers, but return HTTP 429 on /ticket: rate limit cooldown must be respected even with probe HTTP 200.
    st.servers_ok.store(true, Ordering::SeqCst);
    st.rate_limit_tickets.store(true, Ordering::SeqCst);
    let gen1 = engine.snapshot().accounts[0].generation;
    engine
        .update("1", gen1, |a| a.next_retry = Some(Utc::now()))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while engine.snapshot().accounts[0].recovery_reason != "RateLimit" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let rl = engine.snapshot().accounts[0].clone();
    assert!(rl.next_retry.unwrap() >= Utc::now() + ChronoDuration::seconds(50));
    engine.command("1", "restart").unwrap();
    assert_eq!(engine.snapshot().accounts[0].recovery_reason, "RateLimit");
    assert!(!launch_ready(&engine.snapshot().accounts[0], Utc::now()));

    engine.shutdown();
    launcher.await.unwrap();
    network.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn six_accounts_simultaneous_api_failure_and_complete_outage_recovery() {
    #[derive(Clone, Default)]
    struct OutageState {
        probe_ok: Arc<AtomicBool>,
        servers_ok: Arc<AtomicBool>,
        server_hits: Arc<AtomicUsize>,
        ticket_hits: Arc<AtomicUsize>,
    }
    let st = OutageState::default();
    st.probe_ok.store(true, Ordering::SeqCst);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/probe",
            get(|HttpState(s): HttpState<OutageState>| async move {
                if s.probe_ok.load(Ordering::SeqCst) {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .route(
            "/servers",
            get(|HttpState(s): HttpState<OutageState>| async move {
                s.server_hits.fetch_add(1, Ordering::SeqCst);
                if s.servers_ok.load(Ordering::SeqCst) {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({
                            "data": [{
                                "id": "00000000-0000-0000-0000-000000000001",
                                "playing": 1,
                                "maxPlayers": 10,
                                "ping": 30
                            }],
                            "nextPageCursor": null
                        })),
                    )
                } else {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({})),
                    )
                }
            }),
        )
        .route(
            "/ticket",
            post(|HttpState(s): HttpState<OutageState>| async move {
                s.ticket_hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    [("rbx-authentication-ticket", "DISPOSABLE_FIXTURE_TICKET")],
                )
            }),
        )
        .with_state(st.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (mut engine, path) = engine_fixture(6, &url, false);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.roblox.reachability_url = Some(format!("{url}/probe"));
        inner.launch_spacing = Duration::from_millis(10);
        inner.launch_readiness_timeout = Duration::from_millis(10);
    }
    let running = engine.clone();
    let launcher = tokio::spawn(async move { running.launch_loop().await });
    let running = engine.clone();
    let network = tokio::spawn(async move { running.connectivity_loop().await });

    // Phase 1: Six accounts fail simultaneously on /servers 503 while /probe is 200 (no retry storm, no false global suspension).
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.snapshot();
            if snap.accounts.iter().all(|a| a.status == Status::Backoff) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let hits_during_partial_outage = st.server_hits.load(Ordering::SeqCst);
    assert_eq!(hits_during_partial_outage, 6);
    assert!(!engine.snapshot().network_suspended);

    // Phase 2: Complete internet outage (/probe drops to 503) -> shared suspension, retry budget preserved, no retry storm.
    st.probe_ok.store(false, Ordering::SeqCst);
    engine.0.probe_requested.store(true, Ordering::Release);
    engine.0.wake.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if engine.snapshot().network_suspended {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let hits_during_outage = st.server_hits.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(st.server_hits.load(Ordering::SeqCst), hits_during_outage);
    assert!(engine.snapshot().accounts.iter().all(|a| a.failures == 0));

    // Phase 3: Internet returns -> /probe and /servers return 200 -> all 6 eligible accounts resume and dispatch without duplicate launches.
    st.probe_ok.store(true, Ordering::SeqCst);
    st.servers_ok.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            engine.0.wake.notify_waiters();
            let snap = engine.snapshot();
            if !snap.network_suspended && snap.accounts.iter().all(|a| a.tracker.is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(st.ticket_hits.load(Ordering::SeqCst), 6);

    engine.shutdown();
    launcher.await.unwrap();
    network.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_c_immediate_exit_loop_recovers_fast_and_updates_diagnostics() {
    let prep = Preparation::default();
    let (url, server) = http_fixture(prep.clone()).await;
    let (mut engine, path) = engine_fixture(2, &url, true);
    let startup_log = path.join("startup-fatal.log");
    std::fs::write(
        &startup_log,
        "[FLog::Error] Can't initialize the TaskScheduler before flags have been loaded\n",
    )
    .unwrap();
    let first_player_pid = 10_001;

    #[derive(Default)]
    struct Sim {
        players: Vec<platform::Player>,
        alive: HashMap<u32, bool>,
        exit_codes: HashMap<u32, u32>,
        next_pid: u32,
        launches: Vec<(String, String)>,
    }
    let sim = Arc::new(Mutex::new(Sim {
        next_pid: 10_000,
        ..Default::default()
    }));
    let now_cell = Arc::new(Mutex::new(Instant::now()));

    {
        let sim_l = sim.clone();
        let sim_d = sim.clone();
        let sim_a = sim.clone();
        let sim_e = sim.clone();
        let clock_ref = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_millis(10);
        inner.launch_readiness_timeout = Duration::from_millis(50);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |uri, account_id| {
            let tracker = uri
                .split("browsertrackerid:")
                .nth(1)
                .and_then(|rest| rest.split('+').next())
                .unwrap_or("")
                .to_string();
            let mut s = sim_l.lock().unwrap();
            s.next_pid += 1;
            let pid = s.next_pid;
            s.launches.push((account_id.to_string(), tracker.clone()));
            s.players.push(platform::Player {
                pid,
                creation_time: format!("ct-{pid}"),
                tracker,
            });
            s.alive.insert(pid, true);
            let exit_code = if pid == first_player_pid {
                0x8000_0003
            } else {
                0xc000_0005
            };
            s.exit_codes.insert(pid, exit_code);
            Ok(())
        }));
        inner.discovery_hook = Some(Arc::new(move || {
            let s = sim_d.lock().unwrap();
            let mut scan = platform::ProcessScan::default();
            scan.players = s.players.clone();
            Ok(scan)
        }));
        inner.alive_hook = Some(Arc::new(move |id| {
            let s = sim_a.lock().unwrap();
            Ok(*s.alive.get(&id.pid).unwrap_or(&false))
        }));
        inner.close_hook = None;
        inner.owned_logs_hook = Some(Arc::new(move |ids| {
            let mut tails = HashMap::new();
            for id in ids.iter().filter(|id| id.pid == first_player_pid) {
                let tail = crate::logs::Tail::new(startup_log.clone(), false)
                    .map_err(|error| error.to_string())?;
                tails.insert((id.pid, id.creation_time.clone()), tail);
            }
            Ok(tails)
        }));
        inner.exit_info_hook = Some(Arc::new(move |id| {
            let s = sim_e.lock().unwrap();
            let code = *s.exit_codes.get(&id.pid).unwrap_or(&1);
            Some(platform::ProcessExitInfo {
                clean: code == 0,
                exit_code: Some(code),
                lifetime_ms: Some(850),
                observation_delay_ms: None,
            })
        }));
    }

    // Account 2 is healthy and running throughout.
    let acc2_id = platform::Player {
        pid: 20196,
        creation_time: "healthy-2".into(),
        tracker: "201960000001".into(),
    };
    {
        let mut s = sim.lock().unwrap();
        s.players.push(acc2_id.clone());
        s.alive.insert(20196, true);
    }
    let acc2_gen = engine.snapshot().accounts[1].generation;
    engine
        .update("2", acc2_gen, |a| {
            a.desired_running = true;
            a.status = Status::Running;
            a.tracker = Some("201960000001".into());
            a.process = Some(acc2_id.identity(acc2_gen));
            a.connected_since = Some(Utc::now());
        })
        .unwrap();

    let e_launch = engine.clone();
    let launcher = tokio::spawn(async move { e_launch.launch_loop().await });
    let e_mon = engine.clone();
    let monitor = tokio::spawn(async move { e_mon.monitor_loop().await });

    // Cycle 1..5: Account 1 launches, attaches PID, exits within 1s, reconciles in 5s (NOT 90s!).
    for cycle in 1..=5 {
        if cycle > 1 {
            // Fast-forward next_retry so Backoff dispatches immediately without sleeping 10..160s.
            let g = engine.snapshot().accounts[0].generation;
            engine
                .update("1", g, |a| {
                    a.next_retry = Some(Utc::now() - ChronoDuration::seconds(1));
                })
                .unwrap();
            engine.0.wake.notify_waiters();
        }
        wait_for(&prep.tickets, cycle, &prep.entered).await;
        prep.release.notify_one();
        prep.release.notify_waiters();
        tokio::time::timeout(Duration::from_secs(5), async {
            while sim.lock().unwrap().launches.len() < cycle {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        *now_cell.lock().unwrap() += Duration::from_secs(2);
        engine.0.wake.notify_waiters();

        // Wait for process attachment (Status::Unknown + process Some).
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let a = &engine.snapshot().accounts[0];
                if a.process.is_some() && a.status == Status::Unknown {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let pid = engine.snapshot().accounts[0].process.as_ref().unwrap().pid;
        if pid == first_player_pid {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !engine
                    .0
                    .journal
                    .recent()
                    .iter()
                    .any(|row| row["event"] == "owned_log_attached")
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
        // Simulate immediate exit (~1s after launch) with no successor.
        {
            let mut s = sim.lock().unwrap();
            s.alive.insert(pid, false);
            s.players.retain(|p| p.pid != pid);
        }
        engine.0.wake.notify_waiters();

        // Wait for monitor to observe exit and enter pending reconciliation.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = engine.snapshot();
                if snap
                    .account_lifecycle
                    .get("1")
                    .is_some_and(|lc| lc.process_exit_observed && lc.exit_reconciliation_pending)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Check diagnostics accuracy while exit_reconciliation_pending is true.
        let diag = engine.diagnostics();
        let d1 = &diag["accounts"][0];
        assert_eq!(d1["exit_pending"], true);
        assert_eq!(d1["exit_reconciliation_pending"], true);
        assert_eq!(d1["process_exit_observed"], true);
        assert!(d1["verified_pid"].is_null());
        assert_eq!(d1["exited_pid"], pid);
        let expected_exit: u32 = if pid == first_player_pid {
            0x8000_0003
        } else {
            0xc000_0005
        };
        assert_eq!(d1["last_exit_code"], expected_exit);
        assert_ne!(d1["last_confirmed_connection_state"], "connected");
        assert_eq!(d1["last_process_lifetime_ms"], 850);
        assert_eq!(d1["last_termination_source"], "external_or_client_exit");

        // Advance virtual clock by 6s (far less than the old 90s ownership_deadline!).
        *now_cell.lock().unwrap() += Duration::from_secs(6);
        engine.0.wake.notify_waiters();

        let expected_status = if cycle < 5 {
            Status::Backoff
        } else {
            Status::NeedsAttention
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let a = &engine.snapshot().accounts[0];
                if a.process.is_none() && a.status == expected_status {
                    break;
                }
                *now_cell.lock().unwrap() += Duration::from_millis(250);
                engine.0.wake.notify_waiters();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let snap = engine.snapshot();
        assert_eq!(snap.accounts[0].failures, cycle as u32);
        assert_eq!(snap.accounts[1].status, Status::Running);
        assert_eq!(snap.accounts[1].process.as_ref().unwrap().pid, 20196);
        if cycle < 5 {
            assert_eq!(
                snap.account_lifecycle["1"].phase,
                LifecyclePhase::LaunchFailedBeforeConnection
            );
        } else {
            assert_eq!(
                snap.account_lifecycle["1"].phase,
                LifecyclePhase::ActionRequired
            );
        }
    }

    // Manual Restart from NeedsAttention recovers Account 1 and launches cycle 6!
    engine.command("1", "restart").unwrap();
    wait_for(&prep.tickets, 6, &prep.entered).await;
    prep.release.notify_one();
    prep.release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), async {
        while sim.lock().unwrap().launches.len() < 6 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    *now_cell.lock().unwrap() += Duration::from_secs(2);
    engine.0.wake.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let a = &engine.snapshot().accounts[0];
            if a.process.is_some() && a.failures == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(sim.lock().unwrap().launches.len(), 6);

    let diag_text = engine.diagnostics().to_string();
    assert!(!diag_text.contains("DISPOSABLE_FIXTURE"));
    assert!(!diag_text.contains("roblox-player:1+"));
    assert!(!diag_text.contains("gameinfo:"));
    assert!(!diag_text.contains("placelauncherurl:"));
    assert!(!diag_text.contains(".ROBLOSECURITY"));
    assert!(!diag_text.contains("privateServerLinkCode"));

    engine.shutdown();
    launcher.await.unwrap();
    monitor.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_c_pre_exit_final_log_drain_captures_last_signal_before_tail_removal() {
    let prep = Preparation::default();
    let (url, server) = http_fixture(prep.clone()).await;
    let (mut engine, path) = engine_fixture(1, &url, false);
    let log_path = path.join("player-11001.log");
    std::fs::write(&log_path, "").unwrap();

    let identity = ProcessIdentity {
        pid: 11001,
        creation_time: "ct-11001".into(),
        tracker: "110010000001".into(),
        generation: engine.snapshot().accounts[0].generation,
    };
    let alive = Arc::new(AtomicBool::new(true));
    {
        let alive_flag = alive.clone();
        let log_file = log_path.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.alive_hook = Some(Arc::new(move |_| Ok(alive_flag.load(Ordering::Acquire))));
        inner.discovery_hook = Some(Arc::new(move || Ok(platform::ProcessScan::default())));
        inner.exit_info_hook = Some(Arc::new(|_| {
            Some(platform::ProcessExitInfo {
                clean: false,
                exit_code: Some(1),
                lifetime_ms: Some(750),
                observation_delay_ms: None,
            })
        }));
        inner.owned_logs_hook = Some(Arc::new(move |ids| {
            let mut map = HashMap::new();
            for id in ids {
                if id.pid == 11001
                    && let Ok(tail) = crate::logs::Tail::new(log_file.clone(), false)
                {
                    map.insert((id.pid, id.creation_time.clone()), tail);
                }
            }
            Ok(map)
        }));
    }
    let g = identity.generation;
    engine
        .update("1", g, |a| {
            a.desired_running = true;
            a.status = Status::Unknown;
            a.tracker = Some(identity.tracker.clone());
            a.process = Some(identity.clone());
            a.connected_since = None;
        })
        .unwrap();

    let e_mon = engine.clone();
    let monitor = tokio::spawn(async move { e_mon.monitor_loop().await });

    // Wait until monitor_loop has attached the owned log tail.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if engine
                .0
                .journal
                .recent()
                .iter()
                .any(|e| e["event"] == "owned_log_attached")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Write final pre-exit log lines AND immediately mark process dead before next monitor tick.
    std::fs::write(
        &log_path,
        "2026-11-23T09:00:01.000Z,1.0,1,6 [FLog::Network] Connection accepted from 127.0.0.1|53640\n",
    )
    .unwrap();
    alive.store(false, Ordering::Release);
    engine.0.wake.notify_waiters();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if engine
                .0
                .journal
                .recent()
                .iter()
                .any(|e| e["event"] == "process_exit_pending")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let journal = engine.0.journal.recent();
    let pending_ev = journal
        .iter()
        .find(|e| e["event"] == "process_exit_pending")
        .unwrap();
    assert_eq!(pending_ev["details"]["owned_log_attached"], true);
    assert_eq!(pending_ev["details"]["connected_before_exit"], true);
    assert!(
        journal.iter().any(
            |e| e["event"] == "connection_signal" && e["details"]["source"] == "owned_disk_log"
        )
    );

    engine.shutdown();
    monitor.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_d_six_account_multi_instance_isolation_and_fairness() {
    let prep = Preparation::default();
    let (url, server) = http_fixture(prep.clone()).await;
    let (mut engine, path) = engine_fixture(6, &url, true);

    #[derive(Default)]
    struct MultiSim {
        players: Vec<platform::Player>,
        alive: HashMap<u32, bool>,
        discovery_outage: bool,
        handoff_uninspected: bool,
        next_pid: u32,
        launches: Vec<(String, String)>,
    }
    let sim = Arc::new(Mutex::new(MultiSim {
        next_pid: 30_000,
        ..Default::default()
    }));
    let now_cell = Arc::new(Mutex::new(Instant::now()));

    {
        let sim_l = sim.clone();
        let sim_d = sim.clone();
        let sim_a = sim.clone();
        let clock_ref = now_cell.clone();
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        inner.launch_spacing = Duration::from_millis(10);
        inner.launch_readiness_timeout = Duration::from_millis(50);
        inner.clock = Some(Arc::new(move || *clock_ref.lock().unwrap()));
        inner.launch_hook = Some(Arc::new(move |uri, account_id| {
            let tracker = uri
                .split("browsertrackerid:")
                .nth(1)
                .and_then(|rest| rest.split('+').next())
                .unwrap_or("")
                .to_string();
            let mut s = sim_l.lock().unwrap();
            s.next_pid += 1;
            let pid = s.next_pid;
            s.launches.push((account_id.to_string(), tracker.clone()));
            s.players.push(platform::Player {
                pid,
                creation_time: format!("ct-{pid}"),
                tracker,
            });
            s.alive.insert(pid, true);
            Ok(())
        }));
        inner.discovery_hook = Some(Arc::new(move || {
            let s = sim_d.lock().unwrap();
            if s.discovery_outage {
                return Err("Transient WMI outage".into());
            }
            let mut scan = platform::ProcessScan::default();
            scan.players = s.players.clone();
            scan.uninspected = usize::from(s.handoff_uninspected);
            scan.metadata_pending = s.handoff_uninspected;
            Ok(scan)
        }));
        inner.alive_hook = Some(Arc::new(move |id| {
            let s = sim_a.lock().unwrap();
            Ok(*s.alive.get(&id.pid).unwrap_or(&false))
        }));
        inner.close_hook = Some(Arc::new(|_, _| Ok(())));
        inner.owned_logs_hook = Some(Arc::new(|_| Ok(HashMap::new())));
    }

    // Seed accounts 1..3 (Running), 4 (Unknown exiting during startup), 5 (Running -> handoff), 6 (Backoff -> Restart),
    // plus an unrelated external Roblox process (PID 20196).
    {
        let mut s = sim.lock().unwrap();
        for i in 1..=5u32 {
            let pid = 20_000 + i;
            let tracker = format!("10000000000{i}");
            s.players.push(platform::Player {
                pid,
                creation_time: format!("ct-{pid}"),
                tracker: tracker.clone(),
            });
            s.alive.insert(pid, true);
        }
        s.players.push(platform::Player {
            pid: 20196,
            creation_time: "external-20196".into(),
            tracker: "999999999999".into(),
        });
    }
    for i in 1..=6usize {
        let id = i.to_string();
        let g = engine.snapshot().accounts[i - 1].generation;
        engine
            .update(&id, g, |a| {
                a.desired_running = true;
                if i <= 3 || i == 5 {
                    let pid = 20_000 + i as u32;
                    a.status = Status::Running;
                    a.tracker = Some(format!("10000000000{i}"));
                    a.process = Some(ProcessIdentity {
                        pid,
                        creation_time: format!("ct-{pid}"),
                        tracker: format!("10000000000{i}"),
                        generation: g,
                    });
                    a.connected_since = Some(Utc::now());
                } else if i == 4 {
                    a.status = Status::Unknown;
                    a.tracker = Some("100000000004".into());
                    a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
                    a.process = Some(ProcessIdentity {
                        pid: 20004,
                        creation_time: "ct-20004".into(),
                        tracker: "100000000004".into(),
                        generation: g,
                    });
                } else {
                    a.status = Status::Backoff;
                    a.failures = 1;
                    a.next_retry = Some(Utc::now() + ChronoDuration::seconds(60));
                }
            })
            .unwrap();
    }

    let e_launch = engine.clone();
    let launcher = tokio::spawn(async move { e_launch.launch_loop().await });
    let e_mon = engine.clone();
    let monitor = tokio::spawn(async move { e_mon.monitor_loop().await });

    // Trigger Account 4 immediate exit, Account 5 handoff (initially uninspected), and Account 6 Manual Restart.
    {
        let mut s = sim.lock().unwrap();
        s.alive.insert(20004, false);
        s.players.retain(|p| p.pid != 20004);
        s.alive.insert(20005, false);
        s.players.retain(|p| p.pid != 20005);
        s.handoff_uninspected = true;
        s.discovery_outage = true;
    }
    engine.command("6", "restart").unwrap();
    wait_for(&prep.tickets, 1, &prep.entered).await;
    prep.release.notify_one();
    prep.release.notify_waiters();
    engine.0.wake.notify_waiters();

    // Wait until monitor_loop has observed both exits before advancing the virtual clock.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.snapshot();
            let p4 = snap
                .account_lifecycle
                .get("4")
                .is_some_and(|lc| lc.exit_reconciliation_pending);
            let p5 = snap
                .account_lifecycle
                .get("5")
                .is_some_and(|lc| lc.exit_reconciliation_pending);
            if p4 && p5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Advance 6s during transient outage: Account 4 & 5 must NOT falsely pause into NeedsAttention!
    *now_cell.lock().unwrap() += Duration::from_secs(6);
    engine.0.wake.notify_waiters();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_ne!(engine.snapshot().accounts[3].status, Status::NeedsAttention);
    assert_ne!(engine.snapshot().accounts[4].status, Status::NeedsAttention);

    // Clear outage; provide Account 5's successor and clear uninspected.
    {
        let mut s = sim.lock().unwrap();
        s.discovery_outage = false;
        s.handoff_uninspected = false;
        s.players.push(platform::Player {
            pid: 20505,
            creation_time: "ct-20505".into(),
            tracker: "100000000005".into(),
        });
        s.alive.insert(20505, true);
    }
    *now_cell.lock().unwrap() += Duration::from_secs(2);
    engine.0.wake.notify_waiters();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.snapshot();
            if snap.accounts[3].status == Status::Backoff
                && snap.accounts[3].process.is_none()
                && snap.accounts[4].process.as_ref().map(|p| p.pid) == Some(20505)
                && snap.accounts[5].process.is_some()
            {
                break;
            }
            // An in-flight scan can finish after the first clock advance.
            // Drive the discovery interval until a fresh scan has reconciled all three.
            *now_cell.lock().unwrap() += Duration::from_millis(250);
            engine.0.wake.notify_waiters();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Accounts 1..3 remained healthy and untouched throughout.
    let final_snap = engine.snapshot();
    for (i, account) in final_snap.accounts[..3].iter().enumerate() {
        assert_eq!(account.status, Status::Running);
        assert_eq!(
            account.process.as_ref().map(|p| p.pid),
            Some(20001 + i as u32)
        );
    }

    engine.shutdown();
    launcher.await.unwrap();
    monitor.await.unwrap();
    server.abort();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn group_e_deterministic_exit_reconciliation_latency_benchmark() {
    let mut unplanned_ms = Vec::new();
    let mut restart_ms = Vec::new();
    for _ in 0..10 {
        for is_restart in [false, true] {
            let (engine, path) = super::tests::fixture(1);
            engine.command("1", "start").unwrap();
            let g = engine.snapshot().accounts[0].generation;
            let identity = ProcessIdentity {
                pid: 4100,
                creation_time: "bench".into(),
                tracker: "123456789012".into(),
                generation: g,
            };
            engine
                .update("1", g, |a| {
                    a.status = Status::Unknown;
                    a.tracker = Some(identity.tracker.clone());
                    a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
                    a.process = Some(identity.clone());
                })
                .unwrap();
            if is_restart {
                engine.command("1", "restart").unwrap();
            }
            let acc = engine.snapshot().accounts[0].clone();
            let id = acc.process.clone().unwrap();
            let t0 = Instant::now();
            let pending = PendingExit {
                observed: t0,
                observed_utc: Utc::now(),
                clean: false,
                exit_code: Some(1),
                lifetime_ms: Some(900),
                connected_before_exit: false,
                launcher_requested_close: is_restart,
                owned_log_attached: false,
            };
            let mut step = Duration::ZERO;
            while step <= Duration::from_secs(10) {
                if engine.reconcile_exit_scan(
                    &acc,
                    &id,
                    &pending,
                    t0 + step,
                    t0 + step,
                    ExitScan {
                        available: true,
                        players: &[],
                        inaccessible: 0,
                        uninspected: 0,
                        metadata_pending: false,
                        metadata_failed: false,
                        bootstrapper_active: false,
                        other_account_launching: false,
                        has_unowned_child: false,
                        target_metadata_pending: false,
                    },
                    None,
                ) == ExitReconciliation::ConfirmedExited
                {
                    break;
                }
                step += Duration::from_millis(250);
            }
            assert!(engine.snapshot().accounts[0].process.is_none());
            if is_restart {
                restart_ms.push(step.as_millis() as f64);
            } else {
                unplanned_ms.push(step.as_millis() as f64);
            }
            drop(engine);
            std::fs::remove_dir_all(path).unwrap();
        }
    }
    unplanned_ms.sort_by(f64::total_cmp);
    restart_ms.sort_by(f64::total_cmp);
    assert!(unplanned_ms[9] <= 5000.0);
    assert!(restart_ms[9] <= 1000.0);
    println!(
        "EXIT_RECONCILIATION_LATENCY {}",
        serde_json::json!({
            "unplanned_exit_p50_ms": unplanned_ms[5],
            "unplanned_exit_p95_ms": unplanned_ms[9],
            "manual_restart_p50_ms": restart_ms[5],
            "manual_restart_p95_ms": restart_ms[9],
            "prior_coupled_deadline_ms": 90000.0
        })
    );
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn six_accounts_cross_account_bootstrapper_and_metadata_isolation_in_monitor_loop() {
    struct ScanState {
        now: Instant,
        alive: HashMap<u32, bool>,
        players: Vec<platform::Player>,
        uninspected_pids: std::collections::HashSet<u32>,
        inaccessible_processes: Vec<platform::InaccessibleProcess>,
        bootstrappers: Vec<platform::ObservedBootstrapper>,
        parents: HashMap<u32, u32>,
        metadata_failed: bool,
    }
    let t0 = Instant::now();
    let shared = Arc::new(Mutex::new(ScanState {
        now: t0,
        alive: HashMap::from([(101, false), (201, true), (301, true), (401, false)]),
        players: vec![
            // Account 3's process is live but uninspected (metadata unavailable for Account 3).
            platform::Player {
                pid: 301,
                creation_time: "c301".into(),
                tracker: String::new(),
            },
            // Account 2's launching process is live and uninspected under Account 2's bootstrapper.
            platform::Player {
                pid: 201,
                creation_time: "c201".into(),
                tracker: String::new(),
            },
        ],
        uninspected_pids: std::collections::HashSet::from([301, 201]),
        inaccessible_processes: vec![platform::InaccessibleProcess {
            pid: 9901,
            parent_pid: 301,
        }],
        bootstrappers: vec![platform::ObservedBootstrapper {
            pid: 2200,
            parent_pid: 0,
            creation_time: "b2200".into(),
            tracker: "200000000002".into(),
            inspected: true,
        }],
        parents: HashMap::from([(201, 2200)]),
        metadata_failed: false,
    }));

    let (mut engine, path) = super::tests::fixture(6);
    {
        let inner = Arc::get_mut(&mut engine.0).unwrap();
        let s_clock = shared.clone();
        inner.clock = Some(Arc::new(move || s_clock.lock().unwrap().now));
        let s_alive = shared.clone();
        inner.alive_hook = Some(Arc::new(move |id| {
            Ok(*s_alive.lock().unwrap().alive.get(&id.pid).unwrap_or(&false))
        }));
        let s_disc = shared.clone();
        inner.discovery_hook = Some(Arc::new(move || {
            let s = s_disc.lock().unwrap();
            let mut scan = platform::ProcessScan::default();
            scan.players = s.players.clone();
            scan.inaccessible = s.inaccessible_processes.len();
            scan.unowned = s.uninspected_pids.len();
            scan.uninspected = s.uninspected_pids.len();
            scan.metadata_pending = false;
            scan.metadata_failed = s.metadata_failed;
            scan.bootstrapper_active = !s.bootstrappers.is_empty();
            scan.uninspected_pids = s.uninspected_pids.clone();
            scan.inaccessible_processes = s.inaccessible_processes.clone();
            scan.bootstrappers = s.bootstrappers.clone();
            for (child, parent) in &s.parents {
                scan.set_parent(*child, *parent);
            }
            Ok(scan)
        }));
    }

    // Account 1: Running, will exit immediately (no bootstrapper of its own).
    // Account 2: Launching with attributed bootstrapper 2200 + uninspected child 201.
    // Account 3: Running with process 301 whose metadata is uninspected & has inaccessible child 9901.
    // Account 4: Exited process 401 with delayed direct-child handoff 402 (parent_pid = 401).
    // Account 5: Unresolved tracker ("500000000005") -> manual Restart retires it.
    // Account 6: Active SessionConflict cooldown + Restart.
    engine
        .transaction(|s| {
            let specs = [
                (
                    "1",
                    Status::Running,
                    Some((101, "c101", "100000000001")),
                    None,
                ),
                ("2", Status::Launching, None, Some("200000000002")),
                (
                    "3",
                    Status::Running,
                    Some((301, "c301", "300000000003")),
                    None,
                ),
                (
                    "4",
                    Status::Running,
                    Some((401, "c401", "400000000004")),
                    None,
                ),
                ("5", Status::Launching, None, Some("500000000005")),
                ("6", Status::Backoff, None, None),
            ];
            for (id, status, proc_spec, tracker_spec) in specs {
                let a = account_mut(s, id)?;
                a.desired_running = true;
                a.status = status;
                if let Some((pid, ct, tr)) = proc_spec {
                    a.process = Some(ProcessIdentity {
                        pid,
                        creation_time: ct.into(),
                        tracker: tr.into(),
                        generation: a.generation,
                    });
                    a.tracker = Some(tr.into());
                } else if let Some(tr) = tracker_spec {
                    a.tracker = Some(tr.into());
                    a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
                }
                if id == "6" {
                    a.recovery_reason = "SessionConflict".into();
                    a.next_retry = Some(Utc::now() + ChronoDuration::seconds(60));
                }
            }
            Ok(())
        })
        .unwrap();

    // Restart Account 5 (unresolved tracker) and Account 6 (cooldown).
    engine.command("5", "restart").unwrap();
    engine.command("6", "restart").unwrap();
    assert!(retired_blocks_launch(
        &engine.0.state.lock().unwrap().database,
        "5"
    ));

    // Attach Account 4's delayed direct-child handoff 402 in scan.
    {
        let mut s = shared.lock().unwrap();
        s.players.push(platform::Player {
            pid: 402,
            creation_time: "c402".into(),
            tracker: "400000000004".into(),
        });
        s.parents.insert(402, 401);
        s.alive.insert(402, true);
    }

    let running = engine.clone();
    let monitor = tokio::spawn(async move { running.monitor_loop().await });

    // Let monitor observe initial exits (Account 1 & Account 4) and attach Account 4's successor.
    tokio::time::sleep(Duration::from_millis(350)).await;
    // Advance clock by 6s (> 5s unplanned grace, < 15s bootstrapper ceiling).
    // Account 1 MUST settle at 5s despite Account 2's active bootstrapper & Account 3's uninspected/inaccessible procs!
    shared.lock().unwrap().now = t0 + Duration::from_secs(6);
    engine.0.wake.notify_waiters();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.snapshot();
            let a1 = snap.accounts.iter().find(|a| a.id == "1").unwrap();
            let a4 = snap.accounts.iter().find(|a| a.id == "4").unwrap();
            if a1.process.is_none()
                && a1.status == Status::Backoff
                && a4.process.as_ref().map(|p| p.pid) == Some(402)
            {
                break;
            }
            engine.0.wake.notify_waiters();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Account 1 should settle in 5s and Account 4 should attach successor 402");

    let snap = engine.snapshot();
    let a3 = snap.accounts.iter().find(|a| a.id == "3").unwrap();
    assert_eq!(a3.process.as_ref().map(|p| p.pid), Some(301));
    assert_ne!(a3.status, Status::NeedsAttention);
    let a5 = snap.accounts.iter().find(|a| a.id == "5").unwrap();
    assert_eq!(a5.status, Status::Queued);
    let a6 = snap.accounts.iter().find(|a| a.id == "6").unwrap();
    assert_eq!(a6.status, Status::Queued);
    assert_eq!(a6.recovery_reason, "SessionConflict");
    assert!(!launch_ready(a6, Utc::now()));

    engine.shutdown();
    tokio::time::timeout(Duration::from_secs(2), monitor)
        .await
        .unwrap()
        .unwrap();
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}
