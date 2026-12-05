//! Bounded concurrent Roblox package downloader, cache manager, and retry/backoff logic.

use super::distribution::deployment_resource_urls;
use super::integrity::{Md5Hasher, md5_file};
use super::manifest::PackageEntry;
use crate::roblox_install::is_reparse_or_symlink;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Semaphore;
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
) -> Result<(), String> {
    if is_reparse_or_symlink(downloads_dir) {
        return Err("Refusing to use symlinked downloads directory.".to_string());
    }
    std::fs::create_dir_all(downloads_dir)
        .map_err(|e| format!("Unable to create package downloads directory: {e}"))?;

    // Queue largest packages first so multi-connection downloads finish evenly.
    let mut ordered = packages.to_vec();
    ordered.sort_by_key(|p| std::cmp::Reverse(p.packed_size));

    let permits = concurrency.clamp(1, 8);
    let semaphore = Arc::new(Semaphore::new(permits));
    let mut join_set = tokio::task::JoinSet::new();

    for pkg in ordered {
        let sem = semaphore.clone();
        let http = client.clone();
        let mirror_s = mirror.to_string();
        let guid_s = version_guid.to_string();
        let dl_dir = downloads_dir.to_path_buf();
        let off_dir = official_downloads_dir.map(Path::to_path_buf);
        let cancel_flag = cancel.clone();
        let sink_ref = sink.clone();

        join_set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|_| "Download worker cancelled.".to_string())?;
            if cancel_flag.load(Ordering::Acquire) {
                return Err("Operation cancelled.".to_string());
            }
            sink_ref.on_package_start(&pkg.name);
            download_single_package(
                &http,
                &mirror_s,
                &guid_s,
                &pkg,
                &dl_dir,
                off_dir.as_deref(),
                allow_test_http,
                &cancel_flag,
                &*sink_ref,
            )
            .await?;
            sink_ref.on_package_done(&pkg.name);
            Ok::<(), String>(())
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                join_set.abort_all();
                return Err(err);
            }
            Err(join_err) => {
                join_set.abort_all();
                return Err(format!("Download task failed: {join_err}"));
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_single_package(
    client: &Client,
    mirror: &str,
    version_guid: &str,
    pkg: &PackageEntry,
    downloads_dir: &Path,
    official_downloads_dir: Option<&Path>,
    allow_test_http: bool,
    cancel: &AtomicBool,
    sink: &dyn DownloadProgressSink,
) -> Result<PathBuf, String> {
    let dest_path = downloads_dir.join(&pkg.signature_md5);
    if dest_path.is_file() && !is_reparse_or_symlink(&dest_path) {
        if md5_file(&dest_path).is_ok_and(|h| h == pkg.signature_md5) {
            sink.on_bytes(pkg.packed_size);
            return Ok(dest_path);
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
                return Ok(dest_path);
            }
            let _ = std::fs::remove_file(&tmp);
        }
    }

    let urls = deployment_resource_urls(mirror, version_guid, &pkg.name, allow_test_http)?;
    let mut last_err = String::new();

    for attempt in 0..MAX_ATTEMPTS {
        if cancel.load(Ordering::Acquire) {
            return Err("Operation cancelled.".to_string());
        }
        if attempt > 0 {
            let backoff_ms = 500u64 << (attempt - 1).min(2);
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        }
        let url = &urls[attempt % urls.len()];
        let part_path =
            downloads_dir.join(format!("{}.part.{}", pkg.signature_md5, Uuid::new_v4()));
        match stream_and_verify_package(client, url, pkg, &part_path, cancel, sink).await {
            Ok(()) => {
                if let Err(err) = std::fs::rename(&part_path, &dest_path) {
                    if dest_path.is_file()
                        && md5_file(&dest_path).is_ok_and(|h| h == pkg.signature_md5)
                    {
                        let _ = std::fs::remove_file(&part_path);
                        return Ok(dest_path);
                    }
                    let _ = std::fs::remove_file(&part_path);
                    last_err = format!("Unable to finalize downloaded package {}: {err}", pkg.name);
                    continue;
                }
                return Ok(dest_path);
            }
            Err(err) => {
                let _ = std::fs::remove_file(&part_path);
                if cancel.load(Ordering::Acquire) {
                    return Err("Operation cancelled.".to_string());
                }
                last_err = err;
            }
        }
    }

    Err(format!(
        "Failed to download '{}' after {MAX_ATTEMPTS} attempts ({last_err}).",
        pkg.name
    ))
}

async fn stream_and_verify_package(
    client: &Client,
    url: &str,
    pkg: &PackageEntry,
    part_path: &Path,
    cancel: &AtomicBool,
    sink: &dyn DownloadProgressSink,
) -> Result<(), String> {
    let mut resp = client
        .get(url)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| format!("HTTP request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(part_path)
        .map_err(|e| format!("Unable to create staging file: {e}"))?;

    let mut hasher = Md5Hasher::new();
    let mut written: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Stream read failed: {e}"))?
    {
        if cancel.load(Ordering::Acquire) {
            return Err("Operation cancelled.".to_string());
        }
        written = written
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| "Downloaded package size overflow.".to_string())?;
        if written > pkg.packed_size.saturating_add(1024 * 1024) {
            return Err(format!(
                "Package '{}' exceeded declared packed size ({} bytes).",
                pkg.name, pkg.packed_size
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
        return Err(format!(
            "MD5 mismatch for '{}' (expected {}, got {actual_md5}).",
            pkg.name, pkg.signature_md5
        ));
    }
    if written != pkg.packed_size {
        return Err(format!(
            "Size mismatch for '{}' (expected {} bytes, got {written} bytes).",
            pkg.name, pkg.packed_size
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
