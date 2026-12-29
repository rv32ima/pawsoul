mod config;
mod db;
mod metrics;
mod notify;
mod shares;
mod soulseek;
mod web;

use anyhow::{Context, Result};
use clap::Parser;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "pawsoul", version, about = "Headless Rust Soulseek daemon")]
struct Cli {
    /// Path to pawsoul TOML configuration file.
    #[arg(short, long, env = "PAWSOUL_CONFIG")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("pawsoul=info,tower_http=info")),
        )
        .init();

    let cli = Cli::parse();
    let cfg = config::Config::load(&cli.config)?;
    let username = cfg.resolve_username()?;
    let password = cfg.resolve_password()?;
    let api_key = cfg.resolve_api_key()?;
    let discord_webhook = cfg.resolve_discord_webhook()?;
    let picture = cfg.load_picture()?;

    std::fs::create_dir_all(&cfg.server.data_dir)?;
    std::fs::create_dir_all(&cfg.directories.downloads)?;
    std::fs::create_dir_all(&cfg.directories.incomplete)?;

    let db = db::Database::open(&cfg.server.data_dir.join("pawsoul.db"))?;
    let metrics = Arc::new(metrics::Metrics::new());
    let notifier = notify::DiscordNotifier::new(&cfg.alerts, discord_webhook);

    let share_indexer = Arc::new(shares::ShareIndexer::new(
        cfg.shares.clone(),
        db.clone(),
        metrics.clone(),
    ));

    // Initial scan before connecting so login advertises real share counts immediately.
    let indexer_init = share_indexer.clone();
    tokio::task::spawn_blocking(move || indexer_init.full_scan()).await??;

    if let Err(e) = share_indexer.clone().spawn_watcher() {
        warn!(error = %e, "failed to start real-time share watcher");
    }

    let slsk = soulseek::SoulseekManager::new(
        cfg.clone(),
        soulseek::SoulseekCredentials {
            username,
            password,
            picture,
        },
        share_indexer.clone(),
        db.clone(),
        metrics.clone(),
        notifier.clone(),
    );
    slsk.clone().spawn_supervisor();

    let state = web::AppState {
        slsk: slsk.clone(),
        shares: share_indexer,
        db,
        metrics,
        notifier,
        api_key,
        ws_permits: Arc::new(tokio::sync::Semaphore::new(32)),
    };

    let app = web::router(state);
    let addr: SocketAddr = cfg
        .server
        .listen
        .parse()
        .with_context(|| format!("invalid listen address '{}'", cfg.server.listen))?;

    info!(%addr, "pawsoul HTTP + slskd-v0 API listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("shutting down pawsoul cleanly");
    slsk.disconnect_cleanly();
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
