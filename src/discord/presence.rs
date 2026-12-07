//! Publishes RoLauncher and same-session Roblox Player activity to Discord.

// Rust guideline compliant 2026-10-09
use crate::{engine::Engine, logs::Tail, platform, roblox::Roblox};
use serde_json::{Value, json};
use std::{collections::HashMap, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, timeout},
};

// The public Roblox Discord application also used by Froststrap for Player presence.
const ROBLOX_APPLICATION_ID: &str = "363445589247131668";
const ROLAUNCHER_APPLICATION_ID: &str = "1578977374056353874";
// Discord's image proxy needs a public URL. Pin the artwork to its Git revision.
const ROLAUNCHER_ACTIVITY_IMAGE: &str = "https://raw.githubusercontent.com/oangsa/RoLauncher/22bf6919aabf3ceb45974553c6d044bd9268b387/assets/RoLauncher.png";
const DISPLAY_DETAILS: u8 = 2;
const POLL_INTERVAL: Duration = Duration::from_secs(3);
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
const LOOKUP_RETRY: Duration = Duration::from_secs(30);
// Allow one poll and a clear request before shutdown. Dropping the lookup set
// cancels any in-flight public requests.
pub(super) const SHUTDOWN_TIMEOUT: Duration = POLL_INTERVAL
    .saturating_add(IPC_TIMEOUT)
    .saturating_add(Duration::from_secs(1));
// Discord frames start with a little-endian opcode and a 32-bit payload length.
const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const MAX_FRAME_BYTES: usize = 64 * 1024;

pub(crate) async fn run(engine: Engine) {
    let Ok(roblox) = Roblox::new() else { return };
    let mut tails = HashMap::new();
    let mut ticks = interval(POLL_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        if engine.is_shutdown() {
            return;
        }
        if !engine.discord_presence_enabled() {
            continue;
        }
        let current = refresh_player_logs(&mut tails).await;
        let Some(app_id) = application_id(current.is_some(), engine.desktop_running()) else {
            continue;
        };
        if let Ok(Ok(pipe)) = timeout(IPC_TIMEOUT, connect(app_id)).await {
            let _ = publish(&engine, &roblox, pipe, &mut tails, app_id).await;
        }
    }
}

async fn connect(app_id: &str) -> io::Result<NamedPipeClient> {
    // Discord uses the first available slot in the range 0 through 9.
    let mut pipe = (0..10)
        .find_map(|index| {
            ClientOptions::new()
                .open(format!(r"\\.\pipe\discord-ipc-{index}"))
                .ok()
        })
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    send_handshake(&mut pipe, app_id).await?;
    loop {
        let (opcode, payload) = read_frame(&mut pipe).await?;
        match opcode {
            PING => write_frame(&mut pipe, PONG, &payload).await?,
            FRAME
                if serde_json::from_slice::<Value>(&payload)
                    .is_ok_and(|message| message["evt"] == "READY") =>
            {
                return Ok(pipe);
            }
            CLOSE | FRAME => return Err(io::Error::from(io::ErrorKind::ConnectionRefused)),
            _ => {}
        }
    }
}

async fn send_handshake(writer: &mut (impl AsyncWrite + Unpin), app_id: &str) -> io::Result<()> {
    write_frame(
        writer,
        HANDSHAKE,
        &serde_json::to_vec(&json!({"v": 1, "client_id": app_id}))?,
    )
    .await
}

type PlayerLogs = HashMap<(u32, String), Tail>;

fn application_id(in_game: bool, desktop_running: bool) -> Option<&'static str> {
    if in_game {
        Some(ROBLOX_APPLICATION_ID)
    } else if desktop_running {
        Some(ROLAUNCHER_APPLICATION_ID)
    } else {
        None
    }
}

async fn refresh_player_logs(tails: &mut PlayerLogs) -> Option<(u64, i64)> {
    let previous = std::mem::take(tails);
    let (updated, latest) = tokio::task::spawn_blocking(move || read_player_logs(previous))
        .await
        .unwrap_or_default();
    *tails = updated;
    latest
}

async fn publish(
    engine: &Engine,
    roblox: &Roblox,
    pipe: NamedPipeClient,
    tails: &mut PlayerLogs,
    app_id: &str,
) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let mut ticks = interval(POLL_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut published = None;
    let mut selected = None;
    let mut activity: Option<Value> = None;
    let mut fallback = None;
    let mut retry_at = Instant::now();
    let mut lookups = JoinSet::new();
    let launcher_activity = json!({
        "name": "RoLauncher",
        "details": "Managing Roblox sessions",
        "assets": { "large_image": ROLAUNCHER_ACTIVITY_IMAGE, "large_text": "RoLauncher" },
        "buttons": [{ "label": "Get RoLauncher", "url": "https://github.com/oangsa/RoLauncher/releases/latest" }],
    });
    loop {
        // Keep the same read alive across ticks. Cancelling a partial read would lose frame bytes.
        let frame = read_frame(&mut reader);
        tokio::pin!(frame);
        let (opcode, payload) = loop {
            tokio::select! {
                result = &mut frame => break result?,
                _ = ticks.tick() => {
                    if engine.is_shutdown() || !engine.discord_presence_enabled() {
                        if published.is_some() {
                            update_activity(&mut writer, None).await?;
                        }
                        return Ok(());
                    }

                    let current = refresh_player_logs(tails).await;
                    if application_id(current.is_some(), engine.desktop_running()) != Some(app_id) {
                        if published.is_some() {
                            update_activity(&mut writer, None).await?;
                        }
                        return Ok(());
                    }
                    if current != selected {
                        lookups.abort_all();
                        selected = current;
                        activity = None;
                        fallback = current.map(|(place, started)| {
                            experience_activity(place, started, "Playing an experience", None)
                        });
                        retry_at = Instant::now();
                    }
                    while let Some(result) = lookups.try_join_next() {
                        if let Ok((experience, Some(details))) = result
                            && selected == Some(experience)
                        {
                            activity = Some(details);
                        }
                    }
                    if let Some(experience) = selected
                        && lookups.is_empty()
                        && activity.as_ref().is_none_or(|activity| activity["assets"].is_null())
                        && Instant::now() >= retry_at
                    {
                        let roblox = roblox.clone();
                        lookups.spawn(async move {
                            let (place, started) = experience;
                            let activity = timeout(LOOKUP_TIMEOUT, roblox.game_details_public(place))
                                .await.ok().and_then(Result::ok).map(|(name, icon)| {
                                    experience_activity(place, started, &name, icon.as_deref())
                                });
                            (experience, activity)
                        });
                        retry_at = Instant::now() + LOOKUP_RETRY;
                    }
                    let next = if engine.is_shutdown() || !engine.discord_presence_enabled() {
                        None
                    } else if app_id == ROLAUNCHER_APPLICATION_ID {
                        Some(&launcher_activity)
                    } else {
                        activity.as_ref().or(fallback.as_ref())
                    };
                    if next != published.as_ref() {
                        update_activity(&mut writer, next).await?;
                        published = next.cloned();
                    }
                }
            }
        };
        match opcode {
            PING => timeout(IPC_TIMEOUT, write_frame(&mut writer, PONG, &payload)).await??,
            CLOSE => return Ok(()),
            FRAME
                if serde_json::from_slice::<Value>(&payload)
                    .is_ok_and(|message| message["evt"] == "ERROR") =>
            {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            _ => {}
        }
    }
}

fn read_player_logs(mut previous: PlayerLogs) -> (PlayerLogs, Option<(u64, i64)>) {
    let Ok(scan) = platform::observe_monitor_players() else {
        return (PlayerLogs::new(), None);
    };
    let players: Vec<_> = scan
        .players
        .iter()
        .map(|player| player.identity(uuid::Uuid::nil()))
        .collect();
    let Ok(mut verified) = platform::owned_log_tails(&players) else {
        return (PlayerLogs::new(), None);
    };
    let mut latest = None;
    verified.retain(|key, tail| {
        if let Some(old_tail) = previous.remove(key).filter(|old| old.same_file(tail)) {
            *tail = old_tail;
        }
        let Ok(experience) = tail.read_experience() else {
            return false;
        };
        latest = latest
            .into_iter()
            .chain(experience)
            .max_by_key(|&(place, started)| (started, place));
        true
    });
    (verified, latest)
}

fn experience_activity(place: u64, started: i64, name: &str, icon: Option<&str>) -> Value {
    // Discord caps rich presence text fields at 128 characters.
    let name: String = name.chars().take(128).collect();
    let mut activity = json!({
        "details": name,
        "state": "Via RoLauncher",
        "status_display_type": DISPLAY_DETAILS,
        "timestamps": { "start": started },
        "buttons": [
            { "label": "See game page", "url": format!("https://www.roblox.com/games/{place}") },
            { "label": "Get RoLauncher", "url": "https://github.com/oangsa/RoLauncher/releases/latest" },
        ],
    });
    if let Some(icon) = icon {
        activity["assets"] = json!({ "large_image": icon, "large_text": name });
    }
    activity
}

async fn update_activity(
    writer: &mut (impl AsyncWrite + Unpin),
    activity: Option<&Value>,
) -> io::Result<()> {
    let payload = serde_json::to_vec(&json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": activity },
        "nonce": uuid::Uuid::new_v4().to_string(),
    }))?;
    timeout(IPC_TIMEOUT, write_frame(writer, FRAME, &payload)).await?
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<(u32, Vec<u8>)> {
    let opcode = reader.read_u32_le().await?;
    let size = reader.read_u32_le().await? as usize;
    if size > MAX_FRAME_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut payload = vec![0; size];
    reader.read_exact(&mut payload).await?;
    Ok((opcode, payload))
}

async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    opcode: u32,
    payload: &[u8],
) -> io::Result<()> {
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend(opcode.to_le_bytes());
    frame.extend((payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    writer.write_all(&frame).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_presence_takes_priority_over_the_open_launcher() {
        assert_eq!(application_id(true, true), Some(ROBLOX_APPLICATION_ID));
        assert_eq!(application_id(true, false), Some(ROBLOX_APPLICATION_ID));
        assert_eq!(application_id(false, true), Some(ROLAUNCHER_APPLICATION_ID));
        assert_eq!(application_id(false, false), None);
    }

    #[tokio::test]
    async fn rejects_oversized_ipc_frames() {
        let (mut client, mut discord) = tokio::io::duplex(64);
        discord.write_u32_le(FRAME).await.unwrap();
        discord
            .write_u32_le(MAX_FRAME_BYTES as u32 + 1)
            .await
            .unwrap();

        assert_eq!(
            read_frame(&mut client).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn publishes_and_clears_activity_on_the_local_pipe() {
        let (mut client, mut discord) = tokio::io::duplex(1024);
        send_handshake(&mut client, ROBLOX_APPLICATION_ID)
            .await
            .unwrap();
        let (opcode, data) = read_frame(&mut discord).await.unwrap();
        assert_eq!(opcode, HANDSHAKE);
        let handshake: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(
            handshake,
            json!({"v": 1, "client_id": "363445589247131668"})
        );

        let activity = experience_activity(
            42,
            1_800_000_000,
            "Test game",
            Some("https://t7.rbxcdn.com/icon"),
        );
        for current in [Some(&activity), None] {
            update_activity(&mut client, current).await.unwrap();
            let (opcode, data) = read_frame(&mut discord).await.unwrap();
            let command: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(opcode, FRAME);
            assert_eq!(command["cmd"], "SET_ACTIVITY");
            assert_eq!(
                command["args"]["activity"],
                current.map_or(Value::Null, |_| json!({
                    "details": "Test game",
                    "state": "Via RoLauncher",
                    "status_display_type": 2,
                    "timestamps": { "start": 1_800_000_000 },
                    "buttons": [
                        {"label": "See game page", "url": "https://www.roblox.com/games/42"},
                        {"label": "Get RoLauncher", "url": "https://github.com/oangsa/RoLauncher/releases/latest"},
                    ],
                    "assets": {"large_image": "https://t7.rbxcdn.com/icon", "large_text": "Test game"},
                }))
            );
        }
    }
}
