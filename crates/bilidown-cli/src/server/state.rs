use crate::server::bili_login::LoginManager;
use crate::server::config::Config;
use crate::server::db::ConnectionPool;
use crate::server::monitor::DownloadManager;
use crate::server::system_stats::SystemMonitor;
use bilidown_core::client::StatelessClient;
use std::sync::{Arc, RwLock};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Registry;
use tracing_subscriber::reload::Handle;

pub type LogHandle = Handle<EnvFilter, Registry>;

#[derive(Clone)]
pub struct ServiceRegister {
    pub pool: ConnectionPool,
    pub config: Arc<RwLock<Config>>,
    pub managers: Arc<DownloadManager>,
    pub client: StatelessClient,
    pub log_handle: Option<LogHandle>,
    pub system: Arc<SystemMonitor>,
    pub login: Arc<LoginManager>,
}
