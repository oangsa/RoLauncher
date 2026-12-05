//! Startup recovery for interrupted installations, orphaned staging folders, and backup swaps.

use super::installation::ManagedLayout;
use super::integrity::{AuthenticodePolicy, verify_installation_files};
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
    let layout = ManagedLayout::from_data_dir(data_dir);
    if !layout.root.is_dir() || is_reparse_or_symlink(&layout.root) {
        return Ok(RecoveryOutcome::default());
    }

    let mut state = layout.load_state()?;
    let mut outcome = RecoveryOutcome::default();

    if let Some(pending) = state.pending_transaction.take() {
        outcome.cleared_pending_marker = true;
        if let Some(backup_name) = &pending.previous_backup_dir_name {
            let backup_dir = layout.versions_dir.join(backup_name);
            let target_dir = layout.versions_dir.join(&pending.target_version_guid);
            if backup_dir.is_dir() && !is_reparse_or_symlink(&backup_dir) {
                let target_healthy = target_dir.is_dir()
                    && verify_installation_files(&target_dir, AuthenticodePolicy::NativeWindows)
                        .healthy;
                if target_healthy {
                    let _ = std::fs::remove_dir_all(&backup_dir);
                } else {
                    if target_dir.is_dir() {
                        let _ = std::fs::remove_dir_all(&target_dir);
                    }
                    if std::fs::rename(&backup_dir, &target_dir).is_ok() {
                        outcome.rolled_back_previous = true;
                    }
                }
            }
        }
        let _ = layout.save_state(&state);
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
