//! Official Roblox WindowsPlayer version resolution and semantic/numeric version comparison.

use super::error::{BootstrapperError, ErrorKind};
use crate::roblox_install::valid_version_dir_name;
use serde::{Deserialize, Serialize};

/// Response returned by Roblox `clientsettingscdn.roblox.com/v2/client-version/WindowsPlayer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientVersionInfo {
    pub version: String,
    pub client_version_upload: String,
    #[serde(default)]
    pub bootstrapper_version: String,
}

impl ClientVersionInfo {
    /// Validates that `version` and `client_version_upload` are safe, well-formed Roblox identifiers.
    pub fn validate(&self) -> Result<(), String> {
        let ver = self.version.trim();
        if ver.is_empty()
            || ver.len() > 64
            || !ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || parse_numeric_version(ver).is_none()
        {
            return Err(format!("Invalid Roblox client version string '{ver}'."));
        }
        let guid = self.client_version_upload.trim();
        if !valid_version_dir_name(guid) {
            return Err(format!("Invalid Roblox version GUID '{guid}'."));
        }
        Ok(())
    }
}

/// Parses a dotted numeric Roblox version such as `0.749.0.7491426` into a 4-part tuple.
pub fn parse_numeric_version(raw: &str) -> Option<(u64, u64, u64, u64)> {
    let mut parts = raw.trim().split('.');
    let p0 = parts.next()?.parse::<u64>().ok()?;
    let p1 = parts.next()?.parse::<u64>().ok()?;
    let p2 = parts.next()?.parse::<u64>().ok()?;
    let p3 = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((p0, p1, p2, p3))
}

/// Compares two dotted numeric Roblox version strings if both parse cleanly.
pub fn compare_numeric_versions(local: &str, remote: &str) -> Option<std::cmp::Ordering> {
    Some(parse_numeric_version(local)?.cmp(&parse_numeric_version(remote)?))
}

#[cfg(windows)]
pub(crate) fn player_product_version(path: &std::path::Path) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: The path is NUL-terminated, and the optional legacy handle is unused.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: The output allocation has exactly the byte count passed to Windows.
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let query = |key: &str| {
        let key: Vec<_> = key.encode_utf16().chain([0]).collect();
        let mut address: *mut c_void = null_mut();
        let mut length = 0;
        // SAFETY: All buffers are live and the query string is NUL-terminated.
        let ok = unsafe {
            VerQueryValueW(
                data.as_ptr().cast(),
                key.as_ptr(),
                &mut address,
                &mut length,
            )
        };
        let offset = (address as usize).checked_sub(data.as_ptr() as usize)?;
        (ok != 0 && offset < data.len()).then_some((offset, length as usize))
    };
    let (offset, bytes) = query(r"\VarFileInfo\Translation")?;
    let translation = data.get(offset..offset.checked_add(bytes)?)?;
    for locale in translation.as_chunks::<4>().0 {
        let language = u16::from_le_bytes([locale[0], locale[1]]);
        let code_page = u16::from_le_bytes([locale[2], locale[3]]);
        let key = format!(r"\StringFileInfo\{language:04x}{code_page:04x}\ProductVersion");
        let Some((offset, units)) = query(&key) else {
            continue;
        };
        let text = data.get(offset..offset.checked_add(units.checked_mul(2)?)?)?;
        let decoded: Vec<u16> = text
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        let raw = String::from_utf16(&decoded).ok()?;
        // Roblox's textual resource preserves the full build number, unlike VS_FIXEDFILEINFO.
        let normalized = raw.split(',').map(str::trim).collect::<Vec<_>>().join(".");
        if parse_numeric_version(&normalized).is_some() {
            return Some(normalized);
        }
    }
    None
}

pub(crate) fn reject_downgrade(
    installed: Option<&str>,
    remote: &ClientVersionInfo,
) -> Result<(), BootstrapperError> {
    if let Some(installed) = installed
        && compare_numeric_versions(installed, &remote.version) == Some(std::cmp::Ordering::Greater)
    {
        return Err(BootstrapperError::new(
            ErrorKind::Configuration,
            format!(
                "Roblox version discrepancy: official metadata reports {} but the selected installation has {installed}. No downgrade was applied.",
                remote.version
            ),
        ));
    }
    Ok(())
}

/// Outcome of comparing the managed installation against the latest remote version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub local_version_guid: Option<String>,
    pub local_client_version: Option<String>,
    pub remote_version_guid: String,
    pub remote_client_version: String,
    pub update_available: bool,
}
