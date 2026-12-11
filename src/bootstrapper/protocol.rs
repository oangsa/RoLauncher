//! Opt-in Windows `roblox-player:` / `roblox:` protocol registration with transactional backup & restore.

use serde::{Deserialize, Serialize};
use std::path::Path;
use zeroize::Zeroizing;

pub const PROTOCOL_KEYS: &[&str] = &["roblox-player", "roblox"];
pub const PROTOCOL_FRIENDLY_APP_NAME: &str = "RoLauncher";
pub const PROTOCOL_HANDLING_ENV: &str = "ROLAUNCHER_PROTOCOL_HANDLING";
const APPLICATIONS_KEY: &str = "Software\\Classes\\Applications\\RoLauncher.exe";
const MUI_CACHE_KEY: &str =
    "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\MuiCache";
const MAX_PROTOCOL_URI_LEN: usize = 8192;

pub const REG_SZ_TYPE: u32 = 1;
pub const REG_EXPAND_SZ_TYPE: u32 = 2;

/// Exact registry string value snapshot preserving type (`REG_SZ` / `REG_EXPAND_SZ`) and empty strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryValueBackup {
    pub reg_type: u32,
    pub data: String,
}

/// Saved previous HKCU protocol entry so disabling RoLauncher protocol handling restores it cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolKeyBackup {
    pub protocol: String,
    pub existed: bool,
    pub command: Option<String>,
    pub default_icon: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub exact_schema_v2: bool,
    #[serde(default)]
    pub default_icon_key_existed: bool,
    #[serde(default)]
    pub shell_key_existed: bool,
    #[serde(default)]
    pub shell_open_key_existed: bool,
    #[serde(default)]
    pub shell_open_command_key_existed: bool,
    #[serde(default)]
    pub application_key_existed: bool,
    #[serde(default)]
    pub application_key_existed_captured: bool,
    #[serde(default)]
    pub description_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub url_protocol_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub default_icon_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub command_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub shell_open_friendly_app_name_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub shell_open_friendly_app_name_captured: bool,
    #[serde(default)]
    pub application_name_value: Option<RegistryValueBackup>,
    #[serde(default)]
    pub application_name_captured: bool,
    #[serde(default)]
    pub registered_command: Option<String>,
    #[serde(default)]
    pub registered_icon: Option<String>,
}

/// Tri-state representation of an optional registry value in [`ProtocolKeyBackup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapturedRegistryValue<'a> {
    /// Original registry value existed when captured.
    Present(&'a RegistryValueBackup),
    /// Original registry value was inspected and confirmed absent.
    Absent,
    /// Legacy backup omitted capture metadata; original value state is unknown.
    Unknown,
}

impl ProtocolKeyBackup {
    /// Returns the captured state of `shell\open\FriendlyAppName`.
    pub(crate) fn friendly_app_name_state(&self) -> CapturedRegistryValue<'_> {
        if let Some(ref value) = self.shell_open_friendly_app_name_value {
            CapturedRegistryValue::Present(value)
        } else if self.shell_open_friendly_app_name_captured {
            CapturedRegistryValue::Absent
        } else {
            CapturedRegistryValue::Unknown
        }
    }

    /// Returns the captured state of `Application\ApplicationName`.
    pub(crate) fn application_name_state(&self) -> CapturedRegistryValue<'_> {
        if let Some(ref value) = self.application_name_value {
            CapturedRegistryValue::Present(value)
        } else if self.application_name_captured {
            CapturedRegistryValue::Absent
        } else {
            CapturedRegistryValue::Unknown
        }
    }

    /// Returns whether the `Application` subkey pre-existed (`None` if legacy backup omitted it).
    pub(crate) fn application_key_existed_state(&self) -> Option<bool> {
        if self.application_key_existed {
            Some(true)
        } else if self.application_key_existed_captured {
            Some(false)
        } else {
            None
        }
    }
}

/// Snapshot of previous Windows HKCU protocol registrations captured before RoLauncher changes them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolBackup {
    pub keys: Vec<ProtocolKeyBackup>,
}

/// Outcome of restoring HKCU protocol registrations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProtocolRestoreOutcome {
    pub restored_protocols: Vec<String>,
    pub preserved_external_protocols: Vec<String>,
}

/// Validates an incoming `roblox-player:` or `roblox:` launch URI without logging secrets.
pub fn validate_protocol_uri(raw: &str) -> Result<Zeroizing<String>, String> {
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
    Ok(Zeroizing::new(trimmed.to_string()))
}

/// Storage abstraction over HKCU `Software\Classes` for transactional protocol testing and Win32 execution.
pub trait ProtocolRegistryStore: Send + Sync {
    fn key_exists(&self, subkey: &str) -> Result<bool, String>;
    fn read_value(
        &self,
        subkey: &str,
        value_name: &str,
    ) -> Result<Option<RegistryValueBackup>, String>;
    fn write_value(
        &self,
        subkey: &str,
        value_name: &str,
        value: &RegistryValueBackup,
    ) -> Result<(), String>;
    fn delete_value(&self, subkey: &str, value_name: &str) -> Result<(), String>;
    fn delete_tree(&self, subkey: &str) -> Result<(), String>;
    fn delete_key_if_empty(&self, subkey: &str) -> Result<(), String>;
    fn notify_associations_changed(&self) {}
}

#[cfg(windows)]
pub struct WindowsHkcuRegistry;

#[cfg(windows)]
impl ProtocolRegistryStore for WindowsHkcuRegistry {
    fn key_exists(&self, subkey: &str) -> Result<bool, String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
        };

        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc == ERROR_SUCCESS {
            unsafe {
                RegCloseKey(hkey);
            }
            Ok(true)
        } else if rc == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else {
            Err(format!("Registry open key '{subkey}' failed ({rc})."))
        }
    }

    fn read_value(
        &self,
        subkey: &str,
        value_name: &str,
    ) -> Result<Option<RegistryValueBackup>, String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
        };

        const RRF_NOEXPAND_FLAG: u32 = 0x1000_0000;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND_FLAG;
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
        let mut reg_type: u32 = 0;
        let mut size_bytes: u32 = 0;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                flags,
                &mut reg_type,
                std::ptr::null_mut(),
                &mut size_bytes,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!(
                "Registry query '{subkey}\\{value_name}' failed ({rc})."
            ));
        }
        if size_bytes > 16384 {
            return Err(format!(
                "Registry value '{subkey}\\{value_name}' exceeds size limit."
            ));
        }
        if size_bytes == 0 {
            return Ok(Some(RegistryValueBackup {
                reg_type: if reg_type == REG_EXPAND_SZ_TYPE {
                    REG_EXPAND_SZ_TYPE
                } else {
                    REG_SZ_TYPE
                },
                data: String::new(),
            }));
        }
        let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
        let rc2 = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                flags,
                &mut reg_type,
                buf.as_mut_ptr().cast(),
                &mut size_bytes,
            )
        };
        if rc2 == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc2 != ERROR_SUCCESS {
            return Err(format!(
                "Registry read '{subkey}\\{value_name}' failed ({rc2})."
            ));
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let data = String::from_utf16_lossy(&buf[..len]);
        Ok(Some(RegistryValueBackup {
            reg_type: if reg_type == REG_EXPAND_SZ_TYPE {
                REG_EXPAND_SZ_TYPE
            } else {
                REG_SZ_TYPE
            },
            data,
        }))
    }

    fn write_value(
        &self,
        subkey: &str,
        value_name: &str,
        value: &RegistryValueBackup,
    ) -> Result<(), String> {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
            RegCloseKey, RegCreateKeyExW, RegSetValueExW,
        };

        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
        let data_w: Vec<u16> = value.data.encode_utf16().chain(Some(0)).collect();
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
            return Err(format!("Registry create key '{subkey}' failed ({rc})."));
        }
        let reg_ty = if value.reg_type == REG_EXPAND_SZ_TYPE {
            REG_EXPAND_SZ
        } else {
            REG_SZ
        };
        let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                value_w.as_ptr(),
                0,
                reg_ty,
                data_w.as_ptr().cast(),
                byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if rc2 != ERROR_SUCCESS {
            return Err(format!(
                "Registry write '{subkey}\\{value_name}' failed ({rc2})."
            ));
        }
        Ok(())
    }

    fn delete_value(&self, subkey: &str, value_name: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        };

        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let value_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("Registry open key '{subkey}' failed ({rc})."));
        }
        let rc2 = unsafe { RegDeleteValueW(hkey, value_w.as_ptr()) };
        unsafe {
            RegCloseKey(hkey);
        }
        if rc2 != ERROR_SUCCESS && rc2 != ERROR_FILE_NOT_FOUND {
            return Err(format!(
                "Registry delete value '{subkey}\\{value_name}' failed ({rc2})."
            ));
        }
        Ok(())
    }

    fn delete_tree(&self, subkey: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
        if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("Registry delete tree '{subkey}' failed ({rc})."));
        }
        Ok(())
    }

    fn delete_key_if_empty(&self, subkey: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegCloseKey, RegDeleteKeyW, RegOpenKeyExW,
            RegQueryInfoKeyW,
        };

        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("Registry inspect key '{subkey}' failed ({rc})."));
        }
        let mut subkeys: u32 = 0;
        let mut values: u32 = 0;
        let rc_q = unsafe {
            RegQueryInfoKeyW(
                hkey,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut subkeys,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut values,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if rc_q != ERROR_SUCCESS {
            return Err(format!("Registry query key '{subkey}' failed ({rc_q})."));
        }
        if subkeys > 0 || values > 0 {
            return Ok(());
        }
        let rc_del = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
        if rc_del != ERROR_SUCCESS && rc_del != ERROR_FILE_NOT_FOUND {
            return Err(format!("Registry delete key '{subkey}' failed ({rc_del})."));
        }
        Ok(())
    }

    fn notify_associations_changed(&self) {
        use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED as i32,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }
}

fn read_verified_opt(
    store: &dyn ProtocolRegistryStore,
    subkey: &str,
    value_name: &str,
    expected: Option<&RegistryValueBackup>,
) -> Result<bool, String> {
    let actual = store.read_value(subkey, value_name)?;
    Ok(actual.as_ref() == expected)
}

/// Captures an exact snapshot of `roblox-player:` and `roblox:` HKCU keys without modifying the registry.
pub fn capture_protocol_backup_with(
    store: &dyn ProtocolRegistryStore,
    launcher_exe: &Path,
) -> Result<ProtocolBackup, String> {
    let exe_str = launcher_exe
        .to_str()
        .ok_or_else(|| "Invalid launcher executable path.".to_string())?;
    let command_value = format!("\"{exe_str}\" --protocol-launch \"%1\"");
    let mut keys = Vec::with_capacity(PROTOCOL_KEYS.len());

    for proto in PROTOCOL_KEYS {
        let base = format!("Software\\Classes\\{proto}");
        let icon_key = format!("{base}\\DefaultIcon");
        let app_key = format!("{base}\\Application");
        let shell_key = format!("{base}\\shell");
        let open_key = format!("{base}\\shell\\open");
        let cmd_key = format!("{base}\\shell\\open\\command");

        let existed = store.key_exists(&base)?;
        let default_icon_key_existed = existed && store.key_exists(&icon_key)?;
        let application_key_existed = existed && store.key_exists(&app_key)?;
        let shell_key_existed = existed && store.key_exists(&shell_key)?;
        let shell_open_key_existed = shell_key_existed && store.key_exists(&open_key)?;
        let shell_open_command_key_existed =
            shell_open_key_existed && store.key_exists(&cmd_key)?;

        let description_value = if existed {
            store.read_value(&base, "")?
        } else {
            None
        };
        let url_protocol_value = if existed {
            store.read_value(&base, "URL Protocol")?
        } else {
            None
        };
        let default_icon_value = if default_icon_key_existed {
            store.read_value(&icon_key, "")?
        } else {
            None
        };
        let command_value_prev = if shell_open_command_key_existed {
            store.read_value(&cmd_key, "")?
        } else {
            None
        };
        let shell_open_friendly_app_name_value = if shell_open_key_existed {
            store.read_value(&open_key, "FriendlyAppName")?
        } else {
            None
        };
        let application_name_value = if application_key_existed {
            store.read_value(&app_key, "ApplicationName")?
        } else {
            None
        };

        keys.push(ProtocolKeyBackup {
            protocol: (*proto).to_string(),
            existed,
            command: command_value_prev.as_ref().map(|v| v.data.clone()),
            default_icon: default_icon_value.as_ref().map(|v| v.data.clone()),
            description: description_value.as_ref().map(|v| v.data.clone()),
            exact_schema_v2: true,
            default_icon_key_existed,
            shell_key_existed,
            shell_open_key_existed,
            shell_open_command_key_existed,
            application_key_existed,
            application_key_existed_captured: true,
            description_value,
            url_protocol_value,
            default_icon_value,
            command_value: command_value_prev,
            shell_open_friendly_app_name_value,
            shell_open_friendly_app_name_captured: true,
            application_name_value,
            application_name_captured: true,
            registered_command: Some(command_value.clone()),
            registered_icon: Some(exe_str.to_string()),
        });
    }

    Ok(ProtocolBackup { keys })
}

/// Applies `roblox-player:` and `roblox:` registration transactionally using `backup` for rollback on partial failure.
pub fn apply_protocol_registration_with(
    store: &dyn ProtocolRegistryStore,
    backup: &ProtocolBackup,
    launcher_exe: &Path,
) -> Result<(), String> {
    let exe_str = launcher_exe
        .to_str()
        .ok_or_else(|| "Invalid launcher executable path.".to_string())?;
    let command_value = format!("\"{exe_str}\" --protocol-launch \"%1\"");

    let write_res = (|| -> Result<(), String> {
        for proto in PROTOCOL_KEYS {
            let base = format!("Software\\Classes\\{proto}");
            let writes = [
                (
                    base.clone(),
                    "",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: "URL: Roblox Protocol".to_string(),
                    },
                ),
                (
                    base.clone(),
                    "URL Protocol",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: String::new(),
                    },
                ),
                (
                    format!("{base}\\DefaultIcon"),
                    "",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: exe_str.to_string(),
                    },
                ),
                (
                    format!("{base}\\Application"),
                    "ApplicationName",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: PROTOCOL_FRIENDLY_APP_NAME.to_string(),
                    },
                ),
                (
                    format!("{base}\\shell\\open"),
                    "FriendlyAppName",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: PROTOCOL_FRIENDLY_APP_NAME.to_string(),
                    },
                ),
                (
                    format!("{base}\\shell\\open\\command"),
                    "",
                    RegistryValueBackup {
                        reg_type: REG_SZ_TYPE,
                        data: command_value.clone(),
                    },
                ),
            ];
            for (subkey, val_name, val) in writes {
                store.write_value(&subkey, val_name, &val)?;
                if !read_verified_opt(store, &subkey, val_name, Some(&val))? {
                    return Err(format!(
                        "Registry write verification mismatch for '{subkey}\\{val_name}'."
                    ));
                }
            }
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        return match restore_protocol_handler_with(store, backup, true) {
            Ok(_) => Err(err),
            Err(rb_err) => Err(format!(
                "{err}; rollback of partial protocol registration also failed: {rb_err}"
            )),
        };
    }
    let _ = store.write_value(
        APPLICATIONS_KEY,
        "FriendlyAppName",
        &RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: PROTOCOL_FRIENDLY_APP_NAME.to_string(),
        },
    );
    let exe_clean = exe_str.strip_prefix(r"\\?\").unwrap_or(exe_str);
    let _ = store.delete_value(MUI_CACHE_KEY, &format!("{exe_clean}.FriendlyAppName"));
    if exe_clean != exe_str {
        let _ = store.delete_value(MUI_CACHE_KEY, &format!("{exe_str}.FriendlyAppName"));
    }
    store.notify_associations_changed();
    Ok(())
}

fn legacy_or_exact_value(
    exact_schema_v2: bool,
    exact: &Option<RegistryValueBackup>,
    legacy: &Option<String>,
) -> Option<RegistryValueBackup> {
    if exact_schema_v2 {
        exact.clone()
    } else {
        legacy.as_ref().map(|s| RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: s.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestoreOwnershipCheck {
    MatchRegistered,
    MatchRegisteredOrPrior,
    ForceRollback,
}

/// Restores previous HKCU protocol registrations captured in `backup`, verifying restoration and
/// refusing to clobber newer external registrations unless `allow_partial_rollback` is set.
pub fn restore_protocol_handler_with(
    store: &dyn ProtocolRegistryStore,
    backup: &ProtocolBackup,
    allow_partial_rollback: bool,
) -> Result<ProtocolRestoreOutcome, String> {
    let ownership = if allow_partial_rollback {
        RestoreOwnershipCheck::ForceRollback
    } else {
        RestoreOwnershipCheck::MatchRegistered
    };
    restore_protocol_handler_checked_with(store, backup, ownership)
}

/// Restores HKCU protocol registrations during `Reapplying` crash recovery, permitting keys that
/// still hold either our registered command or the prior command before re-apply completed.
pub(crate) fn restore_protocol_handler_for_reapply_recovery_with(
    store: &dyn ProtocolRegistryStore,
    backup: &ProtocolBackup,
) -> Result<ProtocolRestoreOutcome, String> {
    restore_protocol_handler_checked_with(
        store,
        backup,
        RestoreOwnershipCheck::MatchRegisteredOrPrior,
    )
}

fn restore_protocol_handler_checked_with(
    store: &dyn ProtocolRegistryStore,
    backup: &ProtocolBackup,
    ownership: RestoreOwnershipCheck,
) -> Result<ProtocolRestoreOutcome, String> {
    let mut outcome = ProtocolRestoreOutcome::default();

    for entry in &backup.keys {
        if !PROTOCOL_KEYS.contains(&entry.protocol.as_str()) {
            continue;
        }
        let base = format!("Software\\Classes\\{}", entry.protocol);
        let icon_key = format!("{base}\\DefaultIcon");
        let app_key = format!("{base}\\Application");
        let shell_key = format!("{base}\\shell");
        let open_key = format!("{base}\\shell\\open");
        let cmd_key = format!("{base}\\shell\\open\\command");

        if ownership != RestoreOwnershipCheck::ForceRollback
            && (entry.registered_command.is_some()
                || ownership == RestoreOwnershipCheck::MatchRegisteredOrPrior)
        {
            let base_exists = store.key_exists(&base)?;
            let current_cmd = if base_exists && store.key_exists(&cmd_key)? {
                store.read_value(&cmd_key, "")?
            } else {
                None
            };
            let matches_registered = entry.registered_command.as_deref().is_some_and(|expected| {
                current_cmd
                    .as_ref()
                    .is_some_and(|cur| cur.data.trim().eq_ignore_ascii_case(expected.trim()))
            });
            let matches_prior = ownership == RestoreOwnershipCheck::MatchRegisteredOrPrior
                && if entry.existed {
                    legacy_or_exact_value(
                        entry.exact_schema_v2,
                        &entry.command_value,
                        &entry.command,
                    )
                    .is_some_and(|prior| {
                        current_cmd.as_ref().is_some_and(|cur| {
                            cur.data.trim().eq_ignore_ascii_case(prior.data.trim())
                        })
                    })
                } else {
                    current_cmd.is_none()
                };
            let matches_ours = if !base_exists && entry.existed {
                false
            } else if ownership == RestoreOwnershipCheck::MatchRegistered {
                matches_registered
            } else {
                matches_registered || matches_prior
            };
            if !matches_ours {
                outcome
                    .preserved_external_protocols
                    .push(entry.protocol.clone());
                continue;
            }
        }

        if !entry.existed {
            store.delete_tree(&base)?;
            if store.key_exists(&base)? {
                return Err(format!(
                    "Failed to remove temporary protocol registration '{base}'."
                ));
            }
            outcome.restored_protocols.push(entry.protocol.clone());
            continue;
        }

        let want_desc = legacy_or_exact_value(
            entry.exact_schema_v2,
            &entry.description_value,
            &entry.description,
        );
        let want_url = if entry.exact_schema_v2 {
            entry.url_protocol_value.clone()
        } else {
            // Pre-v2 backups did not record URL Protocol; preserve existing value if present.
            store.read_value(&base, "URL Protocol")?
        };
        let want_icon = legacy_or_exact_value(
            entry.exact_schema_v2,
            &entry.default_icon_value,
            &entry.default_icon,
        );
        let want_cmd =
            legacy_or_exact_value(entry.exact_schema_v2, &entry.command_value, &entry.command);

        if let Some(ref desc) = want_desc {
            store.write_value(&base, "", desc)?;
        } else if entry.exact_schema_v2 {
            store.delete_value(&base, "")?;
        }

        if let Some(ref url_proto) = want_url {
            store.write_value(&base, "URL Protocol", url_proto)?;
        } else if entry.exact_schema_v2 {
            store.delete_value(&base, "URL Protocol")?;
        }

        if let Some(ref icon) = want_icon {
            store.write_value(&icon_key, "", icon)?;
        } else if entry.exact_schema_v2 && store.key_exists(&icon_key)? {
            store.delete_value(&icon_key, "")?;
        }

        if let Some(ref cmd) = want_cmd {
            store.write_value(&cmd_key, "", cmd)?;
        } else if entry.exact_schema_v2 && store.key_exists(&cmd_key)? {
            store.delete_value(&cmd_key, "")?;
        }

        let friendly_state = entry.friendly_app_name_state();
        match friendly_state {
            CapturedRegistryValue::Present(friendly) => {
                store.write_value(&open_key, "FriendlyAppName", friendly)?;
            }
            CapturedRegistryValue::Absent => {
                if store.key_exists(&open_key)? {
                    store.delete_value(&open_key, "FriendlyAppName")?;
                }
            }
            CapturedRegistryValue::Unknown => {
                if store
                    .read_value(&open_key, "FriendlyAppName")?
                    .is_some_and(|v| v.data == PROTOCOL_FRIENDLY_APP_NAME)
                {
                    store.delete_value(&open_key, "FriendlyAppName")?;
                }
            }
        }

        let app_name_state = entry.application_name_state();
        match app_name_state {
            CapturedRegistryValue::Present(app_name) => {
                store.write_value(&app_key, "ApplicationName", app_name)?;
            }
            CapturedRegistryValue::Absent => {
                if store.key_exists(&app_key)? {
                    store.delete_value(&app_key, "ApplicationName")?;
                }
            }
            CapturedRegistryValue::Unknown => {
                if store
                    .read_value(&app_key, "ApplicationName")?
                    .is_some_and(|v| v.data == PROTOCOL_FRIENDLY_APP_NAME)
                {
                    store.delete_value(&app_key, "ApplicationName")?;
                }
            }
        }

        if entry.application_key_existed_state() == Some(false) {
            store.delete_key_if_empty(&app_key)?;
        }

        if entry.exact_schema_v2 {
            if !entry.default_icon_key_existed {
                store.delete_key_if_empty(&icon_key)?;
            }
            if !entry.shell_open_command_key_existed {
                store.delete_key_if_empty(&cmd_key)?;
            }
            if !entry.shell_open_key_existed {
                store.delete_key_if_empty(&open_key)?;
            }
            if !entry.shell_key_existed {
                store.delete_key_if_empty(&shell_key)?;
            }

            let friendly_verified = match friendly_state {
                CapturedRegistryValue::Present(v) => {
                    read_verified_opt(store, &open_key, "FriendlyAppName", Some(v))?
                }
                CapturedRegistryValue::Absent => {
                    !store.key_exists(&open_key)?
                        || read_verified_opt(store, &open_key, "FriendlyAppName", None)?
                }
                CapturedRegistryValue::Unknown => {
                    !store.key_exists(&open_key)?
                        || store
                            .read_value(&open_key, "FriendlyAppName")?
                            .is_none_or(|v| v.data != PROTOCOL_FRIENDLY_APP_NAME)
                }
            };
            let app_name_verified = match app_name_state {
                CapturedRegistryValue::Present(v) => {
                    read_verified_opt(store, &app_key, "ApplicationName", Some(v))?
                }
                CapturedRegistryValue::Absent => {
                    !store.key_exists(&app_key)?
                        || read_verified_opt(store, &app_key, "ApplicationName", None)?
                }
                CapturedRegistryValue::Unknown => {
                    !store.key_exists(&app_key)?
                        || store
                            .read_value(&app_key, "ApplicationName")?
                            .is_none_or(|v| v.data != PROTOCOL_FRIENDLY_APP_NAME)
                }
            };

            if !read_verified_opt(store, &base, "", want_desc.as_ref())?
                || !read_verified_opt(store, &base, "URL Protocol", want_url.as_ref())?
                || (store.key_exists(&icon_key)?
                    && !read_verified_opt(store, &icon_key, "", want_icon.as_ref())?)
                || (want_icon.is_some()
                    && !read_verified_opt(store, &icon_key, "", want_icon.as_ref())?)
                || (store.key_exists(&cmd_key)?
                    && !read_verified_opt(store, &cmd_key, "", want_cmd.as_ref())?)
                || (want_cmd.is_some()
                    && !read_verified_opt(store, &cmd_key, "", want_cmd.as_ref())?)
                || !friendly_verified
                || !app_name_verified
            {
                return Err(format!(
                    "Protocol restoration verification failed for '{}'.",
                    entry.protocol
                ));
            }
        }

        outcome.restored_protocols.push(entry.protocol.clone());
    }
    store.notify_associations_changed();
    Ok(outcome)
}

/// Registers `roblox-player:` and `roblox:` under HKCU to invoke `launcher_exe --protocol-launch "%1"`,
/// returning a backup of prior values so restoration is exact.
#[cfg(windows)]
pub fn register_protocol_handler(launcher_exe: &Path) -> Result<ProtocolBackup, String> {
    let store = WindowsHkcuRegistry;
    let backup = capture_protocol_backup_with(&store, launcher_exe)?;
    apply_protocol_registration_with(&store, &backup, launcher_exe)?;
    Ok(backup)
}

/// Restores previous HKCU protocol registrations captured in `backup`.
#[cfg(windows)]
pub fn restore_protocol_handler(backup: &ProtocolBackup) -> Result<(), String> {
    let store = WindowsHkcuRegistry;
    restore_protocol_handler_with(&store, backup, false).map(|_| ())
}

#[cfg(not(windows))]
pub fn register_protocol_handler(_launcher_exe: &Path) -> Result<ProtocolBackup, String> {
    Err("Windows protocol registration is only supported on Windows.".to_string())
}

#[cfg(not(windows))]
pub fn restore_protocol_handler(_backup: &ProtocolBackup) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemState {
        keys: BTreeMap<String, BTreeMap<String, RegistryValueBackup>>,
        fail_write_after: Option<usize>,
        fail_delete_value: bool,
        fail_delete_tree: bool,
        fail_read: bool,
    }

    /// In-memory HKCU registry double for deterministic P1-05 failure-injection tests.
    #[derive(Default)]
    pub struct MemoryProtocolRegistry {
        inner: Mutex<MemState>,
    }

    impl MemoryProtocolRegistry {
        fn norm(s: &str) -> String {
            s.replace('/', "\\").to_ascii_lowercase()
        }

        pub fn set_raw_value(&self, subkey: &str, value_name: &str, value: RegistryValueBackup) {
            let mut st = self.inner.lock().unwrap();
            st.keys
                .entry(Self::norm(subkey))
                .or_default()
                .insert(value_name.to_ascii_lowercase(), value);
        }

        pub fn ensure_empty_key(&self, subkey: &str) {
            let mut st = self.inner.lock().unwrap();
            st.keys.entry(Self::norm(subkey)).or_default();
        }

        pub fn remove_raw_tree(&self, subkey: &str) {
            let mut st = self.inner.lock().unwrap();
            let prefix = Self::norm(subkey);
            st.keys
                .retain(|k, _| k != &prefix && !k.starts_with(&format!("{prefix}\\")));
        }

        pub fn fail_next_write_after(&self, skip_writes: usize) {
            self.inner.lock().unwrap().fail_write_after = Some(skip_writes);
        }

        pub fn fail_next_delete_value(&self) {
            self.inner.lock().unwrap().fail_delete_value = true;
        }

        pub fn fail_next_delete_tree(&self) {
            self.inner.lock().unwrap().fail_delete_tree = true;
        }
    }

    impl ProtocolRegistryStore for MemoryProtocolRegistry {
        fn key_exists(&self, subkey: &str) -> Result<bool, String> {
            let st = self.inner.lock().unwrap();
            if st.fail_read {
                return Err("Injected registry read error".into());
            }
            let prefix = Self::norm(subkey);
            Ok(st
                .keys
                .keys()
                .any(|k| k == &prefix || k.starts_with(&format!("{prefix}\\"))))
        }

        fn read_value(
            &self,
            subkey: &str,
            value_name: &str,
        ) -> Result<Option<RegistryValueBackup>, String> {
            let st = self.inner.lock().unwrap();
            if st.fail_read {
                return Err("Injected registry read error".into());
            }
            Ok(st
                .keys
                .get(&Self::norm(subkey))
                .and_then(|vals| vals.get(&value_name.to_ascii_lowercase()))
                .cloned())
        }

        fn write_value(
            &self,
            subkey: &str,
            value_name: &str,
            value: &RegistryValueBackup,
        ) -> Result<(), String> {
            let mut st = self.inner.lock().unwrap();
            if let Some(left) = st.fail_write_after {
                if left == 0 {
                    st.fail_write_after = None;
                    return Err(format!(
                        "Injected registry write error at {subkey}\\{value_name}"
                    ));
                }
                st.fail_write_after = Some(left - 1);
            }
            // Ensure parent hierarchy keys exist like Windows Registry.
            let norm = Self::norm(subkey);
            let mut prefix = String::new();
            for part in norm.split('\\') {
                if !prefix.is_empty() {
                    prefix.push('\\');
                }
                prefix.push_str(part);
                st.keys.entry(prefix.clone()).or_default();
            }
            st.keys
                .entry(norm)
                .or_default()
                .insert(value_name.to_ascii_lowercase(), value.clone());
            Ok(())
        }

        fn delete_value(&self, subkey: &str, value_name: &str) -> Result<(), String> {
            let mut st = self.inner.lock().unwrap();
            if st.fail_delete_value {
                st.fail_delete_value = false;
                return Err(format!(
                    "Injected registry delete value error at {subkey}\\{value_name}"
                ));
            }
            if let Some(vals) = st.keys.get_mut(&Self::norm(subkey)) {
                vals.remove(&value_name.to_ascii_lowercase());
            }
            Ok(())
        }

        fn delete_tree(&self, subkey: &str) -> Result<(), String> {
            let mut st = self.inner.lock().unwrap();
            if st.fail_delete_tree {
                st.fail_delete_tree = false;
                return Err(format!("Injected registry delete tree error at {subkey}"));
            }
            let prefix = Self::norm(subkey);
            st.keys
                .retain(|k, _| k != &prefix && !k.starts_with(&format!("{prefix}\\")));
            Ok(())
        }

        fn delete_key_if_empty(&self, subkey: &str) -> Result<(), String> {
            let mut st = self.inner.lock().unwrap();
            let norm = Self::norm(subkey);
            let has_children = st.keys.keys().any(|k| k.starts_with(&format!("{norm}\\")));
            let has_values = st.keys.get(&norm).is_some_and(|v| !v.is_empty());
            if !has_children && !has_values {
                st.keys.remove(&norm);
            }
            Ok(())
        }
    }
}
