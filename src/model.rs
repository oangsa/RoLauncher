use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Stopped,
    Stopping,
    Queued,
    Launching,
    Running,
    Reconnecting,
    Backoff,
    Unknown,
    NeedsAttention,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FallbackPolicy {
    #[default]
    AllowPublic,
    Stay,
    Pause,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerSelection {
    #[default]
    Smart,
    Lowest,
    Highest,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JoinType {
    Friend,
    #[default]
    Random,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub account_id: String,
    pub alias: String,
    pub target: Option<Target>,
    #[serde(default)]
    pub game_profile_id: Option<Uuid>,
    pub auto_recovery: bool,
    pub fallback_policy: FallbackPolicy,
    pub group: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaunchProfile {
    pub id: Uuid,
    pub name: String,
    pub entries: Vec<ProfileEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GameProfile {
    pub id: Uuid,
    pub name: String,
    pub game_name: String,
    pub thumbnail_url: Option<String>,
    pub target: Target,
}

impl GameProfile {
    pub fn validate(&self) -> Result<(), String> {
        self.target.validate()?;
        for value in [&self.name, &self.game_name] {
            if value.trim().is_empty() || value.len() > 100 || value.chars().any(char::is_control) {
                return Err("Profile and game names must be 1–100 characters".into());
            }
        }
        if self.thumbnail_url.as_ref().is_some_and(|v| {
            v.len() > 2048
                || url::Url::parse(v).map_or(true, |u| {
                    u.scheme() != "https"
                        || !u.host_str().is_some_and(|h| h.ends_with(".rbxcdn.com"))
                        || !u.username().is_empty()
                        || u.password().is_some()
                        || u.port().is_some()
                })
        }) {
            return Err("Invalid game thumbnail URL".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Activity {
    pub timestamp: DateTime<Utc>,
    pub account_id: String,
    pub place_id: Option<u64>,
    pub status: Status,
    pub failures: u32,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub place_id: u64,
    #[serde(default)]
    pub job_id: Option<Uuid>,
    #[serde(default)]
    pub private_server_link: Option<String>,
}
impl Target {
    pub fn validate(&self) -> Result<(), String> {
        if self.place_id == 0 {
            return Err("PlaceId must be greater than zero".into());
        }
        if self.job_id.is_some() && self.private_server_link.is_some() {
            return Err("Choose a JobId or a private-server link, not both".into());
        }
        if let Some(link) = &self.private_server_link {
            if link.len() > 2048 {
                return Err("Private-server link must be at most 2048 characters".into());
            }
            let u = url::Url::parse(link).map_err(|_| "Invalid private-server URL")?;
            if u.scheme() != "https"
                || !matches!(u.host_str(), Some("www.roblox.com" | "roblox.com"))
                || !u.username().is_empty()
                || u.password().is_some()
                || u.port().is_some()
            {
                return Err("Private links must use https://www.roblox.com".into());
            }
            let query: std::collections::HashMap<_, _> = u.query_pairs().collect();
            if query.contains_key("code") && query.get("type").map(|s| s.as_ref()) != Some("Server")
            {
                return Err("Share links must have type=Server".into());
            }
            if query.contains_key("privateServerLinkCode") {
                let id = u.path_segments().and_then(|mut s| {
                    if s.next() == Some("games") {
                        s.next().and_then(|s| s.parse::<u64>().ok())
                    } else {
                        None
                    }
                });
                if id != Some(self.place_id) {
                    return Err("Private-server link must match the configured PlaceId".into());
                }
            }
            let code = query
                .get("privateServerLinkCode")
                .or_else(|| query.get("code"));
            if !code.is_some_and(|c| {
                !c.is_empty()
                    && c.len() <= 512
                    && c.chars().all(|x| x.is_ascii_alphanumeric() || x == '-')
            }) {
                return Err("Link must contain a valid privateServerLinkCode or share code".into());
            }
        }
        Ok(())
    }
    pub fn public(&self) -> Self {
        Self {
            place_id: self.place_id,
            job_id: None,
            private_server_link: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: u32,
    /// Windows FILETIME; text preserves integer precision.
    pub creation_time: String,
    pub tracker: String,
    pub generation: Uuid,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CloseReason {
    UserStop,
    SessionEnded,
    ManualRestart,
    ManualStartReplacement,
    AutomaticRecovery,
    TargetReplacement,
    ObsoleteLaunch,
}
impl CloseReason {
    pub fn automatic(self) -> bool {
        matches!(self, Self::AutomaticRecovery | Self::TargetReplacement)
    }
}

/// Intent is durable; permission is re-evaluated at every effect, never cached here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloseIntent {
    /// A new classification starts a new graceful/force episode, even within one operation.
    #[serde(default)]
    pub id: Uuid,
    pub reason: CloseReason,
    pub generation: Uuid,
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub denied: bool,
}

/// Runtime evidence is never restored from a database or backup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecoveryEvidence {
    #[default]
    Unavailable,
    SuspectedDisconnect,
    ConfirmedTerminalDisconnect,
    RecoveryStarted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub username: String,
    pub alias: String,
    pub target: Option<Target>,
    #[serde(default)]
    pub game_profile_id: Option<Uuid>,
    pub desired_running: bool,
    pub auto_recovery: bool,
    pub status: Status,
    pub process: Option<ProcessIdentity>,
    pub generation: Uuid,
    pub tracker: Option<String>,
    #[serde(default)]
    pub ownership_deadline: Option<DateTime<Utc>>,
    pub failures: u32,
    pub next_retry: Option<DateTime<Utc>>,
    pub connected_since: Option<DateTime<Utc>>,
    /// Managed run; disconnects and automatic rejoins do not reset it.
    #[serde(default)]
    pub running_since: Option<DateTime<Utc>>,
    #[serde(default)]
    pub longest_streak_seconds: u64,
    pub disconnected_since: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub recovery_evidence: RecoveryEvidence,
    #[serde(skip)]
    pub(crate) recovery_process: Option<ProcessIdentity>,
    #[serde(default)]
    pub disconnect_notified: bool,
    pub last_error: Option<String>,
    pub operation_id: Option<Uuid>,
    #[serde(default)]
    pub close_intent: Option<CloseIntent>,
    #[serde(default)]
    pub public_fallback_active: bool,
    #[serde(default)]
    pub fallback_policy: FallbackPolicy,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub recovery_reason: String,
    #[serde(skip)]
    pub(crate) transient_failures: u32,
}
impl Account {
    pub fn new(id: String, username: String) -> Self {
        Self {
            alias: username.clone(),
            username,
            id,
            target: None,
            game_profile_id: None,
            desired_running: false,
            auto_recovery: true,
            status: Status::Stopped,
            process: None,
            generation: Uuid::new_v4(),
            tracker: None,
            ownership_deadline: None,
            failures: 0,
            next_retry: None,
            connected_since: None,
            running_since: None,
            longest_streak_seconds: 0,
            disconnected_since: None,
            recovery_evidence: RecoveryEvidence::Unavailable,
            recovery_process: None,
            disconnect_notified: false,
            last_error: None,
            operation_id: None,
            close_intent: None,
            public_fallback_active: false,
            fallback_policy: FallbackPolicy::default(),
            group: String::new(),
            recovery_reason: String::new(),
            transient_failures: 0,
        }
    }
    pub fn running_seconds(&self, now: DateTime<Utc>) -> u64 {
        self.running_since
            .map_or(0, |since| (now - since).num_seconds().max(0) as u64)
    }
    pub fn finish_run(&mut self, now: DateTime<Utc>) {
        self.longest_streak_seconds = self.longest_streak_seconds.max(self.running_seconds(now));
        self.running_since = None;
    }
    pub fn track_run(&mut self, now: DateTime<Utc>) {
        if !self.desired_running {
            self.finish_run(now);
        } else {
            if self.running_since.is_none() && self.status == Status::Running {
                self.running_since = Some(self.connected_since.unwrap_or(now));
            }
            self.longest_streak_seconds =
                self.longest_streak_seconds.max(self.running_seconds(now));
        }
    }
    pub fn effective_target(&self) -> Option<Target> {
        self.target.as_ref().map(|t| {
            if self.public_fallback_active {
                t.public()
            } else {
                t.clone()
            }
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedAccount {
    pub account: Account,
    pub encrypted_session: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Database {
    #[serde(default)]
    pub external_background_cleanup_enabled: bool,
    #[serde(default = "default_close_to_tray")]
    pub multi_instance_enabled: bool,
    #[serde(default)]
    pub server_selection: ServerSelection,
    #[serde(default)]
    pub join_type: JoinType,
    #[serde(default)]
    pub game_profiles: Vec<GameProfile>,
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    #[serde(default = "schema_version")]
    pub version: u32,
    pub accounts: Vec<SavedAccount>,
    pub encrypted_api_token: String,
    /// Cancelled launch trackers stay durable so late instances can be identified safely.
    #[serde(default)]
    pub retired_launches: Vec<RetiredLaunch>,
    #[serde(default)]
    pub discord: crate::discord::SavedDiscord,
    #[serde(default)]
    pub discord_bot_running: bool,
    #[serde(default)]
    pub profiles: Vec<LaunchProfile>,
    #[serde(default)]
    pub activity: Vec<Activity>,
    #[serde(default)]
    pub update_repository: String,
    #[serde(default)]
    pub include_beta_updates: bool,
    #[serde(default)]
    pub fastflags: crate::fastflags::SavedFastFlags,
    #[serde(default)]
    pub customization: crate::customization::SavedCustomization,
    // Upgrades and restored backups retain the partial or missing legacy client selection.
    #[serde(default = "crate::bootstrapper::SavedBootstrapperConfig::legacy")]
    pub bootstrapper: crate::bootstrapper::SavedBootstrapperConfig,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct RetiredLaunch {
    pub tracker: String,
    pub generation: Uuid,
    pub account_id: String,
    pub deadline: DateTime<Utc>,
    #[serde(default)]
    pub close_intent: Option<CloseIntent>,
    /// Freeze the first unambiguous discovery; never rebind an old tracker to a new PID.
    #[serde(default)]
    pub process: Option<ProcessIdentity>,
}
fn schema_version() -> u32 {
    2
}
fn default_close_to_tray() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Operation {
    pub id: Uuid,
    pub account_id: String,
    pub state: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecyclePhase {
    Stopped,
    Stopping,
    Queued,
    WaitingForStartup,
    WaitingForOwnership,
    CheckingForHandoff,
    OldProcessExited,
    CheckingForSurvivingClient,
    PreparingReplacement,
    Running,
    Reconnecting,
    RetryScheduled,
    WaitingForNetwork,
    LaunchFailedBeforeConnection,
    ActionRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessIdentityStatus {
    None,
    Alive,
    ExitObserved,
    Inaccessible,
    UnverifiedLaunch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLifecycleView {
    pub phase: LifecyclePhase,
    pub process_status: ProcessIdentityStatus,
    pub process_exit_observed: bool,
    pub exit_reconciliation_pending: bool,
    pub pending_reason: Option<String>,
    pub handoff_deadline: Option<DateTime<Utc>>,
    pub outstanding_launch_attempt: bool,
    pub outstanding_retired_launches: usize,
    pub next_retry_eligible_at: Option<DateTime<Utc>>,
    pub current_retry_blocker: Option<String>,
    pub last_verified_launch_stage: Option<String>,
    pub last_confirmed_connection_state: String,
    pub last_exit_code: Option<u32>,
    pub last_process_lifetime_ms: Option<u64>,
    pub last_termination_source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub external_background_cleanup_enabled: bool,
    pub multi_instance_enabled: bool,
    pub active_multi_instance: bool,
    pub server_selection: ServerSelection,
    pub join_type: JoinType,
    pub game_profiles: Vec<GameProfile>,
    pub close_to_tray: bool,
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub account_lifecycle: std::collections::BTreeMap<String, AccountLifecycleView>,
    pub network_suspended: bool,
    pub compatibility: String,
    pub profiles: Vec<LaunchProfile>,
    pub update_repository: String,
    pub include_beta_updates: bool,
}

/// The fifth retry is attempted; its failure ends the retry sequence.
pub fn retry_seconds(failures: u32) -> Option<u64> {
    match failures {
        1..=5 => Some(10u64 << (failures - 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_databases_default_multiple_instances_on() {
        let mut value = serde_json::to_value(Database::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("multi_instance_enabled");
        assert!(
            serde_json::from_value::<Database>(value)
                .unwrap()
                .multi_instance_enabled
        );
    }
    #[test]
    fn targets_reject_external_urls_and_conflicting_destinations() {
        let mut t = Target {
            place_id: 1,
            job_id: None,
            private_server_link: Some("https://evil.example/?code=abc".into()),
        };
        assert!(t.validate().is_err());
        t.private_server_link =
            Some("https://www.roblox.com/games/1?privateServerLinkCode=abc123".into());
        assert!(t.validate().is_ok());
        t.job_id = Some(Uuid::new_v4());
        assert!(t.validate().is_err());
    }
    #[test]
    fn managed_runs_survive_disconnects_and_restarts_and_keep_the_best() {
        let start = Utc::now() - chrono::Duration::hours(2);
        let mut account = Account::new("1".into(), "test".into());
        account.desired_running = true;
        account.status = Status::Launching;
        account.track_run(start);
        assert!(account.running_since.is_none());
        account.status = Status::Running;
        account.connected_since = Some(start);
        account.track_run(start);
        for status in [
            Status::Reconnecting,
            Status::Backoff,
            Status::Queued,
            Status::Unknown,
            Status::Running,
        ] {
            account.status = status;
            account.connected_since = None;
            account.track_run(start + chrono::Duration::hours(1));
            assert_eq!(account.running_since, Some(start));
            assert_eq!(account.longest_streak_seconds, 3600);
        }
        let mut reopened: Account =
            serde_json::from_str(&serde_json::to_string(&account).unwrap()).unwrap();
        reopened.desired_running = false;
        reopened.track_run(start + chrono::Duration::hours(2));
        assert!(reopened.running_since.is_none());
        assert_eq!(reopened.longest_streak_seconds, 7200);
        reopened.desired_running = true;
        reopened.track_run(start + chrono::Duration::hours(3));
        reopened.finish_run(start + chrono::Duration::hours(3) + chrono::Duration::minutes(5));
        assert_eq!(reopened.longest_streak_seconds, 7200);
        assert_eq!(reopened.running_seconds(start), 0);
        let mut old = serde_json::to_value(account).unwrap();
        old.as_object_mut().unwrap().remove("running_since");
        old.as_object_mut()
            .unwrap()
            .remove("longest_streak_seconds");
        let migrated: Account = serde_json::from_value(old).unwrap();
        assert!(migrated.running_since.is_none());
        assert_eq!(migrated.longest_streak_seconds, 0);
    }
    #[test]
    fn backoff_is_bounded() {
        assert_eq!(
            (1..=6).map(retry_seconds).collect::<Vec<_>>(),
            vec![Some(10), Some(20), Some(40), Some(80), Some(160), None]
        );
    }
}
