//! Atomic staged deployment, official installation migration, and version promotion.

use super::distribution::{
    DistributionEndpoints, fetch_client_version, fetch_package_manifest_raw, probe_best_mirror,
};
use super::download::{DownloadProgressSink, download_packages};
use super::installation::{
    APP_SETTINGS_XML, BootstrapperInstallState, ManagedLayout, PendingInstallTransaction,
    cleanup_obsolete_versions, is_version_executable_in_use,
};
use super::integrity::{AuthenticodePolicy, free_disk_space_bytes, verify_installation_files};
use super::manifest::{PackageEntry, package_target_subdir, parse_manifest};
use super::packages::extract_zip_package;
use super::recovery::recover_interrupted_installs;
use super::version::ClientVersionInfo;
use super::{BootstrapperPhase, BootstrapperProgress};
use crate::roblox_install::{discover_default_installations, is_reparse_or_symlink};
use chrono::Utc;
use reqwest::Client;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Progress sink bridging download tasks into shared `BootstrapperProgress`.
struct SharedProgressSink {
    progress: Arc<Mutex<BootstrapperProgress>>,
    downloaded: AtomicU64,
    packages_done: AtomicU64,
}

impl DownloadProgressSink for SharedProgressSink {
    fn on_bytes(&self, delta: u64) {
        let total_dl = self.downloaded.fetch_add(delta, Ordering::Relaxed) + delta;
        if let Ok(mut p) = self.progress.lock() {
            p.bytes_downloaded = total_dl.min(p.total_bytes.max(total_dl));
            p.updated_at = Utc::now();
        }
    }

    fn on_package_start(&self, package_name: &str) {
        if let Ok(mut p) = self.progress.lock() {
            p.current_package = Some(package_name.to_string());
            p.updated_at = Utc::now();
        }
    }

    fn on_package_done(&self, _package_name: &str) {
        let done = self.packages_done.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut p) = self.progress.lock() {
            p.packages_done = done as usize;
            p.updated_at = Utc::now();
        }
    }
}

fn set_progress(
    progress: &Arc<Mutex<BootstrapperProgress>>,
    phase: BootstrapperPhase,
    message: impl Into<String>,
    cancellable: bool,
) {
    if let Ok(mut p) = progress.lock() {
        p.phase = phase;
        p.message = message.into();
        p.cancellable = cancellable;
        p.error = None;
        p.updated_at = Utc::now();
    }
}

/// Executes a full staged install, update, or repair for `target_info` into `data_dir`.
#[allow(clippy::too_many_arguments)]
pub async fn deploy_version(
    data_dir: &Path,
    http: &Client,
    endpoints: &DistributionEndpoints,
    target_info: &ClientVersionInfo,
    channel: &str,
    concurrency: usize,
    prefer_official_migration: bool,
    official_versions_root: Option<&Path>,
    official_downloads_dir: Option<&Path>,
    auth_policy: AuthenticodePolicy,
    cancel: &Arc<AtomicBool>,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<BootstrapperInstallState, String> {
    target_info.validate()?;
    let layout = ManagedLayout::from_data_dir(data_dir);
    layout.ensure_dirs()?;
    let _ = recover_interrupted_installs(data_dir);

    let mut state = layout.load_state()?;
    let target_guid = target_info.client_version_upload.clone();
    let target_dir = layout.version_dir(&target_guid);

    // Refuse to replace files of an active running Roblox process in the same version folder.
    if target_dir.is_dir() && is_version_executable_in_use(&target_dir) {
        return Err(
            "Close running Roblox instances using this version before repairing or reinstalling it."
                .to_string(),
        );
    }

    let op_id = Uuid::new_v4().to_string();
    let staging_name = format!("{target_guid}.{op_id}");
    let staging_dir = layout.staging_dir.join(&staging_name);
    if staging_dir.exists() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    std::fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Unable to create staging directory: {e}"))?;

    struct StagingCleanup<'a>(&'a Path);
    impl Drop for StagingCleanup<'_> {
        fn drop(&mut self) {
            if self.0.exists() {
                let _ = std::fs::remove_dir_all(self.0);
            }
        }
    }
    let _staging_guard = StagingCleanup(&staging_dir);

    if cancel.load(Ordering::Acquire) {
        return Err("Operation cancelled.".to_string());
    }

    // Attempt safe official migration first when requested and the exact GUID is locally present & signed.
    if prefer_official_migration
        && let Some(off_root) = official_versions_root
        && try_stage_from_official(
            off_root,
            &target_guid,
            &staging_dir,
            auth_policy,
            cancel,
            progress,
        )?
    {
        return finalize_and_promote(
            &layout,
            &mut state,
            target_info,
            channel,
            &op_id,
            &staging_name,
            &staging_dir,
            BTreeMap::new(),
            auth_policy,
            progress,
        );
    }

    set_progress(
        progress,
        BootstrapperPhase::ResolvingVersion,
        format!("Resolving package manifest for {}…", target_info.version),
        true,
    );
    let mirror = probe_best_mirror(http, endpoints).await?;
    let manifest_raw = fetch_package_manifest_raw(
        http,
        &mirror,
        &target_guid,
        endpoints.allow_insecure_test_http,
    )
    .await?;
    let all_packages = parse_manifest(&manifest_raw)?;
    let packages: Vec<PackageEntry> = all_packages
        .into_iter()
        .filter(|p| !p.is_webview2_installer())
        .collect();

    set_progress(
        progress,
        BootstrapperPhase::CheckingDiskSpace,
        "Checking available disk space…",
        true,
    );
    verify_disk_space(&layout, &packages)?;

    let total_packed: u64 = packages.iter().map(|p| p.packed_size).sum();
    if let Ok(mut p) = progress.lock() {
        p.phase = BootstrapperPhase::Downloading;
        p.message = format!(
            "Downloading Roblox {} ({} packages)…",
            target_info.version,
            packages.len()
        );
        p.bytes_downloaded = 0;
        p.total_bytes = total_packed;
        p.packages_done = 0;
        p.packages_total = packages.len();
        p.current_package = None;
        p.cancellable = true;
        p.updated_at = Utc::now();
    }

    let sink: Arc<dyn DownloadProgressSink> = Arc::new(SharedProgressSink {
        progress: progress.clone(),
        downloaded: AtomicU64::new(0),
        packages_done: AtomicU64::new(0),
    });

    download_packages(
        http,
        &mirror,
        &target_guid,
        &packages,
        &layout.downloads_dir,
        official_downloads_dir,
        concurrency,
        endpoints.allow_insecure_test_http,
        cancel,
        &sink,
    )
    .await?;

    if cancel.load(Ordering::Acquire) {
        return Err("Operation cancelled.".to_string());
    }

    // Extract verified packages into staging directory.
    if let Ok(mut p) = progress.lock() {
        p.phase = BootstrapperPhase::Extracting;
        p.message = "Extracting official Roblox packages…".to_string();
        p.packages_done = 0;
        p.packages_total = packages.len();
        p.cancellable = true;
        p.updated_at = Utc::now();
    }

    for (idx, pkg) in packages.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Operation cancelled.".to_string());
        }
        let Some(rel_subdir) = package_target_subdir(&pkg.name) else {
            continue;
        };
        if let Ok(mut p) = progress.lock() {
            p.current_package = Some(pkg.name.clone());
            p.packages_done = idx;
            p.updated_at = Utc::now();
        }
        let zip_path = layout.downloads_dir.join(&pkg.signature_md5);
        let extract_dest = if rel_subdir.is_empty() {
            staging_dir.clone()
        } else {
            staging_dir.join(rel_subdir)
        };
        extract_zip_package(&zip_path, &extract_dest, cancel)?;
    }

    // Write stock AppSettings.xml alongside RobloxPlayerBeta.exe.
    std::fs::write(staging_dir.join("AppSettings.xml"), APP_SETTINGS_XML)
        .map_err(|e| format!("Unable to write AppSettings.xml: {e}"))?;

    let pkg_hashes = packages
        .into_iter()
        .map(|p| (p.name, p.signature_md5))
        .collect();

    finalize_and_promote(
        &layout,
        &mut state,
        target_info,
        channel,
        &op_id,
        &staging_name,
        &staging_dir,
        pkg_hashes,
        auth_policy,
        progress,
    )
}

pub(crate) fn check_disk_space_against(
    required: u64,
    available: Option<u64>,
) -> Result<(), String> {
    if let Some(free) = available
        && free < required
    {
        return Err(format!(
            "Insufficient free disk space ({} MiB available, {} MiB required).",
            free / (1024 * 1024),
            required.div_ceil(1024 * 1024)
        ));
    }
    Ok(())
}

fn verify_disk_space(layout: &ManagedLayout, packages: &[PackageEntry]) -> Result<(), String> {
    let mut required: u64 = 0;
    for pkg in packages {
        let cached = layout.downloads_dir.join(&pkg.signature_md5);
        if !cached.is_file() {
            required = required.saturating_add(pkg.packed_size);
        }
        required = required.saturating_add(pkg.unpacked_size);
    }
    // Add 32 MiB safety headroom for state, staging metadata, and filesystem alignment.
    required = required.saturating_add(32 * 1024 * 1024);

    check_disk_space_against(required, free_disk_space_bytes(&layout.root))
}

fn try_stage_from_official(
    official_versions_root: &Path,
    target_guid: &str,
    staging_dir: &Path,
    auth_policy: AuthenticodePolicy,
    cancel: &AtomicBool,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<bool, String> {
    let source_dir = official_versions_root.join(target_guid);
    if !source_dir.is_dir() || is_reparse_or_symlink(&source_dir) {
        return Ok(false);
    }

    set_progress(
        progress,
        BootstrapperPhase::Verifying,
        "Verifying official Roblox installation for import…",
        true,
    );
    let report = verify_installation_files(&source_dir, auth_policy);
    if !report.healthy {
        return Ok(false);
    }

    set_progress(
        progress,
        BootstrapperPhase::Extracting,
        "Importing verified official Roblox files…",
        true,
    );
    copy_dir_recursive_safe(&source_dir, staging_dir, cancel)?;
    Ok(true)
}

fn copy_dir_recursive_safe(src: &Path, dst: &Path, cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Operation cancelled.".to_string());
    }
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("Unable to create directory '{}': {e}", dst.display()))?;
    for entry in
        std::fs::read_dir(src).map_err(|e| format!("Unable to read '{}': {e}", src.display()))?
    {
        if cancel.load(Ordering::Acquire) {
            return Err("Operation cancelled.".to_string());
        }
        let entry = entry.map_err(|e| format!("Directory iteration error: {e}"))?;
        let src_path = entry.path();
        if is_reparse_or_symlink(&src_path) {
            continue;
        }
        let name = entry.file_name();
        // Never import ClientSettings overrides when importing binaries cleanly.
        if name
            .to_string_lossy()
            .eq_ignore_ascii_case("ClientSettings")
        {
            continue;
        }
        let dst_path = dst.join(&name);
        if src_path.is_dir() {
            copy_dir_recursive_safe(&src_path, &dst_path, cancel)?;
        } else if src_path.is_file() {
            std::fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed copying '{}' to '{}': {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finalize_and_promote(
    layout: &ManagedLayout,
    state: &mut BootstrapperInstallState,
    target_info: &ClientVersionInfo,
    channel: &str,
    op_id: &str,
    staging_name: &str,
    staging_dir: &Path,
    package_hashes: BTreeMap<String, String>,
    auth_policy: AuthenticodePolicy,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<BootstrapperInstallState, String> {
    set_progress(
        progress,
        BootstrapperPhase::Verifying,
        "Verifying installation integrity and publisher signatures…",
        false,
    );
    let report = verify_installation_files(staging_dir, auth_policy);
    if !report.healthy {
        return Err(report.summary);
    }

    set_progress(
        progress,
        BootstrapperPhase::Finalizing,
        "Activating managed Roblox installation…",
        false,
    );

    let target_guid = &target_info.client_version_upload;
    let target_dir = layout.version_dir(target_guid);
    let backup_name = target_dir
        .exists()
        .then(|| format!("{target_guid}.old.{op_id}"));
    let backup_dir = backup_name.as_ref().map(|n| layout.versions_dir.join(n));

    state.pending_transaction = Some(PendingInstallTransaction {
        operation_id: op_id.to_string(),
        target_version_guid: target_guid.clone(),
        staging_dir_name: staging_name.to_string(),
        previous_backup_dir_name: backup_name.clone(),
        started_at: Utc::now(),
    });
    layout.save_state(state)?;

    if let Some(ref bkp) = backup_dir {
        std::fs::rename(&target_dir, bkp).map_err(|e| {
            format!("Unable to prepare existing version folder for replacement: {e}")
        })?;
    }

    if let Err(err) = std::fs::rename(staging_dir, &target_dir) {
        // Roll back the previous folder if promotion failed.
        if let Some(ref bkp) = backup_dir
            && bkp.exists()
            && !target_dir.exists()
        {
            let _ = std::fs::rename(bkp, &target_dir);
        }
        state.pending_transaction = None;
        let _ = layout.save_state(state);
        return Err(format!(
            "Unable to promote staged Roblox installation: {err}"
        ));
    }

    if let Some(ref bkp) = backup_dir
        && bkp.exists()
    {
        let _ = std::fs::remove_dir_all(bkp);
    }

    let previous_active = state
        .active_version_guid
        .clone()
        .filter(|prev| prev != target_guid);

    state.previous_version_guid = previous_active;
    state.active_version_guid = Some(target_guid.clone());
    state.active_client_version = Some(target_info.version.clone());
    state.channel = channel.to_string();
    if !package_hashes.is_empty() {
        state.package_hashes = package_hashes;
    }
    state.pending_transaction = None;
    state.last_verified_at = Some(Utc::now());
    state.last_checked_at = Some(Utc::now());
    state.latest_remote_version = Some(target_info.version.clone());
    state.latest_remote_guid = Some(target_guid.clone());
    layout.save_state(state)?;

    // Clean up obsolete versions only when no running process locks them.
    let mut keep = BTreeSet::new();
    keep.insert(target_guid.clone());
    let _ = cleanup_obsolete_versions(&layout.versions_dir, &keep);

    Ok(state.clone())
}

/// Resolves the latest official `ClientVersionInfo` and checks whether official local files match it.
pub async fn resolve_latest_and_official_paths(
    http: &Client,
    endpoints: &DistributionEndpoints,
    channel: &str,
) -> Result<(ClientVersionInfo, Option<PathBuf>, Option<PathBuf>), String> {
    let info = fetch_client_version(http, endpoints, channel).await?;
    let official_root = std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join("Roblox").join("Versions"))
        .filter(|p| p.is_dir());
    let official_dl = std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join("Roblox").join("Downloads"))
        .filter(|p| p.is_dir());
    let _ = discover_default_installations();
    Ok((info, official_root, official_dl))
}
