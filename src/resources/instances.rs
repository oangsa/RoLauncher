//! Projects native process observations into read-only Player resource rows.

use super::*;
use crate::bootstrapper::InstallMode;
use crate::platform::NativePlayerSample;

type ProcessKey = (u32, String);
#[cfg(windows)]
struct BrowserHandoff {
    image: std::path::PathBuf,
    watch: StdMutex<crate::platform::ExitWatch>,
}

// Keep the browser handoff visible while its first process and log become available.
const BROWSER_DISCOVERY_WINDOW: Duration = Duration::from_secs(45);
#[cfg(windows)]
const LOG_RECHECK_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(windows)]
const USERNAME_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
#[cfg(windows)]
const USERNAME_FAILURE_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum LaunchOrigin {
    SavedAccount,
    Browser,
    Unknown,
}

/// Result of checking the launcher's saved credential for the matched account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedSessionValidity {
    Unchecked,
    Valid,
    Expired,
    Unavailable,
}

/// One verified Player process, keyed by PID and Windows creation time.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlayerInstanceResource {
    pub pid: u32,
    pub creation_time: String,
    pub executable_path: std::path::PathBuf,
    pub install_mode: Option<InstallMode>,
    pub installation_id: Option<String>,
    launch_origin: LaunchOrigin,
    pub user_id: Option<u64>,
    pub username: Option<String>,
    pub saved_account_id: Option<String>,
    pub saved_session_validity: Option<SavedSessionValidity>,
    pub lifecycle_owned: bool,
    pub auto_recovery: bool,
    pub connected: Option<bool>,
    pub availability: ProcessAvailability,
    pub cpu_percent: Option<f64>,
    pub working_set_bytes: Option<u64>,
    pub private_memory_bytes: Option<u64>,
    pub gpu_percent: Option<f64>,
    pub uptime_seconds: Option<u64>,
}

impl PlayerInstanceResource {
    pub(crate) fn is_browser_monitor_only(&self) -> bool {
        self.launch_origin == LaunchOrigin::Browser && self.is_monitor_only()
    }

    pub(crate) fn is_monitor_only(&self) -> bool {
        !self.lifecycle_owned && self.availability == ProcessAvailability::Available
    }
}

/// Totals across unique Player processes with available counters.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct InstanceAggregates {
    pub observed_instances: usize,
    pub discovery_available: bool,
    pub cpu_percent: Option<f64>,
    pub working_set_bytes: Option<u64>,
    pub private_memory_bytes: Option<u64>,
    pub gpu_percent: Option<f64>,
}

impl InstanceAggregates {
    pub(super) fn from_rows(rows: &[PlayerInstanceResource], discovery_available: bool) -> Self {
        Self {
            observed_instances: rows.len(),
            discovery_available,
            cpu_percent: rows
                .iter()
                .filter_map(|row| row.cpu_percent)
                .reduce(|a, b| a + b)
                .map(round2),
            working_set_bytes: rows
                .iter()
                .filter_map(|row| row.working_set_bytes)
                .reduce(u64::saturating_add),
            private_memory_bytes: rows
                .iter()
                .filter_map(|row| row.private_memory_bytes)
                .reduce(u64::saturating_add),
            gpu_percent: rows
                .iter()
                .filter_map(|row| row.gpu_percent)
                .reduce(|a, b| a + b)
                .map(round2),
        }
    }
}

#[derive(Default)]
pub(super) struct InstanceRegistry {
    browser_dispatches: HashMap<ProcessKey, Instant>,
    #[cfg(windows)]
    browser_handoffs: HashMap<ProcessKey, BrowserHandoff>,
    log_tails: HashMap<ProcessKey, crate::logs::Tail>,
    usernames: HashMap<u64, (Instant, Option<String>)>,
    #[cfg(windows)]
    next_log_check: Option<Instant>,
    #[cfg(windows)]
    resolving: bool,
}

impl InstanceRegistry {
    pub(super) fn browser_dispatch(
        &mut self,
        spawned: &crate::bootstrapper::lifecycle::SpawnedPlayer,
    ) {
        let Some(creation_time) = &spawned.creation_time else {
            return;
        };
        let key = (spawned.pid, creation_time.clone());
        self.browser_dispatches.insert(key.clone(), Instant::now());
        #[cfg(windows)]
        if let Some(watch) = crate::platform::ExitWatch::new(&ProcessIdentity {
            pid: spawned.pid,
            creation_time: creation_time.clone(),
            generation: uuid::Uuid::nil(),
            tracker: String::new(),
        }) {
            self.browser_handoffs.insert(
                key,
                BrowserHandoff {
                    image: spawned.executable.clone(),
                    watch: StdMutex::new(watch),
                },
            );
        }
    }

    #[cfg(windows)]
    pub(super) fn resolve_browser_successors(&mut self, scan: &NativeResourceScan, now: Instant) {
        self.browser_handoffs.retain(|key, _| {
            self.browser_dispatches.get(key).is_some_and(|dispatched| {
                now.saturating_duration_since(*dispatched) < BROWSER_DISCOVERY_WINDOW
            })
        });
        let mut successors = Vec::new();
        self.browser_handoffs.retain(|parent, handoff| {
            let Some(exit) = handoff
                .watch
                .get_mut()
                .ok()
                .and_then(|watch| watch.exit_time())
            else {
                return true;
            };
            if scan.inaccessible_processes != Some(0) {
                return false;
            }
            match browser_successor(parent, exit, &handoff.image, &scan.instances) {
                Ok(Some(child)) => {
                    let key = (child.player.pid, child.player.creation_time.clone());
                    successors.push((key, self.browser_dispatches[parent]));
                    false
                }
                Ok(None) => true,
                Err(()) => false,
            }
        });
        for (child, dispatched) in successors {
            self.browser_dispatches.entry(child).or_insert(dispatched);
        }
    }

    pub(super) fn monitoring_browser(&self) -> bool {
        !self.browser_dispatches.is_empty()
    }

    pub(super) fn retain_observed(&mut self, observed: &HashSet<ProcessKey>) {
        self.log_tails.retain(|key, _| observed.contains(key));
        self.browser_dispatches.retain(|key, dispatched| {
            observed.contains(key) || dispatched.elapsed() < BROWSER_DISCOVERY_WINDOW
        });
    }

    pub(super) fn describe(
        &self,
        native: &NativePlayerSample,
        key: &ProcessKey,
        owned: Option<&ManagedInstanceResource>,
        accounts: &[Account],
        cpu_percent: Option<f64>,
        gpu_percent: Option<f64>,
    ) -> PlayerInstanceResource {
        let evidence = self
            .log_tails
            .get(key)
            .map(|tail| tail.instance_evidence)
            .unwrap_or_default();
        let owner =
            owned.and_then(|row| accounts.iter().find(|account| account.id == row.account_id));
        let user_id = owner
            .and_then(|account| account.id.parse().ok())
            .or_else(|| evidence.verified_user_id());
        let account = owner.or_else(|| {
            let user_id = user_id?;
            let mut matches = accounts
                .iter()
                .filter(|account| account.id.parse() == Ok(user_id));
            let account = matches.next()?;
            matches.next().is_none().then_some(account)
        });
        let launch_origin = if owner.is_some() {
            LaunchOrigin::SavedAccount
        } else if self.browser_dispatches.contains_key(key) {
            LaunchOrigin::Browser
        } else {
            LaunchOrigin::Unknown
        };
        let install_dir = native.executable.parent();
        let installation_id = native.install_mode.and_then(|mode| {
            use crate::roblox_install::InstallRootKind;

            let directory = install_dir?;
            let mode = match mode {
                InstallMode::ExistingOfficial => InstallRootKind::Official,
                InstallMode::Managed => InstallRootKind::Managed,
                InstallMode::External => InstallRootKind::External,
            };
            Some(crate::roblox_install::installation_key(
                mode,
                directory.parent()?,
                directory.file_name()?.to_str()?,
            ))
        });
        let reading = &native.counters;
        let alive = reading.status == NativeProcessStatus::Alive;
        PlayerInstanceResource {
            pid: key.0,
            creation_time: key.1.clone(),
            executable_path: native.executable.clone(),
            install_mode: native.install_mode,
            installation_id,
            launch_origin,
            user_id,
            username: user_id
                .and_then(|id| self.usernames.get(&id))
                .filter(|(until, _)| *until > Instant::now())
                .and_then(|(_, name)| name.clone())
                .or_else(|| account.map(|account| account.username.clone())),
            saved_account_id: account.map(|account| account.id.clone()),
            saved_session_validity: account.map(|_| SavedSessionValidity::Unchecked),
            lifecycle_owned: owner.is_some(),
            auto_recovery: owner
                .is_some_and(|account| account.auto_recovery && account.desired_running),
            connected: owner
                .map(|account| account.status == Status::Running)
                .or(evidence.connected),
            availability: match reading.status {
                NativeProcessStatus::Alive => ProcessAvailability::Available,
                NativeProcessStatus::Exited => ProcessAvailability::Exited,
                NativeProcessStatus::Inaccessible => ProcessAvailability::Inaccessible,
                NativeProcessStatus::OwnershipMismatch => ProcessAvailability::OwnershipMismatch,
            },
            cpu_percent: alive.then_some(cpu_percent).flatten(),
            working_set_bytes: reading.working_set_bytes,
            private_memory_bytes: reading.private_memory_bytes,
            gpu_percent: alive.then_some(gpu_percent).flatten(),
            uptime_seconds: reading.uptime_seconds,
        }
    }
}

#[cfg(windows)]
fn browser_successor<'a>(
    parent: &ProcessKey,
    exit: u64,
    image: &std::path::Path,
    samples: &'a [NativePlayerSample],
) -> Result<Option<&'a NativePlayerSample>, ()> {
    let start = parent.1.parse::<u64>().map_err(|_| ())?;
    let mut children = samples.iter().filter(|row| {
        row.parent_pid == Some(parent.0)
            && row.counters.status == NativeProcessStatus::Alive
            && row
                .player
                .creation_time
                .parse::<u64>()
                .is_ok_and(|birth| start < birth && birth <= exit)
    });
    let child = children.next();
    if children.next().is_some() {
        return Err(());
    }
    Ok(child.filter(|child| {
        let canonical = child.executable.canonicalize();
        canonical
            .as_deref()
            .unwrap_or(&child.executable)
            .to_string_lossy()
            .eq_ignore_ascii_case(&image.to_string_lossy())
    }))
}

pub(super) fn process_cpu(
    previous: &HashMap<ProcessKey, ProcessCpuBaseline>,
    next: &mut HashMap<ProcessKey, ProcessCpuBaseline>,
    key: &ProcessKey,
    current: Option<u64>,
    now: Instant,
    processors: u32,
) -> Option<f64> {
    let current = current?;
    next.insert(
        key.clone(),
        ProcessCpuBaseline {
            cpu_100ns: current,
            at: now,
        },
    );
    let previous = previous.get(key)?;
    let elapsed = now.saturating_duration_since(previous.at).as_secs_f64();
    let delta = current.checked_sub(previous.cpu_100ns)?;
    (elapsed > 0.01).then(|| calculate_machine_cpu_percent(delta, elapsed, processors))
}

#[cfg(windows)]
impl ResourceMonitor {
    pub(crate) fn read_player_logs(
        &self,
        mut verified: HashMap<ProcessKey, crate::logs::Tail>,
    ) -> HashMap<ProcessKey, crate::logs::Tail> {
        {
            let state = self.inner.state.read().unwrap();
            for (key, tail) in &mut verified {
                if let Some(previous) = state.instances.log_tails.get(key)
                    && previous.same_file(tail)
                {
                    tail.clone_from(previous);
                }
            }
        }
        verified.retain(|_, tail| tail.read_events().is_ok());
        verified
    }

    pub(super) fn refresh_instance_identity(&self, rows: &[PlayerInstanceResource]) {
        let targets = rows
            .iter()
            .filter(|row| {
                !row.lifecycle_owned && row.availability == ProcessAvailability::Available
            })
            .map(|row| ProcessIdentity {
                pid: row.pid,
                creation_time: row.creation_time.clone(),
                generation: uuid::Uuid::nil(),
                tracker: String::new(),
            })
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return;
        }
        {
            let mut state = self.inner.state.write().unwrap();
            let registry = &mut state.instances;
            if registry.resolving
                || registry
                    .next_log_check
                    .is_some_and(|next| next > Instant::now())
            {
                return;
            }
            registry.resolving = true;
            registry.next_log_check = Some(Instant::now() + LOG_RECHECK_INTERVAL);
        }
        let monitor = self.clone();
        tokio::spawn(async move {
            let reader = monitor.clone();
            let evidence = tokio::task::spawn_blocking(move || {
                let verified = crate::platform::owned_log_tails(&targets)?;
                Ok::<_, String>((targets, reader.read_player_logs(verified)))
            })
            .await
            .ok()
            .and_then(Result::ok);
            let candidate = {
                let mut state = monitor.inner.state.write().unwrap();
                let active: HashSet<_> = state
                    .latest
                    .iter()
                    .flat_map(|snapshot| &snapshot.instances)
                    .map(|row| (row.pid, row.creation_time.clone()))
                    .collect();
                let registry = &mut state.instances;
                if let Some((targets, mut observed)) = evidence {
                    for target in targets {
                        let key = (target.pid, target.creation_time);
                        let Some(tail) = observed.remove(&key) else {
                            registry.log_tails.remove(&key);
                            continue;
                        };
                        if !active.contains(&key) {
                            continue;
                        }
                        registry.log_tails.insert(key, tail);
                    }
                }
                let now = Instant::now();
                registry.usernames.retain(|_, (until, _)| *until > now);
                registry
                    .log_tails
                    .values()
                    .filter_map(|tail| tail.instance_evidence.verified_user_id())
                    .find(|id| !registry.usernames.contains_key(id))
            };
            let resolution =
                if let (Some(client), Some(id)) = (&monitor.inner.public_lookup, candidate) {
                    Some((id, client.public_username(id).await))
                } else {
                    None
                };
            let mut state = monitor.inner.state.write().unwrap();
            let registry = &mut state.instances;
            if let Some((id, username)) = resolution {
                if registry.usernames.len() >= 128 {
                    registry.usernames.clear();
                }
                let ttl = if username.is_some() {
                    USERNAME_CACHE_TTL
                } else {
                    USERNAME_FAILURE_TTL
                };
                registry
                    .usernames
                    .insert(id, (Instant::now() + ttl, username));
            }
            registry.resolving = false;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn monitor_only_log_rechecks_resume_verified_cursor_and_reject_rotated_file() {
        use std::io::Write;
        let path =
            std::env::temp_dir().join(format!("rolauncher-observed-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let log = path.join("first.log");
        let key = (8, "100".into());
        let monitor = ResourceMonitor::new();
        std::fs::write(
            &log,
            concat!(
                "[FLog::GameJoinLoadTime] Report game_join_loadtime: userid:8,\n",
                "[FLog::Network] Connection accepted\n"
            ),
        )
        .unwrap();
        let inspect = |file: &std::path::Path| {
            let tails = HashMap::from([(
                key.clone(),
                crate::logs::Tail::new(file.into(), false).unwrap(),
            )]);
            monitor.read_player_logs(tails).remove(&key).unwrap()
        };
        let chunk = "irrelevant line\n".repeat(8_000);
        for _ in 0..3 {
            let tail = inspect(&log);
            assert_eq!(tail.instance_evidence.verified_user_id(), Some(8));
            monitor
                .inner
                .state
                .write()
                .unwrap()
                .instances
                .log_tails
                .insert(key.clone(), tail);
            std::fs::OpenOptions::new()
                .append(true)
                .open(&log)
                .unwrap()
                .write_all(chunk.as_bytes())
                .unwrap();
        }
        assert!(std::fs::metadata(&log).unwrap().len() > 256 * 1024);
        assert_eq!(inspect(&log).instance_evidence.verified_user_id(), Some(8));
        let rotated = path.join("second.log");
        std::fs::write(&rotated, chunk).unwrap();
        assert_eq!(inspect(&rotated).instance_evidence.verified_user_id(), None);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn browser_successor_requires_an_exact_parent_lifetime_and_unique_verified_image() {
        let parent = (8, "100".into());
        let image = std::path::Path::new("RobloxPlayerBeta.exe");
        let mut sample = NativePlayerSample {
            parent_pid: Some(8),
            player: crate::platform::Player {
                pid: 9,
                creation_time: "110".into(),
                tracker: String::new(),
            },
            executable: image.into(),
            install_mode: None,
            counters: crate::platform::NativeProcessCounters {
                status: NativeProcessStatus::Alive,
                cpu_100ns: None,
                working_set_bytes: None,
                private_memory_bytes: None,
                uptime_seconds: None,
            },
        };
        assert!(
            browser_successor(&parent, 120, image, std::slice::from_ref(&sample))
                .unwrap()
                .is_some()
        );
        let mut second = sample.clone();
        second.player.pid = 10;
        assert!(browser_successor(&parent, 120, image, &[sample.clone(), second]).is_err());
        sample.player.creation_time = "121".into();
        assert!(
            browser_successor(&parent, 120, image, std::slice::from_ref(&sample))
                .unwrap()
                .is_none()
        );
        sample.player.creation_time = "110".into();
        sample.counters.status = NativeProcessStatus::Inaccessible;
        assert!(
            browser_successor(&parent, 120, image, std::slice::from_ref(&sample))
                .unwrap()
                .is_none()
        );
        sample.counters.status = NativeProcessStatus::Alive;
        sample.executable = "another-install/RobloxPlayerBeta.exe".into();
        assert!(
            browser_successor(&parent, 120, image, &[sample])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn browser_link_keeps_manual_intent_and_ignores_reused_pid() {
        let mut registry = InstanceRegistry::default();
        let key = (88, "100".into());
        registry
            .browser_dispatches
            .insert(key.clone(), Instant::now());
        let log_path =
            std::env::temp_dir().join(format!("rolauncher-browser-log-{}", uuid::Uuid::new_v4()));
        std::fs::write(&log_path, "").unwrap();
        let mut tail = crate::logs::Tail::new(log_path.clone(), false).unwrap();
        tail.instance_evidence = crate::logs::InstanceLogEvidence {
            user_id: Some(8),
            connected: Some(true),
            connected_once: true,
            ..Default::default()
        };
        registry.log_tails.insert(key.clone(), tail);
        std::fs::remove_file(log_path).unwrap();
        let mut account = Account::new("8".into(), "SavedName".into());
        account.auto_recovery = true;
        account.status = Status::NeedsAttention; // Stored session may require sign-in.
        let sample = NativePlayerSample {
            parent_pid: None,
            player: crate::platform::Player {
                pid: 88,
                creation_time: "100".into(),
                tracker: String::new(),
            },
            executable: "RobloxPlayerBeta.exe".into(),
            install_mode: None,
            counters: crate::platform::NativeProcessCounters {
                status: NativeProcessStatus::Alive,
                cpu_100ns: None,
                working_set_bytes: None,
                private_memory_bytes: None,
                uptime_seconds: None,
            },
        };
        let row = registry.describe(
            &sample,
            &key,
            None,
            std::slice::from_ref(&account),
            None,
            None,
        );
        assert!(row.is_browser_monitor_only());
        assert_eq!(row.saved_account_id.as_deref(), Some("8"));
        assert_eq!(row.username.as_deref(), Some("SavedName"));
        assert!(!row.lifecycle_owned && !row.auto_recovery);
        assert!(account.auto_recovery);
        let unrelated =
            registry.describe(&sample, &(88, "200".into()), None, &[account], None, None);
        assert_eq!(unrelated.launch_origin, LaunchOrigin::Unknown);
        assert_eq!(unrelated.saved_account_id, None);
        assert_eq!(unrelated.working_set_bytes, None);
    }
}
