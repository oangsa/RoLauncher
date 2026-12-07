use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};

const READ_CHUNK_BYTES: u64 = 256 * 1024;
#[cfg(windows)]
const PRESENCE_SCAN_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Connected,
    Disconnected,
    ConnectionFailed,
    JoinRequestFailed,
    SessionLost(Option<u32>),
    TargetUnavailable,
    PermissionDenied,
}

// Preserve exhaustive matches in existing log consumers: updates use the existing code-bearing signal.
impl Signal {
    #[allow(non_upper_case_globals)]
    pub const ClientUpdateRequired: Self = Self::SessionLost(Some(280));
}

/// Conservative external-log signatures. An attempted join is NOT a connection.
pub fn parse_line(line: &str) -> Option<Signal> {
    // The first log channel is authoritative; script output must not spoof a network tag.
    let tagged = line
        .split_once('[')
        .and_then(|(_, tail)| tail.split_once(']'));
    let channel = tagged.map(|(tag, _)| tag);
    // Most log traffic is game output or assets. Reject it before scanning messages.
    let network = match channel {
        Some(
            "FLog::Network" | "DFLog::Network" | "FLog::NetworkClient" | "DFLog::NetworkClient",
        ) => true,
        Some(
            "FLog::HttpTraceError"
            | "DFLog::HttpTraceError"
            | "FLog::RbxTransportDummyClient"
            | "DFLog::RbxTransportDummyClient"
            | "FLog::Error"
            | "DFLog::Error"
            | "FLog::GameJoinUtil"
            | "DFLog::GameJoinUtil",
        ) => false,
        _ => return None,
    };
    // A join HTTP failure can leave the error dialog open without GameJoinFailed
    // or any network connection. Ignore asset, telemetry and other HTTP traffic.
    if matches!(
        channel,
        Some("FLog::HttpTraceError" | "DFLog::HttpTraceError")
    ) && let Some((metadata, request)) = tagged
        .and_then(|(_, message)| message.trim_start().strip_prefix("HttpResponse("))
        .and_then(|message| message.split_once(" url:{ \""))
        && let Some((uri, _)) = request.split_once('"')
        && let Ok(url) = url::Url::parse(uri)
        && url.scheme() == "https"
        && url.host_str() == Some("gamejoin.roblox.com")
        && matches!(
            url.path(),
            "/v1/join-game" | "/v1/join-game-instance" | "/v1/join-private-game"
        )
    {
        let number = |key| {
            metadata.split_once(key).and_then(|(_, value)| {
                value
                    .trim_start()
                    .split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
        };
        if (number(" error:").is_some_and(|code| code != 0)
            && metadata.contains(" message:HttpError:"))
            || number("status:").is_some_and(|status| (400..=599).contains(&status))
        {
            return Some(Signal::JoinRequestFailed);
        }
    }
    if network && line.contains("Failed to connect to server") && line.contains("no response") {
        return Some(Signal::ConnectionFailed);
    }
    // Native kick dialogs can omit the numeric 267 or 278 disconnect message entirely.
    if network
        && let Some((label, reason)) = tagged.and_then(|(_, message)| message.split_once(':'))
        && label.trim() == "Lost connection with reason"
    {
        match reason.trim() {
            "You have been kicked from the game" => return Some(Signal::SessionLost(Some(267))),
            "You were kicked from this experience: You have been idle for 20 minutes"
            | "You have been disconnected for being idle 20 minutes" => {
                return Some(Signal::SessionLost(Some(278)));
            }
            _ => {}
        }
    }
    if network && let Some((_, reason)) = line.split_once("Sending disconnect with reason:") {
        let code = reason
            .trim()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse::<u32>().ok());
        // 0/282 can be intentional shutdown/transfer. Do not turn them into
        // immediate error alerts. Preserve confirmed Roblox failure codes.
        if let Some(code) = code {
            match code {
                279 => return Some(Signal::ConnectionFailed),
                280 => return Some(Signal::ClientUpdateRequired),
                524 | 533 | 600 | 773 => return Some(Signal::PermissionDenied),
                264 | 266 | 267 | 268 | 273 | 277 | 278 | 285 => {
                    return Some(Signal::SessionLost(Some(code)));
                }
                _ => {}
            }
        }
    }
    if network
        && (line.contains("Client:Disconnect")
            || line.contains("Sending disconnect with reason:")
            || line.contains("Connection lost")
            || line.contains("ID_CONNECTION_LOST")
            || line.contains("ID_DISCONNECTION_NOTIFICATION"))
    {
        return Some(Signal::Disconnected);
    }
    if matches!(
        channel,
        Some("DFLog::RbxTransportDummyClient" | "FLog::RbxTransportDummyClient")
    ) && line.contains("Connection closed")
    {
        return Some(Signal::Disconnected);
    }
    if network && (line.contains("Connection accepted") || line.contains("Replicator created")) {
        return Some(Signal::Connected);
    }
    if matches!(
        channel,
        Some("FLog::Error" | "FLog::GameJoinUtil" | "DFLog::Error" | "DFLog::GameJoinUtil")
    ) && line.contains("GameJoinFailed")
    {
        let code = line.split_once("errorCode:").and_then(|(_, value)| {
            value
                .trim_start()
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()
        });
        return Some(match code {
            Some(279) => Signal::ConnectionFailed,
            Some(280) => Signal::ClientUpdateRequired,
            Some(524 | 533 | 600 | 773) => Signal::PermissionDenied,
            Some(528 | 772) => Signal::TargetUnavailable,
            _ => Signal::SessionLost(code),
        });
    }
    None
}

#[derive(Clone, Copy, Debug)]
pub struct LogEvent {
    pub signal: Signal,
    pub confirmed_terminal: bool,
    /// Diagnostic metadata only; neither field grants recovery authority.
    pub code: Option<u32>,
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

/// Disk event semantics; the caller must separately establish process ownership.
pub fn parse_event(line: &str) -> Option<LogEvent> {
    let signal = parse_line(line)?;
    let confirmed_terminal = match signal {
        Signal::Connected => false,
        Signal::JoinRequestFailed => false, // One request can fail while the client retries.
        Signal::Disconnected => {
            // Bare local disconnect/peer-close events can accompany an intentional transfer.
            // Explicit connection-lost events establish a lost gameplay connection.
            line.contains("Connection lost") || line.contains("ID_CONNECTION_LOST")
        }
        // Only known failed-session codes authorize shutdown. Unknown codes need evidence.
        Signal::SessionLost(code) => {
            matches!(
                code,
                Some(264 | 266 | 267 | 268 | 273 | 277 | 278 | 280 | 529)
            )
        }
        Signal::ConnectionFailed | Signal::TargetUnavailable | Signal::PermissionDenied => true,
    };
    Some(LogEvent {
        signal,
        confirmed_terminal,
        code: match signal {
            Signal::SessionLost(code) => code,
            Signal::ConnectionFailed => Some(279),
            Signal::PermissionDenied | Signal::TargetUnavailable | Signal::Disconnected => {
                ["Sending disconnect with reason:", "errorCode:"]
                    .iter()
                    .find_map(|key| {
                        let (_, rest) = line.split_once(key)?;
                        rest.trim_start()
                            .split(|c: char| !c.is_ascii_digit())
                            .next()?
                            .parse()
                            .ok()
                    })
            }
            _ => None,
        },
        timestamp: timestamp(line),
    })
}

#[derive(Clone)]
pub struct Tail {
    pub path: PathBuf,
    pub offset: u64,
    pending: Vec<u8>,
    discard_line: bool,
    pub last_signal_time: Option<chrono::DateTime<chrono::Utc>>,
    pub(crate) instance_evidence: InstanceLogEvidence,
    pub(crate) flags_loaded_at: Option<chrono::DateTime<chrono::Utc>>,
    pub(crate) task_scheduler_fatal: bool,
    #[cfg(windows)]
    file_id: (u32, u64),
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InstanceLogEvidence {
    pub user_id: Option<u64>,
    pub ambiguous_user: bool,
    pub connected: Option<bool>,
    pub connected_once: bool,
    pub experience: Option<(u64, i64)>,
    pub joining_place: Option<u64>,
}

impl InstanceLogEvidence {
    fn observe(&mut self, line: &str, event: Option<LogEvent>) {
        self.observe_experience(line, event);
        let id = line.split_once('[').and_then(|(_, tail)| {
            let (channel, payload) = tail.split_once(']')?;
            if !matches!(
                channel,
                "FLog::GameJoinLoadTime" | "DFLog::GameJoinLoadTime"
            ) {
                return None;
            }
            let fields = payload
                .trim_start()
                .strip_prefix("Report game_join_loadtime:")?;
            let mut ids = fields
                .split(',')
                .filter_map(|field| field.trim().strip_prefix("userid:"));
            let value = ids.next()?.trim().parse::<u64>().ok().filter(|id| *id > 0);
            if ids.next().is_some() {
                self.ambiguous_user = true;
                return None;
            }
            value
        });
        if let Some(id) = id {
            self.ambiguous_user |= self.user_id.is_some_and(|previous| previous != id);
            self.user_id = Some(id);
        }
        if let Some(event) = event {
            match event.signal {
                Signal::Connected => {
                    self.connected = Some(true);
                    self.connected_once = true;
                }
                Signal::Disconnected | Signal::SessionLost(_) | Signal::ConnectionFailed => {
                    self.connected = Some(false);
                }
                _ => {}
            }
        }
    }

    fn observe_experience(&mut self, line: &str, event: Option<LogEvent>) {
        let Some((channel, message)) = line
            .split_once('[')
            .and_then(|(_, tail)| tail.split_once(']'))
        else {
            return;
        };
        let message = message.trim_start();
        if matches!(channel, "FLog::Output" | "DFLog::Output")
            && let Some((job, place)) = message
                .strip_prefix("! Joining game '")
                .and_then(|join| join.split_once("' place "))
            && uuid::Uuid::parse_str(job).is_ok()
            && let Some((place, _)) = place.split_once(" at ")
            && let Ok(place) = place.parse::<u64>()
            && place > 0
        {
            self.joining_place = Some(place);
            self.experience = None;
            return;
        }

        let network = matches!(channel, "FLog::Network" | "DFLog::Network");
        if (network && message.starts_with("Time to disconnect replication data:"))
            || (matches!(
                channel,
                "FLog::SingleSurfaceApp" | "DFLog::SingleSurfaceApp"
            ) && message.starts_with("leaveUGCGameInternal"))
            || event.is_some_and(|event| {
                matches!(
                    event.signal,
                    Signal::Disconnected
                        | Signal::SessionLost(_)
                        | Signal::ConnectionFailed
                        | Signal::TargetUnavailable
                        | Signal::PermissionDenied
                )
            })
        {
            self.experience = None;
            self.joining_place = None;
        } else if network
            && message.starts_with("serverId:")
            && let Some(started) = timestamp(line)
            && let Some(place) = self.joining_place.take()
        {
            self.experience = Some((place, started.timestamp()));
        }
    }

    pub(crate) fn verified_user_id(self) -> Option<u64> {
        (!self.ambiguous_user && self.connected_once)
            .then_some(self.user_id)
            .flatten()
    }
}

impl Tail {
    pub fn new(path: PathBuf, from_end: bool) -> std::io::Result<Self> {
        let offset = if from_end {
            std::fs::metadata(&path)?.len()
        } else {
            0
        };
        Ok(Self {
            path: path.clone(),
            offset,
            pending: Vec::new(),
            discard_line: false,
            last_signal_time: None,
            instance_evidence: InstanceLogEvidence::default(),
            flags_loaded_at: None,
            task_scheduler_fatal: false,
            #[cfg(windows)]
            file_id: windows_file_id(&File::open(&path)?)?,
        })
    }
    /// Requires an explicit pre-connection failure in a complete, freshly read log.
    #[cfg(windows)]
    pub(crate) fn has_abandoned_startup(&mut self) -> std::io::Result<bool> {
        // A bounded tail cannot prove that a long-running Player never connected.
        let length = std::fs::metadata(&self.path)?.len();
        if self.offset != 0 || length > 256 * 1024 {
            return Ok(false);
        }
        let events = self.read_events()?;
        Ok(self.offset == length
            && self.pending.is_empty()
            && !self.instance_evidence.connected_once
            && events.last().is_some_and(|event| {
                matches!(
                    event.signal,
                    Signal::ConnectionFailed | Signal::JoinRequestFailed
                )
            }))
    }

    pub fn read(&mut self) -> std::io::Result<Vec<Signal>> {
        self.read_events()
            .map(|events| events.into_iter().map(|event| event.signal).collect())
    }
    #[cfg(windows)]
    pub(crate) fn matches_file(&self, file_id: (u32, u64)) -> bool {
        self.file_id == file_id
    }
    #[cfg(windows)]
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        self.path == other.path && self.file_id == other.file_id
    }
    pub fn read_events(&mut self) -> std::io::Result<Vec<LogEvent>> {
        let (mut file, length) = self.open_log()?;
        // Recovery needs recent signals, even if that means skipping over older data.
        // Discard the first partial line so embedded tags cannot become authoritative.
        if length.saturating_sub(self.offset) > READ_CHUNK_BYTES {
            self.offset = length.saturating_sub(READ_CHUNK_BYTES);
            self.pending.clear();
            self.discard_line = true;
            self.instance_evidence = InstanceLogEvidence {
                ambiguous_user: self.instance_evidence.ambiguous_user,
                ..Default::default()
            };
        }
        file.seek(SeekFrom::Start(self.offset))?;
        self.read_event_chunk(&mut file, READ_CHUNK_BYTES)
    }

    #[cfg(windows)]
    pub(crate) fn read_experience(&mut self) -> std::io::Result<Option<(u64, i64)>> {
        let (mut file, length) = self.open_log()?;
        let end = length.min(self.offset.saturating_add(PRESENCE_SCAN_BYTES));
        file.seek(SeekFrom::Start(self.offset))?;
        // Replay in order because the join may be anywhere in the verified log.
        // Wait until this snapshot is caught up before publishing a historical join.
        while self.offset < end {
            let previous = self.offset;
            self.read_event_chunk(&mut file, (end - previous).min(READ_CHUNK_BYTES))?;
            if self.offset == previous {
                return Ok(None);
            }
        }
        Ok(self
            .instance_evidence
            .experience
            .filter(|_| self.offset == length))
    }

    fn open_log(&mut self) -> std::io::Result<(File, u64)> {
        let f = File::open(&self.path)?;
        #[cfg(windows)]
        if windows_file_id(&f)? != self.file_id {
            return Err(std::io::Error::other(
                "Log descriptor changed; rediscover ownership",
            ));
        }
        let length = f.metadata()?.len();
        if length < self.offset {
            self.offset = 0;
            self.pending.clear();
            self.discard_line = false;
            self.instance_evidence = InstanceLogEvidence::default();
        }
        Ok((f, length))
    }

    fn read_event_chunk(&mut self, file: &mut File, limit: u64) -> std::io::Result<Vec<LogEvent>> {
        let previous = self.pending.len();
        file.take(limit).read_to_end(&mut self.pending)?;
        self.offset += (self.pending.len() - previous) as u64;
        if self.discard_line {
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                self.pending.drain(..=end);
                self.discard_line = false;
            } else {
                self.pending.clear();
            }
        }
        let mut signals = Vec::new();
        if let Some(end) = self.pending.iter().rposition(|b| *b == b'\n') {
            for line in self.pending[..=end].split(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(line);
                if let Some((_, tagged)) = line.split_once('[')
                    && let Some((tag, message)) = tagged.split_once(']')
                    && matches!(
                        tag,
                        "FLog::FlagFetchingStarterModule" | "DFLog::FlagFetchingStarterModule"
                    )
                    && message
                        .trim_start()
                        .starts_with("Successfully loaded flags")
                {
                    self.flags_loaded_at = timestamp(&line);
                }
                if line.contains("Can't initialize the TaskScheduler before flags have been loaded")
                {
                    self.task_scheduler_fatal = true;
                }
                let event = parse_event(&line);
                self.instance_evidence.observe(&line, event);
                if let Some(event) = event {
                    if let Some(time) = timestamp(&line) {
                        self.last_signal_time =
                            Some(self.last_signal_time.map_or(time, |last| last.max(time)));
                    }
                    signals.push(event);
                }
            }
            self.pending.drain(..=end);
        }
        if self.pending.len() as u64 > READ_CHUNK_BYTES {
            self.pending.clear();
            // Keep discarding across reads until this oversized line ends.
            self.discard_line = true;
        }
        Ok(signals)
    }
}

#[cfg(windows)]
pub(crate) fn windows_file_id(file: &File) -> std::io::Result<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

pub fn timestamp(line: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(line.split_once(',')?.0)
        .ok()
        .map(|t| t.to_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn presence_recovers_a_join_before_the_log_backlog() {
        use std::io::Write;

        let path = std::env::temp_dir().join(format!("presence-{}.log", uuid::Uuid::new_v4()));
        let mut log = File::create(&path).unwrap();
        writeln!(
            log,
            "2026-12-06T00:00:00Z,1,2,3 [FLog::Output] ! Joining game '00000000-0000-4000-8000-000000000001' place 42 at 127.0.0.1\n\
             2026-12-06T00:00:01Z,1,2,3 [FLog::Network] serverId: 127.0.0.1|123"
        )
        .unwrap();
        let noise = format!("[FLog::Output] {}\n", "x".repeat(1024));
        for _ in 0..(PRESENCE_SCAN_BYTES as usize / noise.len() + 1) {
            log.write_all(noise.as_bytes()).unwrap();
        }

        let mut tail = Tail::new(path.clone(), false).unwrap();
        let while_replaying = tail.read_experience().unwrap();
        let experience = tail.read_experience().unwrap();
        for _ in 0..300 {
            log.write_all(noise.as_bytes()).unwrap();
        }
        writeln!(log, "[FLog::SingleSurfaceApp] leaveUGCGameInternal").unwrap();
        let after_leaving = tail.read_experience().unwrap();
        drop(log);
        std::fs::remove_file(path).unwrap();
        assert_eq!(while_replaying, None);
        assert_eq!(experience, Some((42, 1_796_515_201)));
        assert_eq!(after_leaving, None);
    }

    #[test]
    fn presence_tracks_confirmed_experiences_until_player_leaves() {
        let mut evidence = InstanceLogEvidence::default();
        let timestamp = "2026-12-06T00:00:00Z";
        for (message, expected) in [
            (
                "[FLog::Output] ! Joining game '00000000-0000-4000-8000-000000000001' place 42 at 127.0.0.1",
                None,
            ),
            (
                "[FLog::Output] [FLog::Network] serverId: 127.0.0.1|123",
                None,
            ),
            ("[FLog::Network] serverId: 127.0.0.1|123", Some(42)),
            (
                "[FLog::Output] ! Joining game '00000000-0000-4000-8000-000000000002' place 43 at 127.0.0.1",
                None,
            ),
            ("[FLog::Network] serverId: 127.0.0.1|123", Some(43)),
            ("[FLog::SingleSurfaceApp] leaveUGCGameInternal", None),
            ("[FLog::Network] serverId: 127.0.0.1|123", None),
        ] {
            let line = format!("{timestamp},1,2,3 {message}");
            evidence.observe(&line, parse_event(&line));
            assert_eq!(
                evidence.experience,
                expected.map(|place| (place, 1_796_515_200))
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn startup_cleanup_requires_failure_and_preserves_previously_connected_players() {
        let path = std::env::temp_dir().join(format!("cleanup-{}.log", uuid::Uuid::new_v4()));
        let failure = "[FLog::Network] Failed to connect to server: no response\n";
        let connected = concat!(
            "[FLog::GameJoinLoadTime] Report game_join_loadtime: userid:7,\n",
            "[FLog::Network] Connection accepted\n",
        );
        for (contents, expected) in [
            (String::new(), false),
            (connected.to_owned(), false),
            (format!("{connected}{failure}"), false),
            (failure.to_owned(), true),
            (format!("{}{failure}", "x".repeat(256 * 1024)), false),
        ] {
            std::fs::write(&path, contents).unwrap();
            let mut tail = Tail::new(path.clone(), false).unwrap();
            assert_eq!(tail.has_abandoned_startup().unwrap(), expected);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn player_identity_requires_connection_and_rejects_conflicting_or_spoofed_join_markers() {
        let mut evidence = InstanceLogEvidence::default();
        let join = "[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:1, userid:7,";
        evidence.observe(join, None);
        assert_eq!(evidence.verified_user_id(), None);
        let connected = "[FLog::Network] Connection accepted";
        evidence.observe(connected, parse_event(connected));
        assert_eq!(evidence.verified_user_id(), Some(7));
        evidence.observe(
            "[FLog::Output] [FLog::GameJoinLoadTime] Report game_join_loadtime: userid:8,",
            None,
        );
        assert_eq!(evidence.verified_user_id(), Some(7));
        evidence.observe(
            "[FLog::GameJoinLoadTime] Report game_join_loadtime: userid:8,",
            None,
        );
        assert_eq!(evidence.verified_user_id(), None);
    }
    #[cfg(windows)]
    #[test]
    fn rotated_windows_path_requires_new_ownership_before_reading_any_signal() {
        let root = std::env::temp_dir().join(format!("rbx-log-identity-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("client.log");
        std::fs::write(&path, "[FLog::Network] Connection accepted\n").unwrap();
        let mut tail = Tail::new(path.clone(), false).unwrap();
        assert_eq!(tail.read().unwrap(), vec![Signal::Connected]);
        std::fs::rename(&path, root.join("old.log")).unwrap();
        std::fs::write(
            &path,
            "[FLog::Network] Connection accepted\n[FLog::Network] Connection accepted\n",
        )
        .unwrap();
        assert!(
            tail.read_events().is_err(),
            "Replacement content must not inherit the original file's verified ownership"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn diagnostic_metadata_keeps_original_permission_codes_and_source_time() {
        for code in [524, 533, 600, 773] {
            let event = parse_event(&format!("2026-10-24T03:25:00.123Z,0,0 [FLog::Network] Sending disconnect with reason: {code}")).unwrap();
            assert_eq!(event.signal, Signal::PermissionDenied);
            assert_eq!(event.code, Some(code));
            assert_eq!(
                event.timestamp.unwrap().to_rfc3339(),
                "2026-10-24T03:25:00.123+00:00"
            );
            assert!(event.confirmed_terminal);
        }
    }
    #[test]
    fn native_kick_reason_confirms_only_the_authoritative_network_message() {
        for channel in ["FLog::Network", "DFLog::NetworkClient"] {
            let line = format!(
                "[{channel}] Lost connection with reason : You have been kicked from the game"
            );
            let event = parse_event(&line).expect("native kick must be recognized");
            assert_eq!(event.signal, Signal::SessionLost(Some(267)));
            assert!(event.confirmed_terminal);
            assert!(parse_event(&format!("[FLog::Output] {line}")).is_none());
            assert!(parse_event(&format!("[{channel}] chat: Lost connection with reason : You have been kicked from the game")).is_none());
        }
        for line in [
            "[FLog::Output] Lost connection with reason : You have been kicked from the game",
            "[FLog::Output] Lost connection with reason : You were kicked from this experience: You have been idle for 20 minutes",
            "[FLog::Output] Sending disconnect with reason: 278",
            "[FLog::Error] Lost connection with reason : You have been kicked from the game",
            "[FLog::Network] Lost connection with reason : unknown",
            "[FLog::Network] Lost connection with reason : You have been kicked from the game is sample text",
            "[FLog::Network] Players service requests player disconnect",
        ] {
            assert!(parse_event(line).is_none(), "{line}");
        }
    }
    #[test]
    fn idle_kick_278_and_native_idle_messages_confirm_terminal_disconnect() {
        for line in [
            "[FLog::Network] Sending disconnect with reason: 278",
            "[FLog::Network] Lost connection with reason : You were kicked from this experience: You have been idle for 20 minutes",
            "[DFLog::NetworkClient] Lost connection with reason : You have been disconnected for being idle 20 minutes",
        ] {
            let event = parse_event(line).expect("idle kick must be recognized");
            assert_eq!(event.signal, Signal::SessionLost(Some(278)));
            assert!(event.confirmed_terminal);
        }
    }
    #[test]
    fn terminal_policy_uses_event_semantics_not_only_valid_log_format() {
        for line in [
            "[FLog::Network] Connection lost",
            "[FLog::NetworkClient] ID_CONNECTION_LOST",
            "[FLog::Network] Sending disconnect with reason: 273",
            "[FLog::GameJoinUtil] GameJoinFailed errorCode: 279",
            "[FLog::GameJoinUtil] GameJoinFailed errorCode: 529",
        ] {
            assert!(parse_event(line).unwrap().confirmed_terminal, "{line}");
        }
        for line in [
            "[FLog::Network] Sending disconnect with reason: 0",
            "[FLog::Network] Sending disconnect with reason: 282",
            "[FLog::Network] Sending disconnect with reason: 20",
            "[FLog::Network] Sending disconnect with reason: 285",
            "[FLog::Network] Client:Disconnect",
            "[FLog::Network] ID_DISCONNECTION_NOTIFICATION",
            "[FLog::RbxTransportDummyClient] Connection closed",
            "[FLog::GameJoinUtil] GameJoinFailed errorCode: 999",
            "[FLog::GameJoinUtil] GameJoinFailed",
            "[FLog::Network] Connection accepted",
            "[FLog::HttpTraceError] HttpResponse(#1) status:503 Error url:{ \"https://gamejoin.roblox.com/v1/join-game\" }",
        ] {
            assert!(!parse_event(line).unwrap().confirmed_terminal, "{line}");
        }
        for line in [
            "[FLog::Output] [FLog::Network] Connection lost",
            "[FLog::HttpTraceError] unrelated network error",
            "[FLog::Output] GameJoinFailed errorCode: 279",
        ] {
            assert!(parse_event(line).is_none());
        }
    }
    #[test]
    #[ignore = "release-build backlog replay benchmark"]
    fn hotfix_benchmark_log_backlog() {
        let path = std::env::temp_dir().join(format!("rbx-backlog-bench-{}", uuid::Uuid::new_v4()));
        let mut contents = "[FLog::Output] unrelated game output\n".repeat(100_000);
        contents.push_str("[FLog::Network] Sending disconnect with reason: 273\n");
        std::fs::write(&path, &contents).unwrap();
        let mut reports = Vec::new();
        for old in [true, false] {
            let start = std::time::Instant::now();
            let mut polls = 0;
            for _ in 0..50 {
                if old {
                    // v1.7.0 Tail::read, same 256 KiB reads and partial-line handling.
                    let mut offset = 0;
                    let mut pending = Vec::new();
                    loop {
                        let mut file = File::open(&path).unwrap();
                        file.seek(SeekFrom::Start(offset)).unwrap();
                        let mut bytes = Vec::new();
                        file.take(256 * 1024).read_to_end(&mut bytes).unwrap();
                        offset += bytes.len() as u64;
                        pending.extend(bytes);
                        polls += 1;
                        let mut detected = false;
                        if let Some(end) = pending.iter().rposition(|b| *b == b'\n') {
                            for line in pending[..=end].split(|b| *b == b'\n') {
                                detected |= parse_line(&String::from_utf8_lossy(line))
                                    == Some(Signal::SessionLost(Some(273)));
                            }
                            pending.drain(..=end);
                        }
                        if detected {
                            break;
                        }
                        assert!(offset < contents.len() as u64);
                    }
                } else {
                    let mut tail = Tail::new(path.clone(), false).unwrap();
                    assert_eq!(
                        tail.read().unwrap().last(),
                        Some(&Signal::SessionLost(Some(273)))
                    );
                    polls += 1;
                }
            }
            reports.push(serde_json::json!({"mode":if old {"baseline"} else {"new"},"elapsed_ms":start.elapsed().as_secs_f64()*1000.0,"polls_per_client":polls / 50}));
        }
        std::fs::remove_file(path).unwrap();
        println!(
            "HOTFIX_BENCH {}",
            serde_json::json!({"workload":"50 sequential replays of the same cached log; no live Roblox clients","log_bytes":contents.len(),"reports":reports})
        );
    }
    #[test]
    fn large_backlog_detects_latest_273_on_first_poll() {
        let path = std::env::temp_dir().join(format!("rbx-backlog-{}", uuid::Uuid::new_v4()));
        let mut contents = "[FLog::Output] unrelated game output\n".repeat(100_000);
        contents.push_str("[FLog::Network] Sending disconnect with reason: 273\n");
        std::fs::write(&path, contents).unwrap();
        let mut tail = Tail::new(path.clone(), false).unwrap();
        let signals = tail.read().unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(signals.last(), Some(&Signal::SessionLost(Some(273))));
    }
    #[test]
    fn failed_join_http_requests_are_recoverable_without_game_join_failed() {
        // Redacted from a client stuck on Join Error 529 before any network connection.
        let line = "2026-10-15T11:58:05.018Z,24.018595,4648,12 [DFLog::HttpTraceError] HttpResponse(#19 0x123) time:21052.3ms (net:21052.1ms timeInRetryQueue:0.0ms) error:5 message:HttpError: Timedout url:{ \"https://gamejoin.roblox.com/v1/join-game-instance\" } ip: external:0 numberOfTimesRetried:0";
        assert_eq!(parse_line(line), Some(Signal::JoinRequestFailed));
        for path in ["join-game", "join-game-instance", "join-private-game"] {
            for status in [400, 403, 429, 500, 503, 529] {
                assert_eq!(
                    parse_line(&format!(
                        "[FLog::HttpTraceError] HttpResponse(#1) status:{status} Error url:{{ \"https://gamejoin.roblox.com/v1/{path}\" }}"
                    )),
                    Some(Signal::JoinRequestFailed)
                );
            }
        }
    }
    #[test]
    fn unrelated_http_failures_and_spoofed_join_messages_are_ignored() {
        for line in [
            "[DFLog::HttpTraceError] HttpResponse(#1) error:5 message:HttpError: Timedout url:{ \"https://assetdelivery.roblox.com/v1/asset\" }",
            "[FLog::Error] Error making AccountSettingsEmailRequest. Received HTTPErrorCode 5, status code -1.",
            "[FLog::Output] [DFLog::HttpTraceError] HttpResponse(#1) error:5 message:HttpError: Timedout url:{ \"https://gamejoin.roblox.com/v1/join-game-instance\" }",
            "[DFLog::HttpTraceError] HttpResponse(#1) status:200 OK url:{ \"https://gamejoin.roblox.com/v1/join-game-instance\" }",
            "[DFLog::HttpTraceError] HttpResponse(#1) error:0 message:HttpError: OK url:{ \"https://gamejoin.roblox.com/v1/join-game-instance\" }",
            "[DFLog::HttpTraceError] HttpResponse(#1) status:503 Error url:{ \"https://gamejoin.roblox.com.evil.test/v1/join-game\" }",
            "[DFLog::HttpTraceError] HttpResponse(#1) status:503 Error url:{ \"https://gamejoin.roblox.com/v1/unrelated?next=/v1/join-game\" }",
            "[DFLog::HttpTraceError] HttpResponse(#1) status:503 Error url:{ \"invalid\" }",
            "[FLog::Output] GameJoinFailed errorCode: 529",
        ] {
            assert_eq!(parse_line(line), None);
        }
    }
    #[test]
    fn server_no_response_is_recoverable_but_unrelated_network_failures_are_ignored() {
        assert_eq!(
            parse_line(
                "Error [DFLog::NetworkClient] Failed to connect to server at 127.0.0.1|12345, no response."
            ),
            Some(Signal::ConnectionFailed)
        );
        assert_eq!(
            parse_line("[DFLog::GameJoinUtil] GameJoinFailed errorCode: 279"),
            Some(Signal::ConnectionFailed)
        );
        assert_eq!(
            parse_line("[DFLog::NetworkClient] Client:Disconnect"),
            Some(Signal::Disconnected)
        );
        assert_eq!(
            parse_line("[DFLog::NetworkClient] Connection accepted"),
            Some(Signal::Connected)
        );
        for line in [
            "[DFLog::HttpTraceError] Failed to connect to server, no response",
            "[DFLog::AssetProvider] Failed to connect to server, no response",
            "[FLog::Output] Failed to connect to server, no response",
            "[DFLog::NetworkClient] will connect to server",
        ] {
            assert_eq!(parse_line(line), None);
        }
    }
    #[test]
    fn kicks_and_unknown_join_failures_retry_without_permission_or_fallback_guesses() {
        for code in [267, 277, 268, 2790, 999] {
            assert_eq!(
                parse_line(&format!(
                    "[DFLog::GameJoinUtil] GameJoinFailed errorCode: {code}"
                )),
                Some(Signal::SessionLost(Some(code)))
            );
        }
        assert_eq!(
            parse_line("[FLog::GameJoinUtil] GameJoinFailed"),
            Some(Signal::SessionLost(None))
        );
        for code in [524, 533, 773] {
            assert_eq!(
                parse_line(&format!(
                    "[FLog::GameJoinUtil] GameJoinFailed errorCode: {code}"
                )),
                Some(Signal::PermissionDenied)
            );
        }
        assert_eq!(
            parse_line("[FLog::Network] Connection lost"),
            Some(Signal::Disconnected)
        );
        assert_eq!(
            parse_line("[DFLog::RbxTransportDummyClient] Connection closed"),
            Some(Signal::Disconnected)
        );
        assert_eq!(
            parse_line("[FLog::Output] [DFLog::NetworkClient] Client:Disconnect"),
            None
        );
        assert_eq!(
            parse_line("[FLog::Output] [FLog::GameJoinUtil] GameJoinFailed errorCode: 267"),
            None
        );
    }
    #[test]
    fn join_attempt_and_unrelated_text_do_not_trigger_recovery() {
        assert_eq!(
            parse_line("[FLog::Output] ! Joining game 'foo' place 1 at 0.0.0.0"),
            None
        );
        assert_eq!(
            parse_line("chat: Sending disconnect with reason: 267"),
            None
        );
        assert_eq!(
            parse_line("[FLog::Network] Sending disconnect with reason: 20"),
            Some(Signal::Disconnected)
        );
    }
    #[test]
    fn partial_lines_and_truncation_are_handled() {
        let p = std::env::temp_dir().join(format!("rbx-tail-{}", uuid::Uuid::new_v4()));
        std::fs::write(&p, "[FLog::Network] Sending disconnect with reason:").unwrap();
        let mut t = Tail::new(p.clone(), false).unwrap();
        assert!(t.read().unwrap().is_empty());
        use std::io::Write;
        writeln!(
            std::fs::OpenOptions::new().append(true).open(&p).unwrap(),
            " 20"
        )
        .unwrap();
        assert_eq!(t.read().unwrap(), vec![Signal::Disconnected]);
        std::fs::write(&p, "[FLog::Network] Replicator created\n").unwrap();
        assert_eq!(t.read().unwrap(), vec![Signal::Connected]);
        std::fs::remove_file(p).unwrap();
    }
}
