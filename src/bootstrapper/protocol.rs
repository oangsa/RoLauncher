//! Opt-in Windows `roblox-player:` / `roblox:` protocol registration with backup & clean restore.

use serde::{Deserialize, Serialize};
use std::path::Path;

const PROTOCOL_KEYS: &[&str] = &["roblox-player", "roblox"];
const MAX_PROTOCOL_URI_LEN: usize = 8192;

/// Saved previous HKCU protocol entry so disabling RoLauncher protocol handling restores it cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolKeyBackup {
    pub protocol: String,
    pub existed: bool,
    pub command: Option<String>,
    pub default_icon: Option<String>,
    pub description: Option<String>,
}

/// Snapshot of previous Windows HKCU protocol registrations captured before RoLauncher changes them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolBackup {
    pub keys: Vec<ProtocolKeyBackup>,
}

/// Validates an incoming `roblox-player:` or `roblox:` launch URI without logging secrets.
pub fn validate_protocol_uri(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PROTOCOL_URI_LEN {
        return Err("Invalid Roblox protocol launch URI length.".to_string());
    }
    if trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
        return Err("Roblox protocol launch URI contains invalid characters.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("roblox-player:") && !lower.starts_with("roblox:") {
        return Err(
            "Unsupported launch URI scheme (expected roblox-player: or roblox:).".to_string(),
        );
    }
    Ok(trimmed.to_string())
}

#[cfg(windows)]
fn read_hkcu_sz(subkey: &str, value_name: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
    let mut size_bytes: u32 = 0;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size_bytes,
        )
    };
    if rc != ERROR_SUCCESS || !(2..=4096).contains(&size_bytes) {
        return None;
    }
    let mut buf = vec![0u16; (size_bytes as usize) / 2];
    let rc2 = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size_bytes,
        )
    };
    if rc2 != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(windows)]
fn set_hkcu_sz(subkey: &str, value_name: &str, data: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
    let data_w: Vec<u16> = data.encode_utf16().chain(Some(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("Registry create key failed ({rc})."));
    }
    let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
    let rc2 = unsafe {
        RegSetValueExW(
            hkey,
            value_w.as_ptr(),
            0,
            REG_SZ,
            data_w.as_ptr().cast(),
            byte_len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if rc2 != ERROR_SUCCESS {
        return Err(format!("Registry write failed ({rc2})."));
    }
    Ok(())
}

#[cfg(windows)]
fn hkcu_key_exists(subkey: &str) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
    };

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc == ERROR_SUCCESS {
        unsafe {
            RegCloseKey(hkey);
        }
        true
    } else {
        false
    }
}

/// Registers `roblox-player:` and `roblox:` under HKCU to invoke `launcher_exe --protocol-launch "%1"`,
/// returning a backup of prior values so restoration is exact.
#[cfg(windows)]
pub fn register_protocol_handler(launcher_exe: &Path) -> Result<ProtocolBackup, String> {
    let exe_str = launcher_exe
        .to_str()
        .ok_or_else(|| "Invalid launcher executable path.".to_string())?;
    let mut keys = Vec::with_capacity(PROTOCOL_KEYS.len());

    for proto in PROTOCOL_KEYS {
        let base = format!("Software\\Classes\\{proto}");
        let existed = hkcu_key_exists(&base);
        let prev_cmd = read_hkcu_sz(&format!("{base}\\shell\\open\\command"), "");
        let prev_icon = read_hkcu_sz(&format!("{base}\\DefaultIcon"), "");
        let prev_desc = read_hkcu_sz(&base, "");
        keys.push(ProtocolKeyBackup {
            protocol: (*proto).to_string(),
            existed,
            command: prev_cmd,
            default_icon: prev_icon,
            description: prev_desc,
        });
    }

    let command_value = format!("\"{exe_str}\" --protocol-launch \"%1\"");
    for proto in PROTOCOL_KEYS {
        let base = format!("Software\\Classes\\{proto}");
        set_hkcu_sz(&base, "", "URL: Roblox Protocol")?;
        set_hkcu_sz(&base, "URL Protocol", "")?;
        set_hkcu_sz(&format!("{base}\\DefaultIcon"), "", exe_str)?;
        set_hkcu_sz(&format!("{base}\\shell\\open\\command"), "", &command_value)?;
    }

    Ok(ProtocolBackup { keys })
}

/// Restores previous HKCU protocol registrations captured in `backup`.
#[cfg(windows)]
pub fn restore_protocol_handler(backup: &ProtocolBackup) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

    for entry in &backup.keys {
        if !PROTOCOL_KEYS.contains(&entry.protocol.as_str()) {
            continue;
        }
        let base = format!("Software\\Classes\\{}", entry.protocol);
        if !entry.existed {
            let subkey_w: Vec<u16> = base.encode_utf16().chain(Some(0)).collect();
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, subkey_w.as_ptr());
            }
            continue;
        }
        if let Some(desc) = &entry.description {
            set_hkcu_sz(&base, "", desc)?;
        }
        if let Some(icon) = &entry.default_icon {
            set_hkcu_sz(&format!("{base}\\DefaultIcon"), "", icon)?;
        }
        if let Some(cmd) = &entry.command {
            set_hkcu_sz(&format!("{base}\\shell\\open\\command"), "", cmd)?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn register_protocol_handler(_launcher_exe: &Path) -> Result<ProtocolBackup, String> {
    Err("Windows protocol registration is only supported on Windows.".to_string())
}

#[cfg(not(windows))]
pub fn restore_protocol_handler(_backup: &ProtocolBackup) -> Result<(), String> {
    Ok(())
}
