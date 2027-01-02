//! The systemd services on Linux. Root installs a system service, anyone else
//! one of their own (`systemctl --user`).
//!
//! The system service runs as the `mydia` user from `/opt/mydia`, which only
//! root can write. Updates therefore go through two more units:
//! `mydia-update.path` watches the file the server touches, and
//! `mydia-update.service` runs `mydia update` as root
//! (`mydia_system::self_update`).

use std::fmt::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mydia_config::LoadOptions;
use mydia_system::self_update::{REQUEST_ENV, RESULT_ENV, hold_file, running_program};

use super::{err, out};
use crate::cli::{CliFailure, ServiceCommand, absolute_path};

const SERVICE: &str = "mydia.service";
const UPDATE_SERVICE: &str = "mydia-update.service";
const UPDATE_PATH: &str = "mydia-update.path";
const SYSTEM_UNITS: &str = "/etc/systemd/system";
const SYSTEM_DIR: &str = "/opt/mydia";
const SYSTEM_DATA: &str = "/var/lib/mydia";
const SYSTEM_CONFIG: &str = "/etc/mydia";
const SYSTEM_USER: &str = "mydia";
const RESULT_FILE: &str = "/run/mydia-update/result";

/// The first line of every unit file written here. A unit without it is
/// someone's own, and is never overwritten or removed.
const MARKER: &str = "# Written by `mydia service install`, which replaces this file. \
                      Change settings in the environment file or with `systemctl edit`.";

const ENV_FILE_HEADER: &str = "\
# Settings for the Mydia service, one NAME=value per line. Restart it to apply them.
# https://docs.mydia.dev/using/reference/environment-variables/
";

/// What a unit file needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    system: bool,
    program: PathBuf,
    data: PathBuf,
    config: PathBuf,
    env_file: PathBuf,
    units: PathBuf,
}

impl Layout {
    /// The system service's places, or the ones under the user's home. A data
    /// folder or config file named on the command line or in the environment
    /// wins over the default.
    fn new(opts: &LoadOptions, system: bool, program: &Path) -> Result<Self, CliFailure> {
        let set = |name: &str| opts.env.get(name).filter(|value| !value.is_empty());
        let home_dir = |name: &str, fallback: &str| -> Result<PathBuf, CliFailure> {
            match (set(name), set("HOME")) {
                (Some(dir), _) => Ok(PathBuf::from(dir)),
                (None, Some(home)) => Ok(Path::new(home).join(fallback)),
                (None, None) => Err(failed("HOME is not set")),
            }
        };
        let data = match set("DATA_DIR") {
            Some(dir) => absolute_path(Path::new(dir)),
            None if system => PathBuf::from(SYSTEM_DATA),
            None => home_dir("XDG_DATA_HOME", ".local/share")?.join("mydia"),
        };
        let settings = if system {
            PathBuf::from(SYSTEM_CONFIG)
        } else {
            home_dir("XDG_CONFIG_HOME", ".config")?.join("mydia")
        };
        let config = if opts.config_file == Path::new("config/config.yml") {
            settings.join("config.yml")
        } else {
            absolute_path(&opts.config_file)
        };
        Ok(Self {
            system,
            program: if system {
                Path::new(SYSTEM_DIR).join("mydia")
            } else {
                program.to_path_buf()
            },
            data,
            config,
            env_file: settings.join("mydia.env"),
            units: if system {
                PathBuf::from(SYSTEM_UNITS)
            } else {
                home_dir("XDG_CONFIG_HOME", ".config")?.join("systemd/user")
            },
        })
    }

    fn request_file(&self) -> PathBuf {
        self.data.join("update-request")
    }

    /// The unit files and their contents.
    fn unit_files(&self) -> Vec<(&'static str, String)> {
        let mut units = vec![(SERVICE, self.service_unit())];
        if self.system {
            units.push((UPDATE_SERVICE, self.update_unit()));
            units.push((UPDATE_PATH, self.path_unit()));
        }
        units
    }

    fn command(&self, arguments: &str) -> String {
        format!(
            "ExecStart={} --config {} {arguments}\n",
            argument(&self.program),
            argument(&self.config)
        )
    }

    fn service_unit(&self) -> String {
        let mut unit = format!(
            "{MARKER}\n[Unit]\nDescription=Mydia media server\n\
             Documentation=https://docs.mydia.dev\n"
        );
        if self.system {
            unit.push_str("Wants=network-online.target\nAfter=network-online.target\n");
        }
        unit.push_str("\n[Service]\n");
        if self.system {
            let _ = writeln!(unit, "User={SYSTEM_USER}");
            // systemd creates this one and gives it to the user, also after
            // `systemctl edit` names another user.
            if self.data == Path::new(SYSTEM_DATA) {
                unit.push_str("StateDirectory=mydia\n");
            }
        }
        let _ = writeln!(unit, "WorkingDirectory={}", plain(&self.data));
        // Under the deprecated names, so that either name in the environment
        // file changes them: a current name here would beat an old one there.
        let mut variables = vec![
            ("MYDIA_DATA_DIR", self.data.clone()),
            ("MYDIA_GENERATED_DIR", self.data.join("generated")),
            ("DATABASE_PATH", self.data.join("mydia.db")),
        ];
        if self.system {
            variables.push((REQUEST_ENV, self.request_file()));
            variables.push((RESULT_ENV, PathBuf::from(RESULT_FILE)));
        }
        for (name, value) in variables {
            let _ = writeln!(unit, "Environment={name}={}", quoted(&value));
        }
        // After Environment=, so it can change those too.
        let _ = writeln!(unit, "EnvironmentFile=-{}", plain(&self.env_file));
        unit.push_str(&self.command("serve"));
        let target = if self.system {
            "multi-user.target"
        } else {
            "default.target"
        };
        let _ = write!(
            unit,
            "Restart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy={target}\n"
        );
        unit
    }

    fn update_unit(&self) -> String {
        format!(
            "{MARKER}\n[Unit]\nDescription=Update Mydia\n\n\
             [Service]\nType=oneshot\nRuntimeDirectory=mydia-update\n\
             RuntimeDirectoryPreserve=yes\nEnvironmentFile=-{}\n{}",
            plain(&self.env_file),
            self.command(&format!(
                "update --result-file {RESULT_FILE} --hold-file {}",
                argument(&hold_file(&self.request_file()))
            )),
        )
    }

    fn path_unit(&self) -> String {
        format!(
            "{MARKER}\n[Unit]\nDescription=Update Mydia when its server asks\n\n\
             [Path]\nPathChanged={}\n\n[Install]\nWantedBy=multi-user.target\n",
            plain(&self.request_file()),
        )
    }
}

/// A path as a unit setting's whole value.
fn plain(path: &Path) -> String {
    path.to_string_lossy().replace('%', "%%")
}

/// A path as one word of an assignment.
fn quoted(path: &Path) -> String {
    let escaped = plain(path).replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// A path as one word of a command line, where `$` names a variable.
fn argument(path: &Path) -> String {
    quoted(path).replace('$', "$$")
}

fn failed(message: impl std::fmt::Display) -> CliFailure {
    err(format_args!("✗ {message}"));
    CliFailure::Reported
}

/// Turns an I/O error into the message `✗ <action>: <error>`.
fn on(action: impl std::fmt::Display) -> impl FnOnce(std::io::Error) -> CliFailure {
    move |error| failed(format!("{action}: {error}"))
}

pub(super) fn run(
    opts: &LoadOptions,
    _data_root: &Path,
    _config_file: &Path,
    command: ServiceCommand,
) -> Result<(), CliFailure> {
    if !Path::new("/run/systemd/system").exists() {
        return Err(failed(
            "Service management on Linux needs systemd, which is not running here",
        ));
    }
    let program = running_program().ok_or_else(|| failed("cannot find the mydia program"))?;
    let layout = Layout::new(opts, is_root()?, &program)?;
    if command == ServiceCommand::Install {
        return install(&layout, &program);
    }
    let unit = layout.units.join(SERVICE);
    if !unit.exists() {
        if !layout.system && Path::new(SYSTEM_UNITS).join(SERVICE).exists() {
            return Err(failed(
                "Mydia is installed as a system service: run this with sudo",
            ));
        }
        if command == ServiceCommand::Uninstall {
            out(format_args!("{SERVICE} is not installed"));
            return Ok(());
        }
        return Err(failed(format!(
            "{} does not exist; run `mydia service install` first",
            unit.display()
        )));
    }
    match command {
        ServiceCommand::Install => Ok(()),
        ServiceCommand::Uninstall => uninstall(&layout),
        ServiceCommand::Start => {
            systemctl(layout.system, &["start", SERVICE])?;
            out(format_args!("✓ Started {SERVICE}"));
            Ok(())
        }
        ServiceCommand::Stop => {
            systemctl(layout.system, &["stop", SERVICE])?;
            out(format_args!("✓ Stopped {SERVICE}"));
            Ok(())
        }
    }
}

fn install(layout: &Layout, program: &Path) -> Result<(), CliFailure> {
    let units = layout.unit_files();
    for (name, _) in &units {
        let path = layout.units.join(name);
        if path.exists() && !is_ours(&path) {
            return Err(failed(format!(
                "{} exists and was not written by `mydia service install`. Move its \
                 Environment= lines to {}, delete it and run this again",
                path.display(),
                layout.env_file.display()
            )));
        }
    }
    if layout.system {
        ensure_user()?;
        place_program(program, &layout.program)?;
    }
    if !layout.data.exists() {
        create_dir(&layout.data)?;
        if layout.system {
            give_to_service(&layout.data)?;
        }
    }
    write_env_file(&layout.env_file)?;
    create_dir(&layout.units)?;
    for (name, content) in &units {
        let path = layout.units.join(name);
        std::fs::write(&path, content).map_err(on(format!("cannot write {}", path.display())))?;
    }
    systemctl(layout.system, &["daemon-reload"])?;
    systemctl(layout.system, &["enable", SERVICE])?;
    if layout.system {
        systemctl(true, &["enable", UPDATE_PATH])?;
        systemctl(true, &["restart", UPDATE_PATH])?;
    }
    systemctl(layout.system, &["restart", SERVICE])?;
    out(format_args!("✓ Installed and started {SERVICE}"));
    out(format_args!("  Program:  {}", layout.program.display()));
    out(format_args!("  Data:     {}", layout.data.display()));
    out(format_args!("  Settings: {}", layout.env_file.display()));
    if layout.system {
        out(format_args!(
            "  It runs as the user `{SYSTEM_USER}`, who needs access to your media folders"
        ));
    } else if !enable_linger() {
        out(format_args!(
            "  It runs while you are signed in. To start it with the computer, run \
             `sudo loginctl enable-linger $USER`"
        ));
    }
    Ok(())
}

fn uninstall(layout: &Layout) -> Result<(), CliFailure> {
    let units = [UPDATE_PATH, UPDATE_SERVICE, SERVICE];
    for name in units {
        let path = layout.units.join(name);
        if path.exists() && !is_ours(&path) {
            return Err(failed(format!(
                "{} was not written by `mydia service install`, so it stays",
                path.display()
            )));
        }
    }
    for name in units {
        let path = layout.units.join(name);
        if !path.exists() {
            continue;
        }
        // The update service only ever runs on request, so there is nothing to
        // disable. One at work would start the server again.
        if name == UPDATE_SERVICE {
            systemctl(layout.system, &["stop", name])?;
        } else {
            systemctl(layout.system, &["disable", "--now", name])?;
        }
        std::fs::remove_file(&path).map_err(on(format!("cannot remove {}", path.display())))?;
    }
    systemctl(layout.system, &["daemon-reload"])?;
    out(format_args!(
        "✓ Removed {SERVICE}. Your data is still in {}",
        layout.data.display()
    ));
    Ok(())
}

/// Restarts the service that runs `program`, if one is running. `Ok(false)`
/// when there is none.
pub(crate) fn restart_if_running(program: &Path) -> Result<bool, CliFailure> {
    let system = is_root()?;
    let shown = systemctl_command(system)
        .args(["show", "--property=ExecStart,ActiveState", SERVICE])
        .stdin(Stdio::null())
        .output();
    let Ok(shown) = shown else {
        return Ok(false);
    };
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    let runs_program = shown.contains(&format!("path={} ;", program.display()));
    if !runs_program || !shown.lines().any(|line| line == "ActiveState=active") {
        return Ok(false);
    }
    systemctl(system, &["restart", SERVICE])?;
    Ok(true)
}

/// Whether the service's process runs a file that `program` has replaced.
pub(super) fn runs_replaced_program(program: &Path) -> bool {
    let Ok(system) = is_root() else {
        return false;
    };
    let shown = systemctl_command(system)
        .args(["show", "--property=MainPID", "--value", SERVICE])
        .stdin(Stdio::null())
        .output();
    let Ok(shown) = shown else {
        return false;
    };
    let pid = String::from_utf8_lossy(&shown.stdout).trim().to_owned();
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .is_ok_and(|running| running == Path::new(&format!("{} (deleted)", program.display())))
}

fn is_ours(unit: &Path) -> bool {
    std::fs::read_to_string(unit).is_ok_and(|text| text.starts_with(MARKER))
}

fn is_root() -> Result<bool, CliFailure> {
    super::user_id().map(|uid| uid == "0")
}

fn create_dir(dir: &Path) -> Result<(), CliFailure> {
    std::fs::create_dir_all(dir).map_err(on(format!("cannot create {}", dir.display())))
}

/// Creates the environment file, readable by its owner only since it can hold
/// secrets. An existing one is left alone.
fn write_env_file(path: &Path) -> Result<(), CliFailure> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        create_dir(parent)?;
    }
    let write = || {
        std::fs::write(path, ENV_FILE_HEADER)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    };
    write().map_err(on(format!("cannot write {}", path.display())))
}

/// Copies the program to where only root can change it: root runs it again for
/// every update, and the service's user could otherwise make that anything.
fn place_program(program: &Path, target: &Path) -> Result<(), CliFailure> {
    let dir = Path::new(SYSTEM_DIR);
    create_dir(dir)?;
    let place = || -> std::io::Result<()> {
        std::os::unix::fs::chown(dir, Some(0), Some(0))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))?;
        if program == target && std::fs::metadata(target)?.uid() == 0 {
            return std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o755));
        }
        let copy = dir.join(".mydia-install");
        let _ = std::fs::remove_file(&copy);
        std::fs::copy(program, &copy)?;
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755))?;
        // A running program cannot be written to, but its name can be given
        // to another file.
        std::fs::rename(&copy, target)
    };
    place().map_err(on(format!("cannot install {}", target.display())))
}

fn ensure_user() -> Result<(), CliFailure> {
    if succeeds(Command::new("id").arg(SYSTEM_USER)) {
        return Ok(());
    }
    run_tool(
        Command::new("useradd")
            .args(["--system", "--user-group", "--home-dir", SYSTEM_DATA])
            .args(["--shell", "/usr/sbin/nologin", SYSTEM_USER]),
    )
}

fn give_to_service(dir: &Path) -> Result<(), CliFailure> {
    run_tool(
        Command::new("chown")
            .arg(format!("{SYSTEM_USER}:"))
            .arg("--")
            .arg(dir),
    )
}

/// Keeps the user's services running without a login, from boot on.
fn enable_linger() -> bool {
    succeeds(Command::new("loginctl").arg("enable-linger"))
}

fn succeeds(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn systemctl_command(system: bool) -> Command {
    let mut command = Command::new("systemctl");
    if !system {
        command.arg("--user");
    }
    command
}

fn systemctl(system: bool, arguments: &[&str]) -> Result<(), CliFailure> {
    run_tool(systemctl_command(system).args(arguments))
}

fn run_tool(command: &mut Command) -> Result<(), CliFailure> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(on(format!("cannot run {name}")))?;
    if output.status.success() {
        return Ok(());
    }
    let arguments: Vec<_> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    Err(failed(format!(
        "{name} {}: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup failure must fail the test"
    )]

    use super::*;

    fn layout(env: &[(&str, &str)], config: &str, system: bool) -> Layout {
        let opts = LoadOptions {
            config_file: config.into(),
            env: env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        };
        Layout::new(&opts, system, Path::new("/home/me/mydia/mydia")).unwrap()
    }

    const DEFAULT_CONFIG: &str = "config/config.yml";

    #[test]
    fn the_system_service_runs_unprivileged_from_a_root_owned_program() {
        let layout = layout(&[("HOME", "/root")], DEFAULT_CONFIG, true);
        let unit = layout.service_unit();
        for line in [
            "User=mydia",
            "StateDirectory=mydia",
            "WorkingDirectory=/var/lib/mydia",
            "Environment=MYDIA_DATA_DIR=\"/var/lib/mydia\"",
            "Environment=DATABASE_PATH=\"/var/lib/mydia/mydia.db\"",
            "Environment=MYDIA_UPDATE_REQUEST=\"/var/lib/mydia/update-request\"",
            "EnvironmentFile=-/etc/mydia/mydia.env",
            "ExecStart=\"/opt/mydia/mydia\" --config \"/etc/mydia/config.yml\" serve",
            "WantedBy=multi-user.target",
        ] {
            assert!(unit.lines().any(|l| l == line), "{line}\n{unit}");
        }
        let names: Vec<_> = layout.unit_files().iter().map(|(name, _)| *name).collect();
        assert_eq!(names, [SERVICE, UPDATE_SERVICE, UPDATE_PATH]);
    }

    /// The path unit watches the file the server touches, and the helper
    /// writes where the server looks.
    #[test]
    fn the_update_units_match_what_the_server_is_told() {
        let layout = layout(&[("DATA_DIR", "/srv/mydia")], DEFAULT_CONFIG, true);
        let service = layout.service_unit();
        assert!(!service.contains("StateDirectory"), "{service}");
        assert!(
            service.contains("Environment=MYDIA_UPDATE_REQUEST=\"/srv/mydia/update-request\"\n")
        );
        assert!(
            layout
                .path_unit()
                .contains("PathChanged=/srv/mydia/update-request\n")
        );
        assert!(service.contains(&format!("{RESULT_ENV}=\"{RESULT_FILE}\"\n")));
        let update = layout.update_unit();
        assert!(!update.contains("User="), "{update}");
        assert!(
            update.contains(&format!(
                " update --result-file {RESULT_FILE} --hold-file \"/srv/mydia/update-hold\"\n"
            )),
            "{update}"
        );
    }

    #[test]
    fn a_user_service_lives_in_the_home_folder_and_updates_itself() {
        let layout = layout(&[("HOME", "/home/me")], DEFAULT_CONFIG, false);
        assert_eq!(layout.units, Path::new("/home/me/.config/systemd/user"));
        assert_eq!(layout.data, Path::new("/home/me/.local/share/mydia"));
        let unit = layout.service_unit();
        assert!(!unit.contains("User="), "{unit}");
        assert!(!unit.contains(REQUEST_ENV), "{unit}");
        assert!(unit.contains("WantedBy=default.target"), "{unit}");
        assert!(
            unit.contains(
                "ExecStart=\"/home/me/mydia/mydia\" --config \
                 \"/home/me/.config/mydia/config.yml\" serve\n"
            ),
            "{unit}"
        );
        assert_eq!(layout.unit_files().len(), 1);
    }

    #[test]
    fn named_places_win_and_special_characters_are_escaped() {
        let layout = layout(
            &[("HOME", "/home/me"), ("DATA_DIR", "/srv/100% \"my\" $data")],
            "/etc/$other.yml",
            false,
        );
        let unit = layout.service_unit();
        assert!(
            unit.contains("WorkingDirectory=/srv/100%% \"my\" $data\n"),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=MYDIA_DATA_DIR=\"/srv/100%% \\\"my\\\" $data\"\n"),
            "{unit}"
        );
        assert!(
            unit.contains("--config \"/etc/$$other.yml\" serve"),
            "{unit}"
        );
    }
}
