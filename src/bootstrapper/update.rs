//! Roblox update checking and version comparison against the managed installation.

use super::distribution::{DistributionEndpoints, fetch_client_version};
use super::installation::ManagedLayout;
use super::version::{UpdateCheckResult, reject_downgrade};
use chrono::Utc;
use reqwest::Client;
use std::path::Path;

/// Queries Roblox endpoints for the latest `WindowsPlayer` version and updates `state.json` metadata.
pub async fn check_for_updates(
    data_dir: &Path,
    http: &Client,
    endpoints: &DistributionEndpoints,
    channel: &str,
) -> Result<UpdateCheckResult, String> {
    let layout = ManagedLayout::from_data_dir(data_dir);
    let mut state = layout.load_state()?;
    let info = fetch_client_version(http, endpoints, channel).await?;
    reject_downgrade(state.active_client_version.as_deref(), &info)?;

    state.last_checked_at = Some(Utc::now());
    state.latest_remote_version = Some(info.version.clone());
    state.latest_remote_guid = Some(info.client_version_upload.clone());
    let _ = layout.save_state(&state);

    let update_available =
        state.active_version_guid.as_deref() != Some(info.client_version_upload.as_str());

    Ok(UpdateCheckResult {
        local_version_guid: state.active_version_guid,
        local_client_version: state.active_client_version,
        remote_version_guid: info.client_version_upload,
        remote_client_version: info.version,
        update_available,
    })
}
