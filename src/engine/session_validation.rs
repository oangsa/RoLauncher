use super::*;
use crate::resources::{ResourceSnapshot, SavedSessionValidity};

// Reuse authoritative results across resource and status polls. Retry temporary
// errors sooner while bounding requests to the authenticated Roblox endpoint.
const SESSION_VALIDITY_TTL: Duration = Duration::from_secs(5 * 60);
const SESSION_UNAVAILABLE_TTL: Duration = Duration::from_secs(60);

pub(super) struct SavedSessionCheck {
    encrypted_session: String,
    result: Option<(Instant, SavedSessionValidity)>,
}

impl Engine {
    pub(crate) fn annotate_saved_sessions(&self, snapshot: &mut ResourceSnapshot) {
        if snapshot.stale || self.is_shutdown() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let state = self.0.state.lock().unwrap();
        let mut cache = self.0.saved_session_checks.lock().unwrap();
        for row in &mut snapshot.instances {
            let Some(id) = row.saved_account_id.as_ref() else {
                continue;
            };
            let Some(saved) = state
                .database
                .accounts
                .iter()
                .find(|saved| saved.account.id == *id)
            else {
                row.saved_account_id = None;
                row.saved_session_validity = None;
                continue;
            };
            if let Some(check) = cache.get(id)
                && check.encrypted_session == saved.encrypted_session
            {
                match check.result {
                    Some((expires, status)) if expires > Instant::now() => {
                        row.saved_session_validity = Some(status);
                        continue;
                    }
                    None => continue, // An identical credential check is in flight.
                    _ => {}
                }
            }
            if !row.is_monitor_only() {
                continue;
            }
            let id = id.clone();
            let encrypted_session = saved.encrypted_session.clone();
            cache.insert(
                id.clone(),
                SavedSessionCheck {
                    encrypted_session: encrypted_session.clone(),
                    result: None,
                },
            );
            let engine = self.clone();
            runtime.spawn(async move {
                let status = engine.validate_saved_session(&id, &encrypted_session).await;
                let ttl = if status == SavedSessionValidity::Unavailable {
                    SESSION_UNAVAILABLE_TTL
                } else {
                    SESSION_VALIDITY_TTL
                };
                let mut cache = engine.0.saved_session_checks.lock().unwrap();
                if let Some(check) = cache.get_mut(&id)
                    && check.encrypted_session == encrypted_session
                {
                    check.result = Some((Instant::now() + ttl, status));
                }
            });
        }
        cache.retain(|id, _| state.database.accounts.iter().any(|a| a.account.id == *id));
    }

    async fn validate_saved_session(&self, id: &str, encrypted: &str) -> SavedSessionValidity {
        let Ok(cookie) = platform::unprotect(encrypted) else {
            return SavedSessionValidity::Unavailable;
        };
        match self.0.roblox.user(&cookie).await {
            Ok(user) if id.parse() == Ok(user.id) => SavedSessionValidity::Valid,
            Err(failure) if failure.kind == FailureKind::Auth => SavedSessionValidity::Expired,
            _ => SavedSessionValidity::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::get,
    };
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn saved_session_check_caches_success_and_distinguishes_expiry_from_unavailability() {
        let (mut engine, path) = super::super::tests::fixture(3);
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/",
                get(
                    |State(calls): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let (status, body) = match headers.get("cookie").unwrap().to_str().unwrap()
                        {
                            ".ROBLOSECURITY=fixture-valid" => (
                                StatusCode::OK,
                                serde_json::json!({"id":1, "name":"Fixture"}),
                            ),
                            ".ROBLOSECURITY=fixture-expired" => {
                                (StatusCode::UNAUTHORIZED, serde_json::json!({}))
                            }
                            _ => (StatusCode::SERVICE_UNAVAILABLE, serde_json::json!({})),
                        };
                        (status, Json(body))
                    },
                ),
            )
            .with_state(calls.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        Arc::get_mut(&mut engine.0).unwrap().roblox.user_url = Some(url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let credentials = ["fixture-valid", "fixture-expired", "fixture-unavailable"]
            .map(|fixture| platform::protect(fixture).unwrap());
        engine
            .transaction(|state| {
                for (saved, encrypted) in state.database.accounts.iter_mut().zip(&credentials) {
                    saved.encrypted_session.clone_from(encrypted);
                }
                Ok(())
            })
            .unwrap();
        let accounts = engine.snapshot().accounts;
        let scan = platform::NativeResourceScan {
            system: platform::NativeSystemCounters {
                logical_processors: 1,
                cpu_times: None,
                total_ram_bytes: None,
                available_ram_bytes: None,
            },
            processes: Vec::new(),
            gpu: platform::NativeGpuReading::Unavailable,
            unmanaged_processes: Some(3),
            inaccessible_processes: Some(0),
            instances: (1..=3)
                .map(|pid| platform::NativePlayerSample {
                    player: platform::Player {
                        pid,
                        creation_time: "100".into(),
                        tracker: String::new(),
                    },
                    parent_pid: None,
                    executable: "RobloxPlayerBeta.exe".into(),
                    install_mode: None,
                    counters: platform::NativeProcessCounters {
                        status: platform::NativeProcessStatus::Alive,
                        cpu_100ns: None,
                        working_set_bytes: None,
                        private_memory_bytes: None,
                        uptime_seconds: None,
                    },
                })
                .collect(),
        };
        let mut snapshot = engine.0.resources.apply_scan(
            &accounts,
            accounts.len(),
            &scan,
            Utc::now(),
            Instant::now(),
            0,
        );
        for (row, account) in snapshot.instances.iter_mut().zip(&accounts) {
            row.saved_account_id = Some(account.id.clone());
            row.saved_session_validity = Some(SavedSessionValidity::Unchecked);
        }
        engine.annotate_saved_sessions(&mut snapshot);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                engine.annotate_saved_sessions(&mut snapshot);
                if snapshot
                    .instances
                    .iter()
                    .all(|row| row.saved_session_validity != Some(SavedSessionValidity::Unchecked))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        engine.annotate_saved_sessions(&mut snapshot);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            snapshot
                .instances
                .iter()
                .map(|row| row.saved_session_validity.unwrap())
                .collect::<Vec<_>>(),
            [
                SavedSessionValidity::Valid,
                SavedSessionValidity::Expired,
                SavedSessionValidity::Unavailable
            ]
        );
        assert!(
            snapshot
                .instances
                .iter()
                .all(|row| !row.lifecycle_owned && !row.auto_recovery)
        );
        assert_eq!(
            engine
                .0
                .state
                .lock()
                .unwrap()
                .database
                .accounts
                .iter()
                .map(|saved| saved.encrypted_session.clone())
                .collect::<Vec<_>>(),
            credentials
        );
        server.abort();
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}
