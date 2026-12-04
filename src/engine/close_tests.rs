use super::*;

struct Fixture {
    engine: Engine,
    path: std::path::PathBuf,
}

#[test]
fn duplicate_session_restart_keeps_cooldown_after_verified_exit() {
    for code in [264, 273] {
        let f = Fixture::new();
        f.engine
            .signal("1", f.account().generation, Signal::SessionLost(Some(code)));
        let deadline = f.account().next_retry.unwrap();
        f.engine.command("1", "restart").unwrap();
        assert!(f.engine.command("1", "restart").is_err());
        let a = f.account();
        f.engine
            .confirmed_exit("1", a.generation, a.process.as_ref().unwrap(), false);
        assert_eq!(f.account().next_retry, Some(deadline));
        assert!(!launch_ready(
            &f.account(),
            deadline - ChronoDuration::seconds(1)
        ));
        assert!(launch_ready(&f.account(), deadline));
    }
}

#[test]
fn afk_disconnect_278_recovers_after_grace_and_cancels_on_reconnect() {
    let f = Fixture::new();
    let event = crate::logs::parse_event("[FLog::Network] Sending disconnect with reason: 278")
        .expect("278 must be parsed as terminal event");
    let before = f.account();
    f.engine.observe(
        "1",
        before.generation,
        before.process.as_ref().unwrap(),
        Observation::DiskLog(event),
    );
    let mid = f.account();
    assert_eq!(mid.status, Status::Reconnecting);
    assert_eq!(mid.recovery_reason, "AfkKick");

    f.engine.signal("1", mid.generation, Signal::Connected);
    assert_eq!(f.account().status, Status::Running);
    assert!(f.account().close_intent.is_none());

    f.engine.observe(
        "1",
        f.account().generation,
        f.account().process.as_ref().unwrap(),
        Observation::DiskLog(event),
    );
    f.engine.elapse_reconnect_grace("1", f.account().generation);
    let mut attempts = CloseAttempts::default();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    let after_close = f.account();
    f.engine.confirmed_exit(
        "1",
        after_close.generation,
        after_close.process.as_ref().unwrap(),
        false,
    );
    assert!(f.account().desired_running);
    assert_eq!(f.account().status, Status::Backoff);
}

#[test]
fn concurrent_restart_and_clean_exit_preserve_single_operation_and_rate_limit_cooldown() {
    let f = Fixture::new();
    let first = f.engine.command("1", "restart").unwrap();
    let second = f.engine.command("1", "restart").unwrap_err();
    assert!(second.contains("Restart is already in progress"));
    assert_eq!(f.account().operation_id, Some(first.id));

    let f2 = Fixture::new();
    let cooldown_until = Utc::now() + ChronoDuration::seconds(55);
    f2.engine
        .update("1", f2.account().generation, |a| {
            a.recovery_reason = "RateLimit".into();
            a.next_retry = Some(cooldown_until);
            a.status = Status::Backoff;
        })
        .unwrap();
    let acc = f2.account();
    f2.engine
        .confirmed_exit("1", acc.generation, acc.process.as_ref().unwrap(), true);
    assert_eq!(f2.account().recovery_reason, "RateLimit");
    assert_eq!(f2.account().next_retry, Some(cooldown_until));
}

#[test]
fn slow_post_force_teardown_defers_retermination_and_recovers_on_confirmed_exit() {
    let f = Fixture::new();
    f.engine.command("1", "restart").unwrap();
    let mut attempts = CloseAttempts::default();
    let t0 = Instant::now();
    let players = f.players();
    let mut calls = Vec::new();
    assert!(
        f.engine
            .close_owned(
                &f.account(),
                t0,
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    calls.push(force);
                    Ok(())
                }
            )
            .unwrap()
    );
    assert_eq!(calls, vec![false]);

    assert!(
        f.engine
            .close_owned(
                &f.account(),
                t0 + Duration::from_secs(6),
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    calls.push(force);
                    Ok(())
                }
            )
            .unwrap()
    );
    assert_eq!(calls, vec![false, true]);

    for offset in [7, 8, 9, 10, 12, 20, 29] {
        assert!(
            !f.engine
                .close_owned(
                    &f.account(),
                    t0 + Duration::from_secs(offset),
                    &mut attempts,
                    || panic!("pending post-force teardown must not rediscover"),
                    |_, _| panic!("must not re-terminate during post-force kernel teardown")
                )
                .unwrap(),
            "offset={offset}"
        );
        assert_ne!(f.account().status, Status::NeedsAttention);
    }

    let acc = f.account();
    f.engine
        .confirmed_exit("1", acc.generation, acc.process.as_ref().unwrap(), false);
    assert_eq!(f.account().status, Status::Queued);
    assert!(launch_ready(&f.account(), Utc::now()));
}

#[test]
fn force_termination_timeout_transitions_to_needs_attention_and_recovers_if_late_exit_arrives() {
    for mode in ["stop", "recovery"] {
        let f = Fixture::new();
        if mode == "stop" {
            f.engine.command("1", "stop").unwrap();
        } else {
            f.recovery();
        }
        let mut attempts = CloseAttempts::default();
        let t0 = Instant::now();
        let players = f.players();
        let mut calls = Vec::new();
        assert!(
            f.engine
                .close_owned(
                    &f.account(),
                    t0,
                    &mut attempts,
                    || Ok(players.clone()),
                    |_, force| {
                        calls.push(force);
                        Ok(())
                    }
                )
                .unwrap()
        );
        assert!(
            f.engine
                .close_owned(
                    &f.account(),
                    t0 + Duration::from_secs(6),
                    &mut attempts,
                    || Ok(players.clone()),
                    |_, force| {
                        calls.push(force);
                        Ok(())
                    }
                )
                .unwrap()
        );
        assert_eq!(calls, vec![false, true]);
        assert!(
            !f.engine
                .close_owned(
                    &f.account(),
                    t0 + Duration::from_secs(35),
                    &mut attempts,
                    || panic!("must wait until FORCE_EXIT_TIMEOUT"),
                    |_, _| panic!("must not re-terminate"),
                )
                .unwrap()
        );
        let err = f
            .engine
            .close_owned(
                &f.account(),
                t0 + Duration::from_secs(36),
                &mut attempts,
                || Ok(players.clone()),
                |_, _| panic!("timeout must report failure instead of re-terminating"),
            )
            .unwrap_err();
        assert!(err.contains("timed out"));
        let paused = f.account();
        assert_eq!(paused.status, Status::NeedsAttention);
        assert_eq!(paused.last_error.as_deref(), Some(CLOSE_FAILED_ERROR));
        assert!(paused.close_intent.as_ref().unwrap().denied);
        assert_eq!(calls, vec![false, true]);

        f.engine.confirmed_exit(
            "1",
            paused.generation,
            paused.process.as_ref().unwrap(),
            false,
        );
        let after = f.account();
        if mode == "stop" {
            assert_eq!(after.status, Status::Stopped);
        } else {
            assert_eq!(after.status, Status::Backoff);
            assert!(after.close_intent.is_none());
            assert!(launch_ready(&after, Utc::now() + ChronoDuration::hours(1)));
        }
    }
}

#[test]
fn manual_restart_and_process_exit_during_pending_force_termination_do_not_reterminate_or_pause() {
    // 1. Manual Restart during pending force termination preserves the wait instead of re-terminating.
    let f = Fixture::new();
    f.recovery();
    let mut attempts = CloseAttempts::default();
    let t0 = Instant::now();
    let players = f.players();
    let mut calls = Vec::new();
    assert!(
        f.engine
            .close_owned(
                &f.account(),
                t0,
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    calls.push(force);
                    Ok(())
                }
            )
            .unwrap()
    );
    assert!(
        f.engine
            .close_owned(
                &f.account(),
                t0 + Duration::from_secs(6),
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    calls.push(force);
                    Ok(())
                }
            )
            .unwrap()
    );
    f.engine.command("1", "restart").unwrap();
    assert!(
        !f.engine
            .close_owned(
                &f.account(),
                t0 + Duration::from_secs(8),
                &mut attempts,
                || panic!("manual restart during pending force teardown must wait for exit"),
                |_, _| panic!("must not issue second TerminateProcess"),
            )
            .unwrap()
    );
    assert_eq!(f.account().status, Status::Queued);
    assert_eq!(calls, vec![false, true]);
    let pending_restart = f.account();
    f.engine.confirmed_exit(
        "1",
        pending_restart.generation,
        pending_restart.process.as_ref().unwrap(),
        false,
    );
    assert_eq!(f.account().status, Status::Queued);
    assert!(launch_ready(&f.account(), Utc::now()));

    // 2. Immediate exit after force (or graceful) submission defers instead of pausing, even during metadata unavailability.
    for reason in ["manual_stop", "recovery"] {
        let f2 = Fixture::new();
        if reason == "manual_stop" {
            f2.engine.command("1", "stop").unwrap();
        } else {
            f2.recovery();
        }
        let mut a2 = CloseAttempts::default();
        assert_eq!(f2.tick(&f2.account(), t0, &mut a2), vec![false]);
        assert!(
            !f2.engine
                .close_owned(
                    &f2.account(),
                    t0 + Duration::from_secs(2),
                    &mut a2,
                    || Ok(Vec::new()),
                    |_, _| panic!("absent process must defer"),
                )
                .unwrap()
        );
        assert_ne!(f2.account().status, Status::NeedsAttention);
        assert!(
            !f2.engine
                .close_owned(
                    &f2.account(),
                    t0 + Duration::from_secs(3),
                    &mut a2,
                    || Err("metadata unavailable".into()),
                    |_, _| panic!("unavailable metadata must defer"),
                )
                .unwrap()
        );
        assert_ne!(f2.account().status, Status::NeedsAttention);
    }

    // 3. Multiple accounts terminate independently without sharing close/denial state.
    let f3 = Fixture::new();
    f3.engine.command("1", "stop").unwrap();
    f3.engine.command("2", "restart").unwrap();
    let mut a3 = CloseAttempts::default();
    let players3 = f3.players();
    let accounts3 = f3.engine.snapshot().accounts;
    assert!(
        f3.engine
            .close_owned(
                &accounts3[0],
                t0,
                &mut a3,
                || Ok(players3.clone()),
                |_, _| Ok(()),
            )
            .unwrap()
    );
    assert!(
        f3.engine
            .close_owned(
                &accounts3[0],
                t0 + Duration::from_secs(6),
                &mut a3,
                || Ok(players3.clone()),
                |_, _| Ok(()),
            )
            .unwrap()
    );
    assert!(
        f3.engine
            .close_owned(
                &accounts3[1],
                t0 + Duration::from_secs(6),
                &mut a3,
                || Ok(players3.clone()),
                |p, force| {
                    assert_eq!(p.pid, accounts3[1].process.as_ref().unwrap().pid);
                    assert!(!force);
                    Ok(())
                },
            )
            .unwrap()
    );
    assert!(
        !f3.engine
            .close_owned(
                &f3.account(),
                t0 + Duration::from_secs(8),
                &mut a3,
                || panic!("account 1 pending force must defer"),
                |_, _| panic!("account 1 must not re-terminate"),
            )
            .unwrap()
    );
    f3.engine.confirmed_exit(
        "2",
        accounts3[1].generation,
        accounts3[1].process.as_ref().unwrap(),
        true,
    );
    let after3 = f3.engine.snapshot().accounts;
    assert_eq!(after3[0].status, Status::Stopping);
    assert_eq!(after3[1].status, Status::Queued);
    assert!(launch_ready(&after3[1], Utc::now()));

    // 4. Process handoff during shutdown: force close on old parent clears upon handoff, and successor closes cleanly.
    let f4 = Fixture::new();
    f4.engine.command("1", "stop").unwrap();
    let mut a4 = CloseAttempts::default();
    let original4 = f4.account();
    let old_id4 = original4.process.clone().unwrap();
    let players4 = f4.players();
    assert!(
        f4.engine
            .close_owned(
                &original4,
                t0,
                &mut a4,
                || Ok(players4.clone()),
                |_, force| {
                    assert!(!force);
                    Ok(())
                }
            )
            .unwrap()
    );
    assert!(
        f4.engine
            .close_owned(
                &f4.account(),
                t0 + Duration::from_secs(6),
                &mut a4,
                || Ok(players4.clone()),
                |_, force| {
                    assert!(force);
                    Ok(())
                }
            )
            .unwrap()
    );
    let mut handoff_players = players4;
    handoff_players[0].pid += 100;
    handoff_players[0].creation_time = "shutdown-handoff".into();
    assert!(
        f4.engine
            .reconcile_exit(&original4, &old_id4, true, &handoff_players, false)
    );
    a4.remove(&old_id4);
    let successor4 = f4.account();
    assert_eq!(successor4.status, Status::Stopping);
    assert_eq!(successor4.process.as_ref().unwrap().pid, old_id4.pid + 100);
    assert!(
        f4.engine
            .close_owned(
                &successor4,
                t0 + Duration::from_secs(7),
                &mut a4,
                || Ok(handoff_players.clone()),
                |p, force| {
                    assert_eq!(p.pid, old_id4.pid + 100);
                    assert!(!force);
                    Ok(())
                }
            )
            .unwrap()
    );
    let successor_id4 = successor4.process.clone().unwrap();
    f4.engine
        .confirmed_exit("1", successor4.generation, &successor_id4, true);
    assert_eq!(f4.account().status, Status::Stopped);
}

#[test]
fn shared_outage_replacement_does_not_consume_an_account_attempt() {
    let f = Fixture::new();
    f.recovery();
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.failures = 4;
            a.recovery_reason = "Network".into();
        })
        .unwrap();
    let mut attempts = CloseAttempts::default();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    let a = f.account();
    assert_eq!(a.failures, 4);
    assert_eq!(a.status, Status::Backoff);
    f.engine
        .confirmed_exit("1", a.generation, a.process.as_ref().unwrap(), false);
    assert_eq!(f.account().failures, 4);
    assert!(launch_ready(&f.account(), Utc::now()));
}

#[test]
fn temporary_network_or_launch_gate_loss_defers_recovery_without_denial() {
    for network in [false, true] {
        let f = Fixture::new();
        f.recovery();
        f.engine
            .transaction(|s| {
                s.network_suspended = network;
                Ok(())
            })
            .unwrap();
        f.engine.0.launch_allowed.store(network, Ordering::Release);
        let before = f.account();
        let mut attempts = CloseAttempts::default();
        assert!(
            !f.engine
                .close_owned(
                    &before,
                    Instant::now(),
                    &mut attempts,
                    || panic!("environment unavailable"),
                    |_, _| panic!("no close during outage")
                )
                .unwrap()
        );
        assert_ne!(f.account().status, Status::NeedsAttention);
        assert_eq!(f.account().failures, before.failures);
        f.engine
            .transaction(|s| {
                s.network_suspended = false;
                Ok(())
            })
            .unwrap();
        f.engine.0.launch_allowed.store(true, Ordering::Release);
        let players = f.players();
        assert!(
            f.engine
                .close_owned(
                    &f.account(),
                    Instant::now(),
                    &mut attempts,
                    || Ok(players),
                    |_, _| Ok(())
                )
                .unwrap()
        );
    }
}

#[test]
fn reopen_preserves_a_denied_stops_attention_state_and_authority_fence() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let a = f.account();
    let players = f.players();
    assert!(
        f.engine
            .close_owned(
                &a,
                Instant::now(),
                &mut CloseAttempts::default(),
                || Ok(players),
                |_, _| Err("Windows error 5".into())
            )
            .is_err()
    );
    let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "fixture".into()).unwrap();
    let restored = reopened.snapshot().accounts.remove(0);
    assert_eq!(restored.status, Status::NeedsAttention);
    assert!(restored.close_intent.unwrap().denied);
    assert_eq!(restored.process, a.process);
    assert!(!restored.desired_running);
}

#[test]
fn native_stop_failure_completes_the_operation_as_failed_and_preserves_the_process() {
    let f = Fixture::new();
    let op = f.engine.command("1", "stop").unwrap();
    let a = f.account();
    let players = f.players();
    assert!(
        f.engine
            .close_owned(
                &a,
                Instant::now(),
                &mut CloseAttempts::default(),
                || Ok(players),
                |_, _| Err("Windows error 5".into())
            )
            .is_err()
    );
    assert_eq!(f.engine.operation(op.id).unwrap().state, "failed");
    assert_eq!(f.account().process, a.process);
    assert_eq!(f.account().status, Status::NeedsAttention);
}

#[test]
fn repeated_stop_after_reopen_remains_pending_and_rebinds_the_operation() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "fixture".into()).unwrap();
    let op = reopened.command("1", "stop").unwrap();
    let a = reopened.snapshot().accounts.remove(0);
    assert_eq!(a.status, Status::Stopping);
    assert_eq!(op.state, "queued");
    assert_eq!(a.operation_id, Some(op.id));
    assert_eq!(a.close_intent.unwrap().operation_id, Some(op.id));
}

#[test]
fn stop_all_inspection_failure_does_not_skip_verified_candidates_or_report_success() {
    let f = Fixture::new();
    let players = f.players();
    let mut seen = Vec::new();
    let error = f
        .engine
        .close_all_observed_with(
            || Ok((players, 1)),
            |id| {
                seen.push(id.pid);
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(seen.len(), 2);
    assert!(error.contains("2 Roblox") && error.contains("1 could not be inspected"));
    let saved = Store::new(f.path.clone()).unwrap().load().unwrap();
    assert!(saved.accounts.iter().all(|s| !s.account.desired_running));
}

#[test]
fn initial_attachment_rejects_a_tracker_claimed_by_another_account() {
    let f = Fixture::new();
    let first = f.account();
    let identity = first.process.clone().unwrap();
    f.engine
        .transaction(|s| {
            s.database.accounts[0].account.process = None;
            s.database.accounts[1].account.tracker = first.tracker.clone();
            Ok(())
        })
        .unwrap();
    let players = vec![platform::Player {
        pid: identity.pid,
        creation_time: identity.creation_time.clone(),
        tracker: identity.tracker.clone(),
    }];
    f.engine
        .attach_player(&f.account(), identity, &players)
        .unwrap();
    assert!(f.account().process.is_none());
    assert_eq!(f.account().status, Status::NeedsAttention);
}

#[test]
fn stop_reports_pending_until_the_owned_process_exit_is_confirmed() {
    let f = Fixture::new();
    let op = f.engine.command("1", "stop").unwrap();
    assert_eq!(
        serde_json::to_value(&f.account().status).unwrap(),
        "stopping"
    );
    assert_eq!(op.state, "queued");
    let mut attempts = CloseAttempts::default();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    assert_eq!(f.engine.operation(op.id).unwrap().state, "queued");
    let a = f.account();
    f.engine
        .owned_exit_observed(&a, a.process.as_ref().unwrap(), true);
    assert_eq!(f.account().status, Status::Stopped);
    assert_eq!(f.engine.operation(op.id).unwrap().state, "completed");
}

#[test]
fn retired_stop_discovery_outage_defers_without_revoking_explicit_intent() {
    let f = Fixture::new();
    let (old, players) = pending_stop(&f);
    let mut attempts = CloseAttempts::default();
    assert!(
        !f.engine
            .close_retired(
                &old,
                &players,
                Instant::now(),
                &mut attempts,
                || Err("Windows process query failed".into()),
                |_, _| panic!("outage cannot authorize a close")
            )
            .unwrap()
    );
    let current = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    assert!(!current.close_intent.as_ref().unwrap().denied);
    assert_ne!(f.account().status, Status::NeedsAttention);
    assert!(
        f.engine
            .close_retired(
                &current,
                &players,
                Instant::now(),
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    assert!(!force);
                    Ok(())
                }
            )
            .unwrap()
    );
}

#[test]
fn transient_discovery_failure_defers_recovery_without_latching_a_pause() {
    for submitted in [false, true] {
        let f = Fixture::new();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        if submitted {
            assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        }
        let before = f.account();
        let _ = f.engine.close_owned(
            &before,
            now + Duration::from_secs(6),
            &mut attempts,
            || Err("Windows process query failed".into()),
            |_, _| panic!("No close without verification"),
        );
        let waiting = f.account();
        assert_ne!(
            waiting.status,
            Status::NeedsAttention,
            "Temporary discovery failure must not permanently pause recovery"
        );
        assert_eq!(waiting.failures, before.failures);
        assert_eq!(waiting.next_retry, before.next_retry);
        assert!(!waiting.close_intent.as_ref().is_some_and(|i| i.denied));
        assert!(!launch_ready(
            &waiting,
            Utc::now() + ChronoDuration::hours(1)
        ));
        assert_eq!(
            f.tick(&waiting, now + Duration::from_secs(12), &mut attempts),
            vec![submitted]
        );
    }
}

#[test]
fn direct_child_cleanup_reserves_only_one_rejoin_after_exit() {
    let f = Fixture::new();
    f.recovery();
    let old = f.account();
    let mut child = old.process.clone().unwrap();
    child.pid += 100;
    child.creation_time = "new-child".into();
    f.engine
        .update("1", old.generation, |a| {
            attach_surviving_player(a, &child, true, true, false)
        })
        .unwrap();
    let account = f.account();
    assert_eq!(account.failures, 1);
    assert_eq!(account.status, Status::Backoff);
    let mut attempts = CloseAttempts::default();
    let now = Instant::now();
    assert_eq!(f.tick(&account, now, &mut attempts), vec![false]);
    assert_eq!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts),
        vec![true]
    );
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert!(
        f.engine
            .reconcile_exit(&f.account(), &child, true, &[], true)
    );
    assert_eq!(f.account().failures, 1);
    assert!(launch_ready(&f.account(), account.next_retry.unwrap()));
}

#[test]
fn exited_game_waits_for_trackerless_client_and_closes_only_a_verified_handoff() {
    let f = Fixture::new();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let other = f.engine.snapshot().accounts[1].clone();
    f.engine
        .update("1", original.generation, |a| {
            a.auto_recovery = false;
            a.connected_since = Some(Utc::now());
            note_process_exit(a, &identity, true);
        })
        .unwrap();
    assert_eq!(f.account().status, Status::Stopping);
    assert!(!f.account().desired_running);
    let first = f.engine.command("1", "stop").unwrap();
    let second = f.engine.command("1", "stop").unwrap();
    assert_eq!(first.id, second.id);
    f.engine.pause_unresolved_exit(&f.account(), &identity);
    assert_eq!(f.account().process.as_ref(), Some(&identity));
    assert_eq!(f.account().status, Status::NeedsAttention);
    assert!(!launch_ready(&f.account(), Utc::now()));
    let mut players = f.players();
    players[0].pid += 100;
    players[0].creation_time = "verified-child".into();
    let expected_child = players[0].identity(f.account().generation);
    assert!(
        f.engine
            .reconcile_exit(&f.account(), &identity, true, &players, true)
    );
    assert_eq!(f.account().status, Status::Stopping);
    assert_eq!(f.account().process.as_ref(), Some(&expected_child));
    let mut attempts = CloseAttempts::default();
    let now = Instant::now();
    for (offset, force) in [(0, false), (6, true)] {
        assert!(
            f.engine
                .close_owned(
                    &f.account(),
                    now + Duration::from_secs(offset),
                    &mut attempts,
                    || Ok(players.clone()),
                    |p, escalated| {
                        assert_eq!(p, &expected_child);
                        assert_eq!(escalated, force);
                        Ok(())
                    }
                )
                .unwrap()
        );
    }
    assert!(
        f.engine
            .reconcile_exit(&f.account(), &expected_child, true, &players[1..], true)
    );
    assert_eq!(f.account().status, Status::Stopped);
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::days(1)
    ));
    assert_eq!(f.engine.snapshot().accounts[1].process, other.process);
}

#[test]
fn ended_session_without_rejoin_closes_the_verified_client_and_reuses_stop() {
    let f = Fixture::new();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let other = f.engine.snapshot().accounts[1].process.clone();
    f.engine
        .update("1", original.generation, |a| a.auto_recovery = false)
        .unwrap();
    f.engine.observe(
        "1",
        original.generation,
        &identity,
        Observation::DiskLog(
            crate::logs::parse_event("[FLog::Network] Sending disconnect with reason: 285")
                .unwrap(),
        ),
    );
    assert_eq!(f.account().status, Status::Running);
    f.engine.observe(
        "1",
        original.generation,
        &identity,
        Observation::DiskLog(crate::logs::parse_event("[FLog::Network] Connection lost").unwrap()),
    );
    assert_eq!(f.account().status, Status::Stopping);
    f.engine
        .update("1", original.generation, |a| {
            a.disconnected_since = Some(Utc::now() - ChronoDuration::seconds(31))
        })
        .unwrap();
    let mut attempts = CloseAttempts::default();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    assert!(!f.account().desired_running);
    let first = f.engine.command("1", "stop").unwrap();
    f.engine.pause_unresolved_exit(&f.account(), &identity);
    assert_eq!(f.account().status, Status::NeedsAttention);
    assert_eq!(f.engine.command("1", "stop").unwrap().id, first.id);
    assert!(!launch_ready(&f.account(), Utc::now()));
    assert!(
        f.engine
            .reconcile_exit(&f.account(), &identity, true, &[], true)
    );
    assert_eq!(f.account().status, Status::Stopped);
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert_eq!(f.engine.snapshot().accounts[1].process, other);
}

#[test]
fn exited_bootstrap_adopts_a_unique_surviving_client_without_a_second_launch() {
    let f = Fixture::new();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let mut players = f.players();
    players[0].pid += 100;
    players[0].creation_time = "successor-start".into();
    let successor = players[0].identity(original.generation);
    assert!(
        f.engine
            .reconcile_exit(&original, &identity, true, &players, false)
    );
    let current = f.account();
    assert_eq!(current.process, Some(successor));
    assert_eq!(current.status, Status::Unknown);
    assert_eq!(current.failures, original.failures);
    assert_eq!(current.tracker, original.tracker);
    assert!(!launch_ready(
        &current,
        Utc::now() + ChronoDuration::hours(1)
    ));
}

#[test]
fn exited_client_waits_for_fresh_discovery_and_the_launch_handoff_window() {
    let f = Fixture::new();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    assert!(
        !f.engine
            .reconcile_exit(&original, &identity, true, &[], false)
    );
    let waiting = f.account();
    assert_eq!(waiting.process, original.process);
    assert_eq!(waiting.failures, original.failures);
    assert!(!launch_ready(
        &waiting,
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert!(
        f.engine
            .reconcile_exit(&waiting, &identity, true, &[], true)
    );
    let exited = f.account();
    assert!(exited.process.is_none() && exited.tracker.is_none());
    assert_eq!(exited.failures, original.failures + 1);
    assert!(launch_ready(&exited, Utc::now() + ChronoDuration::hours(1)));
}

#[test]
fn exit_reconciliation_rejects_ambiguity_shared_ownership_and_stale_commands() {
    for scenario in [
        "ambiguous",
        "shared",
        "stale",
        "old-process",
        "different-tracker",
    ] {
        let f = Fixture::new();
        let original = f.account();
        let identity = original.process.clone().unwrap();
        let mut players = f.players();
        if scenario != "old-process" {
            players[0].pid += 100;
        }
        match scenario {
            "ambiguous" => players.push(players[0].clone()),
            "shared" => {
                let other = f.engine.snapshot().accounts[1].clone();
                f.engine
                    .update("2", other.generation, |a| {
                        a.tracker = original.tracker.clone()
                    })
                    .unwrap();
            }
            "stale" => {
                f.engine.command("1", "stop").unwrap();
            }
            "different-tracker" => players[0].tracker = "unrelated".into(),
            _ => {}
        }
        assert!(
            !f.engine
                .reconcile_exit(&original, &identity, true, &players, false),
            "{scenario}"
        );
        assert_eq!(f.account().process, original.process, "{scenario}");
        assert!(!launch_ready(
            &f.account(),
            Utc::now() + ChronoDuration::hours(1)
        ));
    }
}

#[test]
fn handoff_discards_old_automatic_authority_but_retains_explicit_commands_and_pauses() {
    for action in ["recover", "stop", "restart", "permission"] {
        let f = Fixture::new();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        match action {
            "recover" => {
                f.recovery();
                assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
            }
            "permission" => {
                let a = f.account();
                f.engine.signal("1", a.generation, Signal::PermissionDenied);
            }
            _ => {
                f.engine.command("1", action).unwrap();
            }
        }
        let original = f.account();
        let identity = original.process.clone().unwrap();
        let mut players = f.players();
        players[0].pid += 100;
        players[0].creation_time = "successor".into();
        assert!(
            f.engine
                .reconcile_exit(&original, &identity, true, &players, false)
        );
        let successor = f.account();
        assert_eq!(successor.failures, original.failures);
        match action {
            "recover" => {
                assert!(successor.close_intent.is_none());
                assert_eq!(successor.recovery_evidence, RecoveryEvidence::Unavailable);
                assert!(
                    f.tick(&successor, now + Duration::from_secs(6), &mut attempts)
                        .is_empty()
                );
                f.engine.observe(
                    "1",
                    successor.generation,
                    successor.process.as_ref().unwrap(),
                    Observation::DiskLog(
                        crate::logs::parse_event("[FLog::Network] Connection accepted").unwrap(),
                    ),
                );
                assert_eq!(f.account().status, Status::Running);
            }
            "permission" => {
                assert_eq!(successor.status, Status::NeedsAttention);
                assert_eq!(successor.recovery_reason, "Permission");
            }
            _ => {
                assert_eq!(successor.close_intent, original.close_intent);
                assert_eq!(
                    f.tick(&successor, now + Duration::from_secs(6), &mut attempts),
                    vec![false]
                );
            }
        }
    }
}

#[test]
fn exit_settlement_decouples_from_ownership_deadline_and_bounds_bootstrapper_wait() {
    let now = Instant::now();
    let utc = Utc::now();
    let pending = PendingExit {
        observed: now,
        observed_utc: utc,
        clean: true,
        exit_code: Some(0),
        lifetime_ms: Some(1200),
        connected_before_exit: false,
        launcher_requested_close: false,
        owned_log_attached: false,
    };
    let mut a = Account::new("1".into(), "fixture".into());
    assert!(!pending.settled(&a, now + Duration::from_secs(4), false));
    assert!(pending.settled(&a, now + Duration::from_secs(5), false));
    // Even with a 90s ownership_deadline still set on the account, confirmed exit settles at 5s.
    a.ownership_deadline = Some(utc + ChronoDuration::seconds(90));
    assert!(!pending.settled(&a, now + Duration::from_secs(4), false));
    assert!(pending.settled(&a, now + Duration::from_secs(5), false));
    // An active bootstrapper during an unplanned pre-connection exit extends grace up to 15s (not 90s).
    assert!(!pending.settled(&a, now + Duration::from_secs(14), true));
    assert!(pending.settled(&a, now + Duration::from_secs(15), true));
}

#[test]
fn connected_game_retires_bootstrap_deadline_and_cleanup_settles_in_one_second() {
    let f = Fixture::new();
    let old = f.account();
    let identity = old.process.as_ref().unwrap();
    f.engine
        .update("1", old.generation, |a| {
            a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90))
        })
        .unwrap();
    f.engine.observe(
        "1",
        old.generation,
        identity,
        Observation::DiskLog(
            crate::logs::parse_event("[FLog::Network] Connection accepted").unwrap(),
        ),
    );
    assert!(f.account().ownership_deadline.is_none());
    f.engine.command("1", "stop").unwrap();
    let now = Instant::now();
    let pending = PendingExit {
        observed: now,
        observed_utc: Utc::now(),
        clean: true,
        exit_code: Some(0),
        lifetime_ms: Some(1200),
        connected_before_exit: true,
        launcher_requested_close: true,
        owned_log_attached: true,
    };
    assert!(!pending.settled(&f.account(), now + Duration::from_millis(999), false));
    assert!(pending.settled(&f.account(), now + Duration::from_secs(1), false));
}

#[test]
fn recovery_flow_replays_redirect_handoff_kick_verification_retry_and_other_account() {
    let f = Fixture::new();
    let other = f.engine.snapshot().accounts[1].clone();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let mut attempts = CloseAttempts::default();
    let now = Instant::now();
    for line in [
        "[FLog::Network] Connection lost",
        "[FLog::Network] Connection accepted",
    ] {
        f.engine.observe(
            "1",
            original.generation,
            &identity,
            Observation::DiskLog(crate::logs::parse_event(line).unwrap()),
        );
    }
    assert!(f.tick(&f.account(), now, &mut attempts).is_empty());
    assert_eq!(f.account().failures, 0);
    let mut players = f.players();
    players[0].pid += 100;
    players[0].creation_time = "handoff".into();
    assert!(
        f.engine
            .reconcile_exit(&original, &identity, true, &players, false)
    );
    let successor = f.account();
    let identity = successor.process.clone().unwrap();
    f.engine.observe(
        "1",
        successor.generation,
        &identity,
        Observation::DiskLog(
            crate::logs::parse_event("[FLog::Network] Connection accepted").unwrap(),
        ),
    );
    f.engine.observe(
        "1",
        successor.generation,
        &identity,
        Observation::DiskLog(
            crate::logs::parse_event("[FLog::Network] Sending disconnect with reason: 267")
                .unwrap(),
        ),
    );
    f.engine.elapse_reconnect_grace("1", successor.generation);
    f.engine
        .close_owned(
            &f.account(),
            now,
            &mut attempts,
            || Err("query unavailable".into()),
            |_, _| panic!("Unverified close"),
        )
        .unwrap();
    assert_eq!(f.account().failures, 0);
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    assert_eq!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts),
        vec![true]
    );
    let closing = f.account();
    assert_eq!(closing.failures, 1);
    assert!(!launch_ready(
        &closing,
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert!(
        f.engine
            .reconcile_exit(&closing, &identity, false, &[], true)
    );
    let retry = f.account();
    assert_eq!(retry.failures, 1);
    assert!(!launch_ready(&retry, Utc::now()));
    assert!(launch_ready(&retry, retry.next_retry.unwrap()));
    let unchanged = f.engine.snapshot().accounts[1].clone();
    assert_eq!(unchanged.process, other.process);
    assert_eq!(unchanged.generation, other.generation);
    assert_eq!(unchanged.failures, other.failures);
    assert_eq!(unchanged.status, other.status);
}
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("pr07-effects-{}", Uuid::new_v4()));
        let engine = Engine::open(Store::new(path.clone()).unwrap(), "synthetic".into()).unwrap();
        engine
            .transaction(|s| {
                for id in ["1", "2"] {
                    let mut a = Account::new(id.into(), format!("test{id}"));
                    a.target = Some(Target {
                        place_id: 1,
                        job_id: None,
                        private_server_link: None,
                    });
                    a.desired_running = true;
                    a.status = Status::Running;
                    a.operation_id = Some(Uuid::new_v4());
                    a.tracker = Some(format!("12345678901{id}"));
                    a.process = Some(ProcessIdentity {
                        pid: 4200 + id.parse::<u32>().unwrap(),
                        creation_time: format!("synthetic-{id}"),
                        tracker: a.tracker.clone().unwrap(),
                        generation: a.generation,
                    });
                    s.database.accounts.push(SavedAccount {
                        account: a,
                        encrypted_session: String::new(),
                    });
                }
                Ok(())
            })
            .unwrap();
        Self { engine, path }
    }
    fn account(&self) -> Account {
        self.engine.snapshot().accounts.remove(0)
    }
    fn players(&self) -> Vec<platform::Player> {
        self.engine
            .snapshot()
            .accounts
            .into_iter()
            .filter_map(|a| a.process)
            .map(|p| platform::Player {
                pid: p.pid,
                creation_time: p.creation_time,
                tracker: p.tracker,
            })
            .collect()
    }
    fn tick(&self, expected: &Account, now: Instant, attempts: &mut CloseAttempts) -> Vec<bool> {
        let mut effects = Vec::new();
        let players = self.players();
        let _ = self.engine.close_owned(
            expected,
            now,
            attempts,
            || Ok(players),
            |_, force| {
                effects.push(force);
                Ok(())
            },
        );
        effects
    }
    fn recovery(&self) {
        let a = self.account();
        self.engine.signal("1", a.generation, Signal::Disconnected);
        self.engine
            .update("1", a.generation, |a| {
                a.disconnected_since = Some(Utc::now() - ChronoDuration::seconds(31))
            })
            .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).unwrap();
    }
}

#[test]
fn passive_retired_records_do_not_repeat_process_discovery() {
    let f = Fixture::new();
    f.engine
        .transaction(|s| {
            for index in 0..256 {
                s.database.retired_launches.push(RetiredLaunch {
                    tracker: format!("passive-{index}"),
                    generation: Uuid::new_v4(),
                    account_id: "1".into(),
                    deadline: Utc::now() + ChronoDuration::seconds(90),
                    close_intent: None,
                    process: None,
                });
            }
            Ok(())
        })
        .unwrap();
    let retired = f
        .engine
        .0
        .state
        .lock()
        .unwrap()
        .database
        .retired_launches
        .clone();
    let mut discoveries = 0;
    let mut attempts = CloseAttempts::default();
    for old in &retired {
        f.engine
            .close_retired(
                old,
                &[],
                Instant::now(),
                &mut attempts,
                || {
                    discoveries += 1;
                    Ok(Vec::new())
                },
                |_, _| panic!("passive observation cannot close"),
            )
            .unwrap();
    }
    assert_eq!(discoveries, 0, "one shared monitor scan is sufficient");
}

#[test]
fn shared_retired_observation_allows_commands_and_only_actionable_records_rescan() {
    let f = Fixture::new();
    let (active, mut players) = pending_stop(&f);
    f.engine
        .transaction(|s| {
            for index in 0..256 {
                let generation = Uuid::new_v4();
                s.database.retired_launches.push(RetiredLaunch {
                    tracker: format!("passive-{index}"),
                    generation,
                    account_id: "1".into(),
                    deadline: Utc::now() + ChronoDuration::seconds(90),
                    close_intent: None,
                    process: (index < 32).then(|| ProcessIdentity {
                        pid: 10000 + index,
                        creation_time: format!("passive-{index}"),
                        tracker: format!("passive-{index}"),
                        generation,
                    }),
                });
            }
            Ok(())
        })
        .unwrap();
    players.extend(
        f.engine
            .0
            .state
            .lock()
            .unwrap()
            .database
            .retired_launches
            .iter()
            .filter_map(|r| r.process.as_ref())
            .map(|p| platform::Player {
                pid: p.pid,
                creation_time: p.creation_time.clone(),
                tracker: p.tracker.clone(),
            }),
    );
    let engine = f.engine.clone();
    let (scanning, shared_scan) = std::sync::mpsc::channel();
    let (supply, observation) = std::sync::mpsc::channel::<Vec<platform::Player>>();
    let (verifying, fresh_scan) = std::sync::mpsc::channel();
    let (resume, continue_scan) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        // Model the monitor's shared discovery outside the command mutex.
        scanning.send(()).unwrap();
        let players = observation.recv().unwrap();
        let retired = engine
            .0
            .state
            .lock()
            .unwrap()
            .database
            .retired_launches
            .clone();
        let mut discoveries = 0;
        let mut effects = Vec::new();
        let mut attempts = CloseAttempts::default();
        for old in retired.iter().rev() {
            engine
                .close_retired(
                    old,
                    &players,
                    Instant::now(),
                    &mut attempts,
                    || {
                        discoveries += 1;
                        assert!(engine.0.state.try_lock().is_err());
                        verifying.send(()).unwrap();
                        continue_scan.recv_timeout(Duration::from_secs(5)).unwrap();
                        Ok(players.clone())
                    },
                    |p, force| {
                        assert!(engine.0.state.try_lock().is_err());
                        effects.push((p.pid, force));
                        Ok(())
                    },
                )
                .unwrap();
        }
        (discoveries, effects)
    });
    shared_scan.recv_timeout(Duration::from_secs(5)).unwrap();
    // An unrelated command completes while the shared process scan is pending.
    f.engine.command("2", "stop").unwrap();
    supply.send(players.clone()).unwrap();
    fresh_scan.recv_timeout(Duration::from_secs(5)).unwrap();
    let engine = f.engine.clone();
    let (starting, command_started) = std::sync::mpsc::channel();
    let command = std::thread::spawn(move || {
        starting.send(()).unwrap();
        engine.command("1", "stop").unwrap()
    });
    command_started
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    resume.send(()).unwrap();
    let (discoveries, effects) = worker.join().unwrap();
    command.join().unwrap();
    assert_eq!(discoveries, 1, "256 passive records add no fresh scans");
    assert_eq!(effects, vec![(4201, false)]);
    // The command and close serialized; stale pre-command observations cannot close again.
    f.engine.command("1", "stop").unwrap();
    assert!(
        f.engine
            .close_retired(
                &active,
                &players,
                Instant::now(),
                &mut CloseAttempts::default(),
                || panic!("superseded record cannot discover"),
                |_, _| panic!("superseded record cannot close"),
            )
            .is_err()
    );
}

#[test]
fn shared_observation_never_replaces_fresh_verification_for_graceful_or_force() {
    for force in [false, true] {
        for failure in ["ambiguous", "pid", "creation", "missing", "error"] {
            let f = Fixture::new();
            let (mut old, players) = pending_stop(&f);
            let now = Instant::now();
            let mut attempts = CloseAttempts::default();
            if force {
                assert!(
                    f.engine
                        .close_retired(
                            &old,
                            &players,
                            now,
                            &mut attempts,
                            || Ok(players.clone()),
                            |_, force| {
                                assert!(!force);
                                Ok(())
                            },
                        )
                        .unwrap()
                );
                old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
            }
            let mut discoveries = 0;
            f.engine
                .close_retired(
                    &old,
                    &players,
                    now + Duration::from_secs(6),
                    &mut attempts,
                    || {
                        discoveries += 1;
                        let mut fresh = players.clone();
                        match failure {
                            "ambiguous" => fresh.push(platform::Player {
                                pid: 9999,
                                creation_time: "other".into(),
                                tracker: old.tracker.clone(),
                            }),
                            "pid" => fresh[0].pid = 9999,
                            "creation" => fresh[0].creation_time = "reused".into(),
                            "missing" => fresh.clear(),
                            _ => return Err("synthetic discovery error".into()),
                        }
                        Ok(fresh)
                    },
                    |_, _| panic!("shared observation must not authorize a close"),
                )
                .unwrap();
            assert_eq!(discoveries, 1, "{failure}, force={force}");
            let record = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
            assert_eq!(record.process.unwrap().creation_time, "synthetic-1");
            assert_eq!(record.close_intent.unwrap().denied, failure != "error");
        }
    }
}

#[test]
fn restart_closes_current_generation_but_stale_restart_cannot_close_newer_client() {
    let f = Fixture::new();
    let old = f.account();
    f.engine.command("1", "restart").unwrap();
    let mut attempts = CloseAttempts::default();
    assert!(f.tick(&old, Instant::now(), &mut attempts).is_empty());
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    let current = f.account();
    f.engine.command("1", "stop").unwrap();
    assert!(f.tick(&current, Instant::now(), &mut attempts).is_empty());
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
}
#[test]
fn recovery_termination_remains_available_under_the_same_valid_intent() {
    let f = Fixture::new();
    f.recovery();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    assert_eq!(f.account().failures, 1);
    assert!(
        !f.account().disconnect_notified,
        "Backoff must retain the existing notification normalization"
    );
    assert_eq!(
        f.engine.activity(Some("1")).first().unwrap().status,
        Status::Backoff
    );
    let submitted = attempts.0[0].started;
    let retry = f.account().next_retry;
    let intent = f.account().close_intent;
    assert_eq!(
        f.tick(
            &f.account(),
            submitted + Duration::from_secs(4),
            &mut attempts
        ),
        vec![false]
    );
    assert_eq!(
        f.tick(
            &f.account(),
            submitted + Duration::from_secs(5),
            &mut attempts
        ),
        vec![true]
    );
    assert_eq!(f.account().failures, 1);
    assert_eq!(f.account().next_retry, retry);
    assert_eq!(f.account().close_intent, intent);
}
#[test]
fn recovery_disabled_after_close_cannot_repeat_termination_or_consume_more_retries() {
    let f = Fixture::new();
    f.recovery();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    f.engine
        .patch(
            "1",
            AccountPatch {
                auto_recovery: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    for offset in [6, 12, 20] {
        assert!(
            f.tick(
                &f.account(),
                now + Duration::from_secs(offset),
                &mut attempts
            )
            .is_empty()
        );
    }
    assert_eq!(f.account().failures, 1);
    assert!(f.account().process.is_some());
    f.engine
        .patch(
            "1",
            AccountPatch {
                auto_recovery: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(30), &mut attempts)
            .is_empty()
    );
    f.engine.command("1", "stop").unwrap();
    f.engine.set_launch_allowed(false);
    assert_eq!(
        f.tick(&f.account(), now + Duration::from_secs(40), &mut attempts),
        vec![false]
    );
}
#[test]
fn revoked_replacement_before_first_effect_preserves_process_and_retry_budget() {
    let f = Fixture::new();
    f.recovery();
    let a = f.account();
    f.engine
        .patch(
            "1",
            AccountPatch {
                auto_recovery: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        f.tick(&a, Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
    assert!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
    assert_eq!(f.account().failures, 0);
    assert!(f.account().process.is_some());
}
#[test]
fn ambiguous_tracker_pid_reuse_and_shared_account_ownership_all_deny_close() {
    for scenario in ["ambiguous", "pid-reuse", "creation-time", "shared-owner"] {
        let f = Fixture::new();
        f.engine.command("1", "stop").unwrap();
        let a = f.account();
        let mut players = f.players();
        match scenario {
            "ambiguous" => players.push(platform::Player {
                pid: 9999,
                creation_time: "other".into(),
                tracker: a.tracker.clone().unwrap(),
            }),
            "pid-reuse" => players[0].pid = 9999,
            "creation-time" => players[0].creation_time = "reused".into(),
            _ => {
                f.engine
                    .transaction(|s| {
                        let p = s.database.accounts[0].account.process.clone();
                        s.database.accounts[1].account.process = p;
                        Ok(())
                    })
                    .unwrap();
            }
        }
        let mut closed = false;
        let _ = f.engine.close_owned(
            &a,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players),
            |_, _| {
                closed = true;
                Ok(())
            },
        );
        assert!(!closed, "{scenario}");
        assert!(f.account().process.is_some());
    }
}
#[test]
fn failed_graceful_close_never_becomes_a_force_attempt_on_later_ticks() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    let players = f.players();
    let _ = f.engine.close_owned(
        &f.account(),
        now,
        &mut attempts,
        || Ok(players),
        |_, force| {
            assert!(!force);
            Err("simulated failure".into())
        },
    );
    for offset in [6, 20] {
        assert!(
            f.tick(
                &f.account(),
                now + Duration::from_secs(offset),
                &mut attempts
            )
            .is_empty()
        );
    }
    assert_eq!(f.account().failures, 0);
}
#[test]
fn connected_signal_revokes_further_recovery_termination() {
    let f = Fixture::new();
    f.recovery();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    let a = f.account();
    f.engine.signal("1", a.generation, Signal::Connected);
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
            .is_empty()
    );
    assert_eq!(f.account().status, Status::Running);
}
#[test]
fn target_replacement_requires_current_fallback_and_recovery_settings() {
    for enabled in [true, false] {
        let f = Fixture::new();
        let a = f.account();
        f.engine
            .patch(
                "1",
                AccountPatch {
                    auto_recovery: Some(enabled),
                    fallback_policy: Some(FallbackPolicy::AllowPublic),
                    ..Default::default()
                },
            )
            .unwrap();
        f.engine
            .signal("1", a.generation, Signal::TargetUnavailable);
        let effects = f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default());
        assert_eq!(effects, if enabled { vec![false] } else { vec![] });
    }
}
#[tokio::test]
async fn stop_during_awaited_recovery_supersedes_the_old_effect() {
    let f = Fixture::new();
    f.recovery();
    let old = f.account();
    let (send, recv) = tokio::sync::oneshot::channel();
    let engine = f.engine.clone();
    let players = f.players();
    let pending = tokio::spawn(async move {
        recv.await.unwrap();
        let mut effects = Vec::new();
        let _ = engine.close_owned(
            &old,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players),
            |_, force| {
                effects.push(force);
                Ok(())
            },
        );
        effects
    });
    f.engine.command("1", "stop").unwrap();
    send.send(()).unwrap();
    assert!(pending.await.unwrap().is_empty());
    f.engine.set_launch_allowed(false);
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default()),
        vec![false]
    );
}
#[test]
fn legacy_live_state_is_observation_only_until_explicit_stop() {
    let f = Fixture::new();
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.desired_running = false;
            a.status = Status::Stopped;
        })
        .unwrap();
    assert!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
    f.engine.command("1", "stop").unwrap();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default()),
        vec![false]
    );
}
#[test]
fn coordination_loss_during_process_discovery_prevents_replacement_effect() {
    let f = Fixture::new();
    f.engine.command("1", "restart").unwrap();
    let players = f.players();
    let mut closed = false;
    let gate = f.engine.0.launch_allowed.clone();
    let _ = f.engine.close_owned(
        &f.account(),
        Instant::now(),
        &mut CloseAttempts::default(),
        || {
            gate.store(false, Ordering::Release);
            Ok(players)
        },
        |_, _| {
            closed = true;
            Ok(())
        },
    );
    assert!(!closed);
}
#[test]
fn denied_close_stays_paused_after_reopen_even_if_client_exits_naturally() {
    let f = Fixture::new();
    f.engine.command("1", "restart").unwrap();
    f.engine
        .update("1", f.account().generation, |a| a.target = None)
        .unwrap();
    assert!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.process = None;
            a.tracker = None;
        })
        .unwrap();
    let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "test".into()).unwrap();
    assert_eq!(
        reopened.snapshot().accounts[0].status,
        Status::NeedsAttention
    );
}
#[test]
fn retry_now_preserves_an_eligible_target_replacement_intent() {
    let f = Fixture::new();
    let a = f.account();
    f.engine
        .patch(
            "1",
            AccountPatch {
                fallback_policy: Some(FallbackPolicy::AllowPublic),
                ..Default::default()
            },
        )
        .unwrap();
    f.engine
        .signal("1", a.generation, Signal::TargetUnavailable);
    f.engine.retry_now("1").unwrap();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default()),
        vec![false]
    );
}

#[test]
fn close_failure_remains_latched_when_the_denial_cannot_be_persisted() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let players = f.players();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    let _ = f.engine.close_owned(
        &f.account(),
        now,
        &mut attempts,
        || Ok(players),
        |_, _| {
            std::fs::create_dir(f.path.join("accounts.json.tmp")).unwrap();
            Err("simulated close and persistence failure".into())
        },
    );
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
            .is_empty()
    );
}
#[test]
fn another_retired_record_cannot_claim_the_same_pid_under_a_different_tracker() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let a = f.account();
    f.engine
        .transaction(|s| {
            s.database.retired_launches.push(RetiredLaunch {
                tracker: "987654321012".into(),
                generation: Uuid::new_v4(),
                account_id: "2".into(),
                deadline: Utc::now() + ChronoDuration::seconds(90),
                close_intent: None,
                process: a.process.clone(),
            });
            Ok(())
        })
        .unwrap();
    assert!(
        f.tick(&a, Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
}
#[tokio::test]
async fn obsolete_pending_launch_blocks_replacement_before_credentials_or_dispatch() {
    let f = Fixture::new();
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.process = None;
            a.status = Status::NeedsAttention;
        })
        .unwrap();
    assert!(f.engine.command("1", "start").is_err());
    let queued = f.account();
    f.engine.launch_one(queued).await;
    assert_eq!(f.account().status, Status::NeedsAttention);
    assert!(f.account().last_error.is_none());
    assert_eq!(f.account().failures, 0);
}
#[test]
fn persistence_failure_prevents_the_destructive_effect() {
    let f = Fixture::new();
    f.recovery();
    std::fs::create_dir(f.path.join("accounts.json.tmp")).unwrap();
    assert!(
        f.tick(&f.account(), Instant::now(), &mut CloseAttempts::default())
            .is_empty()
    );
    assert_eq!(f.account().failures, 0);
}

fn pending_stop(f: &Fixture) -> (RetiredLaunch, Vec<platform::Player>) {
    let a = f.account();
    let identity = a.process.clone().unwrap();
    f.engine
        .update("1", a.generation, |a| a.process = None)
        .unwrap();
    f.engine.command("1", "stop").unwrap();
    let old = Store::new(f.path.clone())
        .unwrap()
        .load()
        .unwrap()
        .retired_launches
        .remove(0);
    (
        old,
        vec![platform::Player {
            pid: identity.pid,
            creation_time: identity.creation_time,
            tracker: identity.tracker,
        }],
    )
}

#[test]
fn repeated_owned_denial_has_no_storage_or_broadcast_work_and_accepts_new_commands() {
    for action in ["stop", "restart"] {
        let f = Fixture::new();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        f.engine
            .update("1", f.account().generation, |a| a.auto_recovery = false)
            .unwrap();
        assert!(
            f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
                .is_empty()
        );
        let denied = f.account().close_intent.unwrap();
        assert!(denied.denied);
        let saves = f.engine.0.store.save_calls.load(Ordering::Relaxed);
        let mut events = f.engine.subscribe();
        for offset in [12, 18, 24] {
            assert!(
                f.tick(
                    &f.account(),
                    now + Duration::from_secs(offset),
                    &mut attempts
                )
                .is_empty()
            );
        }
        assert_eq!(f.engine.0.store.save_calls.load(Ordering::Relaxed), saves);
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        f.engine.set_launch_allowed(true);
        f.engine.command("1", action).unwrap();
        assert_ne!(f.account().close_intent.as_ref().unwrap().id, denied.id);
        assert_eq!(
            f.tick(&f.account(), now + Duration::from_secs(30), &mut attempts),
            vec![false]
        );
    }
}

#[test]
fn repeated_retired_denial_has_no_storage_or_broadcast_work_and_accepts_fresh_stop() {
    let f = Fixture::new();
    let (old, players) = pending_stop(&f);
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    f.engine
        .close_retired(
            &old,
            &players,
            now,
            &mut attempts,
            || Ok(players.clone()),
            |_, _| Err("synthetic close failure".into()),
        )
        .unwrap_err();
    let denied = f.engine.0.state.lock().unwrap().database.retired_launches[0]
        .close_intent
        .clone()
        .unwrap();
    assert!(denied.denied);
    let saves = f.engine.0.store.save_calls.load(Ordering::Relaxed);
    let mut events = f.engine.subscribe();
    for offset in [6, 12, 18] {
        let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
        f.engine
            .close_retired(
                &old,
                &players,
                now + Duration::from_secs(offset),
                &mut attempts,
                || panic!("denied intent must not discover again"),
                |_, _| panic!("denied intent must not close again"),
            )
            .unwrap();
    }
    assert_eq!(f.engine.0.store.save_calls.load(Ordering::Relaxed), saves);
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    f.engine.command("1", "stop").unwrap();
    let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    assert_ne!(old.close_intent.as_ref().unwrap().id, denied.id);
    assert!(
        f.engine
            .close_retired(
                &old,
                &players,
                now + Duration::from_secs(30),
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    assert!(!force);
                    Ok(())
                },
            )
            .unwrap()
    );
}

#[test]
fn owned_denial_retries_only_unsaved_state_and_never_restores_automatic_force() {
    let f = Fixture::new();
    f.recovery();
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    f.engine
        .update("1", f.account().generation, |a| a.auto_recovery = false)
        .unwrap();
    let blocked_path = f.path.join("accounts.json.tmp");
    std::fs::create_dir(&blocked_path).unwrap();
    f.engine.set_launch_allowed(false);
    let mut events = f.engine.subscribe();
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
            .is_empty()
    );
    // Coordination returning cannot override an independent policy denial.
    f.engine.set_launch_allowed(true);
    for offset in [12, 18] {
        assert!(
            f.tick(
                &f.account(),
                now + Duration::from_secs(offset),
                &mut attempts
            )
            .is_empty()
        );
    }
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    std::fs::remove_dir(blocked_path).unwrap();
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(24), &mut attempts)
            .is_empty()
    );
    let denied = f.account();
    assert!(denied.close_intent.as_ref().unwrap().denied);
    assert_eq!(denied.status, Status::NeedsAttention);
    f.engine.signal("1", denied.generation, Signal::Connected);
    assert_eq!(f.account().close_intent, denied.close_intent);
    let saves = f.engine.0.store.save_calls.load(Ordering::Relaxed);
    let mut events = f.engine.subscribe();
    for offset in [30, 36, 42] {
        assert!(
            f.tick(
                &f.account(),
                now + Duration::from_secs(offset),
                &mut attempts
            )
            .is_empty()
        );
    }
    assert_eq!(f.engine.0.store.save_calls.load(Ordering::Relaxed), saves);
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    f.engine.command("1", "restart").unwrap();
    assert_eq!(
        f.tick(&f.account(), now + Duration::from_secs(48), &mut attempts),
        vec![false]
    );
}

#[test]
fn unsaved_first_recovery_denial_cannot_regain_authority_with_a_new_automatic_intent() {
    for new_episode in ["same", "reconnect", "target"] {
        let f = Fixture::new();
        f.engine
            .patch(
                "1",
                AccountPatch {
                    fallback_policy: Some(FallbackPolicy::AllowPublic),
                    ..Default::default()
                },
            )
            .unwrap();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        let blocked_path = f.path.join("accounts.json.tmp");
        std::fs::create_dir(&blocked_path).unwrap();
        let a = f.account();
        let mut ambiguous = f.players();
        ambiguous.push(ambiguous[0].clone());
        assert!(
            f.engine
                .close_owned(
                    &a,
                    now,
                    &mut attempts,
                    || Ok(ambiguous),
                    |_, _| panic!("unverified recovery cannot close"),
                )
                .is_err()
        );
        assert!(
            f.account().close_intent.is_none(),
            "failed save rolled back new classification"
        );
        std::fs::remove_dir(blocked_path).unwrap();
        if new_episode == "reconnect" {
            f.engine.signal("1", a.generation, Signal::Connected);
            f.recovery();
        } else if new_episode == "target" {
            f.engine
                .signal("1", a.generation, Signal::TargetUnavailable);
        }
        assert!(
            f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
                .is_empty()
        );
        assert!(f.account().close_intent.as_ref().unwrap().denied);
        f.engine.command("1", "restart").unwrap();
        assert_eq!(
            f.tick(&f.account(), now + Duration::from_secs(12), &mut attempts),
            vec![false]
        );
    }
}

#[test]
fn retired_denial_retries_only_unsaved_state_and_keeps_the_original_identity() {
    let f = Fixture::new();
    let (old, players) = pending_stop(&f);
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert!(
        f.engine
            .close_retired(
                &old,
                &players,
                now,
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    assert!(!force);
                    Ok(())
                },
            )
            .unwrap()
    );
    let blocked_path = f.path.join("accounts.json.tmp");
    std::fs::create_dir(&blocked_path).unwrap();
    let mut events = f.engine.subscribe();
    for offset in [6, 12, 18] {
        let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
        assert!(
            f.engine
                .close_retired(
                    &old,
                    &players,
                    now + Duration::from_secs(offset),
                    &mut attempts,
                    || Ok(Vec::new()),
                    |_, _| panic!("unsaved denial cannot force"),
                )
                .is_err()
        );
    }
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    std::fs::remove_dir(blocked_path).unwrap();
    let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    assert!(
        !f.engine
            .close_retired(
                &old,
                &players,
                now + Duration::from_secs(24),
                &mut attempts,
                || panic!("in-memory denial prevents rediscovery"),
                |_, _| panic!("denial prevents force"),
            )
            .unwrap()
    );
    let saves = f.engine.0.store.save_calls.load(Ordering::Relaxed);
    let mut events = f.engine.subscribe();
    for offset in [30, 36, 42] {
        let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
        assert_eq!(old.process.as_ref().unwrap().creation_time, "synthetic-1");
        assert!(old.close_intent.as_ref().unwrap().denied);
        assert!(
            !f.engine
                .close_retired(
                    &old,
                    &players,
                    now + Duration::from_secs(offset),
                    &mut attempts,
                    || panic!("persisted denial prevents rediscovery"),
                    |_, _| panic!("denial prevents force"),
                )
                .unwrap()
        );
    }
    assert_eq!(f.engine.0.store.save_calls.load(Ordering::Relaxed), saves);
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    f.engine.command("1", "stop").unwrap();
    let old = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    assert!(
        f.engine
            .close_retired(
                &old,
                &players,
                now + Duration::from_secs(48),
                &mut attempts,
                || Ok(players.clone()),
                |_, force| {
                    assert!(!force);
                    Ok(())
                },
            )
            .unwrap()
    );
}
#[test]
fn late_explicit_stop_closes_and_force_requires_the_same_current_stop() {
    let f = Fixture::new();
    let (old, players) = pending_stop(&f);
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    let mut effects = Vec::new();
    f.engine
        .close_retired(
            &old,
            &players,
            now,
            &mut attempts,
            || Ok(players.clone()),
            |_, force| {
                effects.push(force);
                Ok(())
            },
        )
        .unwrap();
    let current = Store::new(f.path.clone())
        .unwrap()
        .load()
        .unwrap()
        .retired_launches
        .remove(0);
    f.engine
        .close_retired(
            &current,
            &players,
            now + Duration::from_secs(6),
            &mut attempts,
            || Ok(players.clone()),
            |_, force| {
                effects.push(force);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(effects, vec![false, true]);
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| a.desired_running = true)
        .unwrap();
    f.engine
        .close_retired(
            &current,
            &players,
            now + Duration::from_secs(12),
            &mut attempts,
            || Ok(players.clone()),
            |_, _| panic!("revoked Stop cannot force"),
        )
        .unwrap();
    assert_eq!(f.account().status, Status::NeedsAttention);
}
#[test]
fn retired_stop_accepts_late_discovery_but_rejects_ambiguous_obsolete_and_reused_identity() {
    for scenario in ["ambiguous", "obsolete", "expired", "pid-reuse"] {
        let f = Fixture::new();
        let (mut old, mut players) = pending_stop(&f);
        let mut attempts = CloseAttempts::default();
        if scenario == "pid-reuse" {
            f.engine
                .close_retired(
                    &old,
                    &players,
                    Instant::now(),
                    &mut attempts,
                    || Ok(players.clone()),
                    |_, _| Ok(()),
                )
                .unwrap();
            old = Store::new(f.path.clone())
                .unwrap()
                .load()
                .unwrap()
                .retired_launches
                .remove(0);
            players[0].creation_time = "reused".into();
        } else if scenario == "ambiguous" {
            players.push(platform::Player {
                pid: 9999,
                creation_time: "other".into(),
                tracker: old.tracker.clone(),
            });
        } else {
            f.engine
                .transaction(|s| {
                    let old = &mut s.database.retired_launches[0];
                    if scenario == "obsolete" {
                        old.close_intent.as_mut().unwrap().reason = CloseReason::ObsoleteLaunch;
                    } else {
                        old.deadline = Utc::now() - ChronoDuration::seconds(1);
                    }
                    Ok(())
                })
                .unwrap();
            old = Store::new(f.path.clone())
                .unwrap()
                .load()
                .unwrap()
                .retired_launches
                .remove(0);
        }
        let mut closed = false;
        f.engine
            .close_retired(
                &old,
                &players,
                Instant::now() + Duration::from_secs(10),
                &mut attempts,
                || Ok(players.clone()),
                |_, _| {
                    closed = true;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(closed, scenario == "expired", "{scenario}");
        assert_eq!(
            f.account().status,
            if scenario == "expired" {
                Status::Stopping
            } else {
                Status::NeedsAttention
            }
        );
    }
}
#[test]
fn retired_binding_survives_reopen_and_blocks_replacement_after_discovery_window() {
    let f = Fixture::new();
    let (old, players) = pending_stop(&f);
    f.engine
        .close_retired(
            &old,
            &players,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players.clone()),
            |_, _| Ok(()),
        )
        .unwrap();
    f.engine
        .transaction(|s| {
            s.database.retired_launches[0].deadline = Utc::now() - ChronoDuration::seconds(1);
            Ok(())
        })
        .unwrap();
    let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "test".into()).unwrap();
    assert!(reopened.command("1", "start").is_err());
    assert!(reopened.remove("1").is_err());
    reopened
        .transaction(|s| {
            let a = account_mut(s, "2")?;
            a.desired_running = false;
            a.process = None;
            a.tracker = None;
            for saved in &mut s.database.accounts {
                saved.encrypted_session = platform::protect("synthetic-credential")?;
            }
            Ok(())
        })
        .unwrap();
    let backup = reopened.backup().unwrap();
    let restored = Store::new(f.path.clone())
        .unwrap()
        .read_backup(&backup)
        .unwrap();
    assert!(
        restored
            .accounts
            .iter()
            .all(|a| a.account.close_intent.is_none())
    );
    assert!(
        reopened.restore(&backup).is_err(),
        "restore must retain expired but still-owned retired evidence"
    );
    let db = Store::new(f.path.clone()).unwrap().load().unwrap();
    assert_eq!(db.retired_launches[0].process.as_ref().unwrap().pid, 4201);
}
#[test]
fn concurrent_commands_and_close_ticks_never_target_another_accounts_client() {
    let f = Fixture::new();
    let other = f.engine.snapshot().accounts[1].process.clone();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let mut threads = Vec::new();
    for actions in [["restart", "stop", "start"], ["stop", "start", "restart"]] {
        let engine = f.engine.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            for _ in 0..4 {
                for action in actions {
                    let _ = engine.command("1", action);
                }
            }
        }));
    }
    barrier.wait();
    let mut attempts = CloseAttempts::default();
    for _ in 0..12 {
        let a = f.account();
        let players = f.players();
        let _ = f.engine.close_owned(
            &a,
            Instant::now(),
            &mut attempts,
            || Ok(players),
            |p, _| {
                assert_eq!(p.pid, 4201);
                assert_eq!(p.creation_time, "synthetic-1");
                Ok(())
            },
        );
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(f.engine.snapshot().accounts[1].process, other);
}
#[cfg(windows)]
#[test]
fn native_windows_close_rejects_a_reused_or_unrelated_process_identity() {
    let identity = ProcessIdentity {
        pid: std::process::id(),
        creation_time: "synthetic-wrong-creation-time".into(),
        tracker: "123456789012".into(),
        generation: Uuid::new_v4(),
    };
    assert!(platform::close(&identity, false).is_err());
    assert!(platform::close(&identity, true).is_err());
}

#[test]
fn legacy_retired_record_observes_without_closing() {
    let path = std::env::temp_dir().join(format!("pr07-legacy-{}", Uuid::new_v4()));
    let engine = Engine::open(Store::new(path.clone()).unwrap(), "test".into()).unwrap();
    let old: RetiredLaunch = serde_json::from_value(serde_json::json!({
        "tracker":"123456789012", "generation":Uuid::new_v4(), "account_id":"1", "deadline":Utc::now()+ChronoDuration::seconds(90)
    })).unwrap();
    engine
        .transaction(|s| {
            s.database.accounts.push(SavedAccount {
                account: Account::new("1".into(), "test".into()),
                encrypted_session: String::new(),
            });
            s.database.retired_launches.push(old.clone());
            Ok(())
        })
        .unwrap();
    let players = vec![platform::Player {
        pid: 4242,
        creation_time: "synthetic-1".into(),
        tracker: old.tracker.clone(),
    }];
    let mut closed = false;
    engine
        .close_retired(
            &old,
            &players,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players.clone()),
            |_, _| {
                closed = true;
                Ok(())
            },
        )
        .unwrap();
    assert!(!closed);
    assert_eq!(engine.snapshot().accounts[0].status, Status::NeedsAttention);
    let db = Store::new(path.clone()).unwrap().load().unwrap();
    assert_eq!(db.retired_launches[0].process.as_ref().unwrap().pid, 4242);
    assert!(db.retired_launches[0].close_intent.is_none());
    engine.command("1", "stop").unwrap();
    let db = Store::new(path.clone()).unwrap().load().unwrap();
    engine
        .close_retired(
            &db.retired_launches[0],
            &players,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players.clone()),
            |_, _| {
                closed = true;
                Ok(())
            },
        )
        .unwrap();
    assert!(
        closed,
        "explicit Stop must recover a uniquely observed legacy client"
    );
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn explicit_stop_closes_only_the_verified_owned_process() {
    let path = std::env::temp_dir().join(format!("pr07-{}", Uuid::new_v4()));
    let engine = Engine::open(Store::new(path.clone()).unwrap(), "test".into()).unwrap();
    engine
        .transaction(|s| {
            let mut a = Account::new("1".into(), "test".into());
            a.desired_running = true;
            a.process = Some(ProcessIdentity {
                pid: 4242,
                creation_time: "synthetic-1".into(),
                tracker: "123456789012".into(),
                generation: a.generation,
            });
            a.tracker = Some("123456789012".into());
            s.database.accounts.push(SavedAccount {
                account: a,
                encrypted_session: String::new(),
            });
            Ok(())
        })
        .unwrap();
    engine.command("1", "stop").unwrap();
    let a = engine.snapshot().accounts.remove(0);
    let identity = a.process.clone().unwrap();
    let player = platform::Player {
        pid: 4242,
        creation_time: "synthetic-1".into(),
        tracker: "123456789012".into(),
    };
    let mut closed = Vec::new();
    engine
        .close_owned(
            &a,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(vec![player]),
            |p, force| {
                closed.push((p.clone(), force));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(closed, vec![(identity, false)]);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn a_new_recovery_episode_cannot_reuse_the_previous_episodes_force_timer() {
    for target_replacement in [false, true] {
        let f = Fixture::new();
        f.engine
            .patch(
                "1",
                AccountPatch {
                    fallback_policy: Some(FallbackPolicy::AllowPublic),
                    ..Default::default()
                },
            )
            .unwrap();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        if target_replacement {
            let a = f.account();
            f.engine
                .signal("1", a.generation, Signal::TargetUnavailable);
        } else {
            f.recovery();
        }
        assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        let a = f.account();
        f.engine.signal("1", a.generation, Signal::Connected);
        // Both events occur before another monitor tick can discard the old timer.
        if target_replacement {
            f.engine
                .signal("1", a.generation, Signal::TargetUnavailable);
        } else {
            f.recovery();
        }
        assert_eq!(
            f.tick(&f.account(), now + Duration::from_secs(40), &mut attempts),
            vec![false]
        );
    }
}
#[test]
fn confirmed_live_exit_preserves_stop_authority_for_a_separate_retired_client() {
    let f = Fixture::new();
    let original = f.account();
    let retired_generation = Uuid::new_v4();
    f.engine
        .transaction(|s| {
            s.database.retired_launches.push(RetiredLaunch {
                tracker: "987654321012".into(),
                generation: retired_generation,
                account_id: "1".into(),
                deadline: Utc::now() + ChronoDuration::seconds(90),
                close_intent: None,
                process: Some(ProcessIdentity {
                    pid: 5300,
                    creation_time: "retired-synthetic".into(),
                    tracker: "987654321012".into(),
                    generation: retired_generation,
                }),
            });
            Ok(())
        })
        .unwrap();
    f.engine.command("1", "stop").unwrap();
    let stopped = f.account();
    f.engine
        .owned_exit_observed(&stopped, stopped.process.as_ref().unwrap(), false);
    assert!(f.account().process.is_none());
    let old = Store::new(f.path.clone())
        .unwrap()
        .load()
        .unwrap()
        .retired_launches
        .remove(0);
    let players = vec![platform::Player {
        pid: 5300,
        creation_time: "retired-synthetic".into(),
        tracker: old.tracker.clone(),
    }];
    let mut effects = Vec::new();
    f.engine
        .close_retired(
            &old,
            &players,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players.clone()),
            |p, force| {
                effects.push((p.pid, force));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(effects, vec![(5300, false)]);
    // A stale exit observation cannot change the current Stop's desired state.
    f.engine
        .owned_exit_observed(&original, original.process.as_ref().unwrap(), false);
    assert!(!f.account().desired_running);
}

#[test]
fn legacy_intent_without_episode_identity_requires_and_accepts_fresh_stop() {
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let store = Store::new(f.path.clone()).unwrap();
    let mut legacy = serde_json::to_value(store.load().unwrap()).unwrap();
    legacy["accounts"][0]["account"]["close_intent"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    store
        .save(&serde_json::from_value(legacy).unwrap())
        .unwrap();
    let engine = Engine::open(store, "legacy".into()).unwrap();
    let a = engine.snapshot().accounts.remove(0);
    let players = f.players();
    let _ = engine.close_owned(
        &a,
        Instant::now(),
        &mut CloseAttempts::default(),
        || Ok(players),
        |_, _| panic!("legacy ID-less intent must not close"),
    );
    engine.command("1", "stop").unwrap();
    let a = engine.snapshot().accounts.remove(0);
    let players = f.players();
    let mut closed = false;
    engine
        .close_owned(
            &a,
            Instant::now(),
            &mut CloseAttempts::default(),
            || Ok(players),
            |_, force| {
                assert!(!force);
                closed = true;
                Ok(())
            },
        )
        .unwrap();
    assert!(closed);
}

#[test]
fn merged_recovery_reserves_retry_before_close_and_preserves_rate_limit() {
    let f = Fixture::new();
    f.recovery();
    let deadline = Utc::now() + ChronoDuration::seconds(120);
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.recovery_reason = "RateLimit".into();
            a.next_retry = Some(deadline);
        })
        .unwrap();
    let a = f.account();
    let mut attempts = CloseAttempts::default();
    let players = f.players();
    assert!(
        f.engine
            .close_owned(
                &a,
                Instant::now(),
                &mut attempts,
                || Ok(players),
                |_, _| {
                    let saved = f.engine.0.store.load().unwrap().accounts.remove(0).account;
                    assert_eq!(
                        saved.failures, 1,
                        "retry must be durable before the close effect"
                    );
                    assert!(saved.next_retry.is_some_and(|time| time >= deadline));
                    Ok(())
                }
            )
            .unwrap()
    );
    assert_eq!(
        f.account().recovery_evidence,
        RecoveryEvidence::RecoveryStarted
    );
}

#[test]
fn merged_recovery_at_retry_cap_preserves_the_live_client() {
    let f = Fixture::new();
    f.recovery();
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| a.failures = 4)
        .unwrap();
    let mut attempts = CloseAttempts::default();
    assert!(
        f.tick(&f.account(), Instant::now(), &mut attempts)
            .is_empty()
    );
    assert_eq!(f.account().failures, 5);
    assert_eq!(f.account().status, Status::NeedsAttention);
    assert!(f.account().process.is_some());
}

#[test]
fn redirect_across_monitor_polls_preserves_the_client_and_retry_budget() {
    for disconnect in [
        "[FLog::Network] Connection lost",
        "[DFLog::NetworkClient] ID_CONNECTION_LOST",
        "[FLog::Network] Sending disconnect with reason: 267",
        "[FLog::Network] Sending disconnect with reason: 273",
    ] {
        let f = Fixture::new();
        let original = f.account();
        let identity = original.process.clone().unwrap();
        let other = f.engine.snapshot().accounts[1].clone();
        let log = f.path.join("redirect.log");
        std::fs::write(&log, format!("{disconnect}\n")).unwrap();
        let mut tail = crate::logs::Tail::new(log.clone(), false).unwrap();
        let mut attempts = CloseAttempts::default();
        for event in tail.read_events().unwrap() {
            f.engine.observe(
                "1",
                original.generation,
                &identity,
                Observation::DiskLog(event),
            );
        }
        assert!(
            f.tick(&f.account(), Instant::now(), &mut attempts)
                .is_empty(),
            "{disconnect}"
        );
        let start = Utc::now() - ChronoDuration::seconds(29);
        f.engine
            .update("1", original.generation, |a| {
                a.disconnected_since = Some(start)
            })
            .unwrap();
        assert!(
            f.tick(&f.account(), Instant::now(), &mut attempts)
                .is_empty()
        );
        // The new connection arrives in a later read, after a close opportunity.
        use std::io::Write;
        writeln!(
            std::fs::OpenOptions::new().append(true).open(&log).unwrap(),
            "[FLog::Network] Replicator created"
        )
        .unwrap();
        for event in tail.read_events().unwrap() {
            f.engine.observe(
                "1",
                original.generation,
                &identity,
                Observation::DiskLog(event),
            );
        }
        assert!(
            f.tick(&f.account(), Instant::now(), &mut attempts)
                .is_empty()
        );
        let connected = f.account();
        assert_eq!(connected.status, Status::Running);
        assert_eq!(connected.process, original.process);
        assert_eq!(connected.tracker, original.tracker);
        assert_eq!(connected.target, original.target);
        assert_eq!(connected.failures, 0);
        assert!(connected.next_retry.is_none());
        assert!(connected.close_intent.is_none());
        assert!(connected.disconnected_since.is_none());
        assert!(!launch_ready(
            &connected,
            Utc::now() + ChronoDuration::hours(1)
        ));
        assert_eq!(f.engine.snapshot().accounts[1].process, other.process);
    }
}

#[test]
fn native_kick_log_recovers_instead_of_waiting_for_confirmation() {
    let f = Fixture::new();
    let a = f.account();
    let identity = a.process.clone().unwrap();
    let log = f.path.join("native-kick.log");
    // Native network messages from the reported client; no numeric 267 is logged.
    std::fs::write(&log, concat!(
        "2026-10-22T20:38:09.411Z,15627.411133,51ec,7 [FLog::Network] Players service requests player disconnect\n",
        "2026-10-22T20:38:09.469Z,15627.469727,5ccc,7,Warning [FLog::Network] Lost connection with reason : You have been kicked from the game\n",
        "2026-10-22T20:38:11.176Z,15629.176758,5ccc,6,Info [DFLog::RbxTransportDummyClient] Connection closed by server for reason: RCC: 288 (DisconnectServerShutdown)\n",
    )).unwrap();
    let mut tail = crate::logs::Tail::new(log, false).unwrap();
    for event in tail.read_events().unwrap() {
        f.engine
            .observe("1", a.generation, &identity, Observation::DiskLog(event));
    }
    assert_eq!(
        f.account().recovery_evidence,
        RecoveryEvidence::ConfirmedTerminalDisconnect
    );
    assert_eq!(f.account().status, Status::Reconnecting);
    assert!(f.account().last_error.unwrap().contains("267"));
    f.engine.elapse_reconnect_grace("1", a.generation);
    let mut attempts = CloseAttempts::default();
    assert_eq!(
        f.tick(&f.account(), Instant::now(), &mut attempts),
        vec![false]
    );
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    let closing = f.account();
    f.engine.owned_exit_observed(&closing, &identity, true);
    assert!(launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert_eq!(f.account().failures, 1);
}

#[test]
fn terminal_disconnect_terminates_the_client_before_relaunch() {
    for code in [267, 273, 279] {
        let f = Fixture::new();
        let other = f.engine.snapshot().accounts[1].process.clone();
        let a = f.account();
        let identity = a.process.clone().unwrap();
        f.engine.observe(
            "1",
            a.generation,
            &identity,
            Observation::DiskLog(
                crate::logs::parse_event(&format!(
                    "[FLog::Network] Sending disconnect with reason: {code}"
                ))
                .unwrap(),
            ),
        );
        f.engine.elapse_reconnect_grace("1", a.generation);
        let mut attempts = CloseAttempts::default();
        let now = Instant::now();
        assert_eq!(
            f.tick(&f.account(), now, &mut attempts),
            vec![false],
            "disconnect {code} must begin with a graceful close"
        );
        assert!(!launch_ready(
            &f.account(),
            Utc::now() + ChronoDuration::hours(1)
        ));
        assert_eq!(
            f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts),
            vec![true],
            "disconnect {code} must terminate a client that remains in the tray"
        );
        assert!(!launch_ready(
            &f.account(),
            Utc::now() + ChronoDuration::hours(1)
        ));
        let closing = f.account();
        f.engine.owned_exit_observed(&closing, &identity, true);
        assert!(launch_ready(
            &f.account(),
            Utc::now() + ChronoDuration::hours(1)
        ));
        assert_eq!(f.engine.snapshot().accounts[1].process, other);
    }
}

#[test]
fn kicked_267_closes_then_rejoins_only_after_exit() {
    let f = Fixture::new();
    let a = f.account();
    let identity = a.process.clone().unwrap();
    f.engine.observe(
        "1",
        a.generation,
        &identity,
        Observation::DiskLog(
            crate::logs::parse_event("[FLog::Network] Sending disconnect with reason: 267")
                .unwrap(),
        ),
    );
    f.engine.elapse_reconnect_grace("1", a.generation);
    let mut attempts = CloseAttempts::default();
    let now = Instant::now();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert_eq!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts),
        vec![true]
    );
    let closing = f.account();
    f.engine.owned_exit_observed(&closing, &identity, true);
    assert!(launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert_eq!(f.account().failures, 1);
}

#[test]
fn start_cannot_replace_an_unresolved_expired_launch() {
    let f = Fixture::new();
    let a = f.account();
    f.engine
        .update("1", a.generation, |a| {
            a.process = None;
            a.status = Status::NeedsAttention;
            a.ownership_deadline = Some(Utc::now() - ChronoDuration::seconds(1));
        })
        .unwrap();
    assert!(f.engine.command("1", "start").is_err());
    assert_eq!(f.account().tracker, a.tracker);
    f.engine.command("1", "stop").unwrap();
    assert!(f.engine.command("1", "start").is_err());
}

#[test]
fn global_close_stops_recovery_and_includes_untracked_players() {
    let f = Fixture::new();
    let mut players = f.players();
    players.push(platform::Player {
        pid: 9999,
        creation_time: "external".into(),
        tracker: String::new(),
    });
    let mut closed = Vec::new();
    assert_eq!(
        f.engine
            .close_all_with(
                || Ok(players),
                |p| {
                    closed.push(p.pid);
                    Ok(())
                }
            )
            .unwrap(),
        3
    );
    assert_eq!(closed, vec![4201, 4202, 9999]);
    let saved = Store::new(f.path.clone()).unwrap().load().unwrap();
    assert!(
        saved
            .accounts
            .iter()
            .all(|a| !a.account.desired_running && a.account.next_retry.is_none())
    );
    assert!(
        f.engine
            .snapshot()
            .accounts
            .iter()
            .all(|a| !launch_ready(a, Utc::now()))
    );
}

#[test]
fn global_close_persistence_failure_has_no_effect_and_partial_failure_stops_rejoin() {
    let f = Fixture::new();
    std::fs::create_dir(f.path.join("accounts.json.tmp")).unwrap();
    assert!(
        f.engine
            .close_all_with(
                || panic!("must persist before discovery"),
                |_| panic!("must not close")
            )
            .is_err()
    );
    std::fs::remove_dir(f.path.join("accounts.json.tmp")).unwrap();
    let players = f.players();
    let mut calls = 0;
    let error = f
        .engine
        .close_all_with(
            || Ok(players),
            |_| {
                calls += 1;
                if calls == 1 {
                    Err("access denied".into())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
    assert_eq!(calls, 2);
    assert!(error.contains("Closed 1") && error.contains("1 could not"));
    assert!(
        f.engine
            .snapshot()
            .accounts
            .iter()
            .all(|a| !a.desired_running)
    );
}

#[test]
fn blocked_start_cleanup_requires_consent_and_protects_saved_launches() {
    let f = Fixture::new();
    f.engine.0.launch_allowed.store(false, Ordering::Release);
    f.engine
        .transaction(|s| {
            f.engine
                .cleanup_launch_conflict(s, |_| panic!("cleanup requires consent"))?;
            s.database.external_background_cleanup_enabled = true;
            f.engine.cleanup_launch_conflict(s, |protected| {
                assert_eq!(protected.len(), 2);
                assert_eq!(
                    protected[0],
                    s.database.accounts[0].account.process.clone().unwrap()
                );
                f.engine.0.launch_allowed.store(true, Ordering::Release);
                Ok(())
            })?;
            f.engine
                .cleanup_launch_conflict(s, |_| panic!("ready launches need no cleanup"))?;
            f.engine.0.launch_allowed.store(false, Ordering::Release);
            s.database.accounts[0].account.process = None;
            assert!(
                f.engine
                    .cleanup_launch_conflict(s, |_| panic!("unresolved clients stay protected"))
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn automatic_close_failure_resumes_only_after_exact_exit() {
    let f = Fixture::new();
    f.recovery();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let other = f.engine.snapshot().accounts[1].clone();
    let players = f.players();
    let mut attempts = CloseAttempts::default();
    assert!(
        f.engine
            .close_owned(
                &original,
                Instant::now(),
                &mut attempts,
                || Ok(players),
                |_, _| Err("synthetic native close failure".into()),
            )
            .is_err()
    );
    let denied = f.account();
    assert_eq!(denied.status, Status::NeedsAttention);
    assert!(denied.close_intent.as_ref().unwrap().denied);
    let retry = denied.next_retry;
    assert!(
        f.tick(
            &denied,
            Instant::now() + Duration::from_secs(60),
            &mut attempts
        )
        .is_empty()
    );
    assert!(!launch_ready(
        &f.account(),
        Utc::now() + ChronoDuration::hours(1)
    ));
    let mut stale = identity.clone();
    stale.creation_time = "reused-pid".into();
    f.engine.owned_exit_observed(&denied, &stale, false);
    assert_eq!(f.account().status, Status::NeedsAttention);
    f.engine.owned_exit_observed(&denied, &identity, false);
    let resumed = f.account();
    assert_eq!(resumed.status, Status::Backoff);
    assert_eq!(resumed.failures, 1);
    assert_eq!(resumed.next_retry, retry);
    assert!(resumed.close_intent.is_none());
    assert!(resumed.process.is_none() && resumed.tracker.is_none());
    assert!(launch_ready(
        &resumed,
        Utc::now() + ChronoDuration::hours(1)
    ));
    assert_eq!(f.engine.snapshot().accounts[1].process, other.process);
}

#[test]
fn saved_automatic_close_failure_resumes_only_without_a_client() {
    for exited in [false, true] {
        let f = Fixture::new();
        f.recovery();
        let players = f.players();
        assert!(
            f.engine
                .close_owned(
                    &f.account(),
                    Instant::now(),
                    &mut CloseAttempts::default(),
                    || Ok(players),
                    |_, _| Err("synthetic native close failure".into()),
                )
                .is_err()
        );
        let denied = f.account();
        if exited {
            // Replay the persisted state from versions that retained the denial after exit.
            f.engine
                .update("1", denied.generation, |a| {
                    a.process = None;
                    a.tracker = None;
                    a.recovery_process = None;
                    a.recovery_evidence = RecoveryEvidence::Unavailable;
                })
                .unwrap();
        }
        let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "test".into()).unwrap();
        let a = reopened.snapshot().accounts.remove(0);
        assert_eq!(
            a.status,
            if exited {
                Status::Backoff
            } else {
                Status::NeedsAttention
            }
        );
        assert_eq!(a.failures, 1);
        assert_eq!(a.next_retry, denied.next_retry);
        assert_eq!(a.close_intent.is_none(), exited);
    }
}

#[test]
fn disk_reconnect_during_graceful_close_cancels_force_and_relaunch() {
    let f = Fixture::new();
    let original = f.account();
    let identity = original.process.clone().unwrap();
    let log = f.path.join("closing-reconnect.log");
    std::fs::write(&log, "[FLog::Network] Connection lost\n").unwrap();
    let mut tail = crate::logs::Tail::new(log.clone(), false).unwrap();
    for event in tail.read_events().unwrap() {
        f.engine.observe(
            "1",
            original.generation,
            &identity,
            Observation::DiskLog(event),
        );
    }
    f.engine.elapse_reconnect_grace("1", original.generation);
    let now = Instant::now();
    let mut attempts = CloseAttempts::default();
    assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
    use std::io::Write;
    writeln!(
        std::fs::OpenOptions::new().append(true).open(log).unwrap(),
        "[FLog::Network] Replicator created"
    )
    .unwrap();
    for event in tail.read_events().unwrap() {
        f.engine.observe(
            "1",
            original.generation,
            &identity,
            Observation::DiskLog(event),
        );
    }
    assert!(
        f.tick(&f.account(), now + Duration::from_secs(6), &mut attempts)
            .is_empty()
    );
    let connected = f.account();
    assert_eq!(connected.status, Status::Running);
    assert_eq!(connected.process, original.process);
    assert!(connected.close_intent.is_none());
    assert!(connected.next_retry.is_none());
    assert!(!launch_ready(
        &connected,
        Utc::now() + ChronoDuration::hours(1)
    ));
}

#[test]
fn automatic_force_revalidates_ownership_after_graceful_submission() {
    for scenario in ["ambiguous", "pid", "creation"] {
        let f = Fixture::new();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        let mut players = f.players();
        match scenario {
            "ambiguous" => players.push(platform::Player {
                pid: 9999,
                creation_time: "other".into(),
                tracker: players[0].tracker.clone(),
            }),
            "pid" => players[0].pid = 9999,
            "creation" => players[0].creation_time = "reused".into(),
            _ => {}
        }
        let _ = f.engine.close_owned(
            &f.account(),
            now + Duration::from_secs(6),
            &mut attempts,
            || Ok(players),
            |_, _| panic!("invalid ownership must prevent force"),
        );
        assert_eq!(f.account().status, Status::NeedsAttention, "{scenario}");
        assert!(f.account().process.is_some());
        assert_eq!(f.account().failures, 1);
    }
}

#[test]
fn automatic_close_waits_for_exit_when_fresh_discovery_loses_the_process() {
    for graceful_submitted in [false, true] {
        let f = Fixture::new();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        if graceful_submitted {
            assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        }
        let before = f.account();
        let identity = before.process.clone().unwrap();
        let players = f
            .players()
            .into_iter()
            .filter(|p| p.pid != identity.pid)
            .collect();
        f.engine
            .close_owned(
                &before,
                now + Duration::from_secs(6),
                &mut attempts,
                || Ok(players),
                |_, _| panic!("Missing process cannot authorize close"),
            )
            .unwrap();
        let waiting = f.account();
        assert_ne!(waiting.status, Status::NeedsAttention);
        assert!(!waiting.close_intent.as_ref().is_some_and(|i| i.denied));
        assert_eq!(waiting.failures, before.failures);
        assert_eq!(waiting.next_retry, before.next_retry);
        assert!(!launch_ready(
            &waiting,
            Utc::now() + ChronoDuration::hours(1)
        ));
        let mut stale = identity.clone();
        stale.creation_time = "reused-pid".into();
        f.engine.owned_exit_observed(&waiting, &stale, false);
        assert!(f.account().process.is_some());
        f.engine.owned_exit_observed(&waiting, &identity, false);
        let exited = f.account();
        assert_eq!(exited.status, Status::Backoff);
        assert_eq!(exited.failures, 1);
        assert!(exited.process.is_none() && exited.tracker.is_none());
        assert!(launch_ready(&exited, Utc::now() + ChronoDuration::hours(1)));
    }
}

#[test]
fn missing_process_does_not_override_policy_manual_or_shared_ownership_denials() {
    for scenario in ["policy", "manual", "shared"] {
        let f = Fixture::new();
        f.recovery();
        let now = Instant::now();
        let mut attempts = CloseAttempts::default();
        assert_eq!(f.tick(&f.account(), now, &mut attempts), vec![false]);
        match scenario {
            "policy" => f
                .engine
                .update("1", f.account().generation, |a| a.auto_recovery = false)
                .unwrap(),
            "manual" => {
                f.engine.command("1", "restart").unwrap();
            }
            _ => {
                let tracker = f.account().tracker;
                let other = f.engine.snapshot().accounts[1].clone();
                f.engine
                    .update("2", other.generation, |a| a.tracker = tracker)
                    .unwrap();
            }
        }
        let _ = f.engine.close_owned(
            &f.account(),
            now + Duration::from_secs(6),
            &mut attempts,
            || Ok(Vec::new()),
            |_, _| panic!("Missing process cannot override denial"),
        );
        assert_eq!(f.account().status, Status::NeedsAttention, "{scenario}");
        assert!(f.account().close_intent.unwrap().denied);
    }
}

#[cfg(windows)]
#[test]
fn target_scoped_verification_closes_verified_account_a_alongside_unrelated_unowned_process_b() {
    for mode in ["stop", "restart", "recovery"] {
        let f = Fixture::new();
        let op_id = match mode {
            "stop" => Some(f.engine.command("1", "stop").unwrap().id),
            "restart" => Some(f.engine.command("1", "restart").unwrap().id),
            _ => {
                f.recovery();
                f.account().operation_id
            }
        };
        let account_a = f.account();
        let identity_a = account_a.process.clone().unwrap();
        let mut attempts = CloseAttempts::default();
        let make_scan = || {
            let mut scan = platform::ProcessScan::default();
            scan.players = vec![
                platform::Player {
                    pid: identity_a.pid,
                    creation_time: identity_a.creation_time.clone(),
                    tracker: identity_a.tracker.clone(),
                },
                platform::Player {
                    pid: 9999,
                    creation_time: "unrelated-external".into(),
                    tracker: String::new(),
                },
            ];
            scan.unowned = 1;
            scan.uninspected = 0;
            scan
        };
        // Global scan.verified() still rejects unowned > 0.
        assert!(make_scan().verified().is_err());

        // Target-scoped verification succeeds for Account A (graceful at t=0, force escalation at t=5s).
        let now = Instant::now();
        let mut closed = Vec::new();
        assert!(
            f.engine
                .close_owned(
                    &account_a,
                    now,
                    &mut attempts,
                    || make_scan().verified_for_target(&identity_a),
                    |process, force| {
                        closed.push((process.pid, force));
                        Ok(())
                    },
                )
                .unwrap(),
            "mode={mode}: graceful close must succeed alongside inspected unrelated unowned process"
        );
        let refreshed = f.account();
        assert!(
            f.engine
                .close_owned(
                    &refreshed,
                    now + Duration::from_secs(6),
                    &mut attempts,
                    || make_scan().verified_for_target(&identity_a),
                    |process, force| {
                        closed.push((process.pid, force));
                        Ok(())
                    },
                )
                .unwrap(),
            "mode={mode}: force escalation must succeed alongside inspected unrelated unowned process"
        );
        assert_eq!(
            closed,
            vec![(identity_a.pid, false), (identity_a.pid, true)]
        );

        // Post-exit reconciliation also succeeds alongside the unrelated unowned process.
        let mut post_exit_scan = platform::ProcessScan::default();
        post_exit_scan.players = vec![platform::Player {
            pid: 9999,
            creation_time: "unrelated-external".into(),
            tracker: String::new(),
        }];
        post_exit_scan.unowned = 1;
        post_exit_scan.uninspected = 0;
        let post_exit_players = post_exit_scan.verified_for_target(&identity_a).unwrap();
        assert!(
            f.engine
                .reconcile_exit(&f.account(), &identity_a, true, &post_exit_players, true)
        );
        let after = f.account();
        assert!(after.process.is_none());
        match mode {
            "stop" => {
                assert_eq!(after.status, Status::Stopped);
                assert_eq!(
                    f.engine.operation(op_id.unwrap()).unwrap().state,
                    "completed"
                );
            }
            "restart" => {
                assert_eq!(after.status, Status::Queued);
                assert!(launch_ready(&after, Utc::now()));
            }
            _ => {
                assert_eq!(after.status, Status::Backoff);
                assert_eq!(after.failures, 1);
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn target_scoped_verification_refuses_inaccessible_uninspected_conflicting_and_handoff_cases() {
    // 1. Inaccessible unrelated process defers close without touching Account A.
    let f = Fixture::new();
    f.engine.command("1", "stop").unwrap();
    let account_a = f.account();
    let identity_a = account_a.process.clone().unwrap();
    let mut attempts = CloseAttempts::default();
    let mut inaccessible_scan = platform::ProcessScan::default();
    inaccessible_scan.players = f.players();
    inaccessible_scan.inaccessible = 1;
    assert!(
        !f.engine
            .close_owned(
                &account_a,
                Instant::now(),
                &mut attempts,
                || inaccessible_scan.verified_for_target(&identity_a),
                |_, _| panic!("inaccessible unrelated process must defer close"),
            )
            .unwrap()
    );
    assert_eq!(f.account().status, Status::Stopping);

    // 2. Uninspected process / unavailable target metadata defers close.
    let mut uninspected_scan = platform::ProcessScan::default();
    uninspected_scan.players = vec![
        platform::Player {
            pid: identity_a.pid,
            creation_time: identity_a.creation_time.clone(),
            tracker: identity_a.tracker.clone(),
        },
        platform::Player {
            pid: 9998,
            creation_time: "uninspected".into(),
            tracker: String::new(),
        },
    ];
    uninspected_scan.unowned = 1;
    uninspected_scan.uninspected = 1;
    assert!(
        !f.engine
            .close_owned(
                &account_a,
                Instant::now(),
                &mut attempts,
                || uninspected_scan.verified_for_target(&identity_a),
                |_, _| panic!("uninspected process metadata must defer close"),
            )
            .unwrap()
    );

    // 3. Target process itself has pending/missing tracker metadata -> defers close.
    let mut target_pending_scan = platform::ProcessScan::default();
    target_pending_scan.players = vec![platform::Player {
        pid: identity_a.pid,
        creation_time: identity_a.creation_time.clone(),
        tracker: String::new(),
    }];
    target_pending_scan.unowned = 1;
    target_pending_scan.metadata_pending = true;
    assert!(
        !f.engine
            .close_owned(
                &account_a,
                Instant::now(),
                &mut attempts,
                || target_pending_scan.verified_for_target(&identity_a),
                |_, _| panic!("pending target tracker metadata must defer close"),
            )
            .unwrap()
    );

    // 4. Delayed successor/handoff alongside unrelated unowned process:
    //    While successor is uninspected, exit reconciliation is deferred; once verified, successor attaches.
    let f_handoff = Fixture::new();
    let parent_acc = f_handoff.account();
    let parent_id = parent_acc.process.clone().unwrap();
    let mut handoff_scan = platform::ProcessScan::default();
    handoff_scan.players = vec![
        platform::Player {
            pid: 9999,
            creation_time: "unrelated".into(),
            tracker: String::new(),
        },
        platform::Player {
            pid: parent_id.pid + 500,
            creation_time: "child-successor".into(),
            tracker: parent_id.tracker.clone(),
        },
    ];
    handoff_scan.unowned = 1;
    handoff_scan.uninspected = 0;
    let verified_handoff = handoff_scan.verified_for_target(&parent_id).unwrap();
    assert!(f_handoff.engine.reconcile_exit(
        &parent_acc,
        &parent_id,
        true,
        &verified_handoff,
        false
    ));
    assert_eq!(
        f_handoff.account().process.as_ref().map(|p| p.pid),
        Some(parent_id.pid + 500)
    );
}

fn make_pending_exit(observed: Instant, clean: bool, connected_before_exit: bool) -> PendingExit {
    PendingExit {
        observed,
        observed_utc: Utc::now(),
        clean,
        exit_code: Some(if clean { 0 } else { 1 }),
        lifetime_ms: Some(900),
        connected_before_exit,
        launcher_requested_close: false,
        owned_log_attached: false,
    }
}

#[test]
fn group_a_exit_settlement_all_scenarios() {
    // 1 & 2. Immediate post-verification exit with 90s ownership_deadline settles at 5s (not 90s),
    // and stale pre-exit scan returns AwaitingFreshObservation.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        f.engine
            .update("1", acc.generation, |a| {
                a.status = Status::Unknown;
                a.connected_since = None;
                a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
            })
            .unwrap();
        let acc = f.account();
        let t0 = Instant::now();
        let pending = make_pending_exit(t0 + Duration::from_secs(1), false, false);

        // Stale scan started BEFORE pending.observed -> AwaitingFreshObservation.
        let decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0,
            t0 + Duration::from_secs(10),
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
        );
        assert_eq!(decision, ExitReconciliation::AwaitingFreshObservation);
        assert!(f.account().process.is_some());

        // Fresh scan before 5s grace -> AwaitingHandoff.
        let decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(2),
            t0 + Duration::from_secs(5),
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
        );
        assert_eq!(decision, ExitReconciliation::AwaitingHandoff);

        // Fresh complete scan at 5s with 0 successors, even though ownership_deadline is still +85s -> ConfirmedExited.
        let decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(6),
            t0 + Duration::from_secs(6),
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
        );
        assert_eq!(decision, ExitReconciliation::ConfirmedExited);
        let after = f.account();
        assert!(after.process.is_none() && after.tracker.is_none());
        assert_eq!(after.status, Status::Backoff);
        assert_eq!(after.failures, 1);
    }

    // 3. Another account has a different tracker (e.g. PID 20196) -> does not block affected account.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, false, false);
        let unrelated = vec![platform::Player {
            pid: 20196,
            creation_time: "other-account-20196".into(),
            tracker: f.engine.snapshot().accounts[1].tracker.clone().unwrap(),
        }];
        let decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(5),
            t0 + Duration::from_secs(5),
            ExitScan {
                available: true,
                players: &unrelated,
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
        );
        assert_eq!(decision, ExitReconciliation::ConfirmedExited);
        assert!(f.account().process.is_none());
    }

    // 4 & 5. Late handoff metadata waits without false NeedsAttention, then attaches successor.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, true, false);
        let wait_decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(6),
            t0 + Duration::from_secs(6),
            ExitScan {
                available: true,
                players: &[],
                inaccessible: 0,
                uninspected: 1,
                metadata_pending: true,
                metadata_failed: false,
                bootstrapper_active: false,
                other_account_launching: false,
                has_unowned_child: true,
                target_metadata_pending: false,
            },
            None,
        );
        assert_eq!(wait_decision, ExitReconciliation::ObservationUnavailable);
        assert_ne!(f.account().status, Status::NeedsAttention);

        let mut successor = f.players();
        successor[0].pid += 200;
        successor[0].creation_time = "handoff-child".into();
        let attach_decision = f.engine.reconcile_exit_scan(
            &f.account(),
            &identity,
            &pending,
            t0 + Duration::from_secs(7),
            t0 + Duration::from_secs(7),
            ExitScan {
                available: true,
                players: &successor,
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
        );
        assert_eq!(attach_decision, ExitReconciliation::SuccessorFound);
        assert_eq!(
            f.account().process.as_ref().map(|p| p.pid),
            Some(identity.pid + 200)
        );
    }

    // 6. Discovery temporarily unavailable retains state at 5s and escalates only at 30s.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, false, false);
        let early = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(6),
            t0 + Duration::from_secs(6),
            ExitScan {
                available: false,
                players: &[],
                inaccessible: 1,
                uninspected: 0,
                metadata_pending: false,
                metadata_failed: false,
                bootstrapper_active: false,
                other_account_launching: false,
                has_unowned_child: false,
                target_metadata_pending: false,
            },
            None,
        );
        assert_eq!(early, ExitReconciliation::ObservationUnavailable);
        assert_ne!(f.account().status, Status::NeedsAttention);

        let late = f.engine.reconcile_exit_scan(
            &f.account(),
            &identity,
            &pending,
            t0 + Duration::from_secs(31),
            t0 + Duration::from_secs(31),
            ExitScan {
                available: false,
                players: &[],
                inaccessible: 1,
                uninspected: 0,
                metadata_pending: false,
                metadata_failed: false,
                bootstrapper_active: false,
                other_account_launching: false,
                has_unowned_child: false,
                target_metadata_pending: false,
            },
            None,
        );
        assert_eq!(late, ExitReconciliation::ObservationUnavailable);
        assert_eq!(f.account().status, Status::NeedsAttention);
        assert_eq!(f.account().last_error.as_deref(), Some(HANDOFF_UNRESOLVED));
    }

    // 7. PID reused by unrelated process (different creation_time & empty/different tracker) is not misidentified.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, false, false);
        let reused = vec![platform::Player {
            pid: identity.pid,
            creation_time: "reused-process-start".into(),
            tracker: String::new(),
        }];
        let decision = f.engine.reconcile_exit_scan(
            &acc,
            &identity,
            &pending,
            t0 + Duration::from_secs(5),
            t0 + Duration::from_secs(5),
            ExitScan {
                available: true,
                players: &reused,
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
        );
        assert_eq!(decision, ExitReconciliation::ConfirmedExited);
        assert!(f.account().process.is_none());
    }

    // 8. Old process exit arriving during a new generation never overwrites current generation.
    {
        let f = Fixture::new();
        let old_acc = f.account();
        let old_id = old_acc.process.clone().unwrap();
        f.engine.command("1", "restart").unwrap();
        let new_acc = f.account();
        assert_ne!(new_acc.generation, old_acc.generation);
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, false, false);
        let stale = f.engine.reconcile_exit_scan(
            &old_acc,
            &old_id,
            &pending,
            t0 + Duration::from_secs(5),
            t0 + Duration::from_secs(5),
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
        );
        assert_eq!(stale, ExitReconciliation::AwaitingFreshObservation);
        assert_eq!(f.account().generation, new_acc.generation);
    }

    // 9. Launcher restarts during pending exit -> recovers from persisted state without 90s wait.
    {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        f.engine
            .update("1", acc.generation, |a| {
                a.status = Status::Unknown;
                a.connected_since = None;
                a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
            })
            .unwrap();
        let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "fixture".into()).unwrap();
        let restored = reopened.snapshot().accounts[0].clone();
        assert_eq!(restored.status, Status::Unknown);
        let t0 = Instant::now();
        let pending = make_pending_exit(t0, false, false);
        let decision = reopened.reconcile_exit_scan(
            &restored,
            &identity,
            &pending,
            t0 + Duration::from_secs(5),
            t0 + Duration::from_secs(5),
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
        );
        assert_eq!(decision, ExitReconciliation::ConfirmedExited);
        assert!(reopened.snapshot().accounts[0].process.is_none());
        assert_eq!(reopened.snapshot().accounts[0].status, Status::Backoff);
    }
}

#[test]
fn group_b_manual_restart_across_states_parity_and_edge_cases() {
    // 1. Restart from Running, Unknown (alive and exited), Backoff (with auto_recovery true & false),
    // Reconnecting, NeedsAttention (recoverable), Queued (pre-dispatch), Launching (pre-dispatch), PendingExit.
    for state_case in [
        "running",
        "unknown_alive",
        "unknown_exited_with_90s_deadline",
        "backoff",
        "backoff_auto_recovery_off",
        "reconnecting",
        "needs_attention_handoff",
        "needs_attention_close_failed",
        "needs_attention_retry_limit",
        "needs_attention_rejoin_disabled",
        "needs_attention_ambiguous_timeout",
        "queued_pre_dispatch",
        "launching_pre_dispatch",
        "pending_exit",
    ] {
        let f = Fixture::new();
        let acc = f.account();
        let identity = acc.process.clone().unwrap();
        let mut has_live_process = true;
        match state_case {
            "running" => {}
            "unknown_alive" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.status = Status::Unknown;
                        a.connected_since = None;
                    })
                    .unwrap();
            }
            "unknown_exited_with_90s_deadline" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.status = Status::Unknown;
                        a.connected_since = None;
                        a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
                    })
                    .unwrap();
            }
            "backoff" => {
                f.engine
                    .confirmed_exit("1", acc.generation, &identity, false);
                has_live_process = false;
            }
            "backoff_auto_recovery_off" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.auto_recovery = false;
                        a.status = Status::Backoff;
                    })
                    .unwrap();
            }
            "reconnecting" => {
                f.engine
                    .signal("1", acc.generation, Signal::SessionLost(Some(277)));
                assert_eq!(f.account().status, Status::Reconnecting);
            }
            "needs_attention_handoff" => {
                f.engine.pause_unresolved_exit(&acc, &identity);
            }
            "needs_attention_close_failed" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.status = Status::NeedsAttention;
                        a.last_error = Some(CLOSE_FAILED_ERROR.into());
                    })
                    .unwrap();
            }
            "needs_attention_retry_limit" => {
                f.engine
                    .confirmed_exit("1", acc.generation, &identity, false);
                let g = f.account().generation;
                f.engine
                    .update("1", g, |a| {
                        a.failures = 5;
                        a.status = Status::NeedsAttention;
                    })
                    .unwrap();
                has_live_process = false;
            }
            "needs_attention_rejoin_disabled" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.auto_recovery = false;
                        a.status = Status::NeedsAttention;
                        a.last_error = Some(REJOIN_DISABLED.into());
                        a.process = None;
                        a.tracker = None;
                    })
                    .unwrap();
                has_live_process = false;
            }
            "needs_attention_ambiguous_timeout" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.status = Status::NeedsAttention;
                        a.last_error = Some(STARTUP_AMBIGUOUS_TIMEOUT_ERROR.into());
                        a.process = None;
                        a.tracker = None;
                    })
                    .unwrap();
                has_live_process = false;
            }
            "queued_pre_dispatch" | "launching_pre_dispatch" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.process = None;
                        a.tracker = None;
                        a.ownership_deadline = None;
                        a.status = if state_case == "queued_pre_dispatch" {
                            Status::Queued
                        } else {
                            Status::Launching
                        };
                    })
                    .unwrap();
                has_live_process = false;
            }
            "pending_exit" => {
                f.engine
                    .update("1", acc.generation, |a| {
                        a.status = Status::Unknown;
                        a.connected_since = None;
                        a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
                    })
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let op = f.engine.command("1", "restart").unwrap();
        let after_restart = f.account();
        assert_eq!(after_restart.status, Status::Queued, "{state_case}");
        assert!(after_restart.desired_running, "{state_case}");
        assert_eq!(after_restart.failures, 0, "{state_case}");
        assert_eq!(after_restart.operation_id, Some(op.id), "{state_case}");

        if has_live_process {
            assert_eq!(
                after_restart.close_intent.as_ref().map(|i| i.reason),
                Some(CloseReason::ManualRestart),
                "{state_case}"
            );
            let t0 = Instant::now();
            let pending = make_pending_exit(t0, false, false);
            // Even with 90s ownership_deadline or pending_exit, ManualRestart settles in 1s!
            assert!(!pending.settled(&after_restart, t0 + Duration::from_millis(900), false));
            assert!(pending.settled(&after_restart, t0 + Duration::from_secs(1), false));
            let decision = f.engine.reconcile_exit_scan(
                &after_restart,
                &identity,
                &pending,
                t0 + Duration::from_secs(1),
                t0 + Duration::from_secs(1),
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
            );
            assert_eq!(
                decision,
                ExitReconciliation::ConfirmedExited,
                "{state_case}"
            );
        }

        let final_acc = f.account();
        assert_eq!(final_acc.status, Status::Queued, "{state_case}");
        assert!(final_acc.process.is_none(), "{state_case}");
        assert!(final_acc.tracker.is_none(), "{state_case}");
        assert!(launch_ready(&final_acc, Utc::now()), "{state_case}");
    }

    // 2. Parity check: Restart reaches the same launch-ready final state as Stop -> Start.
    {
        let f_restart = Fixture::new();
        let f_stop_start = Fixture::new();
        let id_r = f_restart.account().process.clone().unwrap();
        let id_s = f_stop_start.account().process.clone().unwrap();
        f_restart.engine.command("1", "restart").unwrap();
        f_restart
            .engine
            .confirmed_exit("1", f_restart.account().generation, &id_r, true);
        f_stop_start.engine.command("1", "stop").unwrap();
        f_stop_start
            .engine
            .confirmed_exit("1", f_stop_start.account().generation, &id_s, true);
        f_stop_start.engine.command("1", "start").unwrap();

        let ar = f_restart.account();
        let as_ = f_stop_start.account();
        assert_eq!(ar.status, as_.status);
        assert_eq!(ar.desired_running, as_.desired_running);
        assert_eq!(ar.process, as_.process);
        assert_eq!(ar.tracker, as_.tracker);
        assert_eq!(ar.failures, as_.failures);
        assert!(launch_ready(&ar, Utc::now()));
        assert!(launch_ready(&as_, Utc::now()));
    }

    // 3. Simultaneous Restarts, Stop while Restart is pending, and Restart surviving Engine::open.
    {
        let f = Fixture::new();
        let first = f.engine.command("1", "restart").unwrap();
        let dup = f.engine.command("1", "restart").unwrap_err();
        assert!(dup.contains("Restart is already in progress"));
        assert_eq!(f.account().operation_id, Some(first.id));

        // Reopen preserves Status::Queued + ManualRestart so close_owned remains eligible!
        let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "fixture".into()).unwrap();
        let restored = reopened.snapshot().accounts[0].clone();
        assert_eq!(restored.status, Status::Queued);
        assert_eq!(
            restored.close_intent.as_ref().map(|i| i.reason),
            Some(CloseReason::ManualRestart)
        );
        let players = vec![platform::Player {
            pid: restored.process.as_ref().unwrap().pid,
            creation_time: restored.process.as_ref().unwrap().creation_time.clone(),
            tracker: restored.process.as_ref().unwrap().tracker.clone(),
        }];
        let mut attempts = CloseAttempts::default();
        assert!(
            reopened
                .close_owned(
                    &restored,
                    Instant::now(),
                    &mut attempts,
                    || Ok(players.clone()),
                    |_, _| Ok(()),
                )
                .unwrap()
        );

        // Stop while Restart is pending cancels Restart and transitions to Stopping -> Stopped.
        let stop_op = reopened.command("1", "stop").unwrap();
        assert_eq!(reopened.snapshot().accounts[0].status, Status::Stopping);
        let acc = reopened.snapshot().accounts[0].clone();
        let id = acc.process.clone().unwrap();
        reopened.owned_exit_observed_with_info(
            &acc,
            &id,
            &make_pending_exit(Instant::now(), true, true),
        );
        assert_eq!(reopened.snapshot().accounts[0].status, Status::Stopped);
        assert_eq!(reopened.operation(stop_op.id).unwrap().state, "completed");
    }

    // 4. Pre-dispatch Queued simultaneous Restarts supersede cleanly with 1 launch.
    {
        let f = Fixture::new();
        let g = f.account().generation;
        f.engine
            .update("1", g, |a| {
                a.process = None;
                a.tracker = None;
                a.status = Status::Queued;
            })
            .unwrap();
        let op1 = f.engine.command("1", "restart").unwrap();
        let op2 = f.engine.command("1", "restart").unwrap();
        assert_ne!(op1.id, op2.id);
        assert_eq!(f.engine.operation(op1.id).unwrap().state, "cancelled");
        assert_eq!(f.engine.operation(op2.id).unwrap().state, "queued");
        assert_eq!(f.account().operation_id, Some(op2.id));
    }

    // 5. Restart after failed protocol launch recovers from NeedsAttention to Queued.
    {
        let f = Fixture::new();
        let g = f.account().generation;
        f.engine
            .update("1", g, |a| {
                a.process = None;
                a.tracker = None;
                a.ownership_deadline = None;
            })
            .unwrap();
        f.engine.failure(
            "1",
            g,
            Failure::new(FailureKind::Unsupported, "Protocol launch failed"),
        );
        assert_eq!(f.account().status, Status::NeedsAttention);
        f.engine.command("1", "restart").unwrap();
        let after = f.account();
        assert_eq!(after.status, Status::Queued);
        assert_eq!(after.failures, 0);
        assert!(launch_ready(&after, Utc::now()));
    }

    // 6. Restart during active automatic recovery upgrades close intent to ManualRestart.
    {
        let f = Fixture::new();
        let g = f.account().generation;
        f.engine
            .update("1", g, |a| {
                a.status = Status::Backoff;
                a.close_intent = Some(CloseIntent {
                    id: Uuid::new_v4(),
                    generation: g,
                    reason: CloseReason::AutomaticRecovery,
                    operation_id: None,
                    denied: false,
                });
            })
            .unwrap();
        let op = f.engine.command("1", "restart").unwrap();
        let after = f.account();
        assert_eq!(after.status, Status::Queued);
        assert_eq!(after.operation_id, Some(op.id));
        assert_eq!(
            after.close_intent.as_ref().map(|i| i.reason),
            Some(CloseReason::ManualRestart)
        );
    }

    // 7. Restart on unresolved prior launch (process is None, tracker is Some) retires the
    // unresolved tracker, blocks duplicate Restart, and respects Stop supersession.
    {
        let f = Fixture::new();
        let g = f.account().generation;
        f.engine
            .update("1", g, |a| {
                a.process = None;
                a.tracker = Some("987654321000".into());
                a.status = Status::Unknown;
            })
            .unwrap();
        let op = f.engine.command("1", "restart").unwrap();
        assert_eq!(op.state, "queued");
        assert!(f.account().tracker.is_none());
        assert!(retired_blocks_launch(
            &f.engine.0.state.lock().unwrap().database,
            "1"
        ));
        let err = f.engine.command("1", "restart").unwrap_err();
        assert!(err.contains("Restart is already in progress"));
        let stop_op = f.engine.command("1", "stop").unwrap();
        assert_eq!(stop_op.state, "queued");
        assert_eq!(f.account().status, Status::Stopping);
        assert_eq!(
            f.engine.0.state.lock().unwrap().database.retired_launches[0]
                .close_intent
                .as_ref()
                .map(|i| i.reason),
            Some(CloseReason::UserStop)
        );
    }
}

#[test]
fn manual_restart_with_unresolved_tracker_recovers_from_all_states_and_persists_across_reopen() {
    for (status, auto_recovery, last_error) in [
        (Status::Queued, true, None),
        (Status::Launching, true, None),
        (Status::Unknown, true, None),
        (Status::Backoff, false, None),
        (Status::Reconnecting, true, None),
        (Status::NeedsAttention, true, Some(OWNERSHIP_TIMEOUT_ERROR)),
        (
            Status::NeedsAttention,
            false,
            Some(STARTUP_UNRESOLVED_ERROR),
        ),
    ] {
        let f = Fixture::new();
        let g = f.account().generation;
        f.engine
            .update("1", g, |a| {
                a.process = None;
                a.tracker = Some("777000111222".into());
                a.status = status.clone();
                a.auto_recovery = auto_recovery;
                a.last_error = last_error.map(str::to_owned);
                a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
            })
            .unwrap();

        let op = f.engine.command("1", "restart").unwrap();
        let after = f.account();
        assert_eq!(after.status, Status::Queued, "{status:?}");
        assert!(after.desired_running, "{status:?}");
        assert!(after.tracker.is_none(), "{status:?}");
        assert!(after.process.is_none(), "{status:?}");
        assert_eq!(after.operation_id, Some(op.id), "{status:?}");
        assert_eq!(
            after.close_intent.as_ref().map(|i| i.reason),
            Some(CloseReason::ManualRestart),
            "{status:?}"
        );
        // Retired tracker blocks duplicate launch until cleared, even across reopen.
        {
            let state = f.engine.0.state.lock().unwrap();
            assert!(retired_blocks_launch(&state.database, "1"));
            assert!(Engine::check_dispatch_authorization(&state, &after, false, true).is_err());
        }

        let reopened = Engine::open(Store::new(f.path.clone()).unwrap(), "fixture".into()).unwrap();
        let restored = reopened.snapshot().accounts[0].clone();
        assert_eq!(restored.status, Status::Queued, "{status:?}");
        assert_eq!(
            restored.close_intent.as_ref().map(|i| i.reason),
            Some(CloseReason::ManualRestart),
            "{status:?}"
        );
        let lc = &reopened.snapshot().account_lifecycle["1"];
        assert_eq!(lc.phase, LifecyclePhase::PreparingReplacement);
        assert_eq!(lc.outstanding_retired_launches, 1);
    }
}

#[test]
fn manual_restart_with_retired_late_client_closes_then_clears_and_respects_cooldowns() {
    // 1. Late client matching retired tracker is closed, retired launch removed, and
    //    ManualRestart intent cleared so exactly one replacement is launch_ready (even with auto_recovery=false).
    let f = Fixture::new();
    let g = f.account().generation;
    f.engine
        .update("1", g, |a| {
            a.process = None;
            a.tracker = Some("777000333444".into());
            a.status = Status::Launching;
            a.auto_recovery = false;
            a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
        })
        .unwrap();
    f.engine.command("1", "restart").unwrap();

    let late_player = platform::Player {
        pid: 8401,
        creation_time: "late-client-start".into(),
        tracker: "777000333444".into(),
    };
    let retired = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    let mut attempts = CloseAttempts::default();
    let closed = f
        .engine
        .close_retired(
            &retired,
            std::slice::from_ref(&late_player),
            Instant::now(),
            &mut attempts,
            || Ok(vec![late_player.clone()]),
            |_, _| Ok(()),
        )
        .unwrap();
    assert!(closed);

    // Late client exits: monitor cleanup removes retired launch and clears ManualRestart intent.
    f.engine
        .transaction(|s| {
            s.database.retired_launches.retain(|r| r.account_id != "1");
            Engine::clear_retired_restart_intent(s, "1");
            Ok(())
        })
        .unwrap();
    let final_acc = f.account();
    assert_eq!(final_acc.status, Status::Queued);
    assert!(final_acc.close_intent.is_none());
    assert!(final_acc.last_error.is_none());
    assert!(launch_ready(&final_acc, Utc::now()));

    // 2. Active SessionConflict & RateLimit cooldowns are preserved across Restart with unresolved tracker.
    for reason in ["SessionConflict", "RateLimit"] {
        let fc = Fixture::new();
        let gc = fc.account().generation;
        let retry_at = Utc::now() + ChronoDuration::seconds(45);
        fc.engine
            .update("1", gc, |a| {
                a.process = None;
                a.tracker = Some("777000555666".into());
                a.status = Status::Backoff;
                a.recovery_reason = reason.into();
                a.next_retry = Some(retry_at);
            })
            .unwrap();
        fc.engine.command("1", "restart").unwrap();
        fc.engine
            .transaction(|s| {
                s.database.retired_launches.clear();
                Engine::clear_retired_restart_intent(s, "1");
                Ok(())
            })
            .unwrap();
        let after = fc.account();
        assert_eq!(after.recovery_reason, reason);
        assert_eq!(after.next_retry, Some(retry_at));
        assert!(!launch_ready(&after, Utc::now()));
        assert!(launch_ready(&after, retry_at + ChronoDuration::seconds(1)));
    }
}

#[test]
fn manual_restart_unsubmitted_cleanup_clears_retired_intent_and_close_retired_defers_cleanly() {
    let f = Fixture::new();
    let g = f.account().generation;
    f.engine
        .update("1", g, |a| {
            a.process = None;
            a.tracker = Some("777000777888".into());
            a.status = Status::Launching;
            a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
        })
        .unwrap();
    f.engine.command("1", "restart").unwrap();
    let retired = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();

    // 1. If launch_allowed is false when a late client appears under ManualRestart, close_retired
    //    must defer without latching intent.denied = true or NeedsAttention.
    let late_player = platform::Player {
        pid: 8501,
        creation_time: "late-deferred".into(),
        tracker: "777000777888".into(),
    };
    f.engine.set_launch_allowed(false);
    let mut attempts = CloseAttempts::default();
    let res = f
        .engine
        .close_retired(
            &retired,
            std::slice::from_ref(&late_player),
            Instant::now(),
            &mut attempts,
            || Ok(vec![late_player.clone()]),
            |_, _| Ok(()),
        )
        .unwrap();
    assert!(!res);
    assert_eq!(f.account().status, Status::Queued);
    assert!(
        !f.engine.0.state.lock().unwrap().database.retired_launches[0]
            .close_intent
            .as_ref()
            .unwrap()
            .denied
    );

    // 2. Once launch_allowed recovers, close_retired closes the frozen late client cleanly.
    let frozen_retired = f.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    assert_eq!(
        frozen_retired.process.as_ref().map(|p| p.pid),
        Some(late_player.pid)
    );
    f.engine.set_launch_allowed(true);
    let mut closed_pids = Vec::new();
    let res_recovered = f
        .engine
        .close_retired(
            &frozen_retired,
            std::slice::from_ref(&late_player),
            Instant::now(),
            &mut attempts,
            || Ok(vec![late_player.clone()]),
            |identity, force| {
                assert!(!force);
                closed_pids.push(identity.pid);
                Ok(())
            },
        )
        .unwrap();
    assert!(res_recovered);
    assert_eq!(closed_pids, vec![late_player.pid]);
    assert_eq!(f.account().status, Status::Queued);

    // 3. cleanup_unsubmitted_launch removes the unsubmitted retired launch AND clears ManualRestart
    //    intent so the replacement launch passes check_dispatch_authorization!
    let f2 = Fixture::new();
    let g2 = f2.account().generation;
    f2.engine
        .update("1", g2, |a| {
            a.process = None;
            a.tracker = Some("777000999000".into());
            a.status = Status::Launching;
            a.ownership_deadline = Some(Utc::now() + ChronoDuration::seconds(90));
        })
        .unwrap();
    f2.engine.command("1", "restart").unwrap();
    let retired2 = f2.engine.0.state.lock().unwrap().database.retired_launches[0].clone();
    f2.engine
        .cleanup_unsubmitted_launch(
            &retired2.account_id,
            retired2.generation,
            &retired2.tracker,
            retired2.close_intent.as_ref().and_then(|i| i.operation_id),
            false,
        )
        .unwrap();
    assert!(!retired_blocks_launch(
        &f2.engine.0.state.lock().unwrap().database,
        "1"
    ));
    let acc2 = f2.account();
    assert!(acc2.close_intent.is_none());
    assert!(launch_ready(&acc2, Utc::now()));
    let state = f2.engine.0.state.lock().unwrap();
    assert!(Engine::check_dispatch_authorization(&state, &acc2, false, true).is_ok());
}

#[test]
fn cross_account_metadata_failure_does_not_false_pause_unrelated_exiting_account() {
    let f = Fixture::new();
    let acc = f.account();
    let identity = acc.process.clone().unwrap();
    let t0 = Instant::now();
    let pending = make_pending_exit(t0, false, false);

    // Uninspected non-child process while another account is launching:
    // waits up to UNATTRIBUTED_METADATA_GRACE (8s), then settles instead of false NeedsAttention at 30s!
    let early = f.engine.reconcile_exit_scan(
        &acc,
        &identity,
        &pending,
        t0 + Duration::from_secs(6),
        t0 + Duration::from_secs(6),
        ExitScan {
            available: true,
            players: &[],
            inaccessible: 0,
            uninspected: 1,
            metadata_pending: false,
            metadata_failed: true,
            bootstrapper_active: false,
            other_account_launching: true,
            has_unowned_child: false,
            target_metadata_pending: false,
        },
        None,
    );
    assert_eq!(early, ExitReconciliation::ObservationUnavailable);
    assert_ne!(f.account().status, Status::NeedsAttention);

    let settled = f.engine.reconcile_exit_scan(
        &f.account(),
        &identity,
        &pending,
        t0 + Duration::from_secs(9),
        t0 + Duration::from_secs(9),
        ExitScan {
            available: true,
            players: &[],
            inaccessible: 0,
            uninspected: 1,
            metadata_pending: false,
            metadata_failed: true,
            bootstrapper_active: false,
            other_account_launching: true,
            has_unowned_child: false,
            target_metadata_pending: false,
        },
        None,
    );
    assert_eq!(settled, ExitReconciliation::ConfirmedExited);
    assert!(f.account().process.is_none());
    assert_eq!(f.account().status, Status::Backoff);
}
