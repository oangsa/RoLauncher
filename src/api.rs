use crate::{
    engine::{AccountPatch, Engine},
    model::Snapshot,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::{
        Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, patch, post},
};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;

type ApiError = (StatusCode, Json<serde_json::Value>);
fn error(message: String) -> ApiError {
    (
        if message == "Account not found" {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        },
        Json(serde_json::json!({"error":message})),
    )
}
pub fn router(engine: Engine) -> Router {
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/instances/close-all", post(close_all_instances))
        .route("/v1/accounts", get(accounts).post(import))
        .route("/v1/accounts/bulk", patch(bulk_update))
        .route("/v1/game-profiles", post(game_profile_save))
        .route(
            "/v1/game-profiles/{id}",
            axum::routing::delete(game_profile_delete),
        )
        .route("/v1/games/{place_id}", get(game_details))
        .route("/v1/settings/window", patch(window_settings))
        .route("/v1/settings/game", patch(game_settings))
        .route("/v1/settings/instances", patch(instance_settings))
        .route(
            "/v1/settings/startup-cleanup",
            patch(startup_cleanup_settings),
        )
        .route("/v1/profiles", get(profiles).post(profile_save))
        .route("/v1/profiles/import", post(profile_import))
        .route("/v1/profiles/{id}", axum::routing::delete(profile_delete))
        .route("/v1/profiles/{id}/{action}", post(profile_action))
        .route("/v1/activity", get(activity))
        .route("/v1/diagnostics", get(diagnostics))
        .route("/v1/backups", get(backups).post(backup))
        .route("/v1/backups/{name}/restore", post(restore))
        .route("/v1/updates", patch(update_repository))
        .route("/v1/updates/check", post(update_check))
        .route("/v1/updates/official/check", post(official_update_check))
        .route("/v1/settings/updates", patch(update_settings))
        .route("/v1/login", post(browser_login))
        .route("/v1/accounts/{id}", patch(update).delete(remove))
        .route("/v1/accounts/{id}/repair", post(repair))
        .route("/v1/accounts/{id}/{action}", post(command))
        .route("/v1/operations/{id}", get(operation))
        .route("/v1/events", get(events))
        .route("/v1/resources", get(resources))
        .route(
            "/v1/resources/accounts/{account_id}",
            get(account_resources),
        )
        .route("/v1/resources/events", get(resources_events))
        .route(
            "/v1/settings/discord",
            get(discord_settings).patch(discord_update),
        )
        .route("/v1/settings/discord/test", post(discord_test))
        .route("/v1/settings/discord/bot/{action}", post(bot_control))
        .route(
            "/v1/settings/fastflags",
            get(fastflags_get).put(fastflags_save),
        )
        .route("/v1/settings/fastflags/validate", post(fastflags_validate))
        .route("/v1/settings/fastflags/reset", post(fastflags_reset))
        .route(
            "/v1/settings/fastflags/import-external",
            post(fastflags_import_external),
        )
        .route(
            "/v1/settings/fastflags/backups",
            post(fastflags_backup_create),
        )
        .route(
            "/v1/settings/fastflags/backups/{name}/restore",
            post(fastflags_backup_restore),
        )
        .route(
            "/v1/settings/customization",
            get(customization_get).put(customization_save),
        )
        .route(
            "/v1/settings/customization/import-asset",
            post(customization_import_asset),
        )
        .route(
            "/v1/settings/customization/assets/{file}",
            get(customization_asset_bytes),
        )
        .route(
            "/v1/settings/customization/default-preview/{slot}",
            get(customization_default_preview),
        )
        .route(
            "/v1/settings/customization/reset",
            post(customization_reset),
        )
        .route(
            "/v1/settings/customization/backups",
            post(customization_backup_create),
        )
        .route(
            "/v1/settings/customization/backups/{name}/restore",
            post(customization_backup_restore),
        )
        .route(
            "/v1/settings/customization/export",
            post(customization_export),
        )
        .route(
            "/v1/settings/customization/import-package",
            post(customization_import_package),
        )
        .route(
            "/v1/settings/bootstrapper",
            get(bootstrapper_get).patch(bootstrapper_update),
        )
        .route("/v1/settings/bootstrapper/check", post(bootstrapper_check))
        .route(
            "/v1/settings/bootstrapper/install",
            post(bootstrapper_install),
        )
        .route(
            "/v1/settings/bootstrapper/repair",
            post(bootstrapper_repair),
        )
        .route(
            "/v1/settings/bootstrapper/reinstall",
            post(bootstrapper_reinstall),
        )
        .route(
            "/v1/settings/bootstrapper/cancel",
            post(bootstrapper_cancel),
        )
        .route(
            "/v1/settings/bootstrapper/cache/clear",
            post(bootstrapper_cache_clear),
        )
        .route(
            "/v1/settings/bootstrapper/progress",
            get(bootstrapper_progress),
        )
        .route(
            "/v1/bootstrapper/protocol-launch",
            post(bootstrapper_protocol_launch),
        )
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(engine.clone(), authenticate))
        .with_state(engine)
}
async fn browser_login(State(engine): State<Engine>) -> Result<StatusCode, ApiError> {
    open_login(engine, None)
}
async fn game_profile_save(
    State(engine): State<Engine>,
    Json(profile): Json<crate::model::GameProfile>,
) -> Result<Json<crate::model::GameProfile>, ApiError> {
    engine.save_game_profile(profile).map(Json).map_err(error)
}
async fn game_profile_delete(
    State(engine): State<Engine>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    engine
        .delete_game_profile(id)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn game_details(
    State(engine): State<Engine>,
    Path(place_id): Path<u64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (name, thumbnail_url) = engine.game_details(place_id).await.map_err(error)?;
    Ok(Json(
        serde_json::json!({"name": name, "thumbnail_url": thumbnail_url}),
    ))
}
#[derive(Deserialize)]
#[serde(untagged)]
enum GameSettings {
    Joining {
        server_selection: crate::model::ServerSelection,
        join_type: crate::model::JoinType,
    },
    Instances(InstanceSettings),
    StartupCleanup(StartupCleanupSettings),
}
async fn game_settings(
    State(engine): State<Engine>,
    Json(settings): Json<GameSettings>,
) -> Result<StatusCode, ApiError> {
    match settings {
        GameSettings::Joining {
            server_selection,
            join_type,
        } => engine.set_game_settings(server_selection, join_type),
        GameSettings::Instances(settings) => {
            engine.set_multi_instance(settings.multi_instance_enabled)
        }
        GameSettings::StartupCleanup(settings) => {
            engine.set_external_background_cleanup(settings.external_background_cleanup_enabled)
        }
    }
    .map(|_| StatusCode::NO_CONTENT)
    .map_err(error)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstanceSettings {
    multi_instance_enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartupCleanupSettings {
    external_background_cleanup_enabled: bool,
}
async fn startup_cleanup_settings(
    State(engine): State<Engine>,
    Json(settings): Json<StartupCleanupSettings>,
) -> Result<StatusCode, ApiError> {
    engine
        .set_external_background_cleanup(settings.external_background_cleanup_enabled)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn instance_settings(
    State(engine): State<Engine>,
    Json(settings): Json<InstanceSettings>,
) -> Result<StatusCode, ApiError> {
    engine
        .set_multi_instance(settings.multi_instance_enabled)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
#[derive(Deserialize)]
struct WindowSettings {
    close_to_tray: bool,
}
async fn window_settings(
    State(engine): State<Engine>,
    Json(settings): Json<WindowSettings>,
) -> Result<StatusCode, ApiError> {
    engine
        .set_close_to_tray(settings.close_to_tray)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
fn open_login(engine: Engine, expected: Option<String>) -> Result<StatusCode, ApiError> {
    #[cfg(windows)]
    {
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("browser-login".into())
            .spawn(move || {
                if let Err(error) = crate::login::run_for(engine, runtime, expected) {
                    crate::ui::message(&error);
                }
            })
            .map_err(|_| error("Unable to open browser sign-in".into()))?;
        Ok(StatusCode::ACCEPTED)
    }
    #[cfg(not(windows))]
    {
        let _ = (engine, expected);
        Err(error("Browser sign-in requires Windows".into()))
    }
}
async fn bulk_update(
    State(engine): State<Engine>,
    Json(input): Json<crate::engine::BulkPatch>,
) -> Result<Json<Vec<crate::model::Account>>, ApiError> {
    engine.bulk_patch(input).map(Json).map_err(error)
}
async fn update_repository(
    State(engine): State<Engine>,
    Json(patch): Json<crate::updates::RepositoryPatch>,
) -> Result<StatusCode, ApiError> {
    engine
        .set_update_repository(patch.repository)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn update_check(
    State(engine): State<Engine>,
) -> Result<Json<crate::updates::UpdateView>, ApiError> {
    let snapshot = engine.snapshot();
    crate::updates::check(&snapshot.update_repository, snapshot.include_beta_updates)
        .await
        .map(Json)
        .map_err(error)
}
async fn official_update_check(
    State(engine): State<Engine>,
) -> Result<Json<crate::updates::UpdateView>, ApiError> {
    crate::updates::check(
        crate::updates::DEFAULT_REPOSITORY,
        engine.snapshot().include_beta_updates,
    )
    .await
    .map(Json)
    .map_err(error)
}
#[derive(Deserialize)]
struct UpdateSettings {
    include_beta: bool,
}
async fn update_settings(
    State(engine): State<Engine>,
    Json(settings): Json<UpdateSettings>,
) -> Result<StatusCode, ApiError> {
    engine
        .set_beta_updates(settings.include_beta)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn profiles(State(engine): State<Engine>) -> Json<Vec<crate::model::LaunchProfile>> {
    Json(engine.snapshot().profiles)
}
async fn profile_save(
    State(engine): State<Engine>,
    Json(input): Json<crate::engine::ProfileSave>,
) -> Result<Json<crate::model::LaunchProfile>, ApiError> {
    engine.save_profile(input).map(Json).map_err(error)
}
async fn profile_import(
    State(engine): State<Engine>,
    Json(input): Json<Vec<crate::model::LaunchProfile>>,
) -> Result<Json<usize>, ApiError> {
    engine.import_profiles(input).map(Json).map_err(error)
}
async fn profile_delete(
    State(engine): State<Engine>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    engine
        .delete_profile(id)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn profile_action(
    State(engine): State<Engine>,
    Path((id, action)): Path<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    match action.as_str() {
        "apply" => engine
            .apply_profile(id)
            .map(|v| Json(serde_json::json!(v)))
            .map_err(error),
        "start" => tokio::task::spawn_blocking(move || engine.launch_profile(id))
            .await
            .map_err(|_| error("Profile command was interrupted".into()))?
            .map(|v| Json(serde_json::json!(v)))
            .map_err(error),
        _ => Err(error("Unknown profile action".into())),
    }
}
#[derive(Deserialize)]
struct ActivityQuery {
    account_id: Option<String>,
}
async fn activity(
    State(engine): State<Engine>,
    Query(q): Query<ActivityQuery>,
) -> Json<Vec<crate::model::Activity>> {
    Json(engine.activity(q.account_id.as_deref()))
}
async fn diagnostics(State(engine): State<Engine>) -> Json<serde_json::Value> {
    Json(engine.diagnostics())
}
async fn backups(State(engine): State<Engine>) -> Result<Json<Vec<String>>, ApiError> {
    engine.backups().map(Json).map_err(error)
}
async fn backup(State(engine): State<Engine>) -> Result<Json<String>, ApiError> {
    engine.backup().map(Json).map_err(error)
}
async fn restore(
    State(engine): State<Engine>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    engine
        .restore(&name)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn discord_settings(State(engine): State<Engine>) -> Json<crate::discord::DiscordView> {
    Json(engine.discord_settings())
}
async fn discord_update(
    State(engine): State<Engine>,
    Json(patch): Json<crate::discord::DiscordPatch>,
) -> Result<Json<crate::discord::DiscordView>, ApiError> {
    engine.set_discord(patch).map(Json).map_err(error)
}
async fn bot_control(
    State(engine): State<Engine>,
    Path(action): Path<String>,
) -> Result<Json<crate::discord::DiscordView>, ApiError> {
    engine.bot_control(&action).map(Json).map_err(error)
}
async fn discord_test(State(engine): State<Engine>) -> Result<StatusCode, ApiError> {
    engine
        .test_discord()
        .map(|_| StatusCode::ACCEPTED)
        .map_err(error)
}
async fn authenticate(
    State(engine): State<Engine>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, ApiError> {
    // Native automation only. Browser origins are rejected even with a valid token.
    if request.headers().contains_key("origin")
        || request
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v != "none")
    {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Cross-origin requests are disabled"})),
        ));
    }
    let expected = engine.token().as_bytes();
    let actual = request
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("")
        .as_bytes();
    let mut mismatch = expected.len() ^ actual.len();
    for (i, b) in expected.iter().enumerate() {
        mismatch |= (*b ^ actual.get(i).copied().unwrap_or(0)) as usize;
    }
    if mismatch != 0 {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error":"Bearer token required"})),
        ));
    }
    Ok(next.run(request).await)
}
#[derive(serde::Serialize)]
struct StatusView {
    #[serde(flatten)]
    snapshot: Snapshot,
    browser_launch_pending: bool,
    pending_browser_launches: Vec<Uuid>,
    browser_monitor_accounts: Vec<String>,
    monitor_only_accounts: Vec<String>,
}

#[derive(Deserialize)]
struct StatusQuery {
    #[serde(default)]
    observe_players: bool,
}

async fn status(
    State(engine): State<Engine>,
    Query(query): Query<StatusQuery>,
) -> Json<StatusView> {
    // Account rows need fresh process identity even while the resource charts are closed.
    let resources = if query.observe_players {
        Some(
            engine
                .resources_snapshot(false, 0, false, false, false)
                .await
                .snapshot,
        )
    } else {
        engine.latest_resources(false)
    };
    let observed = resources
        .filter(|snapshot| !snapshot.stale)
        .map(|snapshot| snapshot.instances)
        .unwrap_or_default();
    let pending_browser_launches = engine.pending_browser_launches();
    Json(StatusView {
        snapshot: engine.snapshot(),
        browser_launch_pending: !pending_browser_launches.is_empty(),
        pending_browser_launches,
        browser_monitor_accounts: observed
            .iter()
            .filter(|instance| instance.is_browser_monitor_only())
            .filter_map(|instance| instance.saved_account_id.clone())
            .collect(),
        monitor_only_accounts: observed
            .into_iter()
            .filter(|instance| instance.is_monitor_only())
            .filter_map(|instance| instance.saved_account_id)
            .collect(),
    })
}
async fn accounts(State(engine): State<Engine>) -> Json<Vec<crate::model::Account>> {
    Json(engine.snapshot().accounts)
}
#[derive(Deserialize)]
struct Import {
    cookies: Vec<String>,
}
#[derive(serde::Serialize)]
struct ImportResult {
    accounts: Vec<crate::model::Account>,
    errors: Vec<ImportError>,
}
#[derive(serde::Serialize)]
struct ImportError {
    index: usize,
    error: String,
}
async fn import(
    State(engine): State<Engine>,
    Json(mut input): Json<Import>,
) -> Result<Json<ImportResult>, ApiError> {
    if input.cookies.is_empty() || input.cookies.len() > 50 {
        return Err(error("Import 1â€“50 cookies per request".into()));
    }
    let mut result = ImportResult {
        accounts: Vec::new(),
        errors: Vec::new(),
    };
    for (index, outcome) in engine
        .import_batch(&mut input.cookies)
        .await
        .into_iter()
        .enumerate()
    {
        match outcome {
            Ok(a) => result.accounts.push(a),
            Err(e) => result.errors.push(ImportError { index, error: e }),
        };
    }
    Ok(Json(result))
}
async fn update(
    State(engine): State<Engine>,
    Path(id): Path<String>,
    Json(patch): Json<AccountPatch>,
) -> Result<Json<crate::model::Account>, ApiError> {
    engine.patch(&id, patch).map(Json).map_err(error)
}
async fn remove(
    State(engine): State<Engine>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    engine
        .remove(&id)
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}
async fn command(
    State(engine): State<Engine>,
    Path((id, action)): Path<(String, String)>,
) -> Result<(StatusCode, Json<crate::model::Operation>), ApiError> {
    tokio::task::spawn_blocking(move || engine.command(&id, &action))
        .await
        .map_err(|_| error("Account command worker unavailable".into()))?
        .map(|op| (StatusCode::ACCEPTED, Json(op)))
        .map_err(error)
}
async fn repair(
    State(engine): State<Engine>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !engine.snapshot().accounts.iter().any(|a| a.id == id) {
        return Err(error("Account not found".into()));
    }
    open_login(engine, Some(id))
}
async fn operation(
    State(engine): State<Engine>,
    Path(id): Path<Uuid>,
) -> Result<Json<crate::model::Operation>, ApiError> {
    engine.operation(id).map(Json).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error":"Operation not found or expired"})),
        )
    })
}
async fn events(
    State(engine): State<Engine>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let receiver = engine.subscribe();
    let initial = engine.snapshot();
    let recover = engine.clone();
    let stream = futures_util::stream::once(async move {
        Ok(Event::default()
            .event("snapshot")
            .json_data(initial)
            .unwrap())
    })
    .chain(BroadcastStream::new(receiver).map(move |item| {
        let snapshot = item.unwrap_or_else(|_| recover.snapshot());
        Ok(Event::default()
            .event("snapshot")
            .json_data(snapshot)
            .unwrap())
    }));
    Sse::new(stream).keep_alive(KeepAlive::default())
}
#[derive(Deserialize)]
struct ResourceQuery {
    history: Option<bool>,
    seconds: Option<usize>,
}
async fn resources(
    State(engine): State<Engine>,
    Query(query): Query<ResourceQuery>,
) -> Json<crate::resources::ResourceSnapshotResponse> {
    let include_history = query.history.unwrap_or(false);
    let seconds = query
        .seconds
        .unwrap_or(crate::resources::HISTORY_CAPACITY)
        .clamp(1, crate::resources::HISTORY_CAPACITY);
    Json(
        engine
            .resources_snapshot(include_history, seconds, true, true, true)
            .await,
    )
}
async fn account_resources(
    State(engine): State<Engine>,
    Path(account_id): Path<String>,
    Query(query): Query<ResourceQuery>,
) -> Result<Json<crate::resources::AccountResourceResponse>, ApiError> {
    let include_history = query.history.unwrap_or(false);
    let seconds = query
        .seconds
        .unwrap_or(crate::resources::HISTORY_CAPACITY)
        .clamp(1, crate::resources::HISTORY_CAPACITY);
    engine
        .account_resources(&account_id, include_history, seconds, true, true, true)
        .await
        .map(Json)
        .ok_or_else(|| error("Account not found".into()))
}
async fn resources_events(
    State(engine): State<Engine>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let (lease, receiver) = engine.subscribe_resources();
    let initial = engine
        .resources_snapshot(true, crate::resources::HISTORY_CAPACITY, true, true, true)
        .await;
    let initial_event = Event::default()
        .event("resources")
        .json_data(initial)
        .ok()
        .map(Ok);
    let recover = engine.clone();
    let stream = futures_util::stream::iter(initial_event).chain(
        BroadcastStream::new(receiver).filter_map(move |item| {
            // Hold `lease` inside this stream closure so SSE disconnect releases active sampling.
            let _keep = &lease;
            let snapshot = match item {
                Ok(mut snap) => {
                    recover.annotate_saved_sessions(&mut snap);
                    Some(snap)
                }
                Err(_) => recover.latest_resources(true),
            };
            let event = snapshot.and_then(|snap| {
                Event::default()
                    .event("resources")
                    .json_data(crate::resources::ResourceSnapshotResponse {
                        snapshot: snap,
                        history: None,
                    })
                    .ok()
                    .map(Ok)
            });
            std::future::ready(event)
        }),
    );
    Sse::new(stream).keep_alive(KeepAlive::default())
}
pub async fn serve(engine: Engine, port: u16) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|_| "Local API port is unavailable".to_string())?;
    serve_on(engine, listener).await
}
pub async fn serve_on(engine: Engine, listener: tokio::net::TcpListener) -> Result<(), String> {
    let shutdown = engine.clone();
    axum::serve(listener, router(engine))
        .with_graceful_shutdown(async move {
            while !shutdown.is_shutdown() {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        })
        .await
        .map_err(|_| "Local API stopped unexpectedly".into())
}

#[cfg(all(test, windows))]
mod compat_tests;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use tower::ServiceExt;
    #[tokio::test]
    async fn instance_settings_require_auth_and_persist_until_restart() {
        use tower::ServiceExt;
        let path = std::env::temp_dir().join(format!("rbx-instance-settings-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        let app = router(engine.clone());
        for (auth, expected) in [
            (false, StatusCode::UNAUTHORIZED),
            (true, StatusCode::NO_CONTENT),
        ] {
            let mut request = Request::builder()
                .method("PATCH")
                .uri("/v1/settings/instances")
                .header("content-type", "application/json");
            if auth {
                request = request.header("authorization", format!("Bearer {}", engine.token()));
            }
            let response = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(
                            r#"{"multi_instance_enabled":false}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
        assert!(
            !engine.snapshot().multi_instance_enabled && engine.snapshot().active_multi_instance
        );
        drop(app);
        drop(engine);
        let reopened = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert!(!reopened.snapshot().active_multi_instance);
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn game_join_settings_require_auth_validate_enums_and_persist() {
        use crate::model::{JoinType, ServerSelection};
        let path = std::env::temp_dir().join(format!("rbx-game-settings-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert_eq!(engine.snapshot().server_selection, ServerSelection::Smart);
        assert_eq!(engine.snapshot().join_type, JoinType::Random);
        let app = router(engine.clone());
        for (auth, body, expected) in [
            (
                false,
                r#"{"server_selection":"lowest","join_type":"friend"}"#,
                StatusCode::UNAUTHORIZED,
            ),
            (
                true,
                r#"{"server_selection":"invalid","join_type":"friend"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                true,
                r#"{"server_selection":"highest","join_type":"invalid"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                true,
                r#"{"server_selection":"lowest","join_type":"friend"}"#,
                StatusCode::NO_CONTENT,
            ),
        ] {
            let mut request = Request::builder()
                .method("PATCH")
                .uri("/v1/settings/game")
                .header("content-type", "application/json");
            if auth {
                request = request.header("authorization", format!("Bearer {}", engine.token()));
            }
            let response = app
                .clone()
                .oneshot(request.body(axum::body::Body::from(body)).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            assert_eq!(
                engine.snapshot().join_type,
                if expected == StatusCode::NO_CONTENT {
                    JoinType::Friend
                } else {
                    JoinType::Random
                }
            );
        }
        drop(app);
        drop(engine);
        let reopened = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert_eq!(
            reopened.snapshot().server_selection,
            ServerSelection::Lowest
        );
        assert_eq!(reopened.snapshot().join_type, JoinType::Friend);
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn beta_update_preference_is_authenticated_and_persists() {
        let path = std::env::temp_dir().join(format!("rbx-update-settings-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert!(!engine.snapshot().include_beta_updates);
        let app = router(engine.clone());
        for authenticated in [false, true] {
            let mut request = Request::builder()
                .method("PATCH")
                .uri("/v1/settings/updates")
                .header("content-type", "application/json");
            if authenticated {
                request = request.header("authorization", format!("Bearer {}", engine.token()));
            }
            let response = app
                .clone()
                .oneshot(
                    request
                        .body(axum::body::Body::from(r#"{"include_beta":true}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if authenticated {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
            assert_eq!(engine.snapshot().include_beta_updates, authenticated);
        }
        drop(app);
        drop(engine);
        let reopened = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert!(reopened.snapshot().include_beta_updates);
        reopened.set_beta_updates(false).unwrap();
        drop(reopened);
        let stable = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "fixture".into(),
        )
        .unwrap();
        assert!(!stable.snapshot().include_beta_updates);
        drop(stable);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn management_routes_require_authentication_and_bulk_commit_is_atomic() {
        let path = std::env::temp_dir().join(format!("rbx-management-api-{}", Uuid::new_v4()));
        let store = crate::store::Store::new(path.clone()).unwrap();
        let mut db = crate::model::Database {
            version: 2,
            ..Default::default()
        };
        for id in ["1", "2"] {
            let mut account = crate::model::Account::new(id.into(), format!("user{id}"));
            account.target = Some(crate::model::Target {
                place_id: 1,
                job_id: None,
                private_server_link: None,
            });
            db.accounts.push(crate::model::SavedAccount {
                account,
                encrypted_session: crate::platform::protect("TEST_ONLY_SESSION").unwrap(),
            });
        }
        store.save(&db).unwrap();
        let engine = Engine::open(store, "fixture".into()).unwrap();
        let app = router(engine.clone());
        for (method, route) in [
            ("PATCH", "/v1/accounts/bulk"),
            ("GET", "/v1/profiles"),
            ("POST", "/v1/game-profiles"),
            (
                "DELETE",
                "/v1/game-profiles/00000000-0000-0000-0000-000000000000",
            ),
            ("GET", "/v1/games/1818"),
            ("PATCH", "/v1/settings/window"),
            ("POST", "/v1/profiles/import"),
            ("GET", "/v1/activity"),
            ("GET", "/v1/diagnostics"),
            ("GET", "/v1/backups"),
            ("POST", "/v1/accounts/1/repair"),
            ("POST", "/v1/instances/close-all"),
        ] {
            for origin in [false, true] {
                let mut request = Request::builder().method(method).uri(route);
                if origin {
                    request = request
                        .header("authorization", format!("Bearer {}", engine.token()))
                        .header("origin", "https://example.com");
                }
                let response = app
                    .clone()
                    .oneshot(request.body(axum::body::Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if origin {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                );
            }
        }
        for (ids, expected) in [
            (vec!["1", "missing"], StatusCode::NOT_FOUND),
            (vec!["1", "2"], StatusCode::OK),
        ] {
            let response = app.clone().oneshot(Request::builder().method("PATCH").uri("/v1/accounts/bulk").header("authorization", format!("Bearer {}", engine.token())).header("content-type", "application/json").body(axum::body::Body::from(serde_json::json!({"account_ids":ids,"patch":{"group":"Team","fallback_policy":"pause"}}).to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(), expected);
            if expected != StatusCode::OK {
                assert!(
                    engine
                        .snapshot()
                        .accounts
                        .iter()
                        .all(|a| a.group.is_empty())
                );
            }
        }
        assert!(
            engine
                .snapshot()
                .accounts
                .iter()
                .all(|a| a.group == "Team"
                    && a.fallback_policy == crate::model::FallbackPolicy::Pause)
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/diagnostics")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let text = String::from_utf8_lossy(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .to_string();
        assert!(!text.contains("TEST_ONLY_SESSION"));
        assert!(!text.contains(engine.token()));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/accounts/missing/repair")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        drop(app);
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn browser_sign_in_bridge_requires_authentication_and_rejects_origins() {
        let path = std::env::temp_dir().join(format!("rbx-login-api-test-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "test".into(),
        )
        .unwrap();
        let app = router(engine.clone());
        for origin in [false, true] {
            let mut request = Request::builder().method("POST").uri("/v1/login");
            if origin {
                request = request
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("origin", "https://example.com");
            }
            let response = app
                .clone()
                .oneshot(request.body(axum::body::Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if origin {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&body).contains(engine.token()));
        }
        drop(app);
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn discord_settings_api_is_authenticated_and_never_exports_webhook() {
        let path = std::env::temp_dir().join(format!("rbx-discord-api-test-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "test".into(),
        )
        .unwrap();
        let app = router(engine.clone());
        for route in [
            "/v1/settings/discord",
            "/v1/settings/discord/test",
            "/v1/settings/discord/bot/start",
            "/v1/settings/discord/bot/stop",
            "/v1/settings/discord/bot/restart",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(if route.ends_with("test") || route.contains("/bot/") {
                            "POST"
                        } else {
                            "GET"
                        })
                        .uri(route)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let patch = serde_json::json!({"enabled":true,"webhook_url":"https://discord.com/api/webhooks/123456/SECRET_WEBHOOK","notify_recovery":false});
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/v1/settings/discord")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(patch.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("SECRET"));
        assert!(engine.discord_settings().enabled);
        assert!(!engine.discord_settings().notify_recovery);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/settings/discord/test")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(engine.discord_settings().presence_enabled);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/v1/settings/discord")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"presence_enabled":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/settings/discord")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(!body.contains("SECRET"));
        assert!(!body.contains("encrypted_webhook"));
        let settings: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(settings["delivery_status"], "Notification queued.");
        assert_eq!(settings["presence_enabled"], false);
        drop(engine);
        let reopened = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "test".into(),
        )
        .unwrap();
        assert!(!reopened.discord_settings().presence_enabled);
        assert!(reopened.discord_settings().enabled);
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn api_authentication_origins_and_redaction() {
        let path = std::env::temp_dir().join(format!("rbx-api-test-{}", Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "test".into(),
        )
        .unwrap();
        let app = router(engine.clone());
        let anonymous = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        let origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("origin", "https://example.com")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(origin.status(), StatusCode::FORBIDDEN);
        let allowed = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(allowed.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let response = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!response.contains(engine.token()));
        assert!(!response.contains("encrypted_session"));
        let invalid = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/accounts")
                    .header("authorization", format!("Bearer {}", engine.token()))
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"cookies":["SECRET; invalid"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(invalid.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("SECRET"));
        drop(engine);
        std::fs::remove_dir_all(path).unwrap();
    }
}

async fn close_all_instances(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    tokio::task::spawn_blocking(move || engine.close_all_instances())
        .await
        .map_err(|_| error("Instance cleanup task failed".into()))?
        .map(|closed| Json(serde_json::json!({"closed": closed})))
        .map_err(error)
}

async fn fastflags_get(State(engine): State<Engine>) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.fastflags_view())
        .await
        .map_err(|_| error("FastFlag inspection task failed".into()))?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode FastFlag state".into())
    })?))
}

async fn fastflags_save(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::fastflags::SaveFastFlagsRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.save_fastflags(req))
        .await
        .map_err(|_| error("FastFlag save task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode FastFlag state".into())
    })?))
}

async fn fastflags_validate(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::fastflags::FastFlagsValidateRequest>,
) -> Json<serde_json::Value> {
    let res = engine.validate_fastflags_input(req);
    Json(serde_json::to_value(res).unwrap_or_default())
}

async fn fastflags_reset(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.reset_fastflags())
        .await
        .map_err(|_| error("FastFlag reset task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode FastFlag state".into())
    })?))
}

async fn fastflags_import_external(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let res = tokio::task::spawn_blocking(move || engine.import_external_fastflags())
        .await
        .map_err(|_| error("FastFlag external import task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(res).map_err(|_| {
        error("Unable to encode FastFlag import result".into())
    })?))
}

async fn fastflags_backup_create(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.create_fastflag_backup())
        .await
        .map_err(|_| error("FastFlag backup task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode FastFlag state".into())
    })?))
}

async fn fastflags_backup_restore(
    State(engine): State<Engine>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.restore_fastflag_backup(&name))
        .await
        .map_err(|_| error("FastFlag restore task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode FastFlag state".into())
    })?))
}

async fn customization_get(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.customization_view())
        .await
        .map_err(|_| error("Customization inspection task failed".into()))?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode customization state".into())
    })?))
}

async fn customization_save(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::customization::SaveCustomizationRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.save_customization(req))
        .await
        .map_err(|_| error("Customization save task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode customization state".into())
    })?))
}

async fn customization_import_asset(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::customization::ImportAssetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let res = tokio::task::spawn_blocking(move || engine.import_customization_asset(req))
        .await
        .map_err(|_| error("Customization import task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(res).map_err(|_| {
        error("Unable to encode imported asset".into())
    })?))
}

async fn customization_asset_bytes(
    State(engine): State<Engine>,
    Path(file): Path<String>,
) -> Result<Response, ApiError> {
    let (bytes, mime) =
        tokio::task::spawn_blocking(move || engine.read_customization_asset_bytes(&file))
            .await
            .map_err(|_| error("Customization asset read task failed".into()))?
            .map_err(error)?;
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", mime)
        .header("cache-control", "no-store")
        .body(axum::body::Body::from(bytes))
        .map_err(|_| error("Unable to build asset response".into()))
}

async fn customization_default_preview(
    State(engine): State<Engine>,
    Path(slot): Path<String>,
) -> Result<Response, ApiError> {
    let maybe_bytes =
        tokio::task::spawn_blocking(move || engine.read_default_cursor_preview_bytes(&slot))
            .await
            .map_err(|_| error("Default preview task failed".into()))?
            .map_err(error)?;
    match maybe_bytes {
        Some(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "image/png")
            .header("cache-control", "no-store")
            .body(axum::body::Body::from(bytes))
            .map_err(|_| error("Unable to build default preview response".into())),
        None => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty())
            .map_err(|_| error("Unable to build empty preview response".into())),
    }
}

async fn customization_reset(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.reset_customization())
        .await
        .map_err(|_| error("Customization reset task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode customization state".into())
    })?))
}

async fn customization_backup_create(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.create_customization_backup())
        .await
        .map_err(|_| error("Customization backup task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode customization state".into())
    })?))
}

async fn customization_backup_restore(
    State(engine): State<Engine>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.restore_customization_backup(&name))
        .await
        .map_err(|_| error("Customization restore task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode customization state".into())
    })?))
}

async fn customization_export(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::customization::ExportPackageRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let msg = tokio::task::spawn_blocking(move || engine.export_customization_package(req))
        .await
        .map_err(|_| error("Customization export task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::json!({ "message": msg })))
}

async fn customization_import_package(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::customization::ImportPackageRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let res = tokio::task::spawn_blocking(move || engine.import_customization_package(req))
        .await
        .map_err(|_| error("Customization package import task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(res).map_err(|_| {
        error("Unable to encode imported package".into())
    })?))
}

async fn bootstrapper_get(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.bootstrapper_view())
        .await
        .map_err(|_| error("Unable to read bootstrapper state".into()))?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode bootstrapper state".into())
    })?))
}

async fn bootstrapper_update(
    State(engine): State<Engine>,
    Json(req): Json<crate::engine::bootstrapper::UpdateBootstrapperRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.update_bootstrapper_settings(req))
        .await
        .map_err(|_| error("Bootstrapper settings task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode bootstrapper state".into())
    })?))
}

async fn bootstrapper_check(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = engine.check_bootstrapper_updates().await.map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode bootstrapper state".into())
    })?))
}

async fn bootstrapper_install(
    State(engine): State<Engine>,
    req: Option<Json<crate::engine::bootstrapper::InstallBootstrapperRequest>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let prefer_migration = req
        .map(|Json(r)| r.prefer_official_migration)
        .unwrap_or(true);
    let progress = engine
        .start_bootstrapper_operation(prefer_migration, false)
        .map_err(error)?;
    Ok(Json(serde_json::to_value(progress).map_err(|_| {
        error("Unable to encode bootstrapper progress".into())
    })?))
}

async fn bootstrapper_repair(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let progress = engine
        .start_bootstrapper_operation(false, false)
        .map_err(error)?;
    Ok(Json(serde_json::to_value(progress).map_err(|_| {
        error("Unable to encode bootstrapper progress".into())
    })?))
}

async fn bootstrapper_reinstall(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let progress = engine
        .start_bootstrapper_operation(false, true)
        .map_err(error)?;
    Ok(Json(serde_json::to_value(progress).map_err(|_| {
        error("Unable to encode bootstrapper progress".into())
    })?))
}

async fn bootstrapper_cancel(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let progress = engine.cancel_bootstrapper_operation();
    Ok(Json(serde_json::to_value(progress).map_err(|_| {
        error("Unable to encode bootstrapper progress".into())
    })?))
}

async fn bootstrapper_cache_clear(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = tokio::task::spawn_blocking(move || engine.clear_bootstrapper_cache())
        .await
        .map_err(|_| error("Bootstrapper cache clear task failed".into()))?
        .map_err(error)?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        error("Unable to encode bootstrapper state".into())
    })?))
}

#[derive(Deserialize)]
struct ProtocolLaunchRequest {
    uri: String,
}

async fn bootstrapper_protocol_launch(
    State(engine): State<Engine>,
    Json(mut req): Json<ProtocolLaunchRequest>,
) -> Result<StatusCode, ApiError> {
    let uri = zeroize::Zeroizing::new(std::mem::take(&mut req.uri));
    engine
        .prepare_and_launch_protocol_uri(&uri)
        .await
        .map(|_| StatusCode::NO_CONTENT)
        .map_err(error)
}

async fn bootstrapper_progress(
    State(engine): State<Engine>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let progress = engine.bootstrapper_progress();
    Ok(Json(serde_json::to_value(progress).map_err(|_| {
        error("Unable to encode bootstrapper progress".into())
    })?))
}
