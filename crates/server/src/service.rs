//! OS service management for `mydia service install|uninstall|start|stop`:
//! systemd units on Linux ([`linux`]), a launchd user agent on macOS and a
//! Service Control Manager service on Windows.
//!
//! The launchd plist, its path and the Windows service command line are pure
//! functions, tested on every platform; the `launchctl` and Service Control
//! Manager calls run only on their platforms.

#[cfg(target_os = "linux")]
mod linux;

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use mydia_config::LoadOptions;

use crate::cli::{CliFailure, ServiceCommand, absolute_path};

/// The launchd label (and plist names) of the macOS user agent.
pub const LAUNCHD_LABEL: &str = "dev.mydia.server";

/// The Windows service name.
pub const WINDOWS_SERVICE_NAME: &str = "mydia";

/// The Windows service's display name.
#[cfg(windows)]
const WINDOWS_DISPLAY_NAME: &str = "Mydia";

/// The Windows service's description.
#[cfg(windows)]
const WINDOWS_DESCRIPTION: &str = "The mydia media server";

/// The plist file under `~/Library/LaunchAgents`.
const LAUNCHD_PLIST_FILE: &str = "dev.mydia.server.plist";

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn out(args: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stdout(), "{args}");
}

fn err(args: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{args}");
}

/// The plist path of the launchd user agent under `home`:
/// `<home>/Library/LaunchAgents/dev.mydia.server.plist`.
pub fn service_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(LAUNCHD_PLIST_FILE)
}

/// Renders the launchd property list for the user agent: `ProgramArguments`
/// run `executable --data-dir <data_dir> --config <config_file> serve` with
/// `WorkingDirectory` at `data_dir`, logs under `<data_dir>/logs/`,
/// `RunAtLoad`, `KeepAlive` and a 10 second throttle.
pub fn launchd_plist(
    label: &str,
    executable: &Path,
    data_dir: &Path,
    config_file: &Path,
) -> String {
    let data_dir = absolute_path(data_dir);
    let config_file = absolute_path(config_file);
    let logs = data_dir.join("logs");
    let mut plist = String::new();
    plist.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    plist.push_str(
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    );
    plist.push_str("<plist version=\"1.0\">\n<dict>\n");
    push_plist_string(&mut plist, "Label", label);
    plist.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    for argument in [
        executable.as_os_str(),
        OsStr::new("--data-dir"),
        data_dir.as_os_str(),
        OsStr::new("--config"),
        config_file.as_os_str(),
        OsStr::new("serve"),
    ] {
        plist.push_str("\t\t<string>");
        plist.push_str(&xml_escape(&argument.to_string_lossy()));
        plist.push_str("</string>\n");
    }
    plist.push_str("\t</array>\n");
    push_plist_string(&mut plist, "WorkingDirectory", &data_dir.to_string_lossy());
    plist.push_str("\t<key>RunAtLoad</key>\n\t<true/>\n");
    plist.push_str("\t<key>KeepAlive</key>\n\t<true/>\n");
    plist.push_str("\t<key>ThrottleInterval</key>\n\t<integer>10</integer>\n");
    push_plist_string(
        &mut plist,
        "StandardOutPath",
        &logs.join("mydia.out.log").to_string_lossy(),
    );
    push_plist_string(
        &mut plist,
        "StandardErrorPath",
        &logs.join("mydia.err.log").to_string_lossy(),
    );
    plist.push_str("</dict>\n</plist>\n");
    plist
}

/// One `<key>key</key><string>value</string>` pair of the plist dictionary.
fn push_plist_string(out: &mut String, key: &str, value: &str) {
    out.push_str("\t<key>");
    out.push_str(&xml_escape(key));
    out.push_str("</key>\n\t<string>");
    out.push_str(&xml_escape(value));
    out.push_str("</string>\n");
}

/// Escapes the XML text of a plist string value.
fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// The executable followed by the arguments the Windows service runs with:
/// `--data-dir <data_dir> --config <config_file> --windows-service serve`.
pub fn service_command_line(
    executable: &Path,
    data_dir: &Path,
    config_file: &Path,
) -> Vec<OsString> {
    let data_dir = absolute_path(data_dir);
    let config_file = absolute_path(config_file);
    vec![
        executable.as_os_str().to_owned(),
        OsString::from("--data-dir"),
        data_dir.as_os_str().to_owned(),
        OsString::from("--config"),
        config_file.as_os_str().to_owned(),
        OsString::from("--windows-service"),
        OsString::from("serve"),
    ]
}

/// The Windows service command line as the Service Control Manager's binary
/// path shows it, each argument quoted where Windows's command-line parser
/// needs it.
pub fn windows_command_line(executable: &Path, data_dir: &Path, config_file: &Path) -> String {
    let mut line = String::new();
    for argument in service_command_line(executable, data_dir, config_file) {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&quote_windows_argument(&argument));
    }
    line
}

/// Quotes one Windows command-line argument when it is empty or contains a
/// space, tab, newline or double quote (the MSVC parsing rules).
fn quote_windows_argument(argument: &OsStr) -> String {
    let text = argument.to_string_lossy();
    let needs_quotes = text.is_empty()
        || text
            .chars()
            .any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return text.into_owned();
    }
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in text.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..=(backslashes * 2) {
                    quoted.push('\\');
                }
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    quoted.push('\\');
                }
                quoted.push(other);
                backslashes = 0;
            }
        }
    }
    for _ in 0..backslashes * 2 {
        quoted.push('\\');
    }
    quoted.push('"');
    quoted
}

/// Runs one `mydia service` subcommand, resolving the platform service
/// manager without booting the database or holding its directory lock.
pub(crate) fn run(
    opts: &LoadOptions,
    data_root: &Path,
    config_file: &Path,
    command: ServiceCommand,
) -> Result<(), CliFailure> {
    platform::run(opts, data_root, config_file, command)
}

/// Restarts the installed service if it is running `program`, after
/// `mydia update` replaced it. `Ok(false)` when there is no such service.
pub(crate) fn restart_if_running(program: &Path) -> Result<bool, CliFailure> {
    platform::restart_if_running(program)
}

/// Whether the installed service still runs the file that an update put
/// `program` in place of, because the restart after it failed.
pub(crate) fn runs_replaced_program(program: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return linux::runs_replaced_program(program);
    // Elsewhere the server that updates restarts itself.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = program;
        false
    }
}

/// The program in a Windows service's command line.
pub fn windows_program(command_line: &str) -> &str {
    let line = command_line.trim_start();
    // A path holds no quotes, so the next one ends it.
    match line.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => line.split([' ', '\t']).next().unwrap_or(line),
    }
}

/// The current user's numeric id.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn user_id() -> Result<String, CliFailure> {
    let output = std::process::Command::new("id")
        .arg("-u")
        .output()
        .map_err(|error| {
            err(format_args!("✗ cannot run `id -u`: {error}"));
            CliFailure::Reported
        })?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || uid.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        err(format_args!("✗ `id -u` failed: {stderr}"));
        return Err(CliFailure::Reported);
    }
    Ok(uid)
}

#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use std::path::Path;

    use mydia_config::LoadOptions;

    use super::err;
    use crate::cli::{CliFailure, ServiceCommand};

    pub(super) fn run(
        _opts: &LoadOptions,
        _data_root: &Path,
        _config_file: &Path,
        _command: ServiceCommand,
    ) -> Result<(), CliFailure> {
        err(format_args!(
            "Service management is supported on Linux, macOS and Windows only"
        ));
        Err(CliFailure::Reported)
    }

    pub(super) fn restart_if_running(_program: &Path) -> Result<bool, CliFailure> {
        Ok(false)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use mydia_config::LoadOptions;

    use super::{LAUNCHD_LABEL, err, launchd_plist, out, service_path, user_id, xml_escape};
    use crate::cli::{CliFailure, ServiceCommand};

    pub(super) fn run(
        opts: &LoadOptions,
        data_root: &Path,
        config_file: &Path,
        command: ServiceCommand,
    ) -> Result<(), CliFailure> {
        let home = home_dir(opts)?;
        let plist_path = service_path(&home);
        match command {
            ServiceCommand::Install => install(&plist_path, data_root, config_file),
            ServiceCommand::Uninstall => uninstall(&plist_path),
            ServiceCommand::Start => start(&plist_path),
            ServiceCommand::Stop => stop(),
        }
    }

    fn home_dir(opts: &LoadOptions) -> Result<PathBuf, CliFailure> {
        opts.env
            .get("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                err(format_args!(
                    "✗ HOME is not set; cannot locate ~/Library/LaunchAgents"
                ));
                CliFailure::Reported
            })
    }

    fn current_exe() -> Result<PathBuf, CliFailure> {
        std::env::current_exe().map_err(|error| {
            err(format_args!("✗ cannot find the mydia executable: {error}"));
            CliFailure::Reported
        })
    }

    fn install(plist_path: &Path, data_root: &Path, config_file: &Path) -> Result<(), CliFailure> {
        let executable = current_exe()?;
        let logs = data_root.join("logs");
        std::fs::create_dir_all(&logs).map_err(|error| {
            err(format_args!("✗ cannot create {}: {error}", logs.display()));
            CliFailure::Reported
        })?;
        let plist = launchd_plist(LAUNCHD_LABEL, &executable, data_root, config_file);
        write_plist(plist_path, &plist)?;
        let uid = user_id()?;
        // A loaded agent keeps the old plist until it is booted out, so a
        // reinstall unloads first, then loads the new file.
        if is_loaded(&uid) {
            bootout_loaded(&uid)?;
        }
        bootstrap(&uid, plist_path)?;
        out(format_args!(
            "✓ Installed and loaded {LAUNCHD_LABEL} ({})",
            plist_path.display()
        ));
        Ok(())
    }

    fn write_plist(plist_path: &Path, plist: &str) -> Result<(), CliFailure> {
        if let Some(parent) = plist_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                err(format_args!(
                    "✗ cannot create {}: {error}",
                    parent.display()
                ));
                CliFailure::Reported
            })?;
        }
        std::fs::write(plist_path, plist).map_err(|error| {
            err(format_args!(
                "✗ cannot write {}: {error}",
                plist_path.display()
            ));
            CliFailure::Reported
        })
    }

    fn start(plist_path: &Path) -> Result<(), CliFailure> {
        let uid = user_id()?;
        if is_loaded(&uid) {
            out(format_args!("{LAUNCHD_LABEL} is already loaded"));
            return Ok(());
        }
        if !plist_path.exists() {
            err(format_args!(
                "✗ {} does not exist; run `mydia service install` first",
                plist_path.display()
            ));
            return Err(CliFailure::Reported);
        }
        bootstrap(&uid, plist_path)?;
        out(format_args!("✓ Loaded {LAUNCHD_LABEL}"));
        Ok(())
    }

    fn stop() -> Result<(), CliFailure> {
        let uid = user_id()?;
        if !is_loaded(&uid) {
            out(format_args!("{LAUNCHD_LABEL} is not loaded"));
            return Ok(());
        }
        bootout_loaded(&uid)?;
        out(format_args!("✓ Unloaded {LAUNCHD_LABEL}"));
        Ok(())
    }

    fn uninstall(plist_path: &Path) -> Result<(), CliFailure> {
        let uid = user_id()?;
        if is_loaded(&uid) {
            bootout_loaded(&uid)?;
        }
        match std::fs::remove_file(plist_path) {
            Ok(()) => out(format_args!(
                "✓ Removed {LAUNCHD_LABEL} ({})",
                plist_path.display()
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                out(format_args!("{LAUNCHD_LABEL} is not installed"));
            }
            Err(error) => {
                err(format_args!(
                    "✗ cannot remove {}: {error}",
                    plist_path.display()
                ));
                return Err(CliFailure::Reported);
            }
        }
        Ok(())
    }

    /// Restarts the agent when it is loaded and runs `program`.
    pub(super) fn restart_if_running(program: &Path) -> Result<bool, CliFailure> {
        let runs_program = std::env::var_os("HOME")
            .and_then(|home| std::fs::read_to_string(service_path(Path::new(&home))).ok())
            .is_some_and(|plist| {
                let program = xml_escape(&program.to_string_lossy());
                plist.contains(&format!("<string>{program}</string>"))
            });
        if !runs_program {
            return Ok(false);
        }
        let uid = user_id()?;
        let Some(domain) = ["gui", "user"]
            .into_iter()
            .find(|domain| is_loaded_in(domain, &uid))
        else {
            return Ok(false);
        };
        let target = format!("{domain}/{uid}/{LAUNCHD_LABEL}");
        launchctl(&["kickstart", "-k", &target]).map_err(|error| {
            err(format_args!("✗ {error}"));
            CliFailure::Reported
        })?;
        Ok(true)
    }

    /// Whether the agent is loaded in the `gui` or `user` domain.
    fn is_loaded(uid: &str) -> bool {
        is_loaded_in("gui", uid) || is_loaded_in("user", uid)
    }

    fn is_loaded_in(domain: &str, uid: &str) -> bool {
        let target = format!("{domain}/{uid}/{LAUNCHD_LABEL}");
        Command::new("launchctl")
            .args(["print", &target])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Runs `launchctl args`; an error carries its stderr.
    fn launchctl(args: &[&str]) -> Result<(), String> {
        let output = Command::new("launchctl")
            .args(args)
            .output()
            .map_err(|error| format!("cannot run launchctl: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("launchctl exited with {}", output.status)
        } else {
            stderr
        };
        Err(format!("launchctl {}: {detail}", args.join(" ")))
    }

    fn bootstrap(uid: &str, plist_path: &Path) -> Result<(), CliFailure> {
        let plist = plist_path.to_string_lossy().into_owned();
        let gui_domain = format!("gui/{uid}");
        match launchctl(&["bootstrap", &gui_domain, &plist]) {
            Ok(()) => Ok(()),
            Err(gui_error) => {
                let user_domain = format!("user/{uid}");
                match launchctl(&["bootstrap", &user_domain, &plist]) {
                    Ok(()) => Ok(()),
                    Err(user_error) => {
                        err(format_args!("✗ {gui_error}"));
                        err(format_args!("✗ {user_error}"));
                        Err(CliFailure::Reported)
                    }
                }
            }
        }
    }

    /// launchd kills an agent that has not stopped after 20 seconds.
    const UNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
    const UNLOAD_POLL: Duration = Duration::from_millis(20);

    /// Boots out the loaded agent and waits until it is gone, idempotent when it
    /// is not loaded.
    fn bootout_loaded(uid: &str) -> Result<(), CliFailure> {
        let mut failures = Vec::new();
        for domain in ["gui", "user"] {
            if !is_loaded_in(domain, uid) {
                continue;
            }
            let target = format!("{domain}/{uid}/{LAUNCHD_LABEL}");
            match launchctl(&["bootout", &target]) {
                Ok(()) => return wait_until_unloaded(domain, uid),
                Err(error) => failures.push(error),
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        for failure in failures {
            err(format_args!("✗ {failure}"));
        }
        Err(CliFailure::Reported)
    }

    /// `launchctl bootout` can return while the agent is still stopping. Until it
    /// is gone, loading it again fails and it still looks loaded.
    fn wait_until_unloaded(domain: &str, uid: &str) -> Result<(), CliFailure> {
        let deadline = Instant::now() + UNLOAD_TIMEOUT;
        while is_loaded_in(domain, uid) {
            if Instant::now() >= deadline {
                err(format_args!(
                    "✗ {LAUNCHD_LABEL} is still stopping; try again"
                ));
                return Err(CliFailure::Reported);
            }
            std::thread::sleep(UNLOAD_POLL);
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use mydia_config::LoadOptions;
    use windows_service::Error as WindowsServiceError;
    use windows_service::service::{
        Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl,
        ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
        ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{
        self, ServiceControlHandlerResult, ServiceStatusHandle,
    };
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    use super::{
        WINDOWS_DESCRIPTION, WINDOWS_DISPLAY_NAME, WINDOWS_SERVICE_NAME, err, out,
        service_command_line, windows_command_line, windows_program,
    };
    use crate::cli::{CliFailure, ServiceCommand};

    /// How often `stop` polls the Service Control Manager while stopping.
    const STOP_POLL: Duration = Duration::from_millis(200);

    /// How long `stop` waits for the service to report `Stopped`.
    const STOP_TIMEOUT: Duration = Duration::from_secs(30);

    /// How long the Service Control Manager waits before it starts a service
    /// that failed, or that stopped to run a new version.
    const RESTART_DELAY: Duration = Duration::from_secs(5);

    /// A day without failures starts the count again.
    const FAILURE_RESET: Duration = Duration::from_hours(24);

    /// The service exit code that means "start me again".
    const EXIT_RESTART: u32 = 1;

    /// Win32 error codes returned by the Service Control Manager.
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
    const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
    const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

    pub(super) fn run(
        _opts: &LoadOptions,
        data_root: &Path,
        config_file: &Path,
        command: ServiceCommand,
    ) -> Result<(), CliFailure> {
        match command {
            ServiceCommand::Install => install(data_root, config_file),
            ServiceCommand::Uninstall => uninstall(),
            ServiceCommand::Start => start(),
            ServiceCommand::Stop => stop(),
        }
    }

    /// Reports the service state to the Service Control Manager and turns a
    /// `Stop` or `Shutdown` control into the shutdown callback.
    #[derive(Clone, Copy)]
    pub struct WindowsServiceStatus {
        handle: ServiceStatusHandle,
    }

    impl WindowsServiceStatus {
        /// Registers the service control handler for `mydia`.
        pub fn register(shutdown: impl FnOnce() + Send + 'static) -> Result<Self, String> {
            let mut shutdown = Some(shutdown);
            let event_handler = move |control: ServiceControl| -> ServiceControlHandlerResult {
                match control {
                    ServiceControl::Stop | ServiceControl::Shutdown => {
                        if let Some(shutdown) = shutdown.take() {
                            shutdown();
                        }
                        ServiceControlHandlerResult::NoError
                    }
                    ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                    _ => ServiceControlHandlerResult::NotImplemented,
                }
            };
            let handle = service_control_handler::register(WINDOWS_SERVICE_NAME, event_handler)
                .map_err(|error| {
                    format!(
                        "cannot register the service control handler: {}",
                        describe(&error)
                    )
                })?;
            Ok(Self { handle })
        }

        /// Reports `StartPending` while the server boots.
        pub fn start_pending(&self) -> Result<(), String> {
            self.set(service_status(
                ServiceState::StartPending,
                ServiceControlAccept::empty(),
                1,
                Duration::from_mins(1),
            ))
        }

        /// Reports `Running`, accepting `Stop` and `Shutdown`.
        pub fn running(&self) -> Result<(), String> {
            self.set(service_status(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
                Duration::default(),
            ))
        }

        /// Reports `StopPending` while the server shuts down.
        pub fn stop_pending(&self) -> Result<(), String> {
            self.set(service_status(
                ServiceState::StopPending,
                ServiceControlAccept::empty(),
                1,
                Duration::from_secs(30),
            ))
        }

        /// Reports `Stopped`.
        pub fn stopped(&self) -> Result<(), String> {
            self.set(service_status(
                ServiceState::Stopped,
                ServiceControlAccept::empty(),
                0,
                Duration::default(),
            ))
        }

        /// Reports `Stopped` as a failure, so that the Service Control Manager
        /// starts the service again, which a service cannot do by itself. The
        /// recovery setting is written first: `service install` did not set it
        /// before updates existed.
        pub fn stopped_to_restart(&self) -> Result<(), String> {
            let recovery =
                ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
                    .and_then(|manager| {
                        manager.open_service(
                            WINDOWS_SERVICE_NAME,
                            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
                        )
                    })
                    .and_then(|service| restart_on_failure(&service));
            if let Err(error) = recovery {
                tracing::warn!(error = %describe(&error), "the service may not start again");
            }
            self.set(ServiceStatus {
                exit_code: ServiceExitCode::ServiceSpecific(EXIT_RESTART),
                ..service_status(
                    ServiceState::Stopped,
                    ServiceControlAccept::empty(),
                    0,
                    Duration::default(),
                )
            })
        }

        fn set(self, status: ServiceStatus) -> Result<(), String> {
            self.handle
                .set_service_status(status)
                .map_err(|error| format!("cannot report the service status: {}", describe(&error)))
        }
    }

    fn service_status(
        current_state: ServiceState,
        controls_accepted: ServiceControlAccept,
        checkpoint: u32,
        wait_hint: Duration,
    ) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state,
            controls_accepted,
            exit_code: ServiceExitCode::NO_ERROR,
            checkpoint,
            wait_hint,
            process_id: None,
        }
    }

    /// Starts the Service Control Manager dispatcher for `mydia`, calling
    /// `handler` on the service thread with the SCM-provided arguments.
    pub fn start_windows_service_dispatcher(handler: fn(Vec<OsString>)) -> Result<(), String> {
        dispatcher::start(handler)
    }

    mod dispatcher {
        use std::ffi::OsString;
        use std::sync::OnceLock;

        use windows_service::service_dispatcher;

        use crate::service::WINDOWS_SERVICE_NAME;

        windows_service::define_windows_service!(ffi_service_main, service_main_trampoline);

        static HANDLER: OnceLock<fn(Vec<OsString>)> = OnceLock::new();

        fn service_main_trampoline(arguments: Vec<OsString>) {
            if let Some(handler) = HANDLER.get() {
                handler(arguments);
            }
        }

        pub(super) fn start(handler: fn(Vec<OsString>)) -> Result<(), String> {
            let _ = HANDLER.set(handler);
            service_dispatcher::start(WINDOWS_SERVICE_NAME, ffi_service_main).map_err(|error| {
                format!(
                    "cannot start the service dispatcher: {}",
                    super::describe(&error)
                )
            })
        }
    }

    fn install(data_root: &Path, config_file: &Path) -> Result<(), CliFailure> {
        let executable = std::env::current_exe().map_err(|error| {
            err(format_args!("✗ cannot find the mydia executable: {error}"));
            CliFailure::Reported
        })?;
        let mut command = service_command_line(&executable, data_root, config_file);
        let executable_path = PathBuf::from(command.remove(0));
        let info = ServiceInfo {
            name: OsString::from(WINDOWS_SERVICE_NAME),
            display_name: OsString::from(WINDOWS_DISPLAY_NAME),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path,
            launch_arguments: command,
            dependencies: Vec::new(),
            account_name: None,
            account_password: None,
        };
        let manager =
            manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
        let service = manager
            .create_service(
                &info,
                ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::CHANGE_CONFIG,
            )
            .map_err(|error| fail("cannot create the service", &error))?;
        service
            .set_description(WINDOWS_DESCRIPTION)
            .map_err(|error| fail("cannot set the service description", &error))?;
        restart_on_failure(&service)
            .map_err(|error| fail("cannot set the service recovery", &error))?;
        start_handle(&service)?;
        out(format_args!(
            "✓ Installed and started service {WINDOWS_SERVICE_NAME}: {}",
            windows_command_line(&executable, data_root, config_file)
        ));
        Ok(())
    }

    /// Starts the service again after a crash and after
    /// [`WindowsServiceStatus::stopped_to_restart`].
    fn restart_on_failure(service: &Service) -> Result<(), WindowsServiceError> {
        service.update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(FAILURE_RESET),
            reboot_msg: None,
            command: None,
            actions: Some(vec![ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: RESTART_DELAY,
            }]),
        })?;
        service.set_failure_actions_on_non_crash_failures(true)
    }

    /// Restarts the service when it is running `program`.
    pub(super) fn restart_if_running(program: &Path) -> Result<bool, CliFailure> {
        let manager = manager(ServiceManagerAccess::CONNECT)?;
        let service = match manager.open_service(
            WINDOWS_SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG,
        ) {
            Ok(service) => service,
            Err(error) if win32_error(&error) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                return Ok(false);
            }
            Err(error) => return Err(fail("cannot open the service", &error)),
        };
        // The whole command line, arguments included.
        let command = service
            .query_config()
            .map_err(|error| fail("cannot read the service configuration", &error))?
            .executable_path;
        let state = service
            .query_status()
            .map_err(|error| fail("cannot query the service status", &error))?
            .current_state;
        let runs_program = windows_program(&command.to_string_lossy()).to_lowercase()
            == program.to_string_lossy().to_lowercase();
        if !runs_program || state != ServiceState::Running {
            return Ok(false);
        }
        let service = manager
            .open_service(
                WINDOWS_SERVICE_NAME,
                ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START,
            )
            .map_err(|error| fail("cannot restart the service", &error))?;
        stop_handle(&service)?;
        start_handle(&service)?;
        Ok(true)
    }

    fn start() -> Result<(), CliFailure> {
        let manager = manager(ServiceManagerAccess::CONNECT)?;
        let service = manager
            .open_service(
                WINDOWS_SERVICE_NAME,
                ServiceAccess::START | ServiceAccess::QUERY_STATUS,
            )
            .map_err(|error| fail("cannot open the service", &error))?;
        start_handle(&service)?;
        out(format_args!("✓ Started service {WINDOWS_SERVICE_NAME}"));
        Ok(())
    }

    fn stop() -> Result<(), CliFailure> {
        let manager = manager(ServiceManagerAccess::CONNECT)?;
        let service = manager
            .open_service(
                WINDOWS_SERVICE_NAME,
                ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
            )
            .map_err(|error| fail("cannot open the service", &error))?;
        stop_handle(&service)?;
        out(format_args!("✓ Stopped service {WINDOWS_SERVICE_NAME}"));
        Ok(())
    }

    fn uninstall() -> Result<(), CliFailure> {
        let manager = manager(ServiceManagerAccess::CONNECT)?;
        let service = match manager.open_service(
            WINDOWS_SERVICE_NAME,
            ServiceAccess::STOP | ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE,
        ) {
            Ok(service) => service,
            Err(error) if win32_error(&error) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                out(format_args!(
                    "Service {WINDOWS_SERVICE_NAME} is not installed"
                ));
                return Ok(());
            }
            Err(error) => return Err(fail("cannot open the service", &error)),
        };
        stop_handle(&service)?;
        service
            .delete()
            .map_err(|error| fail("cannot delete the service", &error))?;
        out(format_args!("✓ Removed service {WINDOWS_SERVICE_NAME}"));
        Ok(())
    }

    fn manager(access: ServiceManagerAccess) -> Result<ServiceManager, CliFailure> {
        ServiceManager::local_computer(None::<&str>, access)
            .map_err(|error| fail("cannot open the service manager", &error))
    }

    fn start_handle(service: &Service) -> Result<(), CliFailure> {
        let no_arguments: [&OsStr; 0] = [];
        match service.start(&no_arguments) {
            Ok(()) => Ok(()),
            Err(error) if win32_error(&error) == Some(ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
            Err(error) => Err(fail("cannot start the service", &error)),
        }
    }

    fn stop_handle(service: &Service) -> Result<(), CliFailure> {
        let state = service
            .query_status()
            .map_err(|error| fail("cannot query the service status", &error))?
            .current_state;
        if state == ServiceState::Stopped {
            return Ok(());
        }
        match service.stop() {
            Ok(_) => {}
            Err(error)
                if matches!(
                    win32_error(&error),
                    Some(code)
                        if code == ERROR_SERVICE_NOT_ACTIVE
                            || code == ERROR_SERVICE_DOES_NOT_EXIST
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(fail("cannot stop the service", &error)),
        }
        wait_until_stopped(service)
    }

    fn wait_until_stopped(service: &Service) -> Result<(), CliFailure> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            let state = service
                .query_status()
                .map_err(|error| fail("cannot query the service status", &error))?
                .current_state;
            if state == ServiceState::Stopped {
                return Ok(());
            }
            if Instant::now() >= deadline {
                err(format_args!(
                    "✗ the service did not stop within {} seconds (state {state:?})",
                    STOP_TIMEOUT.as_secs()
                ));
                return Err(CliFailure::Reported);
            }
            std::thread::sleep(STOP_POLL);
        }
    }

    fn fail(action: &str, error: &WindowsServiceError) -> CliFailure {
        if is_permission_denied(error) {
            err(format_args!(
                "✗ {action}: permission denied; run as administrator"
            ));
        } else {
            err(format_args!("✗ {action}: {}", describe(error)));
        }
        CliFailure::Reported
    }

    fn win32_error(error: &WindowsServiceError) -> Option<i32> {
        match error {
            WindowsServiceError::Winapi(error) => error.raw_os_error(),
            _ => None,
        }
    }

    fn is_permission_denied(error: &WindowsServiceError) -> bool {
        matches!(
            win32_error(error),
            Some(code) if code == ERROR_ACCESS_DENIED || code == ERROR_PRIVILEGE_NOT_HELD
        )
    }

    fn describe(error: &WindowsServiceError) -> String {
        match error {
            WindowsServiceError::Winapi(error) => error.to_string(),
            _ => error.to_string(),
        }
    }
}

#[cfg(windows)]
pub use platform::{WindowsServiceStatus, start_windows_service_dispatcher};

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use std::path::Path;

    use super::*;

    #[test]
    #[cfg_attr(windows, ignore = "macOS paths are not absolute on Windows")]
    fn launchd_plist_renders_the_agent() {
        let plist = launchd_plist(
            LAUNCHD_LABEL,
            Path::new("/usr/local/bin/mydia"),
            Path::new("/Users/me/Library/Application Support/mydia"),
            Path::new("/Users/me/config/config.yml"),
        );
        assert!(
            plist.contains("<string>dev.mydia.server</string>"),
            "{plist}"
        );
        assert!(
            plist.contains("<string>/usr/local/bin/mydia</string>"),
            "{plist}"
        );
        assert!(plist.contains("<string>--data-dir</string>"), "{plist}");
        assert!(
            plist.contains("<string>/Users/me/Library/Application Support/mydia</string>"),
            "{plist}"
        );
        assert!(plist.contains("<string>--config</string>"), "{plist}");
        assert!(
            plist.contains("<string>/Users/me/config/config.yml</string>"),
            "{plist}"
        );
        assert!(plist.contains("<string>serve</string>"), "{plist}");

        let program_arguments = plist.find("<key>ProgramArguments</key>").unwrap();
        let data_dir = plist.find("<string>--data-dir</string>").unwrap();
        let config = plist.find("<string>--config</string>").unwrap();
        let serve = plist.find("<string>serve</string>").unwrap();
        assert!(program_arguments < data_dir && data_dir < config && config < serve);

        assert!(plist.contains("<key>WorkingDirectory</key>"), "{plist}");
        assert!(plist.contains("<key>RunAtLoad</key>"), "{plist}");
        assert!(plist.contains("<true/>"), "{plist}");
        assert!(plist.contains("<key>KeepAlive</key>"), "{plist}");
        assert!(plist.contains("<key>ThrottleInterval</key>"), "{plist}");
        assert!(plist.contains("<integer>10</integer>"), "{plist}");
        assert!(
            plist.contains(
                "<string>/Users/me/Library/Application Support/mydia/logs/mydia.out.log</string>"
            ),
            "{plist}"
        );
        assert!(
            plist.contains(
                "<string>/Users/me/Library/Application Support/mydia/logs/mydia.err.log</string>"
            ),
            "{plist}"
        );
    }

    #[test]
    fn launchd_plist_makes_a_relative_data_root_and_config_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let plist = launchd_plist(
            LAUNCHD_LABEL,
            Path::new("/usr/local/bin/mydia"),
            Path::new("relative/data-root"),
            Path::new("config/config.yml"),
        );
        let data_dir = cwd.join("relative/data-root");
        let data_dir_xml = xml_escape(&data_dir.to_string_lossy());
        let config_xml = xml_escape(&cwd.join("config/config.yml").to_string_lossy());
        assert_eq!(
            plist
                .matches(&format!("<string>{data_dir_xml}</string>"))
                .count(),
            2,
            "ProgramArguments and WorkingDirectory: {plist}"
        );
        assert!(
            plist.contains(&format!("<string>{config_xml}</string>")),
            "{plist}"
        );
        let out_log = data_dir.join("logs").join("mydia.out.log");
        assert!(
            plist.contains(&format!(
                "<string>{}</string>",
                xml_escape(&out_log.to_string_lossy())
            )),
            "{plist}"
        );
        assert!(
            !plist.contains("<string>relative/data-root</string>"),
            "{plist}"
        );
        assert!(
            !plist.contains("<string>config/config.yml</string>"),
            "{plist}"
        );
    }

    #[test]
    fn the_program_is_read_from_a_windows_service_command_line() {
        for (line, program) in [
            (
                r#""C:\Program Files\Mydia\mydia.exe" --config "C:\x y\c.yml" serve"#,
                r"C:\Program Files\Mydia\mydia.exe",
            ),
            (r"C:\Mydia\mydia.exe serve", r"C:\Mydia\mydia.exe"),
            (r"C:\Mydia\mydia.exe", r"C:\Mydia\mydia.exe"),
        ] {
            assert_eq!(windows_program(line), program);
        }
    }

    #[test]
    fn windows_command_line_makes_a_relative_data_root_and_config_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let data_dir = cwd.join("relative/data-root");
        let config = cwd.join("config/config.yml");
        let command = service_command_line(
            Path::new("mydia.exe"),
            Path::new("relative/data-root"),
            Path::new("config/config.yml"),
        );
        assert_eq!(
            command,
            vec![
                OsString::from("mydia.exe"),
                OsString::from("--data-dir"),
                data_dir.as_os_str().to_owned(),
                OsString::from("--config"),
                config.as_os_str().to_owned(),
                OsString::from("--windows-service"),
                OsString::from("serve"),
            ]
        );
        let line = windows_command_line(
            Path::new("mydia.exe"),
            Path::new("relative/data-root"),
            Path::new("config/config.yml"),
        );
        let expected = [
            OsString::from("mydia.exe"),
            OsString::from("--data-dir"),
            data_dir.as_os_str().to_owned(),
            OsString::from("--config"),
            config.as_os_str().to_owned(),
            OsString::from("--windows-service"),
            OsString::from("serve"),
        ]
        .iter()
        .map(|argument| quote_windows_argument(argument))
        .collect::<Vec<_>>()
        .join(" ");
        assert_eq!(line, expected);
    }

    #[test]
    fn launchd_plist_escapes_xml_values() {
        let plist = launchd_plist(
            "dev.mydia.server",
            Path::new("/Users/a&b/mydia"),
            Path::new("/data/<root>"),
            Path::new("/config/\"x\"'y'.yml"),
        );
        assert!(plist.contains("/Users/a&amp;b/mydia"), "{plist}");
        assert!(plist.contains("/data/&lt;root&gt;"), "{plist}");
        assert!(plist.contains("&quot;x&quot;&apos;y&apos;.yml"), "{plist}");
        assert!(!plist.contains("<root>"), "{plist}");
    }

    #[test]
    fn service_path_is_the_launch_agents_plist() {
        let home = Path::new("/Users/me");
        assert_eq!(
            service_path(home),
            home.join("Library")
                .join("LaunchAgents")
                .join("dev.mydia.server.plist")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_service_command_line_has_the_exe_and_hidden_flag() {
        let executable = Path::new(r"C:\Program Files\mydia\mydia.exe");
        let data_root = Path::new(r"C:\ProgramData\mydia data");
        let config = Path::new(r"C:\Users\me\My Config\config.yml");
        assert_eq!(
            service_command_line(executable, data_root, config),
            vec![
                OsString::from(r"C:\Program Files\mydia\mydia.exe"),
                OsString::from("--data-dir"),
                OsString::from(r"C:\ProgramData\mydia data"),
                OsString::from("--config"),
                OsString::from(r"C:\Users\me\My Config\config.yml"),
                OsString::from("--windows-service"),
                OsString::from("serve"),
            ]
        );
        assert_eq!(
            windows_command_line(executable, data_root, config),
            r#""C:\Program Files\mydia\mydia.exe" --data-dir "C:\ProgramData\mydia data" --config "C:\Users\me\My Config\config.yml" --windows-service serve"#
        );
    }
}
