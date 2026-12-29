use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

pub struct Metrics {
    started_at: Instant,
    pub connected: AtomicBool,
    pub logged_in: AtomicBool,
    pub disconnects_displaced: AtomicU64,
    pub disconnects_dropped: AtomicU64,
    pub disconnects_login_rejected: AtomicU64,
    pub disconnects_connect_failed: AtomicU64,
    pub reconnect_attempts: AtomicU64,
    pub consecutive_empty_searches: AtomicU64,
    pub shares_files: AtomicU64,
    pub shares_folders: AtomicU64,
    pub share_inotify_events: AtomicU64,
    pub share_resyncs: AtomicU64,
    pub searches_started: AtomicU64,
    pub search_responses_received: AtomicU64,
    pub downloads_active: AtomicU64,
    pub downloads_queued: AtomicU64,
    pub downloads_completed: AtomicU64,
    pub downloads_failed: AtomicU64,
    pub download_bytes_total: AtomicU64,
    pub uploads_active: AtomicU64,
    pub uploads_queued: AtomicU64,
    pub upload_bytes_total: AtomicU64,
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            connected: AtomicBool::new(false),
            logged_in: AtomicBool::new(false),
            disconnects_displaced: AtomicU64::new(0),
            disconnects_dropped: AtomicU64::new(0),
            disconnects_login_rejected: AtomicU64::new(0),
            disconnects_connect_failed: AtomicU64::new(0),
            reconnect_attempts: AtomicU64::new(0),
            consecutive_empty_searches: AtomicU64::new(0),
            shares_files: AtomicU64::new(0),
            shares_folders: AtomicU64::new(0),
            share_inotify_events: AtomicU64::new(0),
            share_resyncs: AtomicU64::new(0),
            searches_started: AtomicU64::new(0),
            search_responses_received: AtomicU64::new(0),
            downloads_active: AtomicU64::new(0),
            downloads_queued: AtomicU64::new(0),
            downloads_completed: AtomicU64::new(0),
            downloads_failed: AtomicU64::new(0),
            download_bytes_total: AtomicU64::new(0),
            uploads_active: AtomicU64::new(0),
            uploads_queued: AtomicU64::new(0),
            upload_bytes_total: AtomicU64::new(0),
        }
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn render_prometheus(&self) -> String {
        let mut out = String::with_capacity(2048);
        let b = |v: &AtomicBool| u8::from(v.load(Ordering::Relaxed));
        let u = |v: &AtomicU64| v.load(Ordering::Relaxed);

        let _ = writeln!(
            out,
            "# HELP pawsoul_connected Whether connected to the Soulseek server"
        );
        let _ = writeln!(out, "# TYPE pawsoul_connected gauge");
        let _ = writeln!(out, "pawsoul_connected {}", b(&self.connected));

        let _ = writeln!(
            out,
            "# HELP pawsoul_logged_in Whether logged in to the Soulseek server"
        );
        let _ = writeln!(out, "# TYPE pawsoul_logged_in gauge");
        let _ = writeln!(out, "pawsoul_logged_in {}", b(&self.logged_in));

        let _ = writeln!(
            out,
            "# HELP pawsoul_uptime_seconds Daemon uptime in seconds"
        );
        let _ = writeln!(out, "# TYPE pawsoul_uptime_seconds gauge");
        let _ = writeln!(out, "pawsoul_uptime_seconds {}", self.uptime_secs());

        let _ = writeln!(
            out,
            "# HELP pawsoul_disconnects_total Soulseek session losses and failures by reason"
        );
        let _ = writeln!(out, "# TYPE pawsoul_disconnects_total counter");
        let _ = writeln!(
            out,
            "pawsoul_disconnects_total{{reason=\"displaced\"}} {}",
            u(&self.disconnects_displaced)
        );
        let _ = writeln!(
            out,
            "pawsoul_disconnects_total{{reason=\"disconnected\"}} {}",
            u(&self.disconnects_dropped)
        );
        let _ = writeln!(
            out,
            "pawsoul_disconnects_total{{reason=\"login_rejected\"}} {}",
            u(&self.disconnects_login_rejected)
        );
        let _ = writeln!(
            out,
            "pawsoul_disconnects_total{{reason=\"connect_failed\"}} {}",
            u(&self.disconnects_connect_failed)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_reconnect_attempts_total Total reconnect attempts"
        );
        let _ = writeln!(out, "# TYPE pawsoul_reconnect_attempts_total counter");
        let _ = writeln!(
            out,
            "pawsoul_reconnect_attempts_total {}",
            u(&self.reconnect_attempts)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_consecutive_empty_searches Consecutive completed searches with zero responses (silent temp-ban signal)"
        );
        let _ = writeln!(out, "# TYPE pawsoul_consecutive_empty_searches gauge");
        let _ = writeln!(
            out,
            "pawsoul_consecutive_empty_searches {}",
            u(&self.consecutive_empty_searches)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_shares_files Total files currently shared"
        );
        let _ = writeln!(out, "# TYPE pawsoul_shares_files gauge");
        let _ = writeln!(out, "pawsoul_shares_files {}", u(&self.shares_files));

        let _ = writeln!(
            out,
            "# HELP pawsoul_shares_folders Total folders currently shared"
        );
        let _ = writeln!(out, "# TYPE pawsoul_shares_folders gauge");
        let _ = writeln!(out, "pawsoul_shares_folders {}", u(&self.shares_folders));

        let _ = writeln!(
            out,
            "# HELP pawsoul_share_inotify_events_total Filesystem watch events processed"
        );
        let _ = writeln!(out, "# TYPE pawsoul_share_inotify_events_total counter");
        let _ = writeln!(
            out,
            "pawsoul_share_inotify_events_total {}",
            u(&self.share_inotify_events)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_share_resyncs_total Share snapshot swaps applied"
        );
        let _ = writeln!(out, "# TYPE pawsoul_share_resyncs_total counter");
        let _ = writeln!(
            out,
            "pawsoul_share_resyncs_total {}",
            u(&self.share_resyncs)
        );

        let _ = writeln!(out, "# HELP pawsoul_searches_total Searches initiated");
        let _ = writeln!(out, "# TYPE pawsoul_searches_total counter");
        let _ = writeln!(out, "pawsoul_searches_total {}", u(&self.searches_started));

        let _ = writeln!(
            out,
            "# HELP pawsoul_search_responses_total Peer search responses received"
        );
        let _ = writeln!(out, "# TYPE pawsoul_search_responses_total counter");
        let _ = writeln!(
            out,
            "pawsoul_search_responses_total {}",
            u(&self.search_responses_received)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_downloads_active Currently downloading transfers"
        );
        let _ = writeln!(out, "# TYPE pawsoul_downloads_active gauge");
        let _ = writeln!(
            out,
            "pawsoul_downloads_active {}",
            u(&self.downloads_active)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_downloads_queued Queued download transfers"
        );
        let _ = writeln!(out, "# TYPE pawsoul_downloads_queued gauge");
        let _ = writeln!(
            out,
            "pawsoul_downloads_queued {}",
            u(&self.downloads_queued)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_downloads_completed_total Completed downloads"
        );
        let _ = writeln!(out, "# TYPE pawsoul_downloads_completed_total counter");
        let _ = writeln!(
            out,
            "pawsoul_downloads_completed_total {}",
            u(&self.downloads_completed)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_downloads_failed_total Failed downloads"
        );
        let _ = writeln!(out, "# TYPE pawsoul_downloads_failed_total counter");
        let _ = writeln!(
            out,
            "pawsoul_downloads_failed_total {}",
            u(&self.downloads_failed)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_download_bytes_total Cumulative downloaded bytes"
        );
        let _ = writeln!(out, "# TYPE pawsoul_download_bytes_total counter");
        let _ = writeln!(
            out,
            "pawsoul_download_bytes_total {}",
            u(&self.download_bytes_total)
        );

        let _ = writeln!(
            out,
            "# HELP pawsoul_uploads_active Currently uploading transfers"
        );
        let _ = writeln!(out, "# TYPE pawsoul_uploads_active gauge");
        let _ = writeln!(out, "pawsoul_uploads_active {}", u(&self.uploads_active));

        let _ = writeln!(out, "# HELP pawsoul_uploads_queued Queued upload transfers");
        let _ = writeln!(out, "# TYPE pawsoul_uploads_queued gauge");
        let _ = writeln!(out, "pawsoul_uploads_queued {}", u(&self.uploads_queued));

        let _ = writeln!(
            out,
            "# HELP pawsoul_upload_bytes_total Cumulative uploaded bytes"
        );
        let _ = writeln!(out, "# TYPE pawsoul_upload_bytes_total counter");
        let _ = writeln!(
            out,
            "pawsoul_upload_bytes_total {}",
            u(&self.upload_bytes_total)
        );

        out
    }
}
