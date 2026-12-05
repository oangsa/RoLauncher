//! Direct Roblox Player executable launch without keeping process handles open.

use super::protocol::PROTOCOL_HANDLING_ENV;
use crate::roblox_install::is_reparse_or_symlink;
use std::path::Path;
use std::process::{Command, Stdio};

/// Launches `RobloxPlayerBeta.exe` directly with `uri` as its argument and closes the
/// spawned `Child` process handle immediately (required for Hyperion/Byfron compatibility).
pub fn launch_player_executable(exe_path: &Path, uri: &str) -> Result<(), String> {
    if is_reparse_or_symlink(exe_path) || !exe_path.is_file() {
        return Err("Managed Roblox Player executable is missing or unsafe.".to_string());
    }
    let canon = exe_path
        .canonicalize()
        .map_err(|e| format!("Unable to resolve Roblox Player executable: {e}"))?;
    if let Ok(self_exe) = std::env::current_exe().and_then(|p| p.canonicalize())
        && self_exe == canon
    {
        return Err("Refusing recursive launch of RoLauncher executable.".to_string());
    }
    let name_ok = canon
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("RobloxPlayerBeta.exe"));
    if !name_ok {
        return Err("Refusing to launch unexpected executable.".to_string());
    }
    let ver_dir = canon
        .parent()
        .ok_or_else(|| "Invalid Roblox Player installation folder.".to_string())?;
    if is_reparse_or_symlink(ver_dir) {
        return Err("Roblox Player version folder is an unsafe link.".to_string());
    }

    let mut cmd = Command::new(&canon);
    if !uri.trim().is_empty() {
        cmd.arg(uri);
    }
    cmd.current_dir(ver_dir)
        .env(PROTOCOL_HANDLING_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start Roblox Player: {e}"))?;
    drop(child);
    Ok(())
}
