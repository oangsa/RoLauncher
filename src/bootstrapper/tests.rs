//! Unit and failure-injection tests for the RoLauncher bootstrapper subsystem.

use super::deployment::{check_disk_space_against, deploy_version};
use super::distribution::{
    DistributionEndpoints, VERSION_STUDIO_SENTINEL, fetch_client_version, normalize_channel,
    validate_endpoint_url,
};
use super::download::{DownloadProgressSink, cache_stats, clear_cache};
use super::installation::{
    APP_SETTINGS_XML, BootstrapperInstallState, ManagedLayout, PendingInstallTransaction,
    cleanup_obsolete_versions,
};
use super::integrity::{AuthenticodePolicy, md5_bytes, verify_installation_files};
use super::manifest::{package_target_subdir, parse_manifest};
use super::packages::{extract_zip_package, validate_archive_rel_path};
use super::protocol::validate_protocol_uri;
use super::recovery::recover_interrupted_installs;
use super::repair::inspect_managed_health;
use super::version::{ClientVersionInfo, compare_numeric_versions, parse_numeric_version};
use super::{BootstrapperProgress, InstallHealth};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use uuid::Uuid;

fn temp_dir(prefix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rolauncher-bs-{prefix}-{}", Uuid::new_v4()))
}

fn mock_auth_ok(_path: &Path, _expected: &str) -> Result<(), String> {
    Ok(())
}

fn mock_auth_fail(_path: &Path, expected: &str) -> Result<(), String> {
    Err(format!("mock untrusted signer for {expected}"))
}

/// Builds an uncompressed (method 0) or deflated (method 8) ZIP archive in memory.
fn build_test_zip(entries: &[(&str, &[u8], u32, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();

    for (name, data, override_ext_attr, is_symlink) in entries {
        let local_offset = out.len() as u32;
        let mut crc = crc32fast::Hasher::new();
        crc.update(data);
        let crc_val = crc.finalize();
        let name_bytes = name.as_bytes();

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc_val.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        let version_made: u16 = if *is_symlink { (3 << 8) | 20 } else { 20 };
        let ext_attr: u32 = if *is_symlink {
            0o120777 << 16
        } else {
            *override_ext_attr
        };
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&version_made.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc_val.to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&ext_attr.to_le_bytes());
        cd.extend_from_slice(&local_offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);

    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_fixture_player_archives() -> Vec<(String, Vec<u8>)> {
    let app_zip = build_test_zip(&[
        ("RobloxPlayerBeta.exe", b"MZ-roblox-player-beta", 0, false),
        ("RobloxPlayerBeta.dll", b"MZ-roblox-player-dll", 0, false),
        ("RobloxCrashHandler.exe", b"MZ-crash-handler", 0, false),
    ]);
    let wv2_zip = build_test_zip(&[("WebView2Loader.dll", b"MZ-webview2-loader", 0, false)]);
    let shaders_zip = build_test_zip(&[("d3d11.pack", b"shader-data", 0, false)]);
    let ssl_zip = build_test_zip(&[("cacert.pem", b"pem-data", 0, false)]);
    let fonts_zip = build_test_zip(&[("families/BuilderSans.json", b"{}", 0, false)]);

    vec![
        ("RobloxApp.zip".into(), app_zip),
        ("WebView2.zip".into(), wv2_zip),
        ("shaders.zip".into(), shaders_zip),
        ("ssl.zip".into(), ssl_zip),
        ("content-fonts.zip".into(), fonts_zip),
    ]
}

fn manifest_from_archives(archives: &[(String, Vec<u8>)]) -> String {
    let mut lines = vec!["v0".to_string()];
    for (name, bytes) in archives {
        lines.push(name.clone());
        lines.push(md5_bytes(bytes));
        lines.push(bytes.len().to_string());
        lines.push(bytes.len().to_string());
    }
    lines.push("RobloxPlayerInstaller.exe".into());
    lines.push("0123456789abcdef0123456789abcdef".into());
    lines.push("1024".into());
    lines.push("1024".into());
    lines.join("\n")
}

#[test]
fn rfc1321_md5_vectors_and_version_parsing() {
    assert_eq!(md5_bytes(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_bytes(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        md5_bytes(b"message digest"),
        "f96b697d7cb7938d525a2f31aaf161d0"
    );

    let info = ClientVersionInfo {
        version: "0.749.0.7491426".into(),
        client_version_upload: "version-a6be0dc9d0dd480e".into(),
        bootstrapper_version: String::new(),
    };
    assert!(info.validate().is_ok());
    assert_eq!(
        parse_numeric_version("0.749.0.7491426"),
        Some((0, 749, 0, 7491426))
    );
    assert_eq!(
        compare_numeric_versions("0.748.0.1", "0.749.0.7491426"),
        Some(std::cmp::Ordering::Less)
    );
    assert!(normalize_channel("zlive").is_ok());
    assert!(normalize_channel("../evil").is_err());
    assert!(validate_endpoint_url("http://setup.rbxcdn.com/foo", false).is_err());
    assert!(validate_endpoint_url("https://setup.rbxcdn.com/foo", false).is_ok());
}

#[test]
fn manifest_parser_validates_headers_hashes_and_layout() {
    let raw = "v0\nRobloxApp.zip\n044ef1d9fbf27f83f715f9e5cca0d21e\n100\n200\nshaders.zip\n7e3ab75d395eb2ef5b67672481df7f90\n50\n80\nRobloxPlayerLauncher.exe\n0123456789abcdef0123456789abcdef\n10\n10\n";
    let entries = parse_manifest(raw).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(package_target_subdir("RobloxApp.zip"), Some(""));
    assert_eq!(package_target_subdir("shaders.zip"), Some("shaders"));
    assert_eq!(
        package_target_subdir("content-textures3.zip"),
        Some("PlatformContent/pc/textures")
    );

    assert!(parse_manifest("v1\nRobloxApp.zip\n044ef1d9fbf27f83f715f9e5cca0d21e\n10\n10").is_err());
    assert!(parse_manifest("v0\n../evil.zip\n044ef1d9fbf27f83f715f9e5cca0d21e\n10\n10").is_err());
    assert!(parse_manifest("v0\nRobloxApp.zip\nnot-md5\n10\n10").is_err());
}

#[test]
fn zip_extractor_rejects_traversal_symlinks_and_corrupt_crc() {
    assert!(validate_archive_rel_path("../evil.dll").is_err());
    assert!(validate_archive_rel_path("/etc/passwd").is_err());
    assert!(validate_archive_rel_path("C:\\Windows\\System32\\x.dll").is_err());
    assert!(validate_archive_rel_path("folder/CON.txt").is_err());
    assert!(validate_archive_rel_path("content/fonts/Inter.ttf").is_ok());

    let dir = temp_dir("zip-sec");
    std::fs::create_dir_all(&dir).unwrap();
    let cancel = AtomicBool::new(false);

    let traversal_zip = dir.join("trav.zip");
    std::fs::write(
        &traversal_zip,
        build_test_zip(&[("../escape.txt", b"x", 0, false)]),
    )
    .unwrap();
    assert!(extract_zip_package(&traversal_zip, &dir.join("out1"), &cancel).is_err());

    let symlink_zip = dir.join("sym.zip");
    std::fs::write(
        &symlink_zip,
        build_test_zip(&[("link", b"/etc/passwd", 0, true)]),
    )
    .unwrap();
    assert!(extract_zip_package(&symlink_zip, &dir.join("out2"), &cancel).is_err());

    let mut bad_crc = build_test_zip(&[("hello.txt", b"hello world", 0, false)]);
    // Flip a byte in the stored file payload inside the archive so CRC-32 fails.
    let pos = bad_crc
        .windows(11)
        .position(|w| w == b"hello world")
        .unwrap();
    bad_crc[pos] ^= 0xff;
    let bad_zip = dir.join("badcrc.zip");
    std::fs::write(&bad_zip, &bad_crc).unwrap();
    assert!(extract_zip_package(&bad_zip, &dir.join("out3"), &cancel).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn protocol_uri_validation_blocks_schemes_and_control_chars() {
    assert!(validate_protocol_uri("roblox-player:1+launchmode:play+channel:").is_ok());
    assert!(validate_protocol_uri("https://example.com").is_err());
    assert!(validate_protocol_uri("roblox-player:bad\nline").is_err());
    assert!(validate_protocol_uri("").is_err());
}

#[test]
fn recovery_rolls_back_failed_swap_and_cleans_staging_and_partial_downloads() {
    let data_dir = temp_dir("recovery");
    let layout = ManagedLayout::from_data_dir(&data_dir);
    layout.ensure_dirs().unwrap();

    // Populate a valid backup dir and a broken target dir, plus orphaned staging & .part files.
    let backup_dir = layout.versions_dir.join("version-a.old.op1");
    let target_dir = layout.versions_dir.join("version-a");
    std::fs::create_dir_all(backup_dir.join("content")).unwrap();
    std::fs::create_dir_all(backup_dir.join("shaders")).unwrap();
    std::fs::create_dir_all(backup_dir.join("ssl")).unwrap();
    std::fs::write(backup_dir.join("RobloxPlayerBeta.exe"), b"MZ").unwrap();
    std::fs::write(backup_dir.join("RobloxPlayerBeta.dll"), b"MZ").unwrap();
    std::fs::write(backup_dir.join("RobloxCrashHandler.exe"), b"MZ").unwrap();
    std::fs::write(backup_dir.join("WebView2Loader.dll"), b"MZ").unwrap();
    std::fs::write(backup_dir.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();

    // Note: NativeWindows Authenticode fails on fake "MZ" bytes, so verify_installation_files(NativeWindows)
    // treats target_dir as unhealthy even if empty, triggering rollback to backup_dir.
    std::fs::create_dir_all(&target_dir).unwrap();
    std::fs::create_dir_all(layout.staging_dir.join("orphan-stage")).unwrap();
    std::fs::write(layout.downloads_dir.join("abc.part.123"), b"partial").unwrap();

    let state = BootstrapperInstallState {
        active_version_guid: Some("version-a".into()),
        pending_transaction: Some(PendingInstallTransaction {
            operation_id: "op1".into(),
            target_version_guid: "version-a".into(),
            staging_dir_name: "version-a.op1".into(),
            previous_backup_dir_name: Some("version-a.old.op1".into()),
            started_at: Utc::now(),
        }),
        ..Default::default()
    };
    layout.save_state(&state).unwrap();

    let outcome = recover_interrupted_installs(&data_dir).unwrap();
    assert!(outcome.cleared_pending_marker);
    assert!(outcome.rolled_back_previous);
    assert_eq!(outcome.removed_staging_entries, 1);
    assert_eq!(outcome.removed_partial_downloads, 1);
    assert!(target_dir.join("RobloxPlayerBeta.exe").is_file());
    assert!(!backup_dir.exists());

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn deploy_retries_download_verifies_authenticode_repairs_and_cleans_obsolete() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let archives = build_fixture_player_archives();
    let manifest = manifest_from_archives(&archives);
    let archive_map: BTreeMap<String, Vec<u8>> = archives.into_iter().collect();
    let app_attempts = Arc::new(AtomicUsize::new(0));

    #[derive(Clone)]
    struct MockServer {
        manifest: String,
        archives: BTreeMap<String, Vec<u8>>,
        app_attempts: Arc<AtomicUsize>,
    }

    let state = MockServer {
        manifest,
        archives: archive_map,
        app_attempts: app_attempts.clone(),
    };

    let router = Router::new()
        .route(
            "/v2/client-version/WindowsPlayer",
            get(|| async {
                axum::Json(serde_json::json!({
                    "version": "0.749.0.7491426",
                    "clientVersionUpload": "version-test1234",
                    "bootstrapperVersion": ""
                }))
            }),
        )
        .route("/versionStudio", get(|| async { VERSION_STUDIO_SENTINEL }))
        .route(
            "/channel/common/{resource}",
            get(
                |State(st): State<MockServer>,
                 axum::extract::Path(resource): axum::extract::Path<String>| async move {
                    if resource == "version-test1234-rbxPkgManifest.txt" {
                        return (StatusCode::OK, st.manifest.into_bytes());
                    }
                    if let Some(pkg_name) = resource.strip_prefix("version-test1234-")
                        && let Some(bytes) = st.archives.get(pkg_name)
                    {
                        if pkg_name == "RobloxApp.zip"
                            && st.app_attempts.fetch_add(1, Ordering::SeqCst) == 0
                        {
                            // First attempt fails transiently to exercise retry + backoff.
                            return (StatusCode::SERVICE_UNAVAILABLE, b"retry".to_vec());
                        }
                        return (StatusCode::OK, bytes.clone());
                    }
                    (StatusCode::NOT_FOUND, Vec::new())
                },
            ),
        )
        .with_state(state);

    let (base_url, server_handle) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (format!("http://{addr}"), h)
    });

    let endpoints = DistributionEndpoints {
        primary_version_base: base_url.clone(),
        fallback_version_base: base_url.clone(),
        mirrors: vec![base_url],
        allow_insecure_test_http: true,
    };
    let http = reqwest::Client::new();
    let data_dir = temp_dir("deploy");
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new(BootstrapperProgress::default()));

    // 1. Version resolution
    let info = runtime
        .block_on(fetch_client_version(&http, &endpoints, "production"))
        .unwrap();
    assert_eq!(info.client_version_upload, "version-test1234");

    // 2. Reject unsigned/untrusted binary when Authenticode fails
    let auth_fail = runtime.block_on(deploy_version(
        &data_dir,
        &http,
        &endpoints,
        &info,
        "production",
        2,
        false,
        None,
        None,
        AuthenticodePolicy::MockFn(mock_auth_fail),
        &cancel,
        &progress,
    ));
    assert!(auth_fail.is_err());
    assert!(auth_fail.unwrap_err().contains("signature"));

    // 3. Full deploy succeeds (including retry on RobloxApp.zip) and populates Downloads cache
    let deployed = runtime
        .block_on(deploy_version(
            &data_dir,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            false,
            None,
            None,
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(
        deployed.active_version_guid.as_deref(),
        Some("version-test1234")
    );
    assert!(app_attempts.load(Ordering::SeqCst) >= 2);

    let (health, _) = inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(health, InstallHealth::Healthy);

    let layout = ManagedLayout::from_data_dir(&data_dir);
    assert_eq!(cache_stats(&layout.downloads_dir).file_count, 5);

    // 4. Damage RobloxPlayerBeta.dll -> health reports RepairNeeded -> repair restores it
    let ver_dir = layout.version_dir("version-test1234");
    std::fs::remove_file(ver_dir.join("RobloxPlayerBeta.dll")).unwrap();
    let (damaged_health, report) =
        inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(damaged_health, InstallHealth::RepairNeeded);
    assert!(
        report
            .unwrap()
            .missing_files
            .contains(&"RobloxPlayerBeta.dll".to_string())
    );

    runtime
        .block_on(deploy_version(
            &data_dir,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            false,
            None,
            None,
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert!(ver_dir.join("RobloxPlayerBeta.dll").is_file());

    // 5. Cleanup obsolete version folder and clear cache
    let obsolete = layout.versions_dir.join("version-old9999");
    std::fs::create_dir_all(&obsolete).unwrap();
    let mut keep = BTreeSet::new();
    keep.insert("version-test1234".to_string());
    let deleted = cleanup_obsolete_versions(&layout.versions_dir, &keep);
    assert_eq!(deleted, vec!["version-old9999".to_string()]);
    assert!(clear_cache(&layout.downloads_dir, &BTreeSet::new()).unwrap() > 0);

    // 6. Cancellation test
    cancel.store(true, Ordering::Release);
    let cancelled = runtime.block_on(deploy_version(
        &data_dir,
        &http,
        &endpoints,
        &info,
        "production",
        2,
        false,
        None,
        None,
        AuthenticodePolicy::MockFn(mock_auth_ok),
        &cancel,
        &progress,
    ));
    assert!(cancelled.unwrap_err().contains("cancelled"));

    // 7. Official migration test (copies verified official files without network)
    cancel.store(false, Ordering::Release);
    let official_root = temp_dir("official-mig");
    let official_ver = official_root.join("version-test1234");
    std::fs::create_dir_all(official_ver.join("content")).unwrap();
    std::fs::create_dir_all(official_ver.join("shaders")).unwrap();
    std::fs::create_dir_all(official_ver.join("ssl")).unwrap();
    std::fs::write(official_ver.join("RobloxPlayerBeta.exe"), b"MZ-official").unwrap();
    std::fs::write(official_ver.join("RobloxPlayerBeta.dll"), b"MZ-official").unwrap();
    std::fs::write(official_ver.join("RobloxCrashHandler.exe"), b"MZ-official").unwrap();
    std::fs::write(official_ver.join("WebView2Loader.dll"), b"MZ-official").unwrap();
    std::fs::write(official_ver.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();

    let mig_data = temp_dir("mig-target");
    let mig_state = runtime
        .block_on(deploy_version(
            &mig_data,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&official_root),
            None,
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(
        mig_state.active_version_guid.as_deref(),
        Some("version-test1234")
    );
    let report = verify_installation_files(
        &ManagedLayout::from_data_dir(&mig_data).version_dir("version-test1234"),
        AuthenticodePolicy::MockFn(mock_auth_ok),
    );
    assert!(report.healthy);

    server_handle.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&official_root);
    let _ = std::fs::remove_dir_all(&mig_data);
}

#[test]
fn disk_space_check_rejects_insufficient_free_space_and_cleanup_preserves_locked_running_version() {
    assert!(check_disk_space_against(500 * 1024 * 1024, Some(100 * 1024 * 1024)).is_err());
    assert!(check_disk_space_against(100 * 1024 * 1024, Some(500 * 1024 * 1024)).is_ok());

    let dir = temp_dir("locked-ver");
    let layout = ManagedLayout::from_data_dir(&dir);
    layout.ensure_dirs().unwrap();
    let running_ver = layout.versions_dir.join("version-running01");
    let stale_ver = layout.versions_dir.join("version-stale01");
    std::fs::create_dir_all(&running_ver).unwrap();
    std::fs::create_dir_all(&stale_ver).unwrap();
    let running_exe = running_ver.join("RobloxPlayerBeta.exe");
    std::fs::write(&running_exe, b"MZ-running").unwrap();
    std::fs::write(stale_ver.join("RobloxPlayerBeta.exe"), b"MZ-stale").unwrap();

    // Hold a shared-read / exclusive-write lock on running_exe (Windows denies write-open while locked).
    #[cfg(windows)]
    let _lock = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ only
            .open(&running_exe)
            .unwrap()
    };

    let mut keep = BTreeSet::new();
    keep.insert("version-current02".to_string());
    let deleted = cleanup_obsolete_versions(&layout.versions_dir, &keep);
    assert!(deleted.contains(&"version-stale01".to_string()));
    #[cfg(windows)]
    assert!(!deleted.contains(&"version-running01".to_string()));
    #[cfg(windows)]
    assert!(running_exe.is_file());

    #[cfg(windows)]
    drop(_lock);
    let _ = std::fs::remove_dir_all(&dir);
}

#[allow(dead_code)]
struct NoopSink;
impl DownloadProgressSink for NoopSink {
    fn on_bytes(&self, _delta: u64) {}
    fn on_package_done(&self, _package_name: &str) {}
    fn on_package_start(&self, _package_name: &str) {}
}
