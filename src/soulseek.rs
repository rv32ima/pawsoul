use crate::config::Config;
use crate::db::{ChatChannelSummary, ChatMessageRow, Database};
use crate::metrics::Metrics;
use crate::notify::{AlertSeverity, DiscordNotifier};
use crate::shares::ShareIndexer;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use soulseek_rs::{
    Client, ClientSettings, ClientVersion, DownloadStatus, PeerAddress, RoomEvent, SessionLoss,
    SoulseekRs, UploadStatus,
};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tracing::{error, info, warn};
use uuid::Uuid;

// --- slskd v0 compatible wire structs ---

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationState {
    pub version: SlskdVersion,
    pub server: SlskdServerState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdVersion {
    pub current: String,
    pub full: String,
    pub latest: String,
    pub is_canary: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdServerState {
    pub address: String,
    pub ip_end_point: String,
    pub state: String,
    pub is_connected: bool,
    pub is_logged_in: bool,
    pub username: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchStateDto {
    pub id: String,
    pub search_text: String,
    pub state: String,
    pub is_complete: bool,
    pub response_count: usize,
    pub file_count: usize,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponseDto {
    pub username: String,
    pub token: u32,
    pub has_free_upload_slot: bool,
    pub upload_speed: u64,
    pub queue_length: u32,
    pub file_count: usize,
    pub locked_file_count: usize,
    pub files: Vec<SlskdFileDto>,
    pub locked_files: Vec<SlskdFileDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlskdFileDto {
    pub filename: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueFileReq {
    pub filename: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserTransfersDto {
    pub username: String,
    pub directories: Vec<DirectoryTransferDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryTransferDto {
    pub directory: String,
    pub file_count: usize,
    pub files: Vec<FileTransferDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferDto {
    pub id: String,
    pub username: String,
    pub direction: String,
    pub filename: String,
    pub size: u64,
    pub bytes_transferred: u64,
    pub bytes_remaining: u64,
    pub percent_complete: f64,
    pub average_speed: f64,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u32>,
}

// --- Internal state ---

#[derive(Debug, Clone, Serialize)]
pub struct ConnectionSnapshot {
    pub state: String,
    pub is_connected: bool,
    pub is_logged_in: bool,
    pub username: String,
    pub server_address: String,
    pub listen_port: Option<u16>,
    pub last_error: Option<String>,
    pub last_connected_at: Option<String>,
    pub last_disconnect_at: Option<String>,
    pub consecutive_empty_searches: u64,
    pub reconnect_attempts: u64,
    pub disconnects_displaced: u64,
    pub disconnects_dropped: u64,
    pub disconnects_login_rejected: u64,
}

struct ActiveSearch {
    id: String,
    query: String,
    started_at: DateTime<Utc>,
    started_instant: Instant,
    timeout: Duration,
    completed_checked: bool,
    is_complete: bool,
    cached_responses: Vec<SearchResponseDto>,
}

struct TrackedDownload {
    id: String,
    username: String,
    filename: String,
    directory: String,
    size: u64,
    counted_terminal: bool,
    last_bytes: u64,
    cancelled: bool,
}

struct ConnMeta {
    state: String,
    is_connected: bool,
    is_logged_in: bool,
    listen_port: Option<u16>,
    last_error: Option<String>,
    last_connected_at: Option<DateTime<Utc>>,
    last_disconnect_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomDirectoryDto {
    pub name: String,
    pub user_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatOverviewDto {
    pub enabled: bool,
    pub dm_channels: Vec<ChatChannelSummary>,
    pub joined_rooms: Vec<String>,
    pub room_directory: Vec<RoomDirectoryDto>,
}

pub struct SoulseekManager {
    cfg: Config,
    username: String,
    password: String,
    picture: Option<Vec<u8>>,
    shares: Arc<ShareIndexer>,
    db: Database,
    metrics: Arc<Metrics>,
    notifier: DiscordNotifier,
    client: Arc<RwLock<Option<Arc<Client>>>>,
    conn: Arc<RwLock<ConnMeta>>,
    searches: Arc<Mutex<HashMap<String, ActiveSearch>>>,
    downloads: Arc<Mutex<HashMap<(String, String), TrackedDownload>>>,
    upload_bytes_seen: Arc<Mutex<HashMap<(String, String), u64>>>,
    joined_rooms: Arc<Mutex<Vec<String>>>,
    room_directory: Arc<Mutex<Vec<RoomDirectoryDto>>>,
    reconnect_wake: Arc<Notify>,
}

pub struct SoulseekCredentials {
    pub username: String,
    pub password: String,
    pub picture: Option<Vec<u8>>,
}

impl SoulseekManager {
    pub fn new(
        cfg: Config,
        creds: SoulseekCredentials,
        shares: Arc<ShareIndexer>,
        db: Database,
        metrics: Arc<Metrics>,
        notifier: DiscordNotifier,
    ) -> Arc<Self> {
        let mgr = Arc::new(Self {
            cfg,
            username: creds.username,
            password: creds.password,
            picture: creds.picture,
            shares: shares.clone(),
            db,
            metrics,
            notifier,
            client: Arc::new(RwLock::new(None)),
            conn: Arc::new(RwLock::new(ConnMeta {
                state: "Disconnected".to_string(),
                is_connected: false,
                is_logged_in: false,
                listen_port: None,
                last_error: None,
                last_connected_at: None,
                last_disconnect_at: None,
            })),
            searches: Arc::new(Mutex::new(HashMap::new())),
            downloads: Arc::new(Mutex::new(HashMap::new())),
            upload_bytes_seen: Arc::new(Mutex::new(HashMap::new())),
            joined_rooms: Arc::new(Mutex::new(Vec::new())),
            room_directory: Arc::new(Mutex::new(Vec::new())),
            reconnect_wake: Arc::new(Notify::new()),
        });

        // Wire real-time inotify share updates straight into the live Soulseek client.
        let mgr_weak = Arc::downgrade(&mgr);
        shares.set_sink(Arc::new(move |new_shares| {
            if let Some(m) = mgr_weak.upgrade()
                && let Some(client) = m.current_client()
                && let Err(e) = client.set_shares(new_shares)
            {
                warn!(error = %e, "failed to push updated share snapshot into soulseek client");
            }
        }));

        mgr
    }

    fn current_client(&self) -> Option<Arc<Client>> {
        self.client.read().unwrap().clone()
    }

    pub fn trigger_reconnect(&self) {
        self.reconnect_wake.notify_one();
    }

    pub fn disconnect_cleanly(&self) {
        let old = self.client.write().unwrap().take();
        if let Some(c) = old {
            c.cancel_handle().cancel();
            // Client::drop calls disconnect() once the last Arc drops.
            drop(c);
        }
        self.set_disconnected("Disconnected", None);
    }

    fn set_disconnected(&self, state: &str, err: Option<String>) {
        self.metrics.connected.store(false, Ordering::Relaxed);
        self.metrics.logged_in.store(false, Ordering::Relaxed);
        let mut c = self.conn.write().unwrap();
        c.state = state.to_string();
        c.is_connected = false;
        c.is_logged_in = false;
        c.last_error = err;
        c.last_disconnect_at = Some(Utc::now());
    }

    /// Spawn the supervisor loop that maintains the Soulseek server session,
    /// watches for kicks / displacements / silent search bans, and updates
    /// Prometheus transfer metrics.
    pub fn spawn_supervisor(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut backoff_secs: u64 = 5;

            loop {
                match self.connect_and_login().await {
                    Ok(client) => {
                        backoff_secs = 5;
                        self.monitor_live_session(client).await;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        warn!(error = %msg, backoff_secs, "soulseek connect/login failed");
                        self.set_disconnected("Disconnected", Some(msg.clone()));
                    }
                }

                self.metrics
                    .reconnect_attempts
                    .fetch_add(1, Ordering::Relaxed);
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    () = self.reconnect_wake.notified() => {
                        info!("manual reconnect requested");
                    }
                }
                backoff_secs = (backoff_secs * 2).min(300);
            }
        });
    }

    async fn connect_and_login(&self) -> Result<Arc<Client>> {
        {
            let mut c = self.conn.write().unwrap();
            c.state = "Connecting".to_string();
            c.last_error = None;
        }

        let settings = ClientSettings {
            username: self.username.clone(),
            password: self.password.clone(),
            server_address: PeerAddress::new(
                self.cfg.soulseek.host.clone(),
                self.cfg.soulseek.port,
            ),
            enable_listen: self.cfg.soulseek.enable_listen,
            listen_port: self.cfg.soulseek.listen_port,
            // We manage shares via ShareIndexer + set_shares() so we never rescan blindly on connect.
            shared_directories: Vec::new(),
            accept_children: self.cfg.soulseek.accept_children,
            // Reserve experimental minor block under soulseek-rs major 176 until pawsoul claims a block.
            version: ClientVersion {
                major: ClientVersion::MAJOR,
                minor: 9901,
            },
            description: self.cfg.soulseek.description.clone(),
            picture: self.picture.clone(),
        };

        let initial_shares = self.shares.current_shares();
        let upload_slots = self.cfg.soulseek.upload_slots;

        let res = tokio::task::spawn_blocking(move || -> Result<Client> {
            let mut client = Client::with_settings(settings);
            client.set_shares(initial_shares)?;
            client.set_upload_slots(upload_slots);
            client.connect()?;
            let ok = client.login()?;
            if !ok {
                bail!("server returned false on login");
            }
            Ok(client)
        })
        .await?;

        match res {
            Ok(client) => {
                let bound = client.listen_port();
                let client = Arc::new(client);
                *self.client.write().unwrap() = Some(client.clone());

                self.metrics.connected.store(true, Ordering::Relaxed);
                self.metrics.logged_in.store(true, Ordering::Relaxed);
                {
                    let mut c = self.conn.write().unwrap();
                    c.state = "Connected, LoggedIn".to_string();
                    c.is_connected = true;
                    c.is_logged_in = true;
                    c.listen_port = bound;
                    c.last_error = None;
                    c.last_connected_at = Some(Utc::now());
                }

                let msg = format!(
                    "logged in to {}:{} as {} (listen port {:?})",
                    self.cfg.soulseek.host, self.cfg.soulseek.port, self.username, bound
                );
                info!("{msg}");
                self.db.log_event("info", "session", &msg);
                Ok(client)
            }
            Err(e) => {
                if let Some(SoulseekRs::LoginRejected { reason, detail }) =
                    e.downcast_ref::<SoulseekRs>()
                {
                    self.metrics
                        .disconnects_login_rejected
                        .fetch_add(1, Ordering::Relaxed);
                    let detail_str = detail.as_deref().unwrap_or("");
                    let msg = format!("Soulseek login rejected: {reason} {detail_str}");
                    error!("{msg}");
                    self.db.log_event("error", "login_rejected", &msg);
                    self.notifier.notify(
                        "login_rejected",
                        AlertSeverity::Error,
                        "Soulseek login rejected",
                        &msg,
                    );
                } else {
                    self.metrics
                        .disconnects_connect_failed
                        .fetch_add(1, Ordering::Relaxed);
                    let msg = format!("Soulseek connect failed: {e}");
                    self.db.log_event("warn", "connect_failed", &msg);
                    self.notifier.notify(
                        "connect_failed",
                        AlertSeverity::Warn,
                        "Soulseek connect failed",
                        &msg,
                    );
                }
                Err(e)
            }
        }
    }

    async fn monitor_live_session(&self, client: Arc<Client>) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if let Some(loss) = client.session_loss() {
                        match loss {
                            SessionLoss::Displaced => {
                                self.metrics.disconnects_displaced.fetch_add(1, Ordering::Relaxed);
                                let msg = format!(
                                    "Soulseek session displaced (Relogged): another client logged in as {}",
                                    self.username
                                );
                                error!("{msg}");
                                self.db.log_event("error", "displaced", &msg);
                                self.notifier.notify(
                                    "session_displaced",
                                    AlertSeverity::Error,
                                    "Soulseek session kicked (Relogged)",
                                    &msg,
                                );
                                self.set_disconnected("Displaced", Some(msg));
                            }
                            SessionLoss::Disconnected => {
                                self.metrics.disconnects_dropped.fetch_add(1, Ordering::Relaxed);
                                let msg = "Soulseek server connection dropped unexpectedly".to_string();
                                warn!("{msg}");
                                self.db.log_event("warn", "disconnected", &msg);
                                self.notifier.notify(
                                    "session_disconnected",
                                    AlertSeverity::Warn,
                                    "Soulseek server disconnected",
                                    &msg,
                                );
                                self.set_disconnected("Disconnected", Some(msg));
                            }
                        }
                        *self.client.write().unwrap() = None;
                        break;
                    }

                    self.poll_searches_and_metrics(&client);
                }
                () = self.reconnect_wake.notified() => {
                    info!("reconnecting Soulseek session on request");
                    self.db.log_event("info", "session", "manual reconnect triggered");
                    client.cancel_handle().cancel();
                    *self.client.write().unwrap() = None;
                    self.set_disconnected("Reconnecting", None);
                    break;
                }
            }
        }
    }

    fn poll_searches_and_metrics(&self, client: &Client) {
        // 1. Update search completion + silent temp-ban heuristic.
        let threshold = u64::from(self.cfg.alerts.empty_search_ban_threshold);
        let mut alert_empty_ban: Option<u64> = None;
        {
            let mut searches = self.searches.lock().unwrap();
            for s in searches.values_mut() {
                if !s.is_complete {
                    let results = client.get_search_results(&s.query);
                    s.cached_responses = results.into_iter().map(convert_search_result).collect();
                    if s.started_instant.elapsed() >= s.timeout {
                        s.is_complete = true;
                        if !s.completed_checked {
                            s.completed_checked = true;
                            let total_resp = s.cached_responses.len() as u64;
                            self.metrics
                                .search_responses_received
                                .fetch_add(total_resp, Ordering::Relaxed);
                            if total_resp == 0 {
                                let streak = self
                                    .metrics
                                    .consecutive_empty_searches
                                    .fetch_add(1, Ordering::Relaxed)
                                    + 1;
                                if threshold > 0 && streak >= threshold {
                                    alert_empty_ban = Some(streak);
                                }
                            } else {
                                self.metrics
                                    .consecutive_empty_searches
                                    .store(0, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
        }
        if let Some(streak) = alert_empty_ban {
            let msg = format!(
                "{streak} consecutive Soulseek searches returned 0 responses — possible silent search temp-ban or rate-limit"
            );
            warn!("{msg}");
            self.db.log_event("warn", "temp_ban", &msg);
            self.notifier.notify(
                "silent_search_ban",
                AlertSeverity::Warn,
                "Suspected Soulseek search temp-ban",
                &msg,
            );
        }

        // 2. Sync download metrics.
        let live_dls = client.get_all_downloads();
        let mut active_dls = 0u64;
        let mut queued_dls = 0u64;
        {
            let mut tracked = self.downloads.lock().unwrap();
            for dl in &live_dls {
                match &dl.status {
                    DownloadStatus::InProgress { .. } => active_dls += 1,
                    DownloadStatus::Queued | DownloadStatus::Paused { .. } => queued_dls += 1,
                    _ => {}
                }
                if let Some(rec) = tracked.get_mut(&(dl.username.clone(), dl.filename.clone())) {
                    let bytes = dl.bytes_downloaded();
                    if bytes > rec.last_bytes {
                        self.metrics
                            .download_bytes_total
                            .fetch_add(bytes - rec.last_bytes, Ordering::Relaxed);
                        rec.last_bytes = bytes;
                    }
                    if !rec.counted_terminal && dl.status.is_terminal() {
                        rec.counted_terminal = true;
                        match &dl.status {
                            DownloadStatus::Completed => {
                                self.metrics
                                    .downloads_completed
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            DownloadStatus::Failed(_) | DownloadStatus::TimedOut => {
                                self.metrics
                                    .downloads_failed
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.metrics
            .downloads_active
            .store(active_dls, Ordering::Relaxed);
        self.metrics
            .downloads_queued
            .store(queued_dls, Ordering::Relaxed);

        // 3. Sync upload metrics and prune finished keys from `upload_bytes_seen`.
        let uploads = client.uploads();
        let mut active_ups = 0u64;
        let mut queued_ups = 0u64;
        {
            let mut seen = self.upload_bytes_seen.lock().unwrap();
            let mut live_keys = std::collections::HashSet::with_capacity(uploads.len());
            for u in &uploads {
                match u.status {
                    UploadStatus::InProgress => active_ups += 1,
                    UploadStatus::Queued(_) => queued_ups += 1,
                    _ => {}
                }
                let key = (u.username.clone(), u.filename.clone());
                live_keys.insert(key.clone());
                let entry = seen.entry(key).or_insert(0);
                if u.bytes_sent > *entry {
                    self.metrics
                        .upload_bytes_total
                        .fetch_add(u.bytes_sent - *entry, Ordering::Relaxed);
                    *entry = u.bytes_sent;
                }
            }
            seen.retain(|k, _| live_keys.contains(k));
        }
        self.metrics
            .uploads_active
            .store(active_ups, Ordering::Relaxed);
        self.metrics
            .uploads_queued
            .store(queued_ups, Ordering::Relaxed);

        // 4. Drain private messages and room events (only persisted when chat is enabled).
        let pms = client.take_private_messages();
        let room_events = client.take_room_events();
        if self.cfg.chat.enabled {
            for pm in pms {
                self.db
                    .insert_chat_message("dm", pm.username(), pm.username(), pm.message(), "in");
            }
            for ev in room_events {
                match ev {
                    RoomEvent::List(rooms) => {
                        let mut dir: Vec<RoomDirectoryDto> = rooms
                            .into_iter()
                            .map(|r| RoomDirectoryDto {
                                name: r.name,
                                user_count: r.user_count,
                            })
                            .collect();
                        dir.sort_by_key(|a| std::cmp::Reverse(a.user_count));
                        *self.room_directory.lock().unwrap() = dir;
                    }
                    RoomEvent::Joined { room, .. } => {
                        let mut joined = self.joined_rooms.lock().unwrap();
                        if !joined.contains(&room) {
                            joined.push(room);
                            joined.sort();
                        }
                    }
                    RoomEvent::Left { room } => {
                        self.joined_rooms.lock().unwrap().retain(|r| r != &room);
                    }
                    RoomEvent::Message {
                        room,
                        username,
                        message,
                    } => {
                        let dir = if username == self.username {
                            "out"
                        } else {
                            "in"
                        };
                        self.db
                            .insert_chat_message("room", &room, &username, &message, dir);
                    }
                    _ => {}
                }
            }
        }
    }

    // --- Public API methods for slskd-v0 & pawsoul UI ---

    pub fn application_state(&self) -> ApplicationState {
        let c = self.conn.read().unwrap();
        let addr = format!("{}:{}", self.cfg.soulseek.host, self.cfg.soulseek.port);
        ApplicationState {
            version: SlskdVersion {
                current: env!("CARGO_PKG_VERSION").to_string(),
                full: format!("pawsoul-{}", env!("CARGO_PKG_VERSION")),
                latest: env!("CARGO_PKG_VERSION").to_string(),
                is_canary: false,
            },
            server: SlskdServerState {
                address: addr.clone(),
                ip_end_point: addr,
                state: c.state.clone(),
                is_connected: c.is_connected,
                is_logged_in: c.is_logged_in,
                username: self.username.clone(),
            },
        }
    }

    pub fn connection_snapshot(&self) -> ConnectionSnapshot {
        let c = self.conn.read().unwrap();
        ConnectionSnapshot {
            state: c.state.clone(),
            is_connected: c.is_connected,
            is_logged_in: c.is_logged_in,
            username: self.username.clone(),
            server_address: format!("{}:{}", self.cfg.soulseek.host, self.cfg.soulseek.port),
            listen_port: c.listen_port,
            last_error: c.last_error.clone(),
            last_connected_at: c.last_connected_at.map(|t| t.to_rfc3339()),
            last_disconnect_at: c.last_disconnect_at.map(|t| t.to_rfc3339()),
            consecutive_empty_searches: self
                .metrics
                .consecutive_empty_searches
                .load(Ordering::Relaxed),
            reconnect_attempts: self.metrics.reconnect_attempts.load(Ordering::Relaxed),
            disconnects_displaced: self.metrics.disconnects_displaced.load(Ordering::Relaxed),
            disconnects_dropped: self.metrics.disconnects_dropped.load(Ordering::Relaxed),
            disconnects_login_rejected: self
                .metrics
                .disconnects_login_rejected
                .load(Ordering::Relaxed),
        }
    }

    pub fn start_search(
        &self,
        id: Option<String>,
        query: String,
        timeout_ms: u64,
    ) -> Result<SearchStateDto> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        let id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let timeout = Duration::from_millis(timeout_ms.clamp(1_000, 120_000));

        client
            .start_search(&query)
            .map_err(|e| anyhow::anyhow!("failed to start search: {e}"))?;

        self.metrics
            .searches_started
            .fetch_add(1, Ordering::Relaxed);
        let now = Utc::now();
        let entry = ActiveSearch {
            id: id.clone(),
            query: query.clone(),
            started_at: now,
            started_instant: Instant::now(),
            timeout,
            completed_checked: false,
            is_complete: false,
            cached_responses: Vec::new(),
        };
        let dto = search_to_dto(&entry);
        let mut searches = self.searches.lock().unwrap();
        if searches.len() >= 100
            && let Some(oldest_id) = searches
                .values()
                .filter(|s| s.is_complete)
                .min_by_key(|s| s.started_at)
                .map(|s| s.id.clone())
        {
            searches.remove(&oldest_id);
        }
        searches.insert(id, entry);
        Ok(dto)
    }

    pub fn list_searches(&self) -> Vec<SearchStateDto> {
        let client = self.current_client();
        let mut searches = self.searches.lock().unwrap();
        let mut out = Vec::with_capacity(searches.len());
        for s in searches.values_mut() {
            refresh_search(s, client.as_deref());
            out.push(search_to_dto(s));
        }
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        out
    }

    pub fn get_search(&self, id: &str) -> Option<SearchStateDto> {
        let client = self.current_client();
        let mut searches = self.searches.lock().unwrap();
        let s = searches.get_mut(id)?;
        refresh_search(s, client.as_deref());
        Some(search_to_dto(s))
    }

    pub fn get_search_responses(&self, id: &str) -> Option<Vec<SearchResponseDto>> {
        let client = self.current_client();
        let mut searches = self.searches.lock().unwrap();
        let s = searches.get_mut(id)?;
        refresh_search(s, client.as_deref());
        Some(s.cached_responses.clone())
    }

    pub fn delete_search(&self, id: &str) -> bool {
        let removed = self.searches.lock().unwrap().remove(id);
        if let Some(s) = removed {
            if let Some(client) = self.current_client() {
                let _ = client.forget_search(&s.query);
            }
            true
        } else {
            false
        }
    }

    pub fn enqueue_downloads(&self, username: &str, files: &[EnqueueFileReq]) -> Result<()> {
        if files.len() > 500 {
            bail!("too many files in single enqueue request (max 500)");
        }
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        std::fs::create_dir_all(&self.cfg.directories.downloads)?;

        for req in files {
            let basename = req
                .filename
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&req.filename);
            if basename.is_empty()
                || basename == "."
                || basename == ".."
                || basename.len() > 255
                || basename.contains('\0')
                || basename.chars().any(char::is_control)
            {
                bail!("unsafe download filename: {}", req.filename);
            }
            let (remote_dir, leaf_dir) = split_remote_directory(&req.filename);
            let target_dir = safe_join_leaf(&self.cfg.directories.downloads, &leaf_dir);
            std::fs::create_dir_all(&target_dir)?;

            // Remove any prior failed entry in soulseek-rs-lib for the same file before re-queuing.
            let _ = client.remove_download(username, &req.filename);

            let (_dl, _rx) = client
                .download(
                    req.filename.clone(),
                    username.to_string(),
                    req.size,
                    target_dir.display().to_string(),
                )
                .map_err(|e| anyhow::anyhow!("failed to enqueue download: {e}"))?;

            let mut tracked = self.downloads.lock().unwrap();
            if tracked.len() >= 1000 {
                let stale_key = tracked
                    .iter()
                    .find(|(_, r)| r.counted_terminal || r.cancelled)
                    .map(|(k, _)| k.clone());
                if let Some(k) = stale_key {
                    tracked.remove(&k);
                }
            }
            tracked.insert(
                (username.to_string(), req.filename.clone()),
                TrackedDownload {
                    id: Uuid::new_v4().to_string(),
                    username: username.to_string(),
                    filename: req.filename.clone(),
                    directory: remote_dir,
                    size: req.size,
                    counted_terminal: false,
                    last_bytes: 0,
                    cancelled: false,
                },
            );
        }

        info!(username, count = files.len(), "enqueued soulseek downloads");
        Ok(())
    }

    pub fn list_downloads(&self) -> Vec<UserTransfersDto> {
        let live = self
            .current_client()
            .map(|c| c.get_all_downloads())
            .unwrap_or_default();

        let mut live_by_key: HashMap<(String, String), soulseek_rs::types::Download> =
            HashMap::new();
        for dl in live {
            live_by_key.insert((dl.username.clone(), dl.filename.clone()), dl);
        }

        let tracked = self.downloads.lock().unwrap();
        let mut by_user: HashMap<String, HashMap<String, Vec<FileTransferDto>>> = HashMap::new();

        for ((user, fname), rec) in tracked.iter() {
            let (state, bytes, speed, size, exc, qpos) =
                if let Some(dl) = live_by_key.get(&(user.clone(), fname.clone())) {
                    let (st, exc) = map_download_status(&dl.status);
                    (
                        st,
                        dl.bytes_downloaded(),
                        dl.speed_bytes_per_sec(),
                        dl.size.max(rec.size),
                        exc,
                        dl.queue_position,
                    )
                } else if rec.cancelled {
                    (
                        "Completed, Cancelled".to_string(),
                        rec.last_bytes,
                        0.0,
                        rec.size,
                        None,
                        None,
                    )
                } else {
                    (
                        "Completed, Errored".to_string(),
                        rec.last_bytes,
                        0.0,
                        rec.size,
                        Some("session restarted".to_string()),
                        None,
                    )
                };

            let pct = if size > 0 {
                (bytes as f64 / size as f64 * 100.0).min(100.0)
            } else if state.contains("Succeeded") {
                100.0
            } else {
                0.0
            };

            let dto = FileTransferDto {
                id: rec.id.clone(),
                username: rec.username.clone(),
                direction: "Download".to_string(),
                filename: rec.filename.clone(),
                size,
                bytes_transferred: bytes,
                bytes_remaining: size.saturating_sub(bytes),
                percent_complete: pct,
                average_speed: speed,
                state,
                exception: exc,
                queue_position: qpos,
            };

            by_user
                .entry(rec.username.clone())
                .or_default()
                .entry(rec.directory.clone())
                .or_default()
                .push(dto);
        }

        let mut out: Vec<UserTransfersDto> = by_user
            .into_iter()
            .map(|(username, dirs)| {
                let mut directories: Vec<DirectoryTransferDto> = dirs
                    .into_iter()
                    .map(|(directory, mut files)| {
                        files.sort_by(|a, b| a.filename.cmp(&b.filename));
                        let file_count = files.len();
                        DirectoryTransferDto {
                            directory,
                            file_count,
                            files,
                        }
                    })
                    .collect();
                directories.sort_by(|a, b| a.directory.cmp(&b.directory));
                UserTransfersDto {
                    username,
                    directories,
                }
            })
            .collect();
        out.sort_by(|a, b| a.username.cmp(&b.username));
        out
    }

    pub fn cancel_download(&self, username: &str, id: &str, remove: bool) -> bool {
        let target_filename = {
            let mut tracked = self.downloads.lock().unwrap();
            let key = tracked
                .iter()
                .find(|((u, _), r)| u == username && r.id == id)
                .map(|(k, _)| k.clone());
            let Some(key) = key else {
                return false;
            };
            let fname = key.1.clone();
            if remove {
                tracked.remove(&key);
            } else if let Some(r) = tracked.get_mut(&key) {
                r.cancelled = true;
            }
            fname
        };

        if let Some(client) = self.current_client() {
            let _ = client.cancel_download(username, &target_filename);
            if remove {
                let _ = client.remove_download(username, &target_filename);
            }
        }
        true
    }

    pub fn list_uploads(&self) -> Vec<UserTransfersDto> {
        let uploads = self
            .current_client()
            .map(|c| c.uploads())
            .unwrap_or_default();

        let mut by_user: HashMap<String, HashMap<String, Vec<FileTransferDto>>> = HashMap::new();
        for u in uploads {
            let (dir, _) = split_remote_directory(&u.filename);
            let (state, exc, qpos) = match &u.status {
                UploadStatus::Queued(pos) => ("Queued, Locally".to_string(), None, Some(*pos)),
                UploadStatus::InProgress => ("InProgress".to_string(), None, None),
                UploadStatus::Completed => ("Completed, Succeeded".to_string(), None, None),
                UploadStatus::Cancelled => ("Completed, Cancelled".to_string(), None, None),
                UploadStatus::Failed(r) => {
                    ("Completed, Errored".to_string(), Some(r.clone()), None)
                }
            };
            let pct = if u.size > 0 {
                (u.bytes_sent as f64 / u.size as f64 * 100.0).min(100.0)
            } else {
                0.0
            };
            let dto = FileTransferDto {
                id: format!("up:{}:{}", u.username, u.filename),
                username: u.username.clone(),
                direction: "Upload".to_string(),
                filename: u.filename.clone(),
                size: u.size,
                bytes_transferred: u.bytes_sent,
                bytes_remaining: u.size.saturating_sub(u.bytes_sent),
                percent_complete: pct,
                average_speed: u.speed_bytes_per_sec,
                state,
                exception: exc,
                queue_position: qpos,
            };
            by_user
                .entry(u.username)
                .or_default()
                .entry(dir)
                .or_default()
                .push(dto);
        }

        let mut out: Vec<UserTransfersDto> = by_user
            .into_iter()
            .map(|(username, dirs)| {
                let mut directories: Vec<DirectoryTransferDto> = dirs
                    .into_iter()
                    .map(|(directory, mut files)| {
                        files.sort_by(|a, b| a.filename.cmp(&b.filename));
                        let file_count = files.len();
                        DirectoryTransferDto {
                            directory,
                            file_count,
                            files,
                        }
                    })
                    .collect();
                directories.sort_by(|a, b| a.directory.cmp(&b.directory));
                UserTransfersDto {
                    username,
                    directories,
                }
            })
            .collect();
        out.sort_by(|a, b| a.username.cmp(&b.username));
        out
    }

    pub fn cancel_upload(&self, username: &str, filename: &str, remove: bool) -> bool {
        let Some(client) = self.current_client() else {
            return false;
        };
        let mut ok = client.cancel_upload(username, filename);
        if remove {
            ok = client.remove_upload(username, filename) || ok;
        }
        ok
    }

    // --- Opt-in chat (DMs + public rooms) ---

    pub fn chat_enabled(&self) -> bool {
        self.cfg.chat.enabled
    }

    pub fn chat_overview(&self) -> ChatOverviewDto {
        ChatOverviewDto {
            enabled: self.cfg.chat.enabled,
            dm_channels: self.db.list_chat_channels("dm"),
            joined_rooms: self.joined_rooms.lock().unwrap().clone(),
            room_directory: self.room_directory.lock().unwrap().clone(),
        }
    }

    pub fn chat_messages(&self, kind: &str, channel: &str, limit: usize) -> Vec<ChatMessageRow> {
        self.db
            .get_chat_messages(kind, channel, limit.clamp(1, 500))
    }

    pub fn send_dm(&self, username: &str, message: &str) -> Result<()> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        client
            .send_private_message(username, message)
            .map_err(|e| anyhow::anyhow!("failed to send private message: {e}"))?;
        self.db
            .insert_chat_message("dm", username, &self.username, message, "out");
        Ok(())
    }

    pub fn refresh_room_list(&self) -> Result<()> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        client
            .request_room_list()
            .map_err(|e| anyhow::anyhow!("failed to request room list: {e}"))?;
        Ok(())
    }

    pub fn join_room(&self, room: &str) -> Result<()> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        client
            .join_room(room)
            .map_err(|e| anyhow::anyhow!("failed to join room: {e}"))?;
        let mut joined = self.joined_rooms.lock().unwrap();
        if !joined.iter().any(|r| r == room) {
            joined.push(room.to_string());
            joined.sort();
        }
        Ok(())
    }

    pub fn leave_room(&self, room: &str) -> Result<()> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        client
            .leave_room(room)
            .map_err(|e| anyhow::anyhow!("failed to leave room: {e}"))?;
        self.joined_rooms.lock().unwrap().retain(|r| r != room);
        Ok(())
    }

    pub fn say_in_room(&self, room: &str, message: &str) -> Result<()> {
        let client = self
            .current_client()
            .context("not connected to Soulseek server")?;
        client
            .say_in_room(room, message)
            .map_err(|e| anyhow::anyhow!("failed to send room message: {e}"))?;
        Ok(())
    }

    pub fn room_members(&self, room: &str) -> Vec<String> {
        self.current_client()
            .map(|c| c.room_members(room))
            .unwrap_or_default()
    }
}

fn refresh_search(s: &mut ActiveSearch, client: Option<&Client>) {
    if !s.is_complete {
        if let Some(c) = client {
            let results = c.get_search_results(&s.query);
            s.cached_responses = results.into_iter().map(convert_search_result).collect();
        }
        if s.started_instant.elapsed() >= s.timeout {
            s.is_complete = true;
        }
    }
}

fn search_to_dto(s: &ActiveSearch) -> SearchStateDto {
    let file_count: usize = s.cached_responses.iter().map(|r| r.files.len()).sum();
    SearchStateDto {
        id: s.id.clone(),
        search_text: s.query.clone(),
        state: if s.is_complete {
            "Completed, TimedOut".to_string()
        } else {
            "InProgress".to_string()
        },
        is_complete: s.is_complete,
        response_count: s.cached_responses.len(),
        file_count,
        started_at: s.started_at.to_rfc3339(),
    }
}

fn convert_search_result(r: soulseek_rs::SearchResult) -> SearchResponseDto {
    let files: Vec<SlskdFileDto> = r.files.into_iter().map(convert_file).collect();
    let locked_files: Vec<SlskdFileDto> = r.locked_files.into_iter().map(convert_file).collect();
    SearchResponseDto {
        username: r.username,
        token: r.token,
        has_free_upload_slot: r.slots > 0,
        upload_speed: u64::from(r.speed),
        queue_length: r.queue_length,
        file_count: files.len(),
        locked_file_count: locked_files.len(),
        files,
        locked_files,
    }
}

fn convert_file(f: soulseek_rs::File) -> SlskdFileDto {
    SlskdFileDto {
        filename: f.name,
        size: f.size,
        bit_rate: f.attribs.get(&0).copied(),
        length: f.attribs.get(&1).copied(),
        sample_rate: f.attribs.get(&4).copied(),
        bit_depth: f.attribs.get(&5).copied(),
    }
}

fn map_download_status(st: &DownloadStatus) -> (String, Option<String>) {
    match st {
        DownloadStatus::Queued => ("Queued, Remotely".to_string(), None),
        DownloadStatus::InProgress { .. } => ("InProgress".to_string(), None),
        DownloadStatus::Paused { .. } => ("Queued, Locally".to_string(), None),
        DownloadStatus::Completed => ("Completed, Succeeded".to_string(), None),
        DownloadStatus::Cancelled => ("Completed, Cancelled".to_string(), None),
        DownloadStatus::Failed(r) => ("Completed, Errored".to_string(), r.clone()),
        DownloadStatus::TimedOut => (
            "Completed, TimedOut".to_string(),
            Some("transfer timed out".to_string()),
        ),
    }
}

/// Split a Soulseek virtual path like `Music\Artist\Album\01.flac` into
/// `(remote_dir = "Music\\Artist\\Album", leaf_dir = "Album")`.
pub fn split_remote_directory(filename: &str) -> (String, String) {
    let dir = match filename.rsplit_once(['\\', '/']) {
        Some((d, _)) => d,
        None => "",
    };
    let leaf = dir
        .rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or("misc");
    (dir.to_string(), leaf.to_string())
}

/// Sanitize a peer-supplied leaf directory name so it can never escape `base`.
pub fn safe_join_leaf(base: &Path, leaf: &str) -> PathBuf {
    let cleaned: String = leaf
        .chars()
        .take(200)
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            _ if c.is_control() => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    let leaf_path = Path::new(if trimmed.is_empty() { "misc" } else { trimmed });
    let mut out = base.to_path_buf();
    for comp in leaf_path.components() {
        if let Component::Normal(part) = comp {
            out.push(part);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_remote_directory_matches_slskd_leaf_convention() {
        let (dir, leaf) = split_remote_directory(r"@@music\Artist\2024 - Album\01 Track.flac");
        assert_eq!(dir, r"@@music\Artist\2024 - Album");
        assert_eq!(leaf, "2024 - Album");
    }

    #[test]
    fn safe_join_leaf_prevents_path_traversal() {
        let base = Path::new("/media/downloads/slskd/complete");
        let joined = safe_join_leaf(base, "../../etc/passwd");
        assert!(joined.starts_with(base));
        assert_eq!(
            joined,
            PathBuf::from("/media/downloads/slskd/complete/_.._etc_passwd")
        );
        assert_eq!(
            safe_join_leaf(base, "..."),
            PathBuf::from("/media/downloads/slskd/complete/misc")
        );
    }
}
