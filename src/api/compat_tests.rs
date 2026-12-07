#![cfg(windows)]

use crate::{
    api,
    engine::Engine,
    model::{JoinType, ServerSelection},
    store::Store,
};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

#[tokio::test]
async fn accepted_stop_reports_stopping_and_a_pending_operation_with_the_process_retained() {
    let path = std::env::temp_dir().join(format!("rbx-api-stop-{}", uuid::Uuid::new_v4()));
    let store = Store::new(path.clone()).unwrap();
    let mut database = crate::model::Database {
        version: 2,
        ..Default::default()
    };
    let mut account = crate::model::Account::new("1".into(), "fixture".into());
    account.desired_running = true;
    account.tracker = Some("123456789012".into());
    account.process = Some(crate::model::ProcessIdentity {
        pid: 4242,
        creation_time: "fixture-start".into(),
        tracker: account.tracker.clone().unwrap(),
        generation: account.generation,
    });
    database.accounts.push(crate::model::SavedAccount {
        account,
        encrypted_session: String::new(),
    });
    store.save(&database).unwrap();
    let engine = Engine::open(store, "fixture".into()).unwrap();
    let app = api::router(engine.clone());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/accounts/1/stop")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let operation: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(operation["state"], "queued");
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/status")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snapshot["accounts"][0]["status"], "stopping");
    assert_eq!(snapshot["accounts"][0]["desired_running"], false);
    assert_eq!(snapshot["accounts"][0]["process"]["pid"], 4242);
    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn external_cleanup_requires_separate_persisted_opt_in() {
    let path = std::env::temp_dir().join(format!("rbx-cleanup-setting-{}", uuid::Uuid::new_v4()));
    let store = Store::new(path.clone()).unwrap();
    let mut legacy = serde_json::to_value(crate::model::Database::default()).unwrap();
    legacy["version"] = serde_json::json!(2);
    legacy
        .as_object_mut()
        .unwrap()
        .remove("external_background_cleanup_enabled");
    store
        .save(&serde_json::from_value(legacy).unwrap())
        .unwrap();
    let engine = Engine::open(store, "fixture".into()).unwrap();
    assert!(!engine.snapshot().external_background_cleanup_enabled);
    engine.set_multi_instance(false).unwrap();
    assert!(!engine.snapshot().external_background_cleanup_enabled);
    let app = api::router(engine.clone());
    for (uri, auth, body, expected) in [
        (
            "startup-cleanup",
            false,
            r#"{"external_background_cleanup_enabled":true}"#,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "startup-cleanup",
            true,
            r#"{"external_background_cleanup_enabled":"true"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "game",
            true,
            r#"{"external_background_cleanup_enabled":true,"multi_instance_enabled":true}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "game",
            true,
            r#"{"external_background_cleanup_enabled":true}"#,
            StatusCode::NO_CONTENT,
        ),
    ] {
        let mut request = Request::builder()
            .method("PATCH")
            .uri(format!("/v1/settings/{uri}"))
            .header("content-type", "application/json");
        if auth {
            request = request.header("authorization", format!("Bearer {}", engine.token()));
        }
        assert_eq!(
            app.clone()
                .oneshot(request.body(Body::from(body)).unwrap())
                .await
                .unwrap()
                .status(),
            expected
        );
        assert_eq!(
            engine.snapshot().external_background_cleanup_enabled,
            expected == StatusCode::NO_CONTENT
        );
        assert!(!engine.snapshot().multi_instance_enabled);
    }
    drop(app);
    drop(engine);
    let reopened = Engine::open(Store::new(path.clone()).unwrap(), "fixture".into()).unwrap();
    assert!(reopened.snapshot().external_background_cleanup_enabled);
    assert!(!reopened.snapshot().active_multi_instance);
    reopened.set_external_background_cleanup(false).unwrap();
    drop(reopened);
    let reopened = Engine::open(Store::new(path.clone()).unwrap(), "fixture".into()).unwrap();
    assert!(!reopened.snapshot().external_background_cleanup_enabled);
    drop(reopened);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn instance_preference_works_through_game_settings_and_existing_alias() {
    let path = std::env::temp_dir().join(format!("rbx-settings-compat-{}", uuid::Uuid::new_v4()));
    let engine = Engine::open(Store::new(path.clone()).unwrap(), "fixture".into()).unwrap();
    let app = api::router(engine.clone());
    for (uri, auth, body, expected) in [
        (
            "game",
            false,
            r#"{"multi_instance_enabled":false}"#,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "game",
            true,
            r#"{"multi_instance_enabled":"false"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "game",
            true,
            r#"{"server_selection":"invalid","join_type":"friend","multi_instance_enabled":false}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "game",
            true,
            r#"{"multi_instance_enabled":false}"#,
            StatusCode::NO_CONTENT,
        ),
        (
            "instances",
            true,
            r#"{"multi_instance_enabled":true}"#,
            StatusCode::NO_CONTENT,
        ),
        (
            "game",
            true,
            r#"{"multi_instance_enabled":false}"#,
            StatusCode::NO_CONTENT,
        ),
    ] {
        let before = engine.snapshot().multi_instance_enabled;
        let mut request = Request::builder()
            .method("PATCH")
            .uri(format!("/v1/settings/{uri}"))
            .header("content-type", "application/json");
        if auth {
            request = request.header("authorization", format!("Bearer {}", engine.token()));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        let state = engine.snapshot();
        assert_eq!(
            state.multi_instance_enabled,
            if expected == StatusCode::NO_CONTENT {
                uri == "instances"
            } else {
                before
            }
        );
        assert!(state.active_multi_instance);
        assert_eq!(state.server_selection, ServerSelection::Smart);
        assert_eq!(state.join_type, JoinType::Random);
    }
    drop(app);
    drop(engine);
    let reopened = Engine::open(Store::new(path.clone()).unwrap(), "fixture".into()).unwrap();
    assert!(!reopened.snapshot().multi_instance_enabled);
    assert!(!reopened.snapshot().active_multi_instance);
    drop(reopened);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn resources_endpoints_enforce_auth_redact_secrets_and_serve_concurrent_readers() {
    let path = std::env::temp_dir().join(format!("rbx-api-resources-{}", uuid::Uuid::new_v4()));
    let store = Store::new(path.clone()).unwrap();
    let mut database = crate::model::Database {
        version: 2,
        ..Default::default()
    };
    let mut account = crate::model::Account::new("acc-1".into(), "resource_user".into());
    account.alias = "Farm One".into();
    let secret_job = uuid::Uuid::new_v4();
    account.target = Some(crate::model::Target {
        place_id: 1818,
        job_id: Some(secret_job),
        private_server_link: Some(
            "https://www.roblox.com/games/1818?privateServerLinkCode=SECRET_LINK".into(),
        ),
    });
    database.accounts.push(crate::model::SavedAccount {
        account,
        encrypted_session: "SECRET_ENCRYPTED_COOKIE".into(),
    });
    store.save(&database).unwrap();

    let engine = Engine::open(store, "fixture".into()).unwrap();
    let app = api::router(engine.clone());

    for uri in [
        "/v1/resources",
        "/v1/resources/accounts/acc-1",
        "/v1/resources/events",
    ] {
        let unauth = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED, "{uri}");

        let cross_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("origin", "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN, "{uri}");
    }

    assert!(engine.latest_resources(false).is_none());
    for (uri, should_sample) in [
        ("/v1/status", false),
        ("/v1/status?observe_players=true", true),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(engine.latest_resources(false).is_some(), should_sample);
    }

    // Concurrent readers safely share one snapshot without corrupting or panicking.
    let req_a = app.clone().oneshot(
        Request::builder()
            .uri("/v1/resources?history=true&seconds=15")
            .header("authorization", format!("Bearer {}", engine.token()))
            .body(Body::empty())
            .unwrap(),
    );
    let req_b = app.clone().oneshot(
        Request::builder()
            .uri("/v1/resources?history=true&seconds=5")
            .header("authorization", format!("Bearer {}", engine.token()))
            .body(Body::empty())
            .unwrap(),
    );
    let (res_a, res_b) = tokio::join!(req_a, req_b);
    let res_a = res_a.unwrap();
    let res_b = res_b.unwrap();
    assert_eq!(res_a.status(), StatusCode::OK);
    assert_eq!(res_b.status(), StatusCode::OK);
    let bytes_a = axum::body::to_bytes(res_a.into_body(), 256 * 1024)
        .await
        .unwrap();
    let text_a = String::from_utf8(bytes_a.to_vec()).unwrap();
    assert!(!text_a.contains("SECRET_ENCRYPTED_COOKIE"));
    assert!(!text_a.contains("SECRET_LINK"));
    assert!(!text_a.contains(&secret_job.to_string()));
    assert!(!text_a.contains(engine.token()));

    let json_a: serde_json::Value = serde_json::from_str(&text_a).unwrap();
    assert_eq!(json_a["metadata"]["cpu_normalization"], "machine_percent");
    assert_eq!(json_a["metadata"]["memory_units"], "bytes");
    assert!(json_a["timestamp"].as_str().is_some());
    assert!(json_a["sample_age_ms"].as_u64().is_some());
    assert_eq!(json_a["aggregates"]["running_instances"], 0);
    assert_eq!(json_a["aggregates"]["total_accounts"], 1);
    assert!(json_a["history"].as_array().is_some_and(|h| !h.is_empty()));

    // Account endpoint returns known account & 404 on missing account.
    let acc_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/resources/accounts/acc-1?history=true")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acc_res.status(), StatusCode::OK);
    let acc_body = axum::body::to_bytes(acc_res.into_body(), 128 * 1024)
        .await
        .unwrap();
    let acc_text = String::from_utf8(acc_body.to_vec()).unwrap();
    assert!(!acc_text.contains("SECRET"));
    let acc_json: serde_json::Value = serde_json::from_str(&acc_text).unwrap();
    assert_eq!(acc_json["account"]["account_id"], "acc-1");
    assert_eq!(acc_json["account"]["display_name"], "Farm One");
    assert_eq!(acc_json["account"]["availability"], "exited");
    assert!(acc_json["history"].as_array().is_some());

    let missing_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/resources/accounts/nonexistent")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_res.status(), StatusCode::NOT_FOUND);

    // SSE endpoint returns OK text/event-stream and emits an initial `resources` event.
    let sse_res = app
        .oneshot(
            Request::builder()
                .uri("/v1/resources/events")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_res.status(), StatusCode::OK);
    use futures_util::StreamExt;
    let mut stream = sse_res.into_body().into_data_stream();
    let first_chunk = stream.next().await.unwrap().unwrap();
    let frame_text = String::from_utf8_lossy(&first_chunk);
    assert!(frame_text.contains("event: resources"), "{frame_text}");
    assert!(frame_text.contains("machine_percent"), "{frame_text}");

    drop(engine);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn fastflags_api_persists_validates_detects_running_clients_and_restores_backups() {
    let data_path = std::env::temp_dir().join(format!("rbx-ff-data-{}", uuid::Uuid::new_v4()));
    let versions_path =
        std::env::temp_dir().join(format!("rbx-ff-versions-{}", uuid::Uuid::new_v4()));
    let ver_a = versions_path.join("version-a");
    std::fs::create_dir_all(ver_a.join("ClientSettings")).unwrap();
    std::fs::write(ver_a.join("RobloxPlayerBeta.exe"), b"player-a").unwrap();
    let initial_disk = br#"{"ExternalKeep":"ok"}"#;
    std::fs::write(
        ver_a.join("ClientSettings").join("ClientAppSettings.json"),
        initial_disk,
    )
    .unwrap();

    // Legacy v2 database without `fastflags` field must load cleanly.
    let store = Store::new(data_path.clone()).unwrap();
    let mut legacy = serde_json::to_value(crate::model::Database::default()).unwrap();
    legacy["version"] = serde_json::json!(2);
    legacy.as_object_mut().unwrap().remove("fastflags");
    store
        .save(&serde_json::from_value(legacy).unwrap())
        .unwrap();

    let mut engine = Engine::open(store, "fixture".into()).unwrap();
    engine.set_official_installation_fixture(versions_path.clone(), Some("version-a".into()));
    engine.set_running_players_for_test(2);
    let app = api::router(engine.clone());

    // 401 without bearer token.
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/settings/fastflags")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // GET returns defaults + 18-flag catalog + discovered version-a.
    let get_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/settings/fastflags")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);
    let view: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(get_res.into_body(), 128 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view["sync_enabled"], false);
    assert_eq!(view["catalog"].as_array().unwrap().len(), 18);
    assert_eq!(view["installation"]["active_version"], "version-a");

    // Validate mixed supported + unsupported JSON.
    let val_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/fastflags/validate")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"json":"{\"FIntDebugForceMSAASamples\":2,\"DFIntTaskSchedulerTargetFps\":120}"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(val_res.status(), StatusCode::OK);
    let val_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(val_res.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(val_json["valid"], false);
    assert_eq!(
        val_json["inspection"]["supported"]["FIntDebugForceMSAASamples"],
        "2"
    );
    assert_eq!(
        val_json["inspection"]["unsupported"]["DFIntTaskSchedulerTargetFps"],
        "120"
    );

    // PUT rejects unsupported flags.
    let bad_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/fastflags")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"sync_enabled":true,"flags":{"DFIntTaskSchedulerTargetFps":"120"},"expected_revision":0,"conflict_policy":"require_clean"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_put.status(), StatusCode::BAD_REQUEST);

    // PUT valid allowlisted flag -> writes ClientAppSettings.json, creates pre_first_apply backup, and reports restart_required for 2 running players.
    let ok_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/fastflags")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"sync_enabled":true,"flags":{"FIntDebugForceMSAASamples":"2"},"expected_revision":0,"conflict_policy":"require_clean"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_put.status(), StatusCode::OK);
    let saved_view: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(ok_put.into_body(), 128 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved_view["revision"], 1);
    assert_eq!(saved_view["sync_status"]["kind"], "restart_required");
    assert_eq!(saved_view["sync_status"]["running_roblox_count"], 2);
    assert_eq!(saved_view["sync_status"]["restart_required"], true);
    let pre_apply_backup = saved_view["backups"][0]["name"]
        .as_str()
        .unwrap()
        .to_string();

    // Stale revision rejected.
    let stale_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/fastflags")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"sync_enabled":true,"flags":{"FIntDebugForceMSAASamples":"4"},"expected_revision":0,"conflict_policy":"require_clean"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale_put.status(), StatusCode::BAD_REQUEST);

    // Restoring pre_first_apply backup restores original disk bytes and sync_enabled=false.
    let restore_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/v1/settings/fastflags/backups/{pre_apply_backup}/restore"
                ))
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restore_res.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(ver_a.join("ClientSettings").join("ClientAppSettings.json")).unwrap(),
        initial_disk
    );

    // Re-apply and test persistence across Engine restart + version update detection + pre-launch sync.
    let ok_put2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/fastflags")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"sync_enabled":true,"flags":{"DFFlagDisableDPIScale":"True"},"expected_revision":2,"conflict_policy":"require_clean"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_put2.status(), StatusCode::OK);

    drop(app);
    drop(engine);

    let reopened = Engine::open(Store::new(data_path.clone()).unwrap(), "fixture".into()).unwrap();
    let ver_b = versions_path.join("version-b");
    std::fs::create_dir_all(&ver_b).unwrap();
    std::fs::write(ver_b.join("RobloxPlayerBeta.exe"), b"player-b").unwrap();
    reopened.set_official_installation_fixture(versions_path.clone(), Some("version-b".into()));

    let after_reopen = reopened.fastflags_view();
    assert!(after_reopen.sync_enabled);
    assert_eq!(
        after_reopen
            .flags
            .get("DFFlagDisableDPIScale")
            .map(String::as_str),
        Some("True")
    );
    assert_eq!(
        after_reopen.sync_status.kind,
        crate::fastflags::SyncStatusKind::VersionUpdateDetected
    );

    // Pre-launch sync writes ClientAppSettings.json into newly active version-b.
    reopened.sync_fastflags_before_launch();
    let ver_b_settings = ver_b.join("ClientSettings").join("ClientAppSettings.json");
    assert!(ver_b_settings.is_file());
    let ver_b_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ver_b_settings).unwrap()).unwrap();
    assert_eq!(ver_b_json["DFFlagDisableDPIScale"], "True");

    // Reset clears managed flags.
    let reset_view = reopened.reset_fastflags().unwrap();
    assert!(reset_view.flags.is_empty());

    drop(reopened);
    std::fs::remove_dir_all(data_path).unwrap();
    std::fs::remove_dir_all(versions_path).unwrap();
}

#[tokio::test]
async fn customization_api_imports_saves_detects_running_clients_exports_and_restores_backups() {
    let data_path = std::env::temp_dir().join(format!("cust-api-data-{}", uuid::Uuid::new_v4()));
    let versions_path = std::env::temp_dir().join(format!("cust-api-ver-{}", uuid::Uuid::new_v4()));
    let fixture_dir = std::env::temp_dir().join(format!("cust-api-fix-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let ver_a = versions_path.join("version-a");
    let cursors_dir = ver_a.join("content/textures/Cursors/KeyboardMouse");
    std::fs::create_dir_all(&cursors_dir).unwrap();
    std::fs::write(ver_a.join("RobloxPlayerBeta.exe"), b"player-a").unwrap();

    let mut orig_png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut orig_png, 16, 16);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![255u8; 16 * 16 * 4]).unwrap();
    }
    let arrow_a = cursors_dir.join("ArrowCursor.png");
    std::fs::write(&arrow_a, &orig_png).unwrap();

    let mut custom_png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut custom_png, 32, 32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let data: Vec<u8> = std::iter::repeat_n([0u8, 128, 255, 255], 32 * 32)
            .flatten()
            .collect();
        w.write_image_data(&data).unwrap();
    }
    let import_png = fixture_dir.join("cursor.png");
    std::fs::write(&import_png, &custom_png).unwrap();

    let store = Store::new(data_path.clone()).unwrap();
    let mut engine = Engine::open(store, "fixture".into()).unwrap();
    engine.set_official_installation_fixture(versions_path.clone(), Some("version-a".into()));
    engine.set_running_players_for_test(1);
    let app = api::router(engine.clone());

    // Unauthenticated request rejected.
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/settings/customization")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Import valid cursor asset.
    let import_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/import-asset")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "slot_id": "cursor_arrow",
                        "path": import_png.to_string_lossy(),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(import_res.status(), StatusCode::OK);
    let import_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(import_res.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let storage_file = import_body["asset"]["storage_file"]
        .as_str()
        .unwrap()
        .to_string();

    // Fetch asset bytes for preview.
    let asset_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/settings/customization/assets/{storage_file}"))
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(asset_res.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(asset_res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .as_ref(),
        custom_png.as_slice()
    );

    // Save & apply -> writes ArrowCursor.png and reports restart_required because 1 client is running.
    let put_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/customization")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "sync_enabled": true,
                        "slots": { "cursor_arrow": import_body["asset"] },
                        "font_mapping": { "mode": "all_installed", "selected_families": [] },
                        "expected_revision": 0,
                        "conflict_policy": "require_clean"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);
    let view: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(put_res.into_body(), 131072)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view["sync_status"]["kind"], "restart_required");
    assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_png);

    // Create manual backup, reset to defaults, then restore backup.
    let backup_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/backups")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup_res.status(), StatusCode::OK);
    let backup_view: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(backup_res.into_body(), 131072)
            .await
            .unwrap(),
    )
    .unwrap();
    let backup_name = backup_view["backups"][0]["name"]
        .as_str()
        .unwrap()
        .to_string();

    let reset_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/reset")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_res.status(), StatusCode::OK);
    assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_png);

    let restore_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/v1/settings/customization/backups/{backup_name}/restore"
                ))
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restore_res.status(), StatusCode::OK);
    assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_png);

    // Export package
    let pkg_out = fixture_dir.join("export.rocustom.json");
    let export_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/export")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "format": "rocustom",
                        "destination_path": pkg_out.to_string_lossy(),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_res.status(), StatusCode::OK);
    assert!(pkg_out.is_file());

    drop(app);
    drop(engine);
    std::fs::remove_dir_all(data_path).unwrap();
    std::fs::remove_dir_all(versions_path).unwrap();
    std::fs::remove_dir_all(fixture_dir).unwrap();
}

#[tokio::test]
async fn customization_api_rejects_cross_slot_substitution_inconsistent_metadata_and_tampered_restore_or_export()
 {
    let data_path = std::env::temp_dir().join(format!("cust-sec-data-{}", uuid::Uuid::new_v4()));
    let versions_path = std::env::temp_dir().join(format!("cust-sec-ver-{}", uuid::Uuid::new_v4()));
    let fixture_dir = std::env::temp_dir().join(format!("cust-sec-fix-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let ver_a = versions_path.join("version-a");
    let cursors_dir = ver_a.join("content/textures/Cursors/KeyboardMouse");
    std::fs::create_dir_all(&cursors_dir).unwrap();
    std::fs::write(ver_a.join("RobloxPlayerBeta.exe"), b"player-a").unwrap();

    let mut orig_png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut orig_png, 16, 16);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![255u8; 16 * 16 * 4]).unwrap();
    }
    let arrow_a = cursors_dir.join("ArrowCursor.png");
    std::fs::write(&arrow_a, &orig_png).unwrap();

    let mut custom_png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut custom_png, 32, 32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let data: Vec<u8> = std::iter::repeat_n([0u8, 128, 255, 255], 32 * 32)
            .flatten()
            .collect();
        w.write_image_data(&data).unwrap();
    }
    let import_png = fixture_dir.join("cursor.png");
    std::fs::write(&import_png, &custom_png).unwrap();

    // Valid TTF font & MP3 fixtures
    let ttf_bytes = crate::customization::make_sfnt_font("Fixture Sans", false, false);
    let import_ttf = fixture_dir.join("font.ttf");
    std::fs::write(&import_ttf, &ttf_bytes).unwrap();

    let mut mp3 = vec![0xFFu8, 0xFB, 0x90, 0x00];
    mp3.resize(417 * 4, 0x55);
    let import_mp3 = fixture_dir.join("jump.mp3");
    std::fs::write(&import_mp3, &mp3).unwrap();

    let store = Store::new(data_path.clone()).unwrap();
    let engine = Engine::open(store, "fixture".into()).unwrap();
    engine.set_official_installation_fixture(versions_path.clone(), Some("version-a".into()));
    let app = api::router(engine.clone());

    let import_slot = |slot_id: &str, path: &std::path::Path| {
        let app = app.clone();
        let token = engine.token().to_string();
        let slot = slot_id.to_string();
        let path_str = path.to_string_lossy().into_owned();
        async move {
            let res = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/settings/customization/import-asset")
                        .header("authorization", format!("Bearer {token}"))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({ "slot_id": slot, "path": path_str }).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(res.into_body(), 65536).await.unwrap(),
            )
            .unwrap();
            body["asset"].clone()
        }
    };

    let png_asset = import_slot("cursor_arrow", &import_png).await;
    let ttf_asset = import_slot("font_custom", &import_ttf).await;
    let mp3_asset = import_slot("sound_jump", &import_mp3).await;

    // 1. Cross-slot substitution via PUT /v1/settings/customization must return 400 and leave disk/DB untouched.
    let mut cross_cases: Vec<(&str, serde_json::Value)> = Vec::new();
    for target_slot in ["sound_jump", "sound_death", "font_custom", "emoji_font"] {
        let mut forged = png_asset.clone();
        forged["slot_id"] = serde_json::json!(target_slot);
        cross_cases.push((target_slot, forged));
    }
    let mut mp3_as_ogg = mp3_asset.clone();
    mp3_as_ogg["slot_id"] = serde_json::json!("sound_death");
    cross_cases.push(("sound_death", mp3_as_ogg));

    // Inconsistent metadata cases on cursor_arrow
    let mut mismatch_key = png_asset.clone();
    mismatch_key["slot_id"] = serde_json::json!("cursor_ibeam");
    cross_cases.push(("cursor_arrow", mismatch_key));

    let mut bad_ext = png_asset.clone();
    bad_ext["extension"] = serde_json::json!("ico");
    cross_cases.push(("cursor_arrow", bad_ext));

    let mut bad_storage = png_asset.clone();
    bad_storage["storage_file"] = serde_json::json!(format!("{}.png", "0".repeat(64)));
    cross_cases.push(("cursor_arrow", bad_storage));

    let mut bad_size = png_asset.clone();
    bad_size["size_bytes"] = serde_json::json!(999_999);
    cross_cases.push(("cursor_arrow", bad_size));

    let mut bad_preview = png_asset.clone();
    bad_preview["preview"]["width"] = serde_json::json!(64);
    cross_cases.push(("cursor_arrow", bad_preview));

    for (slot_key, asset_obj) in cross_cases {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/v1/settings/customization")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "sync_enabled": true,
                            "slots": { slot_key: asset_obj },
                            "font_mapping": { "mode": "all_installed", "selected_families": [] },
                            "expected_revision": 0,
                            "conflict_policy": "require_clean"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "slot_key={slot_key}");
        assert_eq!(std::fs::read(&arrow_a).unwrap(), orig_png);
        assert_eq!(engine.customization_view().revision, 0);
    }

    // Also verify TTF cannot be substituted into cursor_arrow
    let mut ttf_as_cursor = ttf_asset.clone();
    ttf_as_cursor["slot_id"] = serde_json::json!("cursor_arrow");
    let ttf_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/customization")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "sync_enabled": true,
                        "slots": { "cursor_arrow": ttf_as_cursor },
                        "font_mapping": { "mode": "all_installed", "selected_families": [] },
                        "expected_revision": 0,
                        "conflict_policy": "require_clean"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ttf_put.status(), StatusCode::BAD_REQUEST);

    // 2. Export with caller-supplied cross-slot substitution must return 400.
    let mut forged_export = png_asset.clone();
    forged_export["slot_id"] = serde_json::json!("sound_jump");
    let export_out = fixture_dir.join("bad-export.rocustom.json");
    let export_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/export")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "format": "rocustom",
                        "destination_path": export_out.to_string_lossy(),
                        "slots": { "sound_jump": forged_export },
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_res.status(), StatusCode::BAD_REQUEST);
    assert!(!export_out.exists());

    // 3. Tampered backup file with cross-slot substitution must be rejected on restore.
    let valid_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/v1/settings/customization")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "sync_enabled": true,
                        "slots": { "cursor_arrow": png_asset.clone() },
                        "font_mapping": { "mode": "all_installed", "selected_families": [] },
                        "expected_revision": 0,
                        "conflict_policy": "require_clean"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid_put.status(), StatusCode::OK);

    let backup_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/customization/backups")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup_res.status(), StatusCode::OK);
    let backup_view: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(backup_res.into_body(), 131072)
            .await
            .unwrap(),
    )
    .unwrap();
    let backup_name = backup_view["backups"][0]["name"]
        .as_str()
        .unwrap()
        .to_string();
    let backup_file = data_path.join("customization-backups").join(&backup_name);
    let mut backup_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&backup_file).unwrap()).unwrap();
    let mut tampered_slot = png_asset;
    tampered_slot["slot_id"] = serde_json::json!("sound_jump");
    backup_json["slots"] = serde_json::json!({ "sound_jump": tampered_slot });
    std::fs::write(&backup_file, serde_json::to_vec(&backup_json).unwrap()).unwrap();

    let restore_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/v1/settings/customization/backups/{backup_name}/restore"
                ))
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restore_res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&arrow_a).unwrap(), custom_png);

    drop(app);
    drop(engine);
    std::fs::remove_dir_all(data_path).unwrap();
    std::fs::remove_dir_all(versions_path).unwrap();
    std::fs::remove_dir_all(fixture_dir).unwrap();
}

#[tokio::test]
async fn bootstrapper_settings_api_requires_authentication_and_persists_mode() {
    let data_path = std::env::temp_dir().join(format!("bs-api-data-{}", uuid::Uuid::new_v4()));
    let store = Store::new(data_path.clone()).unwrap();
    let engine = Engine::open(store, "fixture".into()).unwrap();
    let app = api::router(engine.clone());

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/settings/bootstrapper")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let get_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/settings/bootstrapper")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);
    let defaults: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(get_res.into_body(), 131072)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(defaults["install_mode"], "managed");
    assert_eq!(defaults["auto_update"], true);

    let patch_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/v1/settings/bootstrapper")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "install_mode": "existing_official",
                        "auto_update": false,
                        "max_download_concurrency": 6
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_res.status(), StatusCode::OK);
    let patched: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(patch_res.into_body(), 131072)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(patched["install_mode"], "existing_official");
    assert_eq!(patched["auto_update"], false);
    assert_eq!(patched["max_download_concurrency"], 6);

    let prog_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/settings/bootstrapper/progress")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(prog_res.status(), StatusCode::OK);

    let clear_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/settings/bootstrapper/cache/clear")
                .header("authorization", format!("Bearer {}", engine.token()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clear_res.status(), StatusCode::OK);

    drop(app);
    drop(engine);
    std::fs::remove_dir_all(data_path).unwrap();
}

#[tokio::test]
async fn protocol_launch_api_requires_auth_rejects_origins_and_redacts_uri() {
    use crate::bootstrapper::BootstrapperInstallState;
    use crate::bootstrapper::installation::{APP_SETTINGS_XML, ManagedLayout};
    use crate::bootstrapper::integrity::AuthenticodePolicy;
    use std::sync::{Arc, Mutex};

    let data_path = std::env::temp_dir().join(format!("bs-proto-api-{}", uuid::Uuid::new_v4()));
    let store = Store::new(data_path.clone()).unwrap();
    let engine = Engine::open(store, "fixture".into()).unwrap();

    let layout = ManagedLayout::from_data_dir(&data_path);
    let ver_dir = layout.version_dir("version-api01");
    std::fs::create_dir_all(ver_dir.join("content")).unwrap();
    std::fs::create_dir_all(ver_dir.join("shaders")).unwrap();
    std::fs::create_dir_all(ver_dir.join("ssl")).unwrap();
    std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"MZ-api").unwrap();
    std::fs::write(ver_dir.join("RobloxPlayerBeta.dll"), b"MZ-api").unwrap();
    std::fs::write(ver_dir.join("RobloxCrashHandler.exe"), b"MZ-api").unwrap();
    std::fs::write(ver_dir.join("WebView2Loader.dll"), b"MZ-api").unwrap();
    std::fs::write(ver_dir.join("AppSettings.xml"), APP_SETTINGS_XML).unwrap();
    layout
        .save_state(&BootstrapperInstallState {
            active_version_guid: Some("version-api01".into()),
            active_client_version: Some("0.749.0.7491426".into()),
            active_instance_id: Some("inst-api01".into()),
            last_checked_at: Some(chrono::Utc::now()),
            latest_remote_version: Some("0.749.0.7491426".into()),
            latest_remote_guid: Some("version-api01".into()),
            ..Default::default()
        })
        .unwrap();

    engine.set_bootstrapper_auth_policy_override_for_test(Some(AuthenticodePolicy::MockFn(
        |_p, _e| Ok(()),
    )));
    engine
        .update_bootstrapper_settings(crate::engine::bootstrapper::UpdateBootstrapperRequest {
            install_mode: Some(crate::bootstrapper::InstallMode::Managed),
            auto_update: Some(false),
            ..Default::default()
        })
        .unwrap();
    let seen_exe = Arc::new(Mutex::new(None::<std::path::PathBuf>));
    let seen_clone = seen_exe.clone();
    let browser_uri = concat!(
        "roblox-player:1+launchmode:play+gameinfo:SECRET_API_TICKET",
        "+placelauncherurl:https%3A%2F%2Fwww.roblox.com%2FGame%2FPlaceLauncher.ashx%3FplaceId%3D123",
    );
    engine.set_protocol_launch_hook_for_test(Some(Arc::new(move |exe, uri| {
        assert_eq!(uri, browser_uri);
        *seen_clone.lock().unwrap() = Some(exe.to_path_buf());
        Ok(42)
    })));

    let app = api::router(engine.clone());
    let payload = serde_json::json!({
        "uri": browser_uri
    })
    .to_string();

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/bootstrapper/protocol-launch")
                .header("content-type", "application/json")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let cross_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/bootstrapper/protocol-launch")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("origin", "https://evil.example")
                .header("content-type", "application/json")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);

    let bad_scheme = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/bootstrapper/protocol-launch")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"uri":"https://evil.example/SECRET_API_TICKET"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_scheme.status(), StatusCode::BAD_REQUEST);
    let bad_body = String::from_utf8(
        axum::body::to_bytes(bad_scheme.into_body(), 4096)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!bad_body.contains("SECRET_API_TICKET"));

    let ok_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/bootstrapper/protocol-launch")
                .header("authorization", format!("Bearer {}", engine.token()))
                .header("content-type", "application/json")
                .body(Body::from(payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        seen_exe.lock().unwrap().as_deref(),
        Some(ver_dir.join("RobloxPlayerBeta.exe").as_path())
    );
    let diag = serde_json::to_string(&engine.diagnostics()).unwrap();
    assert!(!diag.contains("SECRET_API_TICKET"));

    drop(app);
    drop(engine);
    std::fs::remove_dir_all(data_path).unwrap();
}
