use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Bilibili live stream recording server.
#[derive(Debug, Parser)]
#[command(
    name = "bilidown",
    version,
    about = "Bilibili live recording server + lightweight WebUI"
)]
pub struct Cli {
    /// Proxy used for Bilibili HTTP requests (login and live parsing).
    #[arg(long, global = true)]
    pub proxy: Option<String>,
    /// Log filter (e.g. `info`, `debug`, `tower_http=debug,info`).
    #[arg(long, global = true)]
    pub rust_log: Option<String>,
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Log in to Bilibili and save cookies.json.
    Login {
        /// Where to write the credential file.
        #[arg(short = 'u', long = "user-cookie", default_value = "cookies.json")]
        user_cookie: PathBuf,
    },
    /// Start the recording daemon and WebUI (default command).
    Server {
        /// Bind address (use 0.0.0.0 explicitly to expose, no auth).
        #[arg(short = 'b', long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(short = 'p', long, default_value_t = 19159)]
        port: u16,
    },
}
