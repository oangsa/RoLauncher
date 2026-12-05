//! Startup recovery for interrupted installations, orphaned staging folders, and backup swaps.

use super::installation::{
    InstallTransactionStage, ManagedLayout, remove_uncommitted_target_dir,
    rename_backup_for_rollback,
};
use super::integrity::AuthenticodePolicy;
use crate::roblox_install::is_reparse_or_symlink;
use std::path::Path;

/// Summary of startup or pre-operation recovery actions performed on `<data_dir>/roblox`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub rolled_back_previous: bool,
    pub removed_staging_entries: usize,
    pub removed_partial_downloads: usize,
    pub cleared_pending_marker: bool,
}

/// Cleans up interrupted staging artifacts and restores any `.old.*` backup if a swap crashed mid-flight.
pub fn recover_interrupted_installs(data_dir: &Path) -> Result<RecoveryOutcome, String> {
    recover_interrupted_installs_with_policy(data_dir, AuthenticodePolicy::NativeWindows)
}

/// Durable recovery with explicit Authenticode policy (allowing deterministic failure-injection tests).
pub fn recover_interrupted_installs_with_policy(
    data_dir: &Path,
    _auth: AuthenticodePolicy,
) -> Result<RecoveryOutcome, String> {
    let layout = ManagedLayout::from_data_dir(data_dir);
    if is_reparse_or_symlink(&layout.root) {
        return Err("Managed Roblox folder is a symbolic link or reparse point.".to_string());
    }
    if !layout.root.is_dir() {
        return Ok(RecoveryOutcome::default());
    }

    let mut state = layout.load_state()?;
    let mut outcome = RecoveryOutcome::default();

    if let Some(mut pending) = state.pending_transaction.clone() {
        let target_dir = layout.versions_dir.join(&pending.target_version_guid);
        if is_reparse_or_symlink(&target_dir) {
            let msg = format!(
                "Target version directory '{}' is a symbolic link or reparse point.",
                pending.target_version_guid
            );
            pending.stage = InstallTransactionStage::RollbackFailed;
            pending.last_error = Some(msg.clone());
            state.pending_transaction = Some(pending);
            let _ = layout.save_state(&state);
            return Err(msg);
        }

        if let Some(backup_name) = pending.previous_backup_dir_name.as_deref() {
            let backup_dir = layout.versions_dir.join(backup_name);
            if is_reparse_or_symlink(&backup_dir) {
                let msg = format!(
                    "Backup version directory '{backup_name}' is a symbolic link or reparse point."
                );
                pending.stage = InstallTransactionStage::RollbackFailed;
                pending.last_error = Some(msg.clone());
                state.pending_transaction = Some(pending);
                let _ = layout.save_state(&state);
                return Err(msg);
            }

            if backup_dir.is_dir() {
                if target_dir.exists()
                    && let Err(err) = remove_uncommitted_target_dir(&target_dir)
                {
                    let msg = format!(
                        "Unable to remove uncommitted installation '{}' during recovery: {err}",
                        pending.target_version_guid
                    );
                    pending.stage = InstallTransactionStage::RollbackFailed;
                    pending.last_error = Some(msg.clone());
                    state.pending_transaction = Some(pending);
                    let _ = layout.save_state(&state);
                    return Err(msg);
                }
                if let Err(err) = rename_backup_for_rollback(&backup_dir, &target_dir) {
                    let msg = format!(
                        "Unable to restore previous installation from '{backup_name}': {err}"
                    );
                    pending.stage = InstallTransactionStage::RollbackFailed;
                    pending.last_error = Some(msg.clone());
                    state.pending_transaction = Some(pending);
                    let _ = layout.save_state(&state);
                    return Err(msg);
                }
                outcome.rolled_back_previous = true;
            } else if !target_dir.is_dir() {
                let msg = format!(
                    "Unresolved installation transaction for '{}': both target and backup '{backup_name}' are missing.",
                    pending.target_version_guid
                );
                pending.stage = InstallTransactionStage::RollbackFailed;
                pending.last_error = Some(msg.clone());
                state.pending_transaction = Some(pending);
                let _ = layout.save_state(&state);
                return Err(msg);
            }
        } else if target_dir.exists()
            && state.active_version_guid.as_deref() != Some(pending.target_version_guid.as_str())
            && let Err(err) = remove_uncommitted_target_dir(&target_dir)
        {
            let msg = format!(
                "Unable to remove uncommitted installation '{}' during recovery: {err}",
                pending.target_version_guid
            );
            pending.stage = InstallTransactionStage::RollbackFailed;
            pending.last_error = Some(msg.clone());
            state.pending_transaction = Some(pending);
            let _ = layout.save_state(&state);
            return Err(msg);
        }

        state.pending_transaction = None;
        layout.save_state(&state)?;
        outcome.cleared_pending_marker = true;
    }

    // Remove any orphaned staging directories left by crashed or cancelled operations.
    if layout.staging_dir.is_dir()
        && !is_reparse_or_symlink(&layout.staging_dir)
        && let Ok(entries) = std::fs::read_dir(&layout.staging_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_reparse_or_symlink(&path) {
                continue;
            }
            let ok = if path.is_dir() {
                std::fs::remove_dir_all(&path).is_ok()
            } else {
                std::fs::remove_file(&path).is_ok()
            };
            if ok {
                outcome.removed_staging_entries += 1;
            }
        }
    }

    // Remove any incomplete `.part.*` download files.
    if layout.downloads_dir.is_dir()
        && !is_reparse_or_symlink(&layout.downloads_dir)
        && let Ok(entries) = std::fs::read_dir(&layout.downloads_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_reparse_or_symlink(&path) || !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".part.") && std::fs::remove_file(&path).is_ok() {
                outcome.removed_partial_downloads += 1;
            }
        }
    }

    Ok(outcome)
}
