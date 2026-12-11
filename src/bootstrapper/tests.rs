//! Unit and failure-injection tests for the RoLauncher bootstrapper subsystem.

use super::deployment::{check_disk_space_against, deploy_version};
use super::distribution::{
    DistributionEndpoints, fetch_client_version, normalize_channel, resolve_package_manifest,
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
use super::protocol::{ProtocolBackup, validate_protocol_uri};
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

#[tokio::test]
async fn manifest_probe_falls_back_to_a_valid_player_manifest_and_sanitizes_rejections() {
    const RESOURCE: &str = "version-test1234-rbxPkgManifest.txt";
    const MANIFEST: &str = "v0\nRobloxApp.zip\n044ef1d9fbf27f83f715f9e5cca0d21e\n100\n200\n";
    let app = Router::new()
        .route(
            "/invalid/versionStudio",
            get(|| async { "version-012732894899482c" }),
        )
        .route(
            &format!("/invalid/channel/common/{RESOURCE}"),
            get(|| async { "<html>private-response-text</html>" }),
        )
        .route(
            &format!("/invalid/{RESOURCE}"),
            get(|| async { "x".repeat(65_537) }),
        )
        .route(&format!("/healthy/{RESOURCE}"), get(|| async { MANIFEST }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut endpoints = DistributionEndpoints {
        mirrors: vec![format!("{base}/invalid"), format!("{base}/missing")],
        allow_insecure_test_http: true,
        ..DistributionEndpoints::default()
    };

    let mut rejected = Vec::new();
    let error = resolve_package_manifest(&client, &endpoints, "version-test1234", |error| {
        rejected.push(error.to_string());
    })
    .await
    .unwrap_err();
    assert_eq!(error.kind, super::error::ErrorKind::Integrity);
    let message = error.to_string();
    assert!(message.contains("invalid v0 Player manifest"));
    assert!(message.contains("exceeds 64 KiB"));
    assert!(message.contains("HTTP 404"));
    assert!(!message.contains("private-response-text"));
    assert_eq!(rejected.len(), 2);

    let healthy = format!("{base}/healthy");
    endpoints.mirrors.push(healthy.clone());
    let (selected, packages) =
        resolve_package_manifest(&client, &endpoints, "version-test1234", |_| {})
            .await
            .unwrap();
    assert_eq!(selected, healthy);
    assert_eq!(packages, parse_manifest(MANIFEST).unwrap());
    server.abort();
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
            target_client_version: None,
            target_channel: None,
            target_package_hashes: BTreeMap::new(),
            previous_active_version_guid: Some("version-a".into()),
            previous_active_client_version: None,
            previous_active_instance_id: None,
            stage: super::installation::InstallTransactionStage::Swapping,
            last_error: None,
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

#[test]
fn failure_injection_promotion_state_save_rollback_and_restart_recovery() {
    use super::installation::{
        InstallTransactionStage, inject_next_promote_rename_failure,
        inject_next_rollback_rename_failure, inject_state_save_failure_after,
    };
    use super::recovery::recover_interrupted_installs_with_policy;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // Serve two versions or mutated package payload for same-version replacement so we can distinguish v1 vs v2.
    let v1_archives = build_fixture_player_archives();
    let v1_manifest = manifest_from_archives(&v1_archives);
    let mut v2_archives = build_fixture_player_archives();
    v2_archives[0] = (
        "RobloxApp.zip".into(),
        build_test_zip(&[
            (
                "RobloxPlayerBeta.exe",
                b"MZ-roblox-player-beta-v2",
                0,
                false,
            ),
            ("RobloxPlayerBeta.dll", b"MZ-roblox-player-dll", 0, false),
            ("RobloxCrashHandler.exe", b"MZ-crash-handler", 0, false),
        ]),
    );
    let v2_manifest = manifest_from_archives(&v2_archives);

    #[derive(Clone)]
    struct VersionedMock {
        manifest: Arc<Mutex<String>>,
        archives: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    }
    let mock = VersionedMock {
        manifest: Arc::new(Mutex::new(v1_manifest)),
        archives: Arc::new(Mutex::new(v1_archives.into_iter().collect())),
    };
    let router = Router::new()
        .route(
            "/channel/common/{resource}",
            get(
                |State(st): State<VersionedMock>,
                 axum::extract::Path(resource): axum::extract::Path<String>| async move {
                    if resource == "version-durab01-rbxPkgManifest.txt" {
                        return (
                            StatusCode::OK,
                            st.manifest.lock().unwrap().clone().into_bytes(),
                        );
                    }
                    if let Some(pkg) = resource.strip_prefix("version-durab01-")
                        && let Some(bytes) = st.archives.lock().unwrap().get(pkg).cloned()
                    {
                        return (StatusCode::OK, bytes);
                    }
                    (StatusCode::NOT_FOUND, Vec::new())
                },
            ),
        )
        .with_state(mock.clone());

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
    let data_dir = temp_dir("p1-04-durable");
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new(BootstrapperProgress::default()));
    let info = ClientVersionInfo {
        version: "0.749.0.7491426".into(),
        client_version_upload: "version-durab01".into(),
        bootstrapper_version: String::new(),
    };

    // Baseline healthy installation (v1 payload).
    let baseline = runtime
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
    let baseline_instance = baseline.active_instance_id.clone();
    let layout = ManagedLayout::from_data_dir(&data_dir);
    let exe_path = layout
        .version_dir("version-durab01")
        .join("RobloxPlayerBeta.exe");
    assert_eq!(std::fs::read(&exe_path).unwrap(), b"MZ-roblox-player-beta");

    // Switch mock server to v2 payload for subsequent replacement attempts.
    *mock.manifest.lock().unwrap() = v2_manifest;
    *mock.archives.lock().unwrap() = v2_archives.into_iter().collect();

    // 1. Interrupted promotion (rename failure) preserves previous working installation.
    inject_next_promote_rename_failure();
    let promote_err = runtime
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
        .unwrap_err();
    assert!(
        promote_err.contains("promotion") || promote_err.contains("rename"),
        "{promote_err}"
    );
    assert_eq!(std::fs::read(&exe_path).unwrap(), b"MZ-roblox-player-beta");
    let (health, _) = inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(health, InstallHealth::Healthy);
    assert!(layout.load_state().unwrap().pending_transaction.is_none());

    // 2. Failed final state.json commit retains backup during save and rolls back to v1 cleanly.
    // save #0 saves pending_transaction; save #1 is the final committed state.json write.
    inject_state_save_failure_after(1);
    let commit_err = runtime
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
        .unwrap_err();
    assert!(
        commit_err.contains("Injected state.json persistence failure"),
        "{commit_err}"
    );
    assert_eq!(std::fs::read(&exe_path).unwrap(), b"MZ-roblox-player-beta");
    let after_commit_fail = layout.load_state().unwrap();
    assert!(after_commit_fail.pending_transaction.is_none());
    assert_eq!(after_commit_fail.active_instance_id, baseline_instance);
    let (health, _) = inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(health, InstallHealth::Healthy);

    // 3. Failed rollback during failed final state commit retains unresolved pending_transaction + backup
    // and blocks destructive deploy until resolved.
    inject_state_save_failure_after(1);
    inject_next_rollback_rename_failure();
    let rb_fail_err = runtime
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
        .unwrap_err();
    assert!(rb_fail_err.contains("rollback failed"), "{rb_fail_err}");

    let unresolved = layout.load_state().unwrap();
    let pending = unresolved
        .pending_transaction
        .as_ref()
        .expect("pending_transaction must be retained when rollback fails");
    assert_eq!(pending.stage, InstallTransactionStage::RollbackFailed);
    assert!(pending.last_error.is_some());
    let backup_name = pending.previous_backup_dir_name.clone().unwrap();
    assert!(layout.versions_dir.join(&backup_name).is_dir());

    let (err_health, integrity) =
        inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(err_health, InstallHealth::Error);
    assert!(integrity.unwrap().summary.contains("requires recovery"));

    // 4. Startup recovery failure retains pending state + backup without discarding them.
    inject_next_rollback_rename_failure();
    let rec_err = recover_interrupted_installs_with_policy(
        &data_dir,
        AuthenticodePolicy::MockFn(mock_auth_ok),
    )
    .unwrap_err();
    assert!(
        rec_err.contains("Injected installation rollback rename failure"),
        "{rec_err}"
    );
    assert!(layout.load_state().unwrap().pending_transaction.is_some());
    assert!(layout.versions_dir.join(&backup_name).is_dir());

    // Calling deploy while recovery keeps failing refuses destructive deployment.
    inject_next_rollback_rename_failure();
    let blocked_deploy = runtime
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
        .unwrap_err();
    assert!(blocked_deploy.contains("Injected installation rollback rename failure"));
    assert!(layout.versions_dir.join(&backup_name).is_dir());

    // 5. Clearing fault allows subsequent restart recovery to restore v1 backup cleanly.
    let recovered = recover_interrupted_installs_with_policy(
        &data_dir,
        AuthenticodePolicy::MockFn(mock_auth_ok),
    )
    .unwrap();
    assert!(recovered.rolled_back_previous);
    assert!(recovered.cleared_pending_marker);
    assert!(layout.load_state().unwrap().pending_transaction.is_none());
    assert!(!layout.versions_dir.join(&backup_name).exists());
    assert_eq!(std::fs::read(&exe_path).unwrap(), b"MZ-roblox-player-beta");
    let (final_health, _) =
        inspect_managed_health(&data_dir, AuthenticodePolicy::MockFn(mock_auth_ok));
    assert_eq!(final_health, InstallHealth::Healthy);

    server_handle.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn protocol_registry_exact_backup_partial_failure_and_external_preservation() {
    use super::protocol::test_support::MemoryProtocolRegistry;
    use super::protocol::{
        ProtocolRegistryStore, REG_EXPAND_SZ_TYPE, REG_SZ_TYPE, RegistryValueBackup,
        apply_protocol_registration_with, capture_protocol_backup_with,
        restore_protocol_handler_with,
    };

    let mem = MemoryProtocolRegistry::default();
    let launcher_exe = Path::new(r"C:\Apps\RoLauncher\RoLauncher.exe");

    // Populate `roblox-player` with:
    // - empty string URL Protocol ("")
    // - missing default description value (None)
    // - REG_EXPAND_SZ command value
    // - missing DefaultIcon subkey
    // Leave `roblox` completely absent before registration.
    mem.ensure_empty_key("Software\\Classes\\roblox-player");
    mem.set_raw_value(
        "Software\\Classes\\roblox-player",
        "URL Protocol",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: String::new(),
        },
    );
    mem.set_raw_value(
        "Software\\Classes\\roblox-player\\shell\\open\\command",
        "",
        RegistryValueBackup {
            reg_type: REG_EXPAND_SZ_TYPE,
            data: r#"%LOCALAPPDATA%\Roblox\Versions\RobloxPlayerBeta.exe "%1""#.into(),
        },
    );

    let backup = capture_protocol_backup_with(&mem, launcher_exe).unwrap();

    // 1. Partial failure halfway through `roblox` rolls back both `roblox` and `roblox-player`.
    mem.fail_next_write_after(5);
    let partial_err = apply_protocol_registration_with(&mem, &backup, launcher_exe).unwrap_err();
    assert!(
        partial_err.contains("Injected registry write error"),
        "{partial_err}"
    );

    assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());
    assert!(mem.key_exists("Software\\Classes\\roblox-player").unwrap());
    assert!(
        !mem.key_exists("Software\\Classes\\roblox-player\\DefaultIcon")
            .unwrap()
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player", "")
            .unwrap(),
        None
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player", "URL Protocol")
            .unwrap(),
        Some(RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: String::new(),
        })
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
            .unwrap(),
        Some(RegistryValueBackup {
            reg_type: REG_EXPAND_SZ_TYPE,
            data: r#"%LOCALAPPDATA%\Roblox\Versions\RobloxPlayerBeta.exe "%1""#.into(),
        })
    );

    // 2. Clean registration updates both protocols.
    apply_protocol_registration_with(&mem, &backup, launcher_exe).unwrap();
    assert!(
        mem.key_exists("Software\\Classes\\roblox\\shell\\open\\command")
            .unwrap()
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
            .unwrap()
            .unwrap()
            .data,
        r#""C:\Apps\RoLauncher\RoLauncher.exe" --protocol-launch "%1""#
    );

    // 3. Another application updates `roblox-player` and deletes `roblox`'s command subkey.
    mem.set_raw_value(
        "Software\\Classes\\roblox-player\\shell\\open\\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: r#""C:\Apps\OtherLauncher\Other.exe" "%1""#.into(),
        },
    );
    mem.remove_raw_tree("Software\\Classes\\roblox\\shell\\open\\command");

    let outcome = restore_protocol_handler_with(&mem, &backup, false).unwrap();
    assert_eq!(
        outcome.preserved_external_protocols,
        vec!["roblox-player".to_string(), "roblox".to_string()]
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
            .unwrap()
            .unwrap()
            .data,
        r#""C:\Apps\OtherLauncher\Other.exe" "%1""#
    );

    // 4. When still owned by RoLauncher, normal restore exact-restores types, empty strings, missing values, and removes temporary tree.
    let backup2 = ProtocolBackup {
        keys: backup.keys.clone(),
    };
    mem.remove_raw_tree("Software\\Classes\\roblox");
    mem.set_raw_value(
        "Software\\Classes\\roblox-player\\shell\\open\\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: r#""C:\Apps\RoLauncher\RoLauncher.exe" --protocol-launch "%1""#.into(),
        },
    );
    // Test propagation when restoration fails on delete_value.
    mem.fail_next_delete_value();
    assert!(restore_protocol_handler_with(&mem, &backup2, false).is_err());

    // Re-apply and restore cleanly with exact verification.
    apply_protocol_registration_with(&mem, &backup, launcher_exe).unwrap();
    let clean_outcome = restore_protocol_handler_with(&mem, &backup, false).unwrap();
    assert!(clean_outcome.preserved_external_protocols.is_empty());
    assert!(!mem.key_exists("Software\\Classes\\roblox").unwrap());
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player", "")
            .unwrap(),
        None
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player", "URL Protocol")
            .unwrap(),
        Some(RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: String::new(),
        })
    );
    assert!(
        !mem.key_exists("Software\\Classes\\roblox-player\\DefaultIcon")
            .unwrap()
    );
    assert_eq!(
        mem.read_value("Software\\Classes\\roblox-player\\shell\\open\\command", "")
            .unwrap(),
        Some(RegistryValueBackup {
            reg_type: REG_EXPAND_SZ_TYPE,
            data: r#"%LOCALAPPDATA%\Roblox\Versions\RobloxPlayerBeta.exe "%1""#.into(),
        })
    );
}

#[test]
fn official_migration_verifies_manifest_and_falls_back_to_cdn_on_tampering_or_missing_archives() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let archives = build_fixture_player_archives();
    let manifest = manifest_from_archives(&archives);
    let archive_map: BTreeMap<String, Vec<u8>> = archives.iter().cloned().collect();
    let zip_downloads = Arc::new(AtomicUsize::new(0));

    #[derive(Clone)]
    struct MigServer {
        manifest: String,
        archives: BTreeMap<String, Vec<u8>>,
        zip_downloads: Arc<AtomicUsize>,
    }
    let state = MigServer {
        manifest: manifest.clone(),
        archives: archive_map,
        zip_downloads: zip_downloads.clone(),
    };
    let router = Router::new()
        .route(
            "/channel/common/{resource}",
            get(
                |State(st): State<MigServer>,
                 axum::extract::Path(resource): axum::extract::Path<String>| async move {
                    if resource == "version-migcheck-rbxPkgManifest.txt" {
                        return (StatusCode::OK, st.manifest.into_bytes());
                    }
                    if let Some(pkg_name) = resource.strip_prefix("version-migcheck-")
                        && let Some(bytes) = st.archives.get(pkg_name)
                    {
                        st.zip_downloads.fetch_add(1, Ordering::SeqCst);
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
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new(BootstrapperProgress::default()));
    let info = ClientVersionInfo {
        version: "0.749.0.7491426".into(),
        client_version_upload: "version-migcheck".into(),
        bootstrapper_version: String::new(),
    };

    // Helper creating an exact clean Official version folder matching `archives` + optional Downloads MD5 cache.
    let make_clean_official = |versions_root: &Path, dl_dir: Option<&Path>| {
        let ver_dir = versions_root.join("version-migcheck");
        std::fs::create_dir_all(ver_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(ver_dir.join("ssl")).unwrap();
        std::fs::create_dir_all(ver_dir.join("content/fonts/families")).unwrap();
        std::fs::create_dir_all(ver_dir.join("content/textures")).unwrap();
        std::fs::write(
            ver_dir.join("RobloxPlayerBeta.exe"),
            b"MZ-roblox-player-beta",
        )
        .unwrap();
        std::fs::write(
            ver_dir.join("RobloxPlayerBeta.dll"),
            b"MZ-roblox-player-dll",
        )
        .unwrap();
        std::fs::write(ver_dir.join("RobloxCrashHandler.exe"), b"MZ-crash-handler").unwrap();
        std::fs::write(ver_dir.join("WebView2Loader.dll"), b"MZ-webview2-loader").unwrap();
        std::fs::write(ver_dir.join("shaders/d3d11.pack"), b"shader-data").unwrap();
        std::fs::write(ver_dir.join("ssl/cacert.pem"), b"pem-data").unwrap();
        std::fs::write(
            ver_dir.join("content/fonts/families/BuilderSans.json"),
            b"{}",
        )
        .unwrap();
        std::fs::write(ver_dir.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();
        if let Some(dl) = dl_dir {
            std::fs::create_dir_all(dl).unwrap();
            for (_name, bytes) in &archives {
                std::fs::write(dl.join(md5_bytes(bytes)), bytes).unwrap();
            }
        }
        ver_dir
    };

    // 1. Clean official installation + MD5-verified local archives migrates with 0 CDN ZIP downloads.
    let off_root_1 = temp_dir("mig-off1");
    let off_dl_1 = temp_dir("mig-dl1");
    let data_1 = temp_dir("mig-data1");
    make_clean_official(&off_root_1, Some(&off_dl_1));
    zip_downloads.store(0, Ordering::SeqCst);
    let st1 = runtime
        .block_on(deploy_version(
            &data_1,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_1),
            Some(&off_dl_1),
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(zip_downloads.load(Ordering::SeqCst), 0);
    assert_eq!(st1.active_version_guid.as_deref(), Some("version-migcheck"));

    // 2. Modified file in official install rejects migration (verified clean file replaces tampered file).
    let off_root_2 = temp_dir("mig-off2");
    let off_dl_2 = temp_dir("mig-dl2");
    let data_2 = temp_dir("mig-data2");
    let off_ver_2 = make_clean_official(&off_root_2, Some(&off_dl_2));
    std::fs::write(off_ver_2.join("ssl/cacert.pem"), b"tampered-pem").unwrap();
    zip_downloads.store(0, Ordering::SeqCst);
    runtime
        .block_on(deploy_version(
            &data_2,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_2),
            Some(&off_dl_2),
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(
        std::fs::read(
            ManagedLayout::from_data_dir(&data_2)
                .version_dir("version-migcheck")
                .join("ssl/cacert.pem")
        )
        .unwrap(),
        b"pem-data"
    );

    // 3. Unexpected executable/DLL in official install rejects migration and is absent from managed target.
    let off_root_3 = temp_dir("mig-off3");
    let off_dl_3 = temp_dir("mig-dl3");
    let data_3 = temp_dir("mig-data3");
    let off_ver_3 = make_clean_official(&off_root_3, Some(&off_dl_3));
    std::fs::write(off_ver_3.join("dxgi.dll"), b"third-party-mod").unwrap();
    runtime
        .block_on(deploy_version(
            &data_3,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_3),
            Some(&off_dl_3),
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert!(
        !ManagedLayout::from_data_dir(&data_3)
            .version_dir("version-migcheck")
            .join("dxgi.dll")
            .exists()
    );

    // 4. Incomplete official install without local verified archives rejects migration and downloads from CDN.
    let off_root_4 = temp_dir("mig-off4");
    let data_4 = temp_dir("mig-data4");
    let off_ver_4 = make_clean_official(&off_root_4, None);
    std::fs::remove_file(off_ver_4.join("ssl/cacert.pem")).unwrap();
    zip_downloads.store(0, Ordering::SeqCst);
    runtime
        .block_on(deploy_version(
            &data_4,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_4),
            None,
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(zip_downloads.load(Ordering::SeqCst), 5);

    // 5. Complete official install without local verified archives cannot establish integrity and falls back to CDN ZIPs.
    let off_root_5 = temp_dir("mig-off5");
    let data_5 = temp_dir("mig-data5");
    make_clean_official(&off_root_5, None);
    zip_downloads.store(0, Ordering::SeqCst);
    runtime
        .block_on(deploy_version(
            &data_5,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_5),
            None,
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(zip_downloads.load(Ordering::SeqCst), 5);

    // Also verify missing local archive (e.g. ssl.zip absent) forces fallback when tampered file exists.
    let off_root_6 = temp_dir("mig-off6");
    let off_dl_6 = temp_dir("mig-dl6");
    let data_6 = temp_dir("mig-data6");
    let off_ver_6 = make_clean_official(&off_root_6, Some(&off_dl_6));
    std::fs::write(off_ver_6.join("dxgi.dll"), b"mod").unwrap();
    // Corrupt one local download so CDN download must replace it.
    let ssl_md5 = &archives[3].1;
    std::fs::remove_file(off_dl_6.join(md5_bytes(ssl_md5))).unwrap();
    zip_downloads.store(0, Ordering::SeqCst);
    runtime
        .block_on(deploy_version(
            &data_6,
            &http,
            &endpoints,
            &info,
            "production",
            2,
            true,
            Some(&off_root_6),
            Some(&off_dl_6),
            AuthenticodePolicy::MockFn(mock_auth_ok),
            &cancel,
            &progress,
        ))
        .unwrap();
    assert_eq!(zip_downloads.load(Ordering::SeqCst), 1);

    server_handle.abort();
    for d in [
        off_root_1, off_dl_1, data_1, off_root_2, off_dl_2, data_2, off_root_3, off_dl_3, data_3,
        off_root_4, data_4, off_root_5, data_5, off_root_6, off_dl_6, data_6,
    ] {
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn protocol_registration_sets_friendly_app_name_clears_muicache_and_restores_cleanly() {
    use super::protocol::test_support::MemoryProtocolRegistry;
    use super::protocol::{
        PROTOCOL_FRIENDLY_APP_NAME, ProtocolRegistryStore, REG_SZ_TYPE, RegistryValueBackup,
        apply_protocol_registration_with, capture_protocol_backup_with,
        restore_protocol_handler_with,
    };

    let mem = MemoryProtocolRegistry::default();
    let launcher_exe = Path::new(r"\\?\C:\Apps\RoLauncher\RoLauncher.exe");
    let muicache_key = r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
    let muicache_val = r"C:\Apps\RoLauncher\RoLauncher.exe.FriendlyAppName".to_string();
    mem.set_raw_value(
        muicache_key,
        &muicache_val,
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: "RoLauncher account mananger".into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\shell\open\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: r#""C:\Roblox\RobloxPlayerBeta.exe" "%1""#.into(),
        },
    );

    let backup = capture_protocol_backup_with(&mem, launcher_exe).unwrap();
    apply_protocol_registration_with(&mem, &backup, launcher_exe).unwrap();

    for proto in ["roblox-player", "roblox"] {
        assert_eq!(
            mem.read_value(
                &format!(r"Software\Classes\{proto}\shell\open"),
                "FriendlyAppName"
            )
            .unwrap()
            .unwrap()
            .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
        assert_eq!(
            mem.read_value(
                &format!(r"Software\Classes\{proto}\Application"),
                "ApplicationName"
            )
            .unwrap()
            .unwrap()
            .data,
            PROTOCOL_FRIENDLY_APP_NAME
        );
    }
    assert_eq!(
        mem.read_value(
            r"Software\Classes\Applications\RoLauncher.exe",
            "FriendlyAppName"
        )
        .unwrap()
        .unwrap()
        .data,
        PROTOCOL_FRIENDLY_APP_NAME
    );
    assert_eq!(mem.read_value(muicache_key, &muicache_val).unwrap(), None);

    restore_protocol_handler_with(&mem, &backup, false).unwrap();
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\shell\open",
            "FriendlyAppName"
        )
        .unwrap(),
        None
    );
    assert!(
        !mem.key_exists(r"Software\Classes\roblox-player\Application")
            .unwrap()
    );
    assert!(!mem.key_exists(r"Software\Classes\roblox").unwrap());
}

#[test]
fn legacy_v302_protocol_backup_distinguishes_uncaptured_from_confirmed_absent_and_preserves_unknown_values()
 {
    use super::protocol::test_support::MemoryProtocolRegistry;
    use super::protocol::{
        CapturedRegistryValue, PROTOCOL_FRIENDLY_APP_NAME, ProtocolBackup, ProtocolRegistryStore,
        REG_EXPAND_SZ_TYPE, REG_SZ_TYPE, RegistryValueBackup, apply_protocol_registration_with,
        capture_protocol_backup_with, restore_protocol_handler_with,
    };

    // Actual v3.0.2 serialized backup: `exact_schema_v2 = true`, omitting display-name fields.
    let v302_json = serde_json::json!({
        "keys": [
            {
                "protocol": "roblox-player",
                "existed": true,
                "command": "\"C:\\Roblox\\Versions\\version-old\\RobloxPlayerBeta.exe\" \"%1\"",
                "default_icon": "C:\\Roblox\\Versions\\version-old\\RobloxPlayerBeta.exe",
                "description": "URL: Roblox Protocol",
                "exact_schema_v2": true,
                "default_icon_key_existed": true,
                "shell_key_existed": true,
                "shell_open_key_existed": true,
                "shell_open_command_key_existed": true,
                "description_value": { "reg_type": REG_SZ_TYPE, "data": "URL: Roblox Protocol" },
                "url_protocol_value": { "reg_type": REG_SZ_TYPE, "data": "" },
                "default_icon_value": {
                    "reg_type": REG_SZ_TYPE,
                    "data": "C:\\Roblox\\Versions\\version-old\\RobloxPlayerBeta.exe"
                },
                "command_value": {
                    "reg_type": REG_SZ_TYPE,
                    "data": "\"C:\\Roblox\\Versions\\version-old\\RobloxPlayerBeta.exe\" \"%1\""
                },
                "registered_command": "\"C:\\Apps\\RoLauncher\\RoLauncher.exe\" --protocol-launch \"%1\"",
                "registered_icon": "C:\\Apps\\RoLauncher\\RoLauncher.exe"
            }
        ]
    });
    let legacy_backup: ProtocolBackup = serde_json::from_value(v302_json).unwrap();
    let legacy_entry = &legacy_backup.keys[0];
    assert_eq!(
        legacy_entry.friendly_app_name_state(),
        CapturedRegistryValue::Unknown
    );
    assert_eq!(
        legacy_entry.application_name_state(),
        CapturedRegistryValue::Unknown
    );
    assert_eq!(legacy_entry.application_key_existed_state(), None);

    // 1. Unknown values present in registry (plus unrelated Application value) must be preserved.
    let mem = MemoryProtocolRegistry::default();
    let reg_cmd = "\"C:\\Apps\\RoLauncher\\RoLauncher.exe\" --protocol-launch \"%1\"";
    mem.set_raw_value(
        r"Software\Classes\roblox-player\shell\open\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: reg_cmd.into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\shell\open",
        "FriendlyAppName",
        RegistryValueBackup {
            reg_type: REG_EXPAND_SZ_TYPE,
            data: "Roblox Player Custom".into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\Application",
        "ApplicationName",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: "Roblox".into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\Application",
        "AppUserModelID",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: "Roblox.Client".into(),
        },
    );
    restore_protocol_handler_with(&mem, &legacy_backup, false).unwrap();
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\shell\open",
            "FriendlyAppName"
        )
        .unwrap()
        .unwrap(),
        RegistryValueBackup {
            reg_type: REG_EXPAND_SZ_TYPE,
            data: "Roblox Player Custom".into(),
        }
    );
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\Application",
            "ApplicationName"
        )
        .unwrap()
        .unwrap()
        .data,
        "Roblox"
    );
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\Application",
            "AppUserModelID"
        )
        .unwrap()
        .unwrap()
        .data,
        "Roblox.Client"
    );

    // 2. When Registry currently holds "RoLauncher" while backup state is Unknown, restore
    // deletes only the RoLauncher values and preserves any unknown empty Application key.
    mem.set_raw_value(
        r"Software\Classes\roblox-player\shell\open\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: reg_cmd.into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\shell\open",
        "FriendlyAppName",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: PROTOCOL_FRIENDLY_APP_NAME.into(),
        },
    );
    mem.set_raw_value(
        r"Software\Classes\roblox-player\Application",
        "ApplicationName",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: PROTOCOL_FRIENDLY_APP_NAME.into(),
        },
    );
    mem.delete_value(
        r"Software\Classes\roblox-player\Application",
        "AppUserModelID",
    )
    .unwrap();
    restore_protocol_handler_with(&mem, &legacy_backup, false).unwrap();
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\shell\open",
            "FriendlyAppName"
        )
        .unwrap(),
        None
    );
    assert_eq!(
        mem.read_value(
            r"Software\Classes\roblox-player\Application",
            "ApplicationName"
        )
        .unwrap(),
        None
    );
    assert!(
        mem.key_exists(r"Software\Classes\roblox-player\Application")
            .unwrap()
    );

    // 3. Freshly captured backup confirms absent display names and deletes created empty Application key,
    // while keeping pre-existing empty Application key on `roblox`.
    mem.remove_raw_tree(r"Software\Classes\roblox-player\Application");
    mem.ensure_empty_key(r"Software\Classes\roblox\Application");
    mem.set_raw_value(
        r"Software\Classes\roblox\shell\open\command",
        "",
        RegistryValueBackup {
            reg_type: REG_SZ_TYPE,
            data: "\"C:\\Roblox\\Versions\\version-old\\RobloxPlayerBeta.exe\" \"%1\"".into(),
        },
    );
    let launcher_exe = Path::new(r"C:\Apps\RoLauncher\RoLauncher.exe");
    let fresh_backup = capture_protocol_backup_with(&mem, launcher_exe).unwrap();
    assert_eq!(
        fresh_backup.keys[0].friendly_app_name_state(),
        CapturedRegistryValue::Absent
    );
    assert_eq!(
        fresh_backup.keys[0].application_name_state(),
        CapturedRegistryValue::Absent
    );
    assert_eq!(
        fresh_backup.keys[0].application_key_existed_state(),
        Some(false)
    );
    assert_eq!(
        fresh_backup.keys[1].application_key_existed_state(),
        Some(true)
    );

    apply_protocol_registration_with(&mem, &fresh_backup, launcher_exe).unwrap();
    restore_protocol_handler_with(&mem, &fresh_backup, false).unwrap();
    assert!(
        !mem.key_exists(r"Software\Classes\roblox-player\Application")
            .unwrap()
    );
    assert!(
        mem.key_exists(r"Software\Classes\roblox\Application")
            .unwrap()
    );
    assert_eq!(
        mem.read_value(r"Software\Classes\roblox\Application", "ApplicationName")
            .unwrap(),
        None
    );
}
