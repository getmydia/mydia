//! `mydia`: the media server binary.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "command-line entry point"
)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mydia_config::LoadOptions;
use mydia_http::merged_openapi;
use mydia_server::{features, run};

#[derive(Parser)]
#[command(name = "mydia", version, about = "mydia media server")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (the default).
    Serve {
        /// Path to the YAML config file.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Print the merged `OpenAPI` document as JSON.
    Openapi,
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Serve { config: None }) {
        Command::Openapi => match serde_json::to_string_pretty(&merged_openapi(&features())) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        Command::Serve { config } => {
            let env: std::collections::HashMap<_, _> = std::env::vars().collect();
            let filter = mydia_server::logging::log_filter_for(&env);
            tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
                .init();
            let mut opts = LoadOptions::default();
            if let Some(path) = config {
                opts.config_file = path;
            }
            match run(opts, shutdown_signal()).await {
                Ok(server) => match server.handle.await {
                    Ok(Ok(())) => ExitCode::SUCCESS,
                    Ok(Err(err)) => {
                        eprintln!("error: server failed: {err}");
                        ExitCode::FAILURE
                    }
                    Err(err) => {
                        eprintln!("error: server task failed: {err}");
                        ExitCode::FAILURE
                    }
                },
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}
