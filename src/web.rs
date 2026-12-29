use crate::db::Database;
use crate::metrics::Metrics;
use crate::notify::DiscordNotifier;
use crate::shares::ShareIndexer;
use crate::soulseek::{EnqueueFileReq, SoulseekManager};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tower_http::trace::TraceLayer;

const INDEX_HTML: &str = include_str!("../ui/dist/index.html");
const MAX_WS_CONNECTIONS: usize = 32;

#[derive(Clone)]
pub struct AppState {
    pub slsk: Arc<SoulseekManager>,
    pub shares: Arc<ShareIndexer>,
    pub db: Database,
    pub metrics: Arc<Metrics>,
    pub notifier: DiscordNotifier,
    pub api_key: Option<String>,
    pub ws_permits: Arc<Semaphore>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        // Embedded Preact UI
        .route("/", get(index_html))
        // Prometheus metrics
        .route("/metrics", get(prometheus_metrics))
        // slskd v0 compatible REST API
        .route("/api/v0/application", get(v0_application))
        .route(
            "/api/v0/searches",
            get(v0_list_searches).post(v0_start_search),
        )
        .route(
            "/api/v0/searches/{id}",
            get(v0_get_search).delete(v0_delete_search),
        )
        .route(
            "/api/v0/searches/{id}/responses",
            get(v0_get_search_responses),
        )
        .route("/api/v0/transfers/downloads", get(v0_list_downloads))
        .route(
            "/api/v0/transfers/downloads/{username}",
            post(v0_enqueue_downloads),
        )
        .route(
            "/api/v0/transfers/downloads/{username}/{id}",
            delete(v0_cancel_download),
        )
        .route("/api/v0/transfers/uploads", get(v0_list_uploads))
        .route(
            "/api/v0/transfers/uploads/{username}/{id}",
            delete(v0_cancel_upload),
        )
        .route("/api/v0/shares", get(v0_shares).put(v0_rescan_shares))
        // pawsoul native UI API + live WebSocket
        .route("/api/pawsoul/status", get(pawsoul_status))
        .route("/api/pawsoul/shares/search", get(pawsoul_search_shares))
        .route("/api/pawsoul/searches", post(pawsoul_start_search))
        .route("/api/pawsoul/searches/{id}", delete(pawsoul_delete_search))
        .route(
            "/api/pawsoul/searches/{id}/responses",
            get(pawsoul_search_responses),
        )
        .route(
            "/api/pawsoul/downloads/{username}",
            post(pawsoul_enqueue_downloads),
        )
        .route(
            "/api/pawsoul/downloads/{username}/{id}",
            delete(pawsoul_cancel_download),
        )
        .route(
            "/api/pawsoul/uploads/{username}/{id}",
            delete(pawsoul_cancel_upload),
        )
        .route("/api/pawsoul/rescan", post(pawsoul_rescan))
        .route("/api/pawsoul/reconnect", post(pawsoul_reconnect))
        .route("/api/pawsoul/test-webhook", post(pawsoul_test_webhook))
        .route("/api/pawsoul/chat", get(pawsoul_chat_overview))
        .route("/api/pawsoul/chat/messages", get(pawsoul_chat_messages))
        .route("/api/pawsoul/chat/dm", post(pawsoul_chat_send_dm))
        .route(
            "/api/pawsoul/chat/rooms/refresh",
            post(pawsoul_chat_refresh_rooms),
        )
        .route("/api/pawsoul/chat/rooms/join", post(pawsoul_chat_join_room))
        .route(
            "/api/pawsoul/chat/rooms/leave",
            post(pawsoul_chat_leave_room),
        )
        .route("/api/pawsoul/chat/rooms/say", post(pawsoul_chat_say_room))
        .route(
            "/api/pawsoul/chat/rooms/{room}/members",
            get(pawsoul_chat_room_members),
        )
        .route("/api/ws", get(ws_handler))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn check_api_key(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(expected) = &state.api_key else {
        return Ok(());
    };
    let provided = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
        });
    if provided == Some(expected.as_str()) {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "invalid or missing X-API-Key").into_response())
    }
}

async fn index_html() -> impl IntoResponse {
    (
        [
            ("x-frame-options", "DENY"),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("content-security-policy", "frame-ancestors 'none'"),
        ],
        Html(INDEX_HTML),
    )
}

fn check_ui_csrf(headers: &HeaderMap) -> Result<(), Response> {
    if headers.get("x-pawsoul-ui").and_then(|v| v.to_str().ok()) != Some("1") {
        return Err((StatusCode::FORBIDDEN, "missing X-Pawsoul-Ui header").into_response());
    }
    if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("cross-site") {
        return Err((StatusCode::FORBIDDEN, "cross-site request rejected").into_response());
    }
    Ok(())
}

fn check_ws_origin(headers: &HeaderMap) -> Result<(), Response> {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return Err((StatusCode::FORBIDDEN, "missing Host header").into_response());
    };
    let origin_host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or("");
    if origin_host.eq_ignore_ascii_case(host) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "cross-origin websocket rejected").into_response())
    }
}

async fn prometheus_metrics(State(st): State<AppState>) -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        st.metrics.render_prometheus(),
    )
}

// --- slskd v0 handlers ---

async fn v0_application(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    Json(st.slsk.application_state()).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartSearchReq {
    #[serde(default)]
    id: Option<String>,
    search_text: String,
    #[serde(default = "default_search_timeout_ms")]
    search_timeout: u64,
}

fn default_search_timeout_ms() -> u64 {
    15_000
}

async fn v0_start_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StartSearchReq>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    match st
        .slsk
        .start_search(req.id, req.search_text, req.search_timeout)
    {
        Ok(dto) => (StatusCode::OK, Json(dto)).into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn v0_list_searches(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    Json(st.slsk.list_searches()).into_response()
}

async fn v0_get_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    match st.slsk.get_search(&id) {
        Some(dto) => Json(dto).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn v0_get_search_responses(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    match st.slsk.get_search_responses(&id) {
        Some(resps) => Json(resps).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn v0_delete_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    if st.slsk.delete_search(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn v0_list_downloads(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    Json(st.slsk.list_downloads()).into_response()
}

async fn v0_enqueue_downloads(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Json(files): Json<Vec<EnqueueFileReq>>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    match st.slsk.enqueue_downloads(&username, &files) {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct CancelQuery {
    #[serde(default)]
    remove: bool,
}

async fn v0_cancel_download(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, String)>,
    Query(q): Query<CancelQuery>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    if st.slsk.cancel_download(&username, &id, q.remove) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn v0_list_uploads(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    Json(st.slsk.list_uploads()).into_response()
}

async fn v0_cancel_upload(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, String)>,
    Query(q): Query<CancelQuery>,
) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    let filename = id.strip_prefix(&format!("up:{username}:")).unwrap_or(&id);
    if st.slsk.cancel_upload(&username, filename, q.remove) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn v0_shares(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    Json(st.shares.summary()).into_response()
}

async fn v0_rescan_shares(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_api_key(&st, &headers) {
        return r;
    }
    let shares = st.shares.clone();
    tokio::task::spawn_blocking(move || {
        let _ = shares.full_scan();
    });
    StatusCode::ACCEPTED.into_response()
}

// --- pawsoul UI handlers (served on Tailnet/localhost, no API key needed for browser UI) ---

fn build_status_snapshot(st: &AppState) -> serde_json::Value {
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptimeSecs": st.metrics.uptime_secs(),
        "connection": st.slsk.connection_snapshot(),
        "shares": st.shares.summary(),
        "downloads": st.slsk.list_downloads(),
        "uploads": st.slsk.list_uploads(),
        "searches": st.slsk.list_searches(),
        "events": st.db.recent_events(250),
        "discordConfigured": st.notifier.is_configured(),
        "chatEnabled": st.slsk.chat_enabled(),
    })
}

async fn pawsoul_status(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(build_status_snapshot(&st))
}

#[derive(Deserialize)]
struct ShareSearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default = "default_page")]
    page: usize,
    #[serde(default = "default_per_page")]
    per_page: usize,
}

fn default_page() -> usize {
    1
}

fn default_per_page() -> usize {
    50
}

async fn pawsoul_search_shares(
    State(st): State<AppState>,
    Query(params): Query<ShareSearchQuery>,
) -> Json<crate::shares::ShareSearchPage> {
    Json(
        st.shares
            .search_local(&params.q, params.page, params.per_page),
    )
}

async fn pawsoul_start_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StartSearchReq>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    match st
        .slsk
        .start_search(req.id, req.search_text, req.search_timeout)
    {
        Ok(dto) => (StatusCode::OK, Json(dto)).into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn pawsoul_search_responses(State(st): State<AppState>, Path(id): Path<String>) -> Response {
    match st.slsk.get_search_responses(&id) {
        Some(resps) => Json(resps).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn pawsoul_delete_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if st.slsk.delete_search(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn pawsoul_enqueue_downloads(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Json(files): Json<Vec<EnqueueFileReq>>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    match st.slsk.enqueue_downloads(&username, &files) {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn pawsoul_cancel_download(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, String)>,
    Query(q): Query<CancelQuery>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if st.slsk.cancel_download(&username, &id, q.remove) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn pawsoul_cancel_upload(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, String)>,
    Query(q): Query<CancelQuery>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    let filename = id.strip_prefix(&format!("up:{username}:")).unwrap_or(&id);
    if st.slsk.cancel_upload(&username, filename, q.remove) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn pawsoul_rescan(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    let shares = st.shares.clone();
    tokio::task::spawn_blocking(move || {
        let _ = shares.full_scan();
    });
    StatusCode::ACCEPTED.into_response()
}

async fn pawsoul_reconnect(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    st.slsk.trigger_reconnect();
    StatusCode::ACCEPTED.into_response()
}

async fn pawsoul_test_webhook(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    match st.notifier.send_test().await {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

fn require_chat_enabled(st: &AppState) -> Result<(), Response> {
    if st.slsk.chat_enabled() {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "chat is disabled in config").into_response())
    }
}

async fn pawsoul_chat_overview(State(st): State<AppState>) -> Response {
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    Json(st.slsk.chat_overview()).into_response()
}

#[derive(Deserialize)]
struct ChatMessagesQuery {
    kind: String,
    channel: String,
    #[serde(default = "default_chat_limit")]
    limit: usize,
}

fn default_chat_limit() -> usize {
    200
}

async fn pawsoul_chat_messages(
    State(st): State<AppState>,
    Query(q): Query<ChatMessagesQuery>,
) -> Response {
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    Json(st.slsk.chat_messages(&q.kind, &q.channel, q.limit)).into_response()
}

#[derive(Deserialize)]
struct SendDmReq {
    username: String,
    message: String,
}

async fn pawsoul_chat_send_dm(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SendDmReq>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    match st.slsk.send_dm(req.username.trim(), &req.message) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn pawsoul_chat_refresh_rooms(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    match st.slsk.refresh_room_list() {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct RoomReq {
    room: String,
}

async fn pawsoul_chat_join_room(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RoomReq>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    match st.slsk.join_room(req.room.trim()) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn pawsoul_chat_leave_room(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RoomReq>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    match st.slsk.leave_room(req.room.trim()) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SayRoomReq {
    room: String,
    message: String,
}

async fn pawsoul_chat_say_room(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SayRoomReq>,
) -> Response {
    if let Err(r) = check_ui_csrf(&headers) {
        return r;
    }
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    match st.slsk.say_in_room(req.room.trim(), &req.message) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

async fn pawsoul_chat_room_members(
    State(st): State<AppState>,
    Path(room): Path<String>,
) -> Response {
    if let Err(r) = require_chat_enabled(&st) {
        return r;
    }
    Json(st.slsk.room_members(&room)).into_response()
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = check_ws_origin(&headers) {
        return r;
    }
    let Ok(permit) = st.ws_permits.clone().try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            format!("too many websocket clients (max {MAX_WS_CONNECTIONS})"),
        )
            .into_response();
    };
    ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        ws_loop(socket, st).await;
    })
}

async fn ws_loop(mut socket: WebSocket, st: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let payload = build_status_snapshot(&st).to_string();
                if socket.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
