use crate::server::api;
use crate::server::config::Config;
use crate::server::db;
use crate::server::models::LiveStreamer;
use crate::server::monitor::DownloadManager;
use crate::server::services;
use crate::server::state::ServiceRegister;
use crate::server::system_stats::SystemMonitor;
use bilidown_core::client::StatelessClient;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;

pub mod server;
pub mod tools;

pub async fn serve(
    bind: &str,
    port: u16,
    rust_log: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let filter = rust_log
        .map(str::to_string)
        .or_else(|| std::env::var("RUST_LOG").ok())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "tower_http=debug,info".to_string());
    let (filter_layer, log_handle) = reload::Layer::new(EnvFilter::new(&filter));
    let file_appender = tracing_appender::rolling::never(".", "ds_update.log");
    let (file_writer, file_guard) = tracing_appender::non_blocking(file_appender);
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(filter_layer)
        .with(tracing_subscriber::fmt::layer())
        .with(file_layer)
        .try_init();

    bilidown_core::ensure_rustls_crypto_provider();

    let addr = format!("{bind}:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|error| std::io::Error::other(format!("could not listen on {addr}: {error}")))?;
    let local_addr = listener.local_addr()?;
    let is_loopback = local_addr.ip().is_loopback()
        || bind
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(bind.eq_ignore_ascii_case("localhost"));
    if !is_loopback {
        warn!(
            address = %local_addr,
            "WebUI has NO authentication; make sure the port is not exposed to the public internet"
        );
    }

    let pool = db::new_pool(Path::new("data/data.sqlite3"))
        .await
        .map_err(|error| {
            std::io::Error::other(format!("failed to initialize database: {error:?}"))
        })?;

    let loaded_config: Config = services::load_config(&pool).await;
    crate::tools::set_configured_ffmpeg(loaded_config.ffmpeg_path.as_deref());
    let config = Arc::new(RwLock::new(loaded_config));
    let pool1_size = config.read().unwrap().pool1_size;
    let managers = DownloadManager::new(pool.clone(), config.clone(), pool1_size);
    if let Err(error) = db::close_unended_sessions(&pool).await {
        warn!(%error, "failed to close interrupted sessions");
    }
    let system = SystemMonitor::spawn(config.clone());
    let state = ServiceRegister {
        pool: pool.clone(),
        config,
        managers,
        client: StatelessClient::default(),
        log_handle: Some(log_handle),
        system,
        login: Arc::new(crate::server::bili_login::LoginManager::default()),
    };

    let streamers: Vec<LiveStreamer> = services::list_streamers(&state.pool)
        .await
        .map_err(|error| std::io::Error::other(format!("failed to load streamers: {error:?}")))?;
    for streamer in streamers {
        state.managers.add_room(streamer).await;
    }

    let app = api::router(state.clone());
    info!("bilidown server listening on http://{local_addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    info!("shutting down");
    state.managers.stop_all().await;
    drop(file_guard);
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
