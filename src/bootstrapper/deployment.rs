//! Atomic staged deployment, official installation migration, and version promotion.

use super::distribution::{
    DistributionEndpoints, fetch_client_version, fetch_package_manifest_raw, probe_best_mirror,
};
use super::download::{DownloadProgressSink, download_packages};
use super::error::{BootstrapperError, ErrorKind};
use super::installation::{
    APP_SETTINGS_XML, BootstrapperInstallState, InstallTransactionStage, ManagedLayout,
    PendingInstallTransaction, cleanup_obsolete_versions, is_version_executable_in_use,
    remove_uncommitted_target_dir, rename_backup_for_rollback, rename_stage_for_promote,
};
use super::integrity::{
    AuthenticodePolicy, free_disk_space_bytes, md5_file, verify_installation_files,
};
use super::manifest::{PackageEntry, package_target_subdir, parse_manifest};
use super::packages::{crc32_file, extract_zip_package, inspect_zip_package_entries};
use super::recovery::recover_interrupted_installs_with_policy;
use super::version::{ClientVersionInfo, reject_downgrade};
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
    deploy_version_with_pins(
        data_dir,
        http,
        endpoints,
        target_info,
        channel,
        concurrency,
        prefer_official_migration,
        official_versions_root,
        official_downloads_dir,
        &BTreeSet::new(),
        auth_policy,
        cancel,
        progress,
    )
    .await
    .map_err(Into::into)
}

/// Executes a full staged install, update, or repair for `target_info` while preserving any
/// `pinned_versions` referenced by outstanding launch requests.
#[allow(clippy::too_many_arguments)]
pub async fn deploy_version_with_pins(
    data_dir: &Path,
    http: &Client,
    endpoints: &DistributionEndpoints,
    target_info: &ClientVersionInfo,
    channel: &str,
    concurrency: usize,
    prefer_official_migration: bool,
    official_versions_root: Option<&Path>,
    official_downloads_dir: Option<&Path>,
    pinned_versions: &BTreeSet<String>,
    auth_policy: AuthenticodePolicy,
    cancel: &Arc<AtomicBool>,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<BootstrapperInstallState, BootstrapperError> {
    target_info
        .validate()
        .map_err(|error| BootstrapperError::new(ErrorKind::Compatibility, error))?;
    let layout = ManagedLayout::from_data_dir(data_dir);
    layout.ensure_dirs()?;
    recover_interrupted_installs_with_policy(data_dir, auth_policy)?;

    let mut state = layout.load_state()?;
    reject_downgrade(state.active_client_version.as_deref(), target_info)?;
    let target_guid = target_info.client_version_upload.clone();
    let target_dir = layout.version_dir(&target_guid);

    // Refuse to replace files of an active running or launch-pinned Roblox version folder.
    if pinned_versions.contains(&target_guid)
        || (target_dir.is_dir() && is_version_executable_in_use(&target_dir))
    {
        return Err(BootstrapperError::new(
            ErrorKind::Contention,
            "Close running or launching Roblox instances using this version before repairing or reinstalling it.",
        ));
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
        return Err(BootstrapperError::cancelled());
    }

    // Always resolve the authoritative official package manifest before staging or migrating.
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
    let all_packages = parse_manifest(&manifest_raw)
        .map_err(|error| BootstrapperError::new(ErrorKind::Integrity, error))?;
    let packages: Vec<PackageEntry> = all_packages
        .into_iter()
        .filter(|p| !p.is_webview2_installer())
        .collect();
    let pkg_hashes: BTreeMap<String, String> = packages
        .iter()
        .map(|p| (p.name.clone(), p.signature_md5.clone()))
        .collect();

    // Attempt authoritative official migration only when every file matches the official manifest
    // and cached package archives (never blindly copying an arbitrary/tampered local folder).
    if prefer_official_migration
        && let Some(off_root) = official_versions_root
        && try_stage_from_official_verified(
            off_root,
            &target_guid,
            &packages,
            &layout.downloads_dir,
            official_downloads_dir,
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
            pkg_hashes,
            pinned_versions,
            auth_policy,
            progress,
        );
    }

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
        return Err(BootstrapperError::cancelled());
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
            return Err(BootstrapperError::cancelled());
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
        extract_zip_package(&zip_path, &extract_dest, cancel).map_err(|error| {
            if cancel.load(Ordering::Acquire) {
                BootstrapperError::cancelled()
            } else {
                BootstrapperError::new(ErrorKind::Integrity, error)
            }
        })?;
    }

    // Write stock AppSettings.xml alongside RobloxPlayerBeta.exe.
    std::fs::write(staging_dir.join("AppSettings.xml"), APP_SETTINGS_XML)
        .map_err(|e| format!("Unable to write AppSettings.xml: {e}"))?;

    finalize_and_promote(
        &layout,
        &mut state,
        target_info,
        channel,
        &op_id,
        &staging_name,
        &staging_dir,
        pkg_hashes,
        pinned_versions,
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

fn find_verified_local_archive(
    pkg: &PackageEntry,
    managed_downloads_dir: &Path,
    official_downloads_dir: Option<&Path>,
) -> Option<PathBuf> {
    let candidates = [
        Some(managed_downloads_dir.join(&pkg.signature_md5)),
        official_downloads_dir.map(|dir| dir.join(&pkg.signature_md5)),
    ];
    for candidate in candidates.into_iter().flatten() {
        if is_reparse_or_symlink(&candidate) || !candidate.is_file() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.len() == pkg.packed_size
            && md5_file(&candidate).is_ok_and(|digest| digest == pkg.signature_md5)
        {
            return Some(candidate);
        }
    }
    None
}

fn collect_source_files_strict(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, PathBuf>,
) -> Result<bool, String> {
    if is_reparse_or_symlink(current) {
        return Ok(false);
    }
    let Ok(entries) = std::fs::read_dir(current) else {
        return Ok(false);
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("Directory iteration error: {e}"))?;
        let path = entry.path();
        if is_reparse_or_symlink(&path) {
            return Ok(false);
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| format!("Path prefix error: {e}"))?;
        let rel_norm = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        // Never import ClientSettings overrides into a clean baseline.
        if rel_norm.eq_ignore_ascii_case("ClientSettings") {
            continue;
        }
        if path.is_dir() {
            if !collect_source_files_strict(root, &path, out)? {
                return Ok(false);
            }
        } else if path.is_file() {
            out.insert(rel_norm, path);
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn try_stage_from_official_verified(
    official_versions_root: &Path,
    target_guid: &str,
    packages: &[PackageEntry],
    managed_downloads_dir: &Path,
    official_downloads_dir: Option<&Path>,
    staging_dir: &Path,
    auth_policy: AuthenticodePolicy,
    cancel: &AtomicBool,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<bool, BootstrapperError> {
    let source_dir = official_versions_root.join(target_guid);
    if !source_dir.is_dir() || is_reparse_or_symlink(&source_dir) {
        return Ok(false);
    }

    set_progress(
        progress,
        BootstrapperPhase::Verifying,
        "Verifying official Roblox installation against authoritative package manifest…",
        true,
    );
    let report = verify_installation_files(&source_dir, auth_policy);
    if !report.healthy {
        return Ok(false);
    }

    // Build authoritative file list + CRC-32 expectations from locally verified archives matching
    // the remote manifest. If any archive is missing or unverifiable, fall back to CDN.
    let mut expected_files: BTreeMap<String, (String, u64, u32)> = BTreeMap::new();
    let mut total_unpacked: u64 = 0;
    for pkg in packages {
        if cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        let Some(subdir) = package_target_subdir(&pkg.name) else {
            return Ok(false);
        };
        let Some(archive_path) =
            find_verified_local_archive(pkg, managed_downloads_dir, official_downloads_dir)
        else {
            return Ok(false);
        };
        let Ok(entries) = inspect_zip_package_entries(&archive_path, subdir) else {
            return Ok(false);
        };
        for item in entries {
            total_unpacked = total_unpacked.saturating_add(item.uncompressed_size);
            expected_files.insert(
                item.rel_path.to_ascii_lowercase(),
                (item.rel_path, item.uncompressed_size, item.crc32),
            );
        }
    }
    if expected_files.is_empty() {
        return Ok(false);
    }

    // Reject any unexpected executables, DLLs, or third-party modifications in source_dir.
    let mut actual_files = BTreeMap::new();
    if !collect_source_files_strict(&source_dir, &source_dir, &mut actual_files)? {
        return Ok(false);
    }

    let mut actual_by_lower: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (rel_norm, path) in actual_files {
        if rel_norm.eq_ignore_ascii_case("AppSettings.xml") {
            let Ok(xml) = std::fs::read_to_string(&path) else {
                return Ok(false);
            };
            if xml.replace("\r\n", "\n") != APP_SETTINGS_XML.replace("\r\n", "\n") {
                return Ok(false);
            }
            continue;
        }
        let lower = rel_norm.to_ascii_lowercase();
        if !expected_files.contains_key(&lower) {
            return Ok(false);
        }
        actual_by_lower.insert(lower, path);
    }

    for (lower, (canonical_rel, expected_size, expected_crc)) in &expected_files {
        if cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        let Some(src_file) = actual_by_lower.get(lower) else {
            return Ok(false);
        };
        let Ok(meta) = std::fs::metadata(src_file) else {
            return Ok(false);
        };
        if !meta.is_file() || meta.len() != *expected_size {
            return Ok(false);
        }
        let Ok(actual_crc) = crc32_file(src_file) else {
            return Ok(false);
        };
        if actual_crc != *expected_crc {
            return Ok(false);
        }
        let _ = canonical_rel;
    }

    check_disk_space_against(
        total_unpacked.saturating_add(32 * 1024 * 1024),
        free_disk_space_bytes(staging_dir),
    )?;

    set_progress(
        progress,
        BootstrapperPhase::Extracting,
        "Importing manifest-verified official Roblox files…",
        true,
    );
    for (lower, (canonical_rel, _, _)) in &expected_files {
        if cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        let src_file = &actual_by_lower[lower];
        let mut dst_file = staging_dir.to_path_buf();
        for seg in canonical_rel.split('/') {
            dst_file.push(seg);
        }
        if let Some(parent) = dst_file.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Unable to create directory '{}': {e}", parent.display()))?;
        }
        std::fs::copy(src_file, &dst_file).map_err(|e| {
            format!(
                "Failed copying '{}' to '{}': {e}",
                src_file.display(),
                dst_file.display()
            )
        })?;
    }
    std::fs::write(staging_dir.join("AppSettings.xml"), APP_SETTINGS_XML)
        .map_err(|e| format!("Unable to write AppSettings.xml: {e}"))?;

    Ok(true)
}

fn rollback_failed_promotion(
    layout: &ManagedLayout,
    state: &mut BootstrapperInstallState,
    target_dir: &Path,
    backup_dir: Option<&Path>,
    cause: &str,
) -> String {
    let mut rollback_errs = Vec::new();
    if target_dir.exists()
        && let Err(err) = remove_uncommitted_target_dir(target_dir)
    {
        rollback_errs.push(format!("remove uncommitted target failed: {err}"));
    }
    if rollback_errs.is_empty()
        && let Some(bkp) = backup_dir
        && bkp.exists()
        && let Err(err) = rename_backup_for_rollback(bkp, target_dir)
    {
        rollback_errs.push(format!("restore previous backup failed: {err}"));
    }

    if rollback_errs.is_empty() {
        state.pending_transaction = None;
        if let Err(save_err) = layout.save_state(state) {
            return format!(
                "{cause}; rolled back files but failed to clear transaction marker: {save_err}"
            );
        }
        return cause.to_string();
    }

    let rb_detail = rollback_errs.join("; ");
    if let Some(pending) = state.pending_transaction.as_mut() {
        pending.stage = InstallTransactionStage::RollbackFailed;
        pending.last_error = Some(format!("{cause} ({rb_detail})"));
    }
    let _ = layout.save_state(state);
    format!("{cause}; rollback failed and recovery state was retained ({rb_detail})")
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
    pinned_versions: &BTreeSet<String>,
    auth_policy: AuthenticodePolicy,
    progress: &Arc<Mutex<BootstrapperProgress>>,
) -> Result<BootstrapperInstallState, BootstrapperError> {
    set_progress(
        progress,
        BootstrapperPhase::Verifying,
        "Verifying installation integrity and publisher signatures…",
        false,
    );
    let report = verify_installation_files(staging_dir, auth_policy);
    if !report.healthy {
        return Err(BootstrapperError::new(ErrorKind::Integrity, report.summary));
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

    let pre_state = state.clone();
    state.pending_transaction = Some(PendingInstallTransaction {
        operation_id: op_id.to_string(),
        target_version_guid: target_guid.clone(),
        staging_dir_name: staging_name.to_string(),
        previous_backup_dir_name: backup_name.clone(),
        started_at: Utc::now(),
        target_client_version: Some(target_info.version.clone()),
        target_channel: Some(channel.to_string()),
        target_package_hashes: package_hashes.clone(),
        previous_active_version_guid: pre_state.active_version_guid.clone(),
        previous_active_client_version: pre_state.active_client_version.clone(),
        previous_active_instance_id: pre_state.active_instance_id.clone(),
        stage: InstallTransactionStage::Swapping,
        last_error: None,
    });
    layout.save_state(state)?;

    if let Some(ref bkp) = backup_dir
        && let Err(e) = std::fs::rename(&target_dir, bkp)
    {
        state.pending_transaction = None;
        let _ = layout.save_state(state);
        return Err(BootstrapperError::new(
            ErrorKind::Configuration,
            format!("Unable to prepare existing version folder for replacement: {e}"),
        ));
    }

    if let Err(err) = rename_stage_for_promote(staging_dir, &target_dir) {
        let msg = rollback_failed_promotion(
            layout,
            state,
            &target_dir,
            backup_dir.as_deref(),
            &format!("Unable to promote staged Roblox installation: {err}"),
        );
        return Err(msg.into());
    }

    let post_report = verify_installation_files(&target_dir, auth_policy);
    if !post_report.healthy {
        let msg = rollback_failed_promotion(
            layout,
            state,
            &target_dir,
            backup_dir.as_deref(),
            &format!(
                "Promoted installation failed verification: {}",
                post_report.summary
            ),
        );
        return Err(BootstrapperError::new(ErrorKind::Integrity, msg));
    }

    let previous_active = pre_state
        .active_version_guid
        .clone()
        .filter(|prev| prev != target_guid);

    let mut committed_state = pre_state.clone();
    committed_state.previous_version_guid = previous_active;
    committed_state.active_version_guid = Some(target_guid.clone());
    committed_state.active_client_version = Some(target_info.version.clone());
    committed_state.active_instance_id = Some(op_id.to_string());
    committed_state.channel = channel.to_string();
    if !package_hashes.is_empty() {
        committed_state.package_hashes = package_hashes;
    }
    committed_state.pending_transaction = None;
    committed_state.last_verified_at = Some(Utc::now());
    committed_state.last_checked_at = Some(Utc::now());
    committed_state.latest_remote_version = Some(target_info.version.clone());
    committed_state.latest_remote_guid = Some(target_guid.clone());

    if let Some(pending) = state.pending_transaction.as_mut() {
        pending.stage = InstallTransactionStage::PromotedPendingCommit;
    }

    // Persist committed state BEFORE removing the previous backup directory.
    if let Err(err) = layout.save_state(&committed_state) {
        let msg = rollback_failed_promotion(
            layout,
            state,
            &target_dir,
            backup_dir.as_deref(),
            &format!("Unable to persist committed Roblox installation state: {err}"),
        );
        return Err(msg.into());
    }

    *state = committed_state;

    if let Some(ref bkp) = backup_dir
        && bkp.exists()
    {
        let _ = std::fs::remove_dir_all(bkp);
    }

    // Clean up obsolete versions only when no running or launch-pinned process references them.
    let mut keep = pinned_versions.clone();
    keep.insert(target_guid.clone());
    let _ = cleanup_obsolete_versions(&layout.versions_dir, &keep);

    Ok(state.clone())
}

/// Resolves the latest official `ClientVersionInfo` and checks whether official local files match it.
pub async fn resolve_latest_and_official_paths(
    http: &Client,
    endpoints: &DistributionEndpoints,
    channel: &str,
) -> Result<(ClientVersionInfo, Option<PathBuf>, Option<PathBuf>), BootstrapperError> {
    let info = fetch_client_version(http, endpoints, channel).await?;
    let (official_root, official_dl) = official_install_paths();
    Ok((info, official_root, official_dl))
}

pub(crate) fn official_install_paths() -> (Option<PathBuf>, Option<PathBuf>) {
    let official_root = std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join("Roblox").join("Versions"))
        .filter(|p| p.is_dir());
    let official_dl = std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join("Roblox").join("Downloads"))
        .filter(|p| p.is_dir());
    let _ = discover_default_installations();
    (official_root, official_dl)
}
