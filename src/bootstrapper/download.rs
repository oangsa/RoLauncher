//! Bounded concurrent Roblox package downloader, cache manager, and retry/backoff logic.

use super::distribution::deployment_resource_urls;
use super::error::{BootstrapperError, ErrorKind};
use super::integrity::{Md5Hasher, md5_file};
use super::manifest::PackageEntry;
use crate::roblox_install::is_reparse_or_symlink;
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use uuid::Uuid;

const MAX_ATTEMPTS: usize = 4;

/// Summary of the local RoLauncher package download cache.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub file_count: usize,
    pub total_bytes: u64,
}

/// Progress callback invoked when bytes or package completions advance.
pub trait DownloadProgressSink: Send + Sync {
    fn on_bytes(&self, delta: u64);
    fn on_package_done(&self, package_name: &str);
    fn on_package_start(&self, package_name: &str);
}

/// Downloads and MD5-verifies all required `packages` into `downloads_dir`.
#[allow(clippy::too_many_arguments)]
pub async fn download_packages(
    client: &Client,
    mirror: &str,
    version_guid: &str,
    packages: &[PackageEntry],
    downloads_dir: &Path,
    official_downloads_dir: Option<&Path>,
    concurrency: usize,
    allow_test_http: bool,
    cancel: &Arc<AtomicBool>,
    sink: &Arc<dyn DownloadProgressSink>,
) -> Result<(), BootstrapperError> {
    if is_reparse_or_symlink(downloads_dir) {
        return Err(BootstrapperError::new(
            ErrorKind::Integrity,
            "Refusing to use symlinked downloads directory.",
        ));
    }
    std::fs::create_dir_all(downloads_dir)
        .map_err(|e| format!("Unable to create package downloads directory: {e}"))?;

    // Queue largest packages first so multi-connection downloads finish evenly.
    let mut ordered: Vec<_> = packages.iter().collect();
    ordered.sort_by_key(|p| std::cmp::Reverse(p.packed_size));

    // Keep writes inside the deployment future so dropping it cannot leave a
    // writer running after the installation lock is released.
    let mut queued = ordered.into_iter();
    let mut downloads = FuturesUnordered::new();
    loop {
        for pkg in queued
            .by_ref()
            .take(concurrency.clamp(1, 8) - downloads.len())
        {
            sink.on_package_start(&pkg.name);
            downloads.push(download_single_package(
                client,
                mirror,
                version_guid,
                pkg,
                downloads_dir,
                official_downloads_dir,
                allow_test_http,
                cancel,
                &**sink,
            ));
        }
        match downloads.next().await {
            Some(result) => sink.on_package_done(result?),
            None => return Ok(()),
        }
    }
}

struct PartialDownload(PathBuf);

impl Drop for PartialDownload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_single_package<'a>(
    client: &Client,
    mirror: &str,
    version_guid: &str,
    pkg: &'a PackageEntry,
    downloads_dir: &Path,
    official_downloads_dir: Option<&Path>,
    allow_test_http: bool,
    cancel: &AtomicBool,
    sink: &dyn DownloadProgressSink,
) -> Result<&'a str, BootstrapperError> {
    if cancel.load(Ordering::Acquire) {
        return Err(BootstrapperError::cancelled());
    }
    let dest_path = downloads_dir.join(&pkg.signature_md5);
    if dest_path.is_file() && !is_reparse_or_symlink(&dest_path) {
        if md5_file(&dest_path).is_ok_and(|h| h == pkg.signature_md5) {
            sink.on_bytes(pkg.packed_size);
            return Ok(&pkg.name);
        }
        let _ = std::fs::remove_file(&dest_path);
    }

    // Reuse an identical verified package from stock Roblox Downloads when available.
    if let Some(off_dir) = official_downloads_dir {
        let stock_path = off_dir.join(&pkg.signature_md5);
        if stock_path.is_file()
            && !is_reparse_or_symlink(&stock_path)
            && md5_file(&stock_path).is_ok_and(|h| h == pkg.signature_md5)
        {
            let tmp = downloads_dir.join(format!("{}.part.{}", pkg.signature_md5, Uuid::new_v4()));
            if std::fs::copy(&stock_path, &tmp).is_ok()
                && md5_file(&tmp).is_ok_and(|h| h == pkg.signature_md5)
                && std::fs::rename(&tmp, &dest_path).is_ok()
            {
                sink.on_bytes(pkg.packed_size);
                return Ok(&pkg.name);
            }
            let _ = std::fs::remove_file(&tmp);
        }
    }

    let urls = deployment_resource_urls(mirror, version_guid, &pkg.name, allow_test_http)?;
    let mut errors = Vec::new();

    for attempt in 0..MAX_ATTEMPTS {
        if cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        if attempt > 0 {
            let backoff_ms = 500u64 << (attempt - 1).min(2);
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        }
        let url = &urls[attempt % urls.len()];
        let part_path = PartialDownload(downloads_dir.join(format!(
            "{}.part.{}",
            pkg.signature_md5,
            Uuid::new_v4()
        )));
        match stream_and_verify_package(client, url, pkg, &part_path.0, cancel, sink).await {
            Ok(()) => {
                if let Err(err) = std::fs::rename(&part_path.0, &dest_path) {
                    if dest_path.is_file()
                        && md5_file(&dest_path).is_ok_and(|h| h == pkg.signature_md5)
                    {
                        return Ok(&pkg.name);
                    }
                    errors.push(BootstrapperError::new(
                        ErrorKind::Contention,
                        format!("Unable to finalize downloaded package {}: {err}", pkg.name),
                    ));
                    continue;
                }
                return Ok(&pkg.name);
            }
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(BootstrapperError::cancelled());
                }
                if matches!(
                    err.kind,
                    ErrorKind::Configuration | ErrorKind::Integrity | ErrorKind::Cancelled
                ) {
                    return Err(err);
                }
                errors.push(err);
            }
        }
    }

    Err(errors
        .into_iter()
        .max_by_key(|error| error.kind)
        .expect("all download attempts failed")
        .context(format!(
            "Failed to download '{}' after {MAX_ATTEMPTS} attempts",
            pkg.name
        )))
}

async fn stream_and_verify_package(
    client: &Client,
    url: &str,
    pkg: &PackageEntry,
    part_path: &Path,
    cancel: &AtomicBool,
    sink: &dyn DownloadProgressSink,
) -> Result<(), BootstrapperError> {
    let mut resp = client
        .get(url)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(BootstrapperError::request)?;
    if !resp.status().is_success() {
        return Err(BootstrapperError::http(resp.status()));
    }

    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(part_path)
        .map_err(|e| format!("Unable to create staging file: {e}"))?;

    let mut hasher = Md5Hasher::new();
    let mut written: u64 = 0;

    while let Some(chunk) = resp.chunk().await.map_err(BootstrapperError::request)? {
        if cancel.load(Ordering::Acquire) {
            return Err(BootstrapperError::cancelled());
        }
        written = written.checked_add(chunk.len() as u64).ok_or_else(|| {
            BootstrapperError::new(ErrorKind::Integrity, "Downloaded package size overflow.")
        })?;
        if written > pkg.packed_size.saturating_add(1024 * 1024) {
            return Err(BootstrapperError::new(
                ErrorKind::Integrity,
                format!(
                    "Package '{}' exceeded declared packed size ({} bytes).",
                    pkg.name, pkg.packed_size
                ),
            ));
        }
        file.write_all(&chunk)
            .map_err(|e| format!("Disk write failed: {e}"))?;
        hasher.update(&chunk);
        sink.on_bytes(chunk.len() as u64);
    }

    file.flush()
        .map_err(|e| format!("Disk flush failed: {e}"))?;
    drop(file);

    let actual_md5 = hasher.finalize_hex();
    if actual_md5 != pkg.signature_md5 {
        return Err(BootstrapperError::new(
            ErrorKind::Integrity,
            format!(
                "MD5 mismatch for '{}' (expected {}, got {actual_md5}).",
                pkg.name, pkg.signature_md5
            ),
        ));
    }
    if written != pkg.packed_size {
        return Err(BootstrapperError::new(
            ErrorKind::Integrity,
            format!(
                "Size mismatch for '{}' (expected {} bytes, got {written} bytes).",
                pkg.name, pkg.packed_size
            ),
        ));
    }
    Ok(())
}

/// Computes file count and byte total for cached packages in `downloads_dir`.
pub fn cache_stats(downloads_dir: &Path) -> CacheStats {
    let Ok(entries) = std::fs::read_dir(downloads_dir) else {
        return CacheStats::default();
    };
    let mut stats = CacheStats::default();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_or_symlink(&path) || !path.is_file() {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            stats.file_count += 1;
            stats.total_bytes = stats.total_bytes.saturating_add(meta.len());
        }
    }
    stats
}

/// Removes cached packages from `downloads_dir`, optionally retaining `keep_hashes`.
pub fn clear_cache(downloads_dir: &Path, keep_hashes: &BTreeSet<String>) -> Result<u64, String> {
    if !downloads_dir.is_dir() || is_reparse_or_symlink(downloads_dir) {
        return Ok(0);
    }
    let mut removed_bytes = 0u64;
    let entries = std::fs::read_dir(downloads_dir)
        .map_err(|e| format!("Unable to read downloads cache: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_or_symlink(&path) || !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if keep_hashes.contains(&name) {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        std::fs::remove_file(&path)
            .map_err(|e| format!("Unable to remove cached package '{name}': {e}"))?;
        removed_bytes = removed_bytes.saturating_add(size);
    }
    Ok(removed_bytes)
}

/// Atomic progress counter helper usable across async download tasks.
pub struct AtomicByteTracker {
    pub bytes: AtomicU64,
}
