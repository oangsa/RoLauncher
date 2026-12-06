//! Publishes same-session Roblox Player activity to the local Discord desktop client.

// Rust guideline compliant 2026-10-09
use crate::engine::Engine;
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    time::{MissedTickBehavior, interval, timeout},
};

const DEFAULT_APPLICATION_ID: &str = "1578977374056353874";
const POLL_INTERVAL: Duration = Duration::from_secs(3);
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
// Bound the Supervisor's wait to one poll plus a clear request and scheduling margin.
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
    let app_id = option_env!("ROLAUNCHER_DISCORD_APPLICATION_ID")
        .map(str::trim)
        .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
        .unwrap_or(DEFAULT_APPLICATION_ID);
    let mut ticks = interval(POLL_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        if engine.is_shutdown() {
            return;
        }
        if engine.discord_presence_enabled()
            && let Ok(Ok(pipe)) = timeout(IPC_TIMEOUT, connect(app_id)).await
        {
            let _ = publish(&engine, pipe).await;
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

async fn publish(engine: &Engine, pipe: NamedPipeClient) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let mut ticks = interval(POLL_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut published_since = None;
    loop {
        // Keep the same read alive across ticks. Cancelling a partial read would lose frame bytes.
        let frame = read_frame(&mut reader);
        tokio::pin!(frame);
        let (opcode, payload) = loop {
            tokio::select! {
                result = &mut frame => break result?,
                _ = ticks.tick() => {
                    if engine.is_shutdown() || !engine.discord_presence_enabled() {
                        if published_since.is_some() {
                            update_activity(&mut writer, None).await?;
                        }
                        return Ok(());
                    }

                    let since = tokio::task::spawn_blocking(active_since).await.ok().flatten();
                    if since != published_since {
                        update_activity(&mut writer, since).await?;
                        published_since = since;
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

fn active_since() -> Option<u64> {
    // Windows process times use 100 ns units since 1601. Discord takes Unix seconds.
    const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;
    const TICKS_PER_SECOND: u64 = 10_000_000;
    crate::platform::observe_monitor_players()
        .ok()?
        .players
        .iter()
        .filter_map(|player| player.creation_time.parse::<u64>().ok())
        .filter_map(|birth| birth.checked_sub(UNIX_EPOCH_FILETIME))
        .min()
        .map(|birth| birth / TICKS_PER_SECOND)
}

async fn update_activity(
    writer: &mut (impl AsyncWrite + Unpin),
    since: Option<u64>,
) -> io::Result<()> {
    let activity = since.map(|start| {
        json!({
            "details": "Playing Roblox",
            "timestamps": { "start": start },
        })
    });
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
        send_handshake(&mut client, "123456789").await.unwrap();
        let (opcode, data) = read_frame(&mut discord).await.unwrap();
        assert_eq!(opcode, HANDSHAKE);
        let handshake: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(handshake, json!({"v": 1, "client_id": "123456789"}));

        for timestamp in [Some(1_800_000_000), None] {
            update_activity(&mut client, timestamp).await.unwrap();
            let (opcode, data) = read_frame(&mut discord).await.unwrap();
            let command: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(opcode, FRAME);
            assert_eq!(command["cmd"], "SET_ACTIVITY");
            assert_eq!(
                command["args"]["activity"],
                timestamp.map_or(Value::Null, |start| json!({
                    "details": "Playing Roblox",
                    "timestamps": { "start": start },
                }))
            );
        }
    }
}
