//! Canonical Roblox Player installation and protocol-handler resolver shared by FastFlags and Client Customization.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How the active Roblox Player version directory was selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    ManagedBootstrapper,
    ProtocolHandler,
    Registry,
    NewestExecutable,
    None,
}

/// Classification of the active Windows `roblox-player:` protocol handler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolHandlerKind {
    OfficialPlayer,
    ExternalBootstrapper,
    Unknown,
    #[default]
    Missing,
}

/// Parsed `roblox-player:` protocol command target from Windows Registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProtocolHandlerInfo {
    pub kind: ProtocolHandlerKind,
    pub exe_path: Option<String>,
    pub target_version: Option<String>,
    pub versions_root: Option<PathBuf>,
}

/// Discovered Roblox Player installations and protocol target agreement report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobloxInstallationReport {
    pub installed_versions: Vec<String>,
    pub active_version: Option<String>,
    pub selection_reason: SelectionReason,
    #[serde(skip)]
    pub active_version_dir: Option<PathBuf>,
    pub client_settings_relative_path: Option<String>,
    pub client_settings_exists: bool,
    #[serde(default)]
    pub protocol_handler_kind: ProtocolHandlerKind,
    #[serde(default)]
    pub protocol_handler_exe: Option<String>,
    #[serde(default)]
    pub protocol_target_version: Option<String>,
    #[serde(default)]
    pub target_mismatch: bool,
    #[serde(default)]
    pub mismatch_reason: Option<String>,
    #[serde(default)]
    pub active_executable_path: Option<String>,
}

pub fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

pub fn valid_version_dir_name(name: &str) -> bool {
    name.starts_with("version-")
        && name.len() > "version-".len()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parses a `roblox-player:` shell open command string into [`ProtocolHandlerInfo`].
pub fn parse_protocol_command(raw_command: &str) -> ProtocolHandlerInfo {
    let Some(args) = crate::platform::command_arguments(raw_command) else {
        return ProtocolHandlerInfo::default();
    };
    let Some(exe) = args.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return ProtocolHandlerInfo::default();
    };
    let exe_path_obj = Path::new(exe);
    let file_lower = exe_path_obj
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if matches!(
        file_lower.as_str(),
        "robloxplayerbeta.exe" | "robloxplayerlauncher.exe" | "robloxplayerinstaller.exe"
    ) && let Some(ver_dir) = exe_path_obj.parent()
        && let Some(ver_name) = ver_dir.file_name().and_then(|n| n.to_str())
        && valid_version_dir_name(ver_name)
        && let Some(versions_root) = ver_dir.parent()
    {
        return ProtocolHandlerInfo {
            kind: ProtocolHandlerKind::OfficialPlayer,
            exe_path: Some(exe.to_string()),
            target_version: Some(ver_name.to_string()),
            versions_root: Some(versions_root.to_path_buf()),
        };
    }

    let is_bootstrapper = ["bloxstrap", "fishstrap", "froststrap", "voidstrap", "strap"]
        .iter()
        .any(|needle| file_lower.contains(needle));
    ProtocolHandlerInfo {
        kind: if is_bootstrapper {
            ProtocolHandlerKind::ExternalBootstrapper
        } else {
            ProtocolHandlerKind::Unknown
        },
        exe_path: Some(exe.to_string()),
        target_version: None,
        versions_root: None,
    }
}

#[cfg(windows)]
fn read_reg_sz(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
    let mut size_bytes: u32 = 0;
    let rc = unsafe {
        RegGetValueW(
            root,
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
            root,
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

/// Reads the active Roblox Player version folder hint from HKCU Windows Registry.
#[cfg(windows)]
pub fn read_registry_player_version() -> Option<String> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

    read_reg_sz(
        HKEY_CURRENT_USER,
        "Software\\ROBLOX Corporation\\Environments\\roblox-player",
        "version",
    )
    .or_else(|| {
        read_reg_sz(
            HKEY_CURRENT_USER,
            "Software\\Classes\\roblox-player\\shell\\open\\command",
            "version",
        )
    })
}

#[cfg(not(windows))]
pub fn read_registry_player_version() -> Option<String> {
    None
}

/// Reads and parses the Windows `roblox-player:` protocol handler command.
#[cfg(windows)]
pub fn read_protocol_handler_info() -> ProtocolHandlerInfo {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let cmd = read_reg_sz(
        HKEY_CURRENT_USER,
        "Software\\Classes\\roblox-player\\shell\\open\\command",
        "",
    )
    .or_else(|| {
        read_reg_sz(
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Classes\\roblox-player\\shell\\open\\command",
            "",
        )
    });
    match cmd {
        Some(raw) => parse_protocol_command(&raw),
        None => ProtocolHandlerInfo::default(),
    }
}

#[cfg(not(windows))]
pub fn read_protocol_handler_info() -> ProtocolHandlerInfo {
    ProtocolHandlerInfo::default()
}

/// Discovers installed Roblox Player versions in the active Windows installation root.
pub fn discover_default_installations() -> RobloxInstallationReport {
    let protocol = read_protocol_handler_info();
    let reg_hint = read_registry_player_version();
    let default_root = std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("Roblox").join("Versions"));

    let root = match (&protocol.versions_root, &default_root) {
        (Some(proto_root), _) if proto_root.is_dir() => Some(proto_root.clone()),
        (_, Some(def)) => Some(def.clone()),
        _ => None,
    };

    let Some(root) = root else {
        return empty_report(Some(&protocol));
    };
    discover_installations_with_protocol(&root, reg_hint.as_deref(), Some(&protocol))
}

/// Discovers installed Roblox Player versions inside `versions_root` using an optional registry version hint.
pub fn discover_installations_in(
    versions_root: &Path,
    registry_version_hint: Option<&str>,
) -> RobloxInstallationReport {
    discover_installations_with_protocol(versions_root, registry_version_hint, None)
}

/// Discovers a RoLauncher-managed Roblox Player installation inside `managed_versions_root`.
pub fn discover_managed_installation(
    managed_versions_root: &Path,
    active_version_guid: Option<&str>,
) -> RobloxInstallationReport {
    if !managed_versions_root.is_dir() || is_reparse_or_symlink(managed_versions_root) {
        return RobloxInstallationReport {
            installed_versions: Vec::new(),
            active_version: None,
            selection_reason: SelectionReason::None,
            active_version_dir: None,
            client_settings_relative_path: None,
            client_settings_exists: false,
            protocol_handler_kind: ProtocolHandlerKind::Missing,
            protocol_handler_exe: None,
            protocol_target_version: None,
            target_mismatch: false,
            mismatch_reason: Some("Managed Roblox installation is not installed yet.".to_string()),
            active_executable_path: None,
        };
    }

    let mut installed_versions = Vec::new();
    if let Ok(entries) = std::fs::read_dir(managed_versions_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_reparse_or_symlink(&path) || !path.is_dir() {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string()
                && valid_version_dir_name(&name)
                && path.join("RobloxPlayerBeta.exe").is_file()
            {
                installed_versions.push(name);
            }
        }
    }
    installed_versions.sort();

    let active_version = active_version_guid
        .filter(|g| valid_version_dir_name(g))
        .filter(|g| {
            let dir = managed_versions_root.join(g);
            dir.is_dir()
                && !is_reparse_or_symlink(&dir)
                && dir.join("RobloxPlayerBeta.exe").is_file()
        })
        .map(str::to_string)
        .or_else(|| installed_versions.last().cloned());

    let active_version_dir = active_version
        .as_ref()
        .map(|ver| managed_versions_root.join(ver));
    let client_settings_relative_path = active_version
        .as_ref()
        .map(|ver| format!("Versions\\{ver}\\ClientSettings\\ClientAppSettings.json"));
    let client_settings_exists = active_version_dir.as_ref().is_some_and(|dir| {
        dir.join("ClientSettings")
            .join("ClientAppSettings.json")
            .is_file()
    });
    let active_executable_path = active_version_dir.as_ref().map(|dir| {
        dir.join("RobloxPlayerBeta.exe")
            .to_string_lossy()
            .into_owned()
    });

    RobloxInstallationReport {
        installed_versions,
        active_version,
        selection_reason: if active_version_dir.is_some() {
            SelectionReason::ManagedBootstrapper
        } else {
            SelectionReason::None
        },
        active_version_dir,
        client_settings_relative_path,
        client_settings_exists,
        protocol_handler_kind: ProtocolHandlerKind::Missing,
        protocol_handler_exe: None,
        protocol_target_version: None,
        target_mismatch: false,
        mismatch_reason: None,
        active_executable_path,
    }
}

/// Discovers installed Roblox Player versions inside `versions_root`, validating agreement with `protocol`.
pub fn discover_installations_with_protocol(
    versions_root: &Path,
    registry_version_hint: Option<&str>,
    protocol: Option<&ProtocolHandlerInfo>,
) -> RobloxInstallationReport {
    if !versions_root.is_dir() || is_reparse_or_symlink(versions_root) {
        return empty_report(protocol);
    }

    let mut candidates: Vec<(String, PathBuf, SystemTime)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(versions_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_reparse_or_symlink(&path) || !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().into_string().ok() else {
                continue;
            };
            if !valid_version_dir_name(&name) {
                continue;
            }
            let exe = path.join("RobloxPlayerBeta.exe");
            if is_reparse_or_symlink(&exe) || !exe.is_file() {
                continue;
            }
            let modified = std::fs::metadata(&exe)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            candidates.push((name, path, modified));
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    let installed_versions: Vec<String> = candidates.iter().map(|c| c.0.clone()).collect();

    let proto_version = protocol
        .filter(|p| p.kind == ProtocolHandlerKind::OfficialPlayer)
        .and_then(|p| p.target_version.as_deref());

    let (active_version, active_version_dir, selection_reason) = if let Some(proto_ver) =
        proto_version
        && let Some((name, path, _)) = candidates.iter().find(|(n, _, _)| n == proto_ver)
    {
        (
            Some(name.clone()),
            Some(path.clone()),
            SelectionReason::ProtocolHandler,
        )
    } else if let Some(hint) = registry_version_hint
        && let Some((name, path, _)) = candidates.iter().find(|(n, _, _)| n == hint)
    {
        (
            Some(name.clone()),
            Some(path.clone()),
            SelectionReason::Registry,
        )
    } else if let Some((name, path, _)) = candidates
        .iter()
        .max_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)))
    {
        (
            Some(name.clone()),
            Some(path.clone()),
            SelectionReason::NewestExecutable,
        )
    } else {
        (None, None, SelectionReason::None)
    };

    let client_settings_relative_path = active_version
        .as_ref()
        .map(|ver| format!("Versions\\{ver}\\ClientSettings\\ClientAppSettings.json"));
    let client_settings_exists = active_version_dir.as_ref().is_some_and(|dir| {
        dir.join("ClientSettings")
            .join("ClientAppSettings.json")
            .is_file()
    });
    let active_executable_path = active_version_dir.as_ref().map(|dir| {
        dir.join("RobloxPlayerBeta.exe")
            .to_string_lossy()
            .into_owned()
    });

    let (target_mismatch, mismatch_reason) = match protocol {
        Some(p) if p.kind == ProtocolHandlerKind::ExternalBootstrapper => {
            let exe_name = p
                .exe_path
                .as_deref()
                .and_then(|s| Path::new(s).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("another launcher");
            (
                true,
                Some(format!(
                    "roblox-player: protocol is handled by {exe_name} instead of the official Roblox Player folder; RoLauncher settings may not reach launched clients."
                )),
            )
        }
        Some(p) if p.kind == ProtocolHandlerKind::Unknown => (
            true,
            Some("roblox-player: protocol points to an unrecognized executable outside Roblox Versions.".to_string()),
        ),
        Some(p) if p.kind == ProtocolHandlerKind::OfficialPlayer => {
            if let (Some(proto_ver), Some(active_ver)) =
                (p.target_version.as_deref(), active_version.as_deref())
            {
                if proto_ver != active_ver {
                    (
                        true,
                        Some(format!(
                            "roblox-player: protocol points to {proto_ver}, while RoLauncher resolved {active_ver}."
                        )),
                    )
                } else {
                    (false, None)
                }
            } else {
                (false, None)
            }
        }
        _ => (false, None),
    };

    RobloxInstallationReport {
        installed_versions,
        active_version,
        selection_reason,
        active_version_dir,
        client_settings_relative_path,
        client_settings_exists,
        protocol_handler_kind: protocol.map(|p| p.kind).unwrap_or_default(),
        protocol_handler_exe: protocol.and_then(|p| p.exe_path.clone()),
        protocol_target_version: protocol.and_then(|p| p.target_version.clone()),
        target_mismatch,
        mismatch_reason,
        active_executable_path,
    }
}

fn empty_report(protocol: Option<&ProtocolHandlerInfo>) -> RobloxInstallationReport {
    RobloxInstallationReport {
        installed_versions: Vec::new(),
        active_version: None,
        selection_reason: SelectionReason::None,
        active_version_dir: None,
        client_settings_relative_path: None,
        client_settings_exists: false,
        protocol_handler_kind: protocol.map(|p| p.kind).unwrap_or_default(),
        protocol_handler_exe: protocol.and_then(|p| p.exe_path.clone()),
        protocol_target_version: protocol.and_then(|p| p.target_version.clone()),
        target_mismatch: false,
        mismatch_reason: None,
        active_executable_path: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_and_external_bootstrapper_protocol_commands() {
        let official = parse_protocol_command(
            r#""C:\Users\alice\AppData\Local\Roblox\Versions\version-abc123\RobloxPlayerBeta.exe" %1"#,
        );
        assert_eq!(official.kind, ProtocolHandlerKind::OfficialPlayer);
        assert_eq!(official.target_version.as_deref(), Some("version-abc123"));

        let frost = parse_protocol_command(
            r#""C:\Users\alice\AppData\Local\Froststrap\Froststrap.exe" -player "%1""#,
        );
        assert_eq!(frost.kind, ProtocolHandlerKind::ExternalBootstrapper);
        assert!(frost.target_version.is_none());
    }

    #[test]
    fn detects_protocol_mismatch_and_prefers_protocol_version_when_installed() {
        let root = std::env::temp_dir().join(format!("rbx-install-{}", uuid::Uuid::new_v4()));
        let v1 = root.join("version-old");
        let v2 = root.join("version-new");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::create_dir_all(&v2).unwrap();
        std::fs::write(v1.join("RobloxPlayerBeta.exe"), b"old").unwrap();
        std::fs::write(v2.join("RobloxPlayerBeta.exe"), b"new").unwrap();

        let proto = ProtocolHandlerInfo {
            kind: ProtocolHandlerKind::OfficialPlayer,
            exe_path: Some(
                v1.join("RobloxPlayerBeta.exe")
                    .to_string_lossy()
                    .into_owned(),
            ),
            target_version: Some("version-old".into()),
            versions_root: Some(root.clone()),
        };
        let report = discover_installations_with_protocol(&root, Some("version-new"), Some(&proto));
        assert_eq!(report.active_version.as_deref(), Some("version-old"));
        assert_eq!(report.selection_reason, SelectionReason::ProtocolHandler);
        assert!(!report.target_mismatch);

        let ext_proto = ProtocolHandlerInfo {
            kind: ProtocolHandlerKind::ExternalBootstrapper,
            exe_path: Some(r"C:\Tools\Fishstrap.exe".into()),
            target_version: None,
            versions_root: None,
        };
        let mismatch =
            discover_installations_with_protocol(&root, Some("version-new"), Some(&ext_proto));
        assert_eq!(mismatch.active_version.as_deref(), Some("version-new"));
        assert!(mismatch.target_mismatch);
        assert!(
            mismatch
                .mismatch_reason
                .as_deref()
                .unwrap()
                .contains("Fishstrap.exe")
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
