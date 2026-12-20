//! `mydia` / `mydia-cli`: the media server binary and its management CLI.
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
use mydia_server::cli::{CliFailure, PluginCommand, UserCommand};
use mydia_server::{features, run};

#[derive(Parser)]
#[command(name = "mydia", version, about = "mydia media server")]
struct Cli {
    /// Path to the YAML config file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Data root for this invocation (sets `MYDIA_DATA_DIR`).
    #[arg(long = "data-dir", value_name = "PATH", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (the default).
    Serve,
    /// Print the merged `OpenAPI` document as JSON.
    Openapi,
    /// Manage users (`mydia-cli user ...`).
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
    /// Install plugins (`mydia-cli plugin install ...`).
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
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

fn load_options(config: Option<PathBuf>, data_dir: Option<PathBuf>) -> LoadOptions {
    let mut opts = LoadOptions::default();
    if let Some(path) = config {
        opts.config_file = path;
    }
    // `--data-dir` is the command-line form of `MYDIA_DATA_DIR`; an empty
    // path is treated as unset, as an empty environment variable is.
    if let Some(path) = data_dir
        && !path.as_os_str().is_empty()
    {
        let value = path.into_os_string().to_string_lossy().into_owned();
        opts.env.insert("MYDIA_DATA_DIR".to_owned(), value);
    }
    opts
}

fn cli_exit(result: Result<(), CliFailure>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliFailure::Reported) => ExitCode::FAILURE,
        Err(CliFailure::Message(message)) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Serve) {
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
        Command::User { command } => {
            let opts = load_options(cli.config, cli.data_dir);
            cli_exit(mydia_server::cli::run_user_command(opts, command).await)
        }
        Command::Plugin { command } => {
            let opts = load_options(cli.config, cli.data_dir);
            cli_exit(mydia_server::cli::run_plugin_command(opts, command).await)
        }
        Command::Serve => {
            let env: std::collections::HashMap<_, _> = std::env::vars().collect();
            let filter = mydia_server::logging::log_filter_for(&env);
            tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
                .init();
            let opts = load_options(cli.config, cli.data_dir);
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

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;

    #[test]
    fn data_dir_flag_is_global_and_sets_mydia_data_dir() {
        let cli =
            Cli::try_parse_from(["mydia", "--data-dir", "/srv/mydia", "user", "list"]).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("/srv/mydia")));
        let opts = load_options(cli.config, cli.data_dir);
        assert_eq!(
            opts.env.get("MYDIA_DATA_DIR").map(String::as_str),
            Some("/srv/mydia")
        );

        // A global option: accepted after the subcommand as well.
        let cli =
            Cli::try_parse_from(["mydia", "user", "list", "--data-dir", "/srv/other"]).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("/srv/other")));

        // `--config` is still honoured alongside it.
        let cli = Cli::try_parse_from([
            "mydia",
            "--config",
            "/etc/mydia.yml",
            "--data-dir",
            "/srv/mydia",
            "serve",
        ])
        .unwrap();
        let opts = load_options(cli.config, cli.data_dir);
        assert_eq!(opts.config_file, PathBuf::from("/etc/mydia.yml"));
        assert_eq!(
            opts.env.get("MYDIA_DATA_DIR").map(String::as_str),
            Some("/srv/mydia")
        );

        // An empty path is ignored, exactly like an empty MYDIA_DATA_DIR.
        let opts = load_options(None, Some(PathBuf::new()));
        assert_eq!(
            opts.env.get("MYDIA_DATA_DIR").cloned(),
            std::env::var("MYDIA_DATA_DIR").ok()
        );
    }
}
