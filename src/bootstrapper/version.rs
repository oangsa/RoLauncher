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
                "Roblox version discrepancy: official metadata reports {} but Managed has {installed}. No downgrade was applied.",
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
