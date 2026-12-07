//! Managed Roblox installation health inspection and repair helpers.

use super::InstallHealth;
use super::installation::ManagedLayout;
use super::integrity::{AuthenticodePolicy, IntegrityReport, verify_installation_files};
use std::path::Path;

/// Inspects the current managed installation on disk without hitting the network.
pub fn inspect_managed_health(
    data_dir: &Path,
    auth: AuthenticodePolicy,
) -> (InstallHealth, Option<IntegrityReport>) {
    let layout = ManagedLayout::from_data_dir(data_dir);
    let Ok(state) = layout.load_state() else {
        return (InstallHealth::Error, None);
    };
    if let Some(pending) = &state.pending_transaction {
        let summary = match &pending.last_error {
            Some(err) => format!(
                "Interrupted installation transaction ({}) requires recovery: {err}",
                pending.target_version_guid
            ),
            None => format!(
                "Interrupted installation transaction ({}) is pending recovery.",
                pending.target_version_guid
            ),
        };
        return (
            InstallHealth::Error,
            Some(IntegrityReport {
                healthy: false,
                summary,
                ..Default::default()
            }),
        );
    }
    let Some(active_guid) = state.active_version_guid.as_deref() else {
        return (InstallHealth::NotInstalled, None);
    };
    let ver_dir = layout.version_dir(active_guid);
    let report = verify_installation_files(&ver_dir, auth);
    if !report.healthy {
        return (InstallHealth::RepairNeeded, Some(report));
    }
    if let Some(remote_guid) = state.latest_remote_guid.as_deref()
        && remote_guid != active_guid
    {
        return (InstallHealth::UpdateAvailable, Some(report));
    }
    (InstallHealth::Healthy, Some(report))
}
