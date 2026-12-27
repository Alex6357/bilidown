mod cli;
mod login;

use clap::Parser;
use cli::{Cli, Commands};

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Commands::Server {
        bind: "127.0.0.1".to_string(),
        port: 19159,
    });
    let result: Result<(), Box<dyn std::error::Error>> = match command {
        Commands::Login { user_cookie } => {
            let _ = tracing_subscriber::fmt().with_env_filter("info").try_init();
            login::login(&user_cookie, cli.proxy.as_deref()).await
        }
        Commands::Server { bind, port } => {
            bilidown_cli::serve(&bind, port, cli.rust_log.as_deref()).await
        }
    };
    if let Err(error) = result {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}
