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
use mydia_server::cli::{
    CliFailure, PluginCommand, ServiceCommand, UpdateArgs, UserCommand, absolute_path,
};
use mydia_server::{features, restart_requested, run};

#[derive(Parser)]
#[command(name = "mydia", version = mydia_http::server_version(), about = "mydia media server")]
struct Cli {
    /// Path to the YAML config file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Data root for this invocation (sets `MYDIA_DATA_DIR`).
    #[arg(long = "data-dir", value_name = "PATH", global = true)]
    data_dir: Option<PathBuf>,
    /// Run as a Windows service (used by the Service Control Manager).
    #[cfg(windows)]
    #[arg(long = "windows-service", hide = true, global = true)]
    windows_service: bool,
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
    /// Manage the OS service (`mydia service install|uninstall|start|stop`).
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Update this program to the newest release and restart its service.
    Update(UpdateArgs),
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

fn init_logging() {
    let env: std::collections::HashMap<_, _> = std::env::vars().collect();
    let filter = mydia_server::logging::log_filter_for(&env);
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .init();
}

fn build_runtime() -> Result<tokio::runtime::Runtime, ExitCode> {
    tokio::runtime::Runtime::new().map_err(|error| {
        eprintln!("error: cannot start the async runtime: {error}");
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    // The SCM starts the service with `--windows-service`; start the service
    // dispatcher before clap parses or a tokio runtime exists.
    #[cfg(windows)]
    if std::env::args_os()
        .skip(1)
        .any(|argument| argument == "--windows-service")
    {
        return match mydia_server::service::start_windows_service_dispatcher(windows_service_main) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: cannot run as a Windows service: {error}");
                ExitCode::FAILURE
            }
        };
    }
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
        Command::Service { command } => {
            // Absolute, so that naming the default file is not taken for naming none.
            let config = cli.config.map(|path| absolute_path(&path));
            let opts = load_options(config, cli.data_dir);
            cli_exit(mydia_server::cli::run_service_command(opts, command))
        }
        Command::User { command } => {
            let opts = load_options(cli.config, cli.data_dir);
            let runtime = match build_runtime() {
                Ok(runtime) => runtime,
                Err(code) => return code,
            };
            cli_exit(runtime.block_on(mydia_server::cli::run_user_command(opts, command)))
        }
        Command::Plugin { command } => {
            let opts = load_options(cli.config, cli.data_dir);
            let runtime = match build_runtime() {
                Ok(runtime) => runtime,
                Err(code) => return code,
            };
            cli_exit(runtime.block_on(mydia_server::cli::run_plugin_command(opts, command)))
        }
        Command::Update(args) => {
            let opts = load_options(cli.config, cli.data_dir);
            let runtime = match build_runtime() {
                Ok(runtime) => runtime,
                Err(code) => return code,
            };
            cli_exit(runtime.block_on(mydia_server::cli::run_update_command(opts, args)))
        }
        Command::Serve => {
            #[cfg(windows)]
            if cli.windows_service {
                eprintln!(
                    "error: --windows-service is only used by the Windows service dispatcher"
                );
                return ExitCode::FAILURE;
            }
            init_logging();
            let opts = load_options(cli.config, cli.data_dir);
            let runtime = match build_runtime() {
                Ok(runtime) => runtime,
                Err(code) => return code,
            };
            // Linux names a replaced program `mydia (deleted)`, so look now.
            let program = mydia_system::self_update::running_program();
            let (code, restart) = runtime.block_on(serve(opts));
            // Whatever still runs belongs to the version being replaced.
            runtime.shutdown_background();
            match program {
                Some(program) if restart => start_again(&program),
                _ => code,
            }
        }
    }
}

/// Serves until the process is told to stop, or until an update asks for a
/// restart (the second value).
async fn serve(opts: LoadOptions) -> (ExitCode, bool) {
    let server = match run(opts, shutdown_signal()).await {
        Ok(server) => server,
        Err(err) => {
            eprintln!("error: {err}");
            return (ExitCode::FAILURE, false);
        }
    };
    mydia_system::tools::boot_provision(&server.services);
    let code = match server.handle.await {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(err)) => {
            eprintln!("error: server failed: {err}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("error: server task failed: {err}");
            ExitCode::FAILURE
        }
    };
    (code, restart_requested(&server.services))
}

/// Becomes the new version: the same process, so systemd, launchd or a terminal
/// notices nothing.
#[cfg(unix)]
fn start_again(program: &std::path::Path) -> ExitCode {
    use std::os::unix::process::CommandExt as _;

    let error = std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("error: cannot start {}: {error}", program.display());
    ExitCode::FAILURE
}

/// Runs the new version and waits for it, so the terminal stays taken. The
/// Windows service restarts through the Service Control Manager instead.
#[cfg(not(unix))]
fn start_again(program: &std::path::Path) -> ExitCode {
    match std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("error: cannot start {}: {error}", program.display());
            ExitCode::FAILURE
        }
    }
}

/// Enters the `serve` path for the Windows service dispatcher and reports
/// `StartPending`, `Running`, `StopPending` and `Stopped` to the Service
/// Control Manager. `Stop` and `Shutdown` controls trigger the server's
/// shutdown future.
#[cfg(windows)]
fn windows_service_main(_arguments: Vec<std::ffi::OsString>) {
    let cli = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("error: cannot parse the service arguments: {error}");
            return;
        }
    };
    init_logging();
    let opts = load_options(cli.config, cli.data_dir);
    let Ok(runtime) = build_runtime() else {
        return;
    };
    if let Err(error) = runtime.block_on(serve_windows_service(opts)) {
        eprintln!("error: mydia service: {error}");
    }
}

#[cfg(windows)]
async fn serve_windows_service(opts: LoadOptions) -> Result<(), String> {
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let status = mydia_server::service::WindowsServiceStatus::register(move || {
        let _ = shutdown_tx.send(true);
    })?;
    status.start_pending()?;
    let shutdown = {
        let mut rx = shutdown_rx.clone();
        async move { while !*rx.borrow() && rx.changed().await.is_ok() {} }
    };
    let server = match run(opts, shutdown).await {
        Ok(server) => server,
        Err(error) => {
            let _ = status.stopped();
            return Err(error.to_string());
        }
    };
    mydia_system::tools::boot_provision(&server.services);
    status.running()?;
    let mut handle = server.handle;
    let stop_requested =
        async { while !*shutdown_rx.borrow() && shutdown_rx.changed().await.is_ok() {} };
    tokio::pin!(stop_requested);
    tokio::select! {
        () = &mut stop_requested => {
            status.stop_pending()?;
        }
        result = &mut handle => {
            let _ = if restart_requested(&server.services) {
                status.stopped_to_restart()
            } else {
                status.stopped()
            };
            return server_exit(result);
        }
    }
    let result = handle.await;
    status.stopped()?;
    server_exit(result)
}

#[cfg(windows)]
fn server_exit(result: Result<std::io::Result<()>, tokio::task::JoinError>) -> Result<(), String> {
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("server failed: {error}")),
        Err(error) => Err(format!("server task failed: {error}")),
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

    #[test]
    fn service_subcommands_parse() {
        for (name, expected) in [
            ("install", ServiceCommand::Install),
            ("uninstall", ServiceCommand::Uninstall),
            ("start", ServiceCommand::Start),
            ("stop", ServiceCommand::Stop),
        ] {
            let cli = Cli::try_parse_from(["mydia", "service", name]).unwrap();
            assert!(
                matches!(cli.command, Some(Command::Service { command }) if command == expected),
                "service {name}"
            );
        }
    }

    #[test]
    fn update_parses_its_flags() {
        let cli = Cli::try_parse_from(["mydia", "update", "--check"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Update(args)) if args.check));
        let cli = Cli::try_parse_from(["mydia", "update", "--result-file", "/run/x"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Update(args)) if args.result_file == Some(PathBuf::from("/run/x"))
        ));
    }

    #[cfg(windows)]
    #[test]
    fn windows_service_flag_is_global_and_hidden() {
        for args in [
            vec![
                "mydia",
                "--windows-service",
                "serve",
                "--data-dir",
                "/srv/mydia",
                "--config",
                "/etc/mydia.yml",
            ],
            vec![
                "mydia",
                "--data-dir",
                "/srv/mydia",
                "--config",
                "/etc/mydia.yml",
                "--windows-service",
                "serve",
            ],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(cli.windows_service);
            assert!(matches!(cli.command, Some(Command::Serve)));
        }
    }
}
