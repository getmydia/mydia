//! `mydia-cli` commands behind the binary's `user` and `plugin` subcommands
//! (`Mix.Tasks.Mydia.User`, `Mix.Tasks.Mydia.Plugin` / `Mydia.Plugins.CLI`).
//!
//! Commands boot the database and configuration the same way the server does
//! (migrations and the pre-migration backup included) without starting the
//! HTTP server or the job engine, then use the slices' public service APIs.
//! `plugin install` first reaches a running server's local admin channel and
//! only boots offline when no server is up.

use std::fmt;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Subcommand;
use mydia_accounts::{Accounts, AuthType, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load, load_bootstrap};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::{Db, connect};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature as _, ProvideCtx};
use mydia_plugins::manifest::Manifest;
use mydia_plugins::{Activation, PluginsFeature, PluginsService};
use mydia_system::self_update::release::ReleaseSource;
use mydia_system::self_update::{self, Hold, Installed, UpdateError};
use uuid::Uuid;

use crate::admin_channel::{ChannelInstall, ChannelResult, try_install};
use crate::database::prepare_database;
use crate::secret_keys::{self, Missing};

const VALID_ROLES: &[&str] = &["admin", "user", "readonly", "guest"];

/// The `user` subcommands (`mix mydia.user ...`).
#[derive(Debug, Clone, Subcommand)]
pub enum UserCommand {
    /// List users, optionally filtered by role.
    List {
        #[arg(long)]
        role: Option<String>,
    },
    /// Add a local user: `add <USERNAME>` or `add <EMAIL> <USERNAME>`.
    Add {
        /// The email when a username follows it, otherwise the username.
        #[arg(value_name = "EMAIL_OR_USERNAME")]
        first: String,
        username: Option<String>,
        /// Password (prompts when omitted).
        #[arg(long)]
        password: Option<String>,
        /// admin, user, readonly or guest (default user).
        #[arg(long)]
        role: Option<String>,
        /// Display name.
        #[arg(long = "display-name")]
        display_name: Option<String>,
    },
    /// Delete a user by email or username.
    Delete { identifier: String },
    /// Set a new password.
    ResetPassword {
        identifier: String,
        /// New password (prompts when omitted).
        #[arg(long)]
        password: Option<String>,
    },
    /// Change a user's role.
    SetRole { identifier: String, role: String },
    /// Turn off TOTP, delete recovery codes and remove passkeys.
    #[command(name = "reset-2fa")]
    Reset2fa { identifier: String },
}

/// The `plugin` subcommands (`mydia-cli plugin install`).
#[derive(Debug, Clone, Subcommand)]
pub enum PluginCommand {
    /// Install a plugin from a local `.wasm` and manifest.
    Install {
        wasm: PathBuf,
        manifest: PathBuf,
        /// Approve the declared capabilities now instead of installing inactive.
        #[arg(long)]
        approve: bool,
    },
}

/// The `service` subcommands (`mydia service install|uninstall|start|stop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum ServiceCommand {
    /// Install and start the OS service for this binary.
    Install,
    /// Stop and remove the installed OS service.
    Uninstall,
    /// Start the installed OS service.
    Start,
    /// Stop the running OS service.
    Stop,
}

/// The options of `mydia update`.
#[derive(Debug, Clone, Default, PartialEq, Eq, clap::Args)]
pub struct UpdateArgs {
    /// Only say whether a newer release exists.
    #[arg(long)]
    pub check: bool,
    /// Where to leave the outcome for the server that asked for the update.
    #[arg(long, value_name = "PATH", hide = true)]
    pub result_file: Option<PathBuf>,
    /// While this file exists, a downloaded update is not installed.
    #[arg(long, value_name = "PATH", hide = true)]
    pub hold_file: Option<PathBuf>,
}

/// Why a CLI command failed.
#[derive(Debug)]
pub enum CliFailure {
    /// The command already printed its error message.
    Reported,
    /// A boot or setup failure the entry point prints.
    Message(String),
}

fn out(args: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stdout(), "{args}");
}

fn err(args: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "{args}");
}

async fn boot(opts: &LoadOptions) -> Result<(Db, ConfigHandle), CliFailure> {
    let mut opts = opts.clone();
    let fail = |message: String| CliFailure::Message(message);
    let bootstrap = load_bootstrap(&opts).map_err(|e| fail(e.to_string()))?;
    let data_root = mydia_config::data_root(&opts.env);
    mydia_config::ensure_data_root(&data_root).map_err(|error| {
        fail(format!(
            "cannot create data root {}: {error}",
            data_root.display()
        ))
    })?;
    let db = connect(&bootstrap.db)
        .await
        .map_err(|e| fail(e.to_string()))?;
    // A user added before the first start needs the keys the server will use;
    // without them the server would find a user and refuse to generate any.
    secret_keys::prepare(
        &db,
        &bootstrap.server,
        &mut opts.env,
        &data_root,
        Missing::Leave,
    )
    .await
    .map_err(|e| fail(e.to_string()))?;
    let migrations: Vec<mydia_db::Migration> = crate::features()
        .iter()
        .flat_map(|feature| feature.migrations())
        .collect();
    let location = bootstrap.db.location();
    prepare_database(&db, &location, &opts.env, &data_root, migrations)
        .await
        .map_err(|e| fail(e.to_string()))?;
    let config = load(&opts, &db).await.map_err(|e| fail(e.to_string()))?;
    Ok((db, ConfigHandle::new(config, opts)))
}

/// The accounts service with the hooks the server installs: the plugin
/// user-data hook, so `user delete` sweeps the user's plugin KV prefixes as
/// `Accounts.delete_user/1` does.
fn accounts(db: &Db) -> Accounts {
    let events = EventBus::new(16);
    Accounts::new(db.clone(), Arc::new(SystemClock), events.clone()).with_plugin_user_data(
        Arc::new(mydia_plugins::accounts_hooks::AccountsHooks::new(
            db.clone(),
            events,
        )),
    )
}

fn cli_admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Bearer,
    )
}

fn auth_label(auth_type: AuthType) -> &'static str {
    match auth_type {
        AuthType::Local => "Local",
        AuthType::Oidc => "OIDC",
        AuthType::Both => "Local + SSO",
    }
}

fn display_of(summary: &mydia_accounts::UserSummary) -> String {
    summary
        .email
        .clone()
        .or_else(|| summary.username.clone())
        .unwrap_or_default()
}

fn parse_role(raw: &str) -> Result<Role, CliFailure> {
    Role::parse(raw).ok_or_else(|| {
        err(format_args!("✗ Invalid role: {raw}"));
        err(format_args!("  Valid roles: {}", VALID_ROLES.join(", ")));
        CliFailure::Reported
    })
}

async fn find_user(
    accounts: &Accounts,
    identifier: &str,
) -> Result<Option<mydia_accounts::UserSummary>, CliFailure> {
    let users = accounts
        .list_users(None, None)
        .await
        .map_err(|e| CliFailure::Message(e.to_string()))?;
    Ok(users
        .iter()
        .find(|user| user.email.as_deref() == Some(identifier))
        .or_else(|| {
            users
                .iter()
                .find(|user| user.username.as_deref() == Some(identifier))
        })
        .cloned())
}

fn print_errors(error: &mydia_accounts::AccountsError) {
    match error {
        mydia_accounts::AccountsError::Invalid { field, message } => {
            if field.is_empty() {
                err(format_args!("  {message}"));
            } else {
                err(format_args!("  {field}: {message}"));
            }
        }
        other => err(format_args!("  {other}")),
    }
}

/// Reads a password without showing it when typed in a terminal, or a line of
/// piped input.
fn prompt_password(prompt: &str) -> Result<String, CliFailure> {
    out(format_args!("{prompt}"));
    let stdin = std::io::stdin();
    let line = if stdin.is_terminal() {
        rpassword::read_password()
            .map_err(|e| CliFailure::Message(format!("cannot read the password: {e}")))?
    } else {
        let mut line = String::new();
        let _ = stdin.lock().read_line(&mut line);
        line
    };
    let password = line.trim().to_owned();
    if password.is_empty() {
        err(format_args!("✗ Password cannot be empty"));
        return Err(CliFailure::Reported);
    }
    Ok(password)
}

fn require_password_length(password: &str) -> Result<(), CliFailure> {
    if password.chars().count() < 8 {
        err(format_args!("✗ Password must be at least 8 characters"));
        return Err(CliFailure::Reported);
    }
    Ok(())
}

/// `mydia update`: installs the newest release in place of this program and
/// restarts the service that runs it. Does not open the database, so settings
/// saved in the web UI (a proxy, say) do not apply.
pub async fn run_update_command(opts: LoadOptions, args: UpdateArgs) -> Result<(), CliFailure> {
    let fail = |error: UpdateError| CliFailure::Message(error.to_string());
    if args.check {
        return check_for_update(&opts).await.map_err(fail);
    }
    // Before the update: Linux names a replaced program `mydia (deleted)`.
    let program = self_update::running_program();
    let hold = args.hold_file.map_or(Hold::Never, Hold::WhileExists);
    let mut outcome = install_newest(&opts, &hold).await;
    // An earlier update got this far and the restart after it failed.
    if matches!(outcome, Err(UpdateError::UpToDate))
        && program
            .as_deref()
            .is_some_and(crate::service::runs_replaced_program)
    {
        outcome = if hold.is_held().await {
            Err(UpdateError::Playing)
        } else {
            Ok(mydia_system::compat::release_version().to_owned())
        };
    }
    let answer = |outcome: &Result<String, UpdateError>| match &args.result_file {
        Some(path) => self_update::write_result(path, outcome).map_err(|error| {
            CliFailure::Message(format!("cannot write {}: {error}", path.display()))
        }),
        None => Ok(()),
    };
    // Before the restart: the server that asked is about to be stopped.
    answer(&outcome)?;
    let version = match outcome {
        Ok(version) => version,
        Err(UpdateError::UpToDate) => {
            out(format_args!("Mydia is already up to date"));
            return Ok(());
        }
        Err(error) => return Err(fail(error)),
    };
    out(format_args!("✓ Installed Mydia {version}"));
    let restarted = match program {
        Some(program) => crate::service::restart_if_running(&program),
        None => Ok(false),
    };
    if !matches!(restarted, Ok(true)) {
        answer(&Err(UpdateError::NotRestarted))?;
    }
    if restarted? {
        out(format_args!("✓ Restarted the service"));
    } else {
        out(format_args!(
            "If Mydia is running, restart it to use the new version"
        ));
    }
    Ok(())
}

/// What an update needs, from the environment and the configuration file.
fn prepare_update(
    opts: &LoadOptions,
) -> Result<(Installed, mydia_net::Client, ReleaseSource), UpdateError> {
    let settings = |error: mydia_config::ConfigError| UpdateError::Settings(error.to_string());
    let config = mydia_config::load_without_database(opts).map_err(settings)?;
    // As the server's boot does: a proxy that cannot be used must not turn into
    // a direct connection.
    mydia_net::validate_proxy(&config).map_err(settings)?;
    let installed = Installed::current(&config).map_err(UpdateError::Unsupported)?;
    let net = mydia_net::Client::new(&config);
    Ok((installed, net, ReleaseSource::from_config(&config)))
}

async fn install_newest(opts: &LoadOptions, hold: &Hold) -> Result<String, UpdateError> {
    let (installed, net, source) = prepare_update(opts)?;
    out(format_args!("Looking for a newer release…"));
    installed.update(&net, &source, hold).await
}

async fn check_for_update(opts: &LoadOptions) -> Result<(), UpdateError> {
    let (installed, net, source) = prepare_update(opts)?;
    match installed.newest(&net, &source).await? {
        Some(version) => out(format_args!(
            "Mydia {version} is available (this is {})",
            installed.version
        )),
        None => out(format_args!("Mydia {} is up to date", installed.version)),
    }
    Ok(())
}

/// Runs one `mydia service` subcommand. Unlike the `user` and `plugin`
/// commands it does not boot the database, run migrations or hold the data
/// directory lock: it only resolves the data root and config file to absolute
/// paths for the service it registers, creating a missing data root on
/// `install`.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the CLI entry point takes LoadOptions by value, like run_user_command and run_plugin_command"
)]
pub fn run_service_command(opts: LoadOptions, command: ServiceCommand) -> Result<(), CliFailure> {
    let create_data_root =
        command == ServiceCommand::Install && cfg!(any(target_os = "macos", windows));
    let (data_root, config_file) = service_paths(&opts, create_data_root)?;
    crate::service::run(&opts, &data_root, &config_file, command)
}

/// The absolute data root and config path a service launches with. When
/// `create_data_root` is set, the data root is created if missing: service
/// managers do not inherit the invoking working directory, and SQLite cannot
/// create a missing parent directory.
fn service_paths(
    opts: &LoadOptions,
    create_data_root: bool,
) -> Result<(PathBuf, PathBuf), CliFailure> {
    let data_root = absolute_path(&mydia_config::data_root(&opts.env));
    let config_file = absolute_path(&opts.config_file);
    if create_data_root {
        mydia_config::ensure_data_root(&data_root).map_err(|error| {
            err(format_args!(
                "✗ cannot create {}: {error}",
                data_root.display()
            ));
            CliFailure::Reported
        })?;
    }
    Ok((data_root, config_file))
}

/// `path` made absolute against the current working directory (whether or
/// not it exists), so the service does not depend on its working directory.
pub fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    }
}

/// Runs one `mydia user` subcommand.
pub async fn run_user_command(opts: LoadOptions, command: UserCommand) -> Result<(), CliFailure> {
    let (db, _config) = boot(&opts).await?;
    let result = user_command(&accounts(&db), command).await;
    db.close().await;
    result
}

async fn user_command(accounts: &Accounts, command: UserCommand) -> Result<(), CliFailure> {
    match command {
        UserCommand::List { role } => list_users(accounts, role).await,
        UserCommand::Add {
            first,
            username,
            password,
            role,
            display_name,
        } => {
            let (email, username) = match username {
                Some(username) => (Some(first), username),
                None if first.contains('@') => {
                    err(format_args!(
                        "✗ Username is missing. Use: mydia user add [EMAIL] <USERNAME>"
                    ));
                    return Err(CliFailure::Reported);
                }
                None => (None, first),
            };
            add_user(accounts, email, username, password, role, display_name).await
        }
        UserCommand::Delete { identifier } => delete_user(accounts, &identifier).await,
        UserCommand::ResetPassword {
            identifier,
            password,
        } => reset_password(accounts, &identifier, password).await,
        UserCommand::SetRole { identifier, role } => set_role(accounts, &identifier, &role).await,
        UserCommand::Reset2fa { identifier } => reset_2fa(accounts, &identifier).await,
    }
}

async fn list_users(accounts: &Accounts, role: Option<String>) -> Result<(), CliFailure> {
    let filter = if let Some(role) = role {
        let Some(parsed) = Role::parse(&role) else {
            // Elixir filters by the raw string, so an unknown role matches nobody.
            out(format_args!("No users found."));
            return Ok(());
        };
        Some(parsed)
    } else {
        None
    };
    let users = accounts
        .list_users(None, filter)
        .await
        .map_err(|e| CliFailure::Message(e.to_string()))?;
    if users.is_empty() {
        out(format_args!("No users found."));
        return Ok(());
    }
    out(format_args!(""));
    out(format_args!("Users ({}):", users.len()));
    out(format_args!("{}", "-".repeat(80)));
    for user in &users {
        let display = user.display_name.as_deref().unwrap_or("-");
        out(format_args!(
            "  {} | {} | {} | {} | {}",
            user.email.as_deref().unwrap_or("-"),
            user.username.as_deref().unwrap_or("-"),
            user.role.as_str(),
            auth_label(user.auth_type),
            display
        ));
    }
    out(format_args!("{}", "-".repeat(80)));
    out(format_args!(""));
    Ok(())
}

async fn add_user(
    accounts: &Accounts,
    email: Option<String>,
    username: String,
    password: Option<String>,
    role: Option<String>,
    display_name: Option<String>,
) -> Result<(), CliFailure> {
    let role = parse_role(role.as_deref().unwrap_or("user"))?;
    let password = match password {
        Some(password) => password,
        None => prompt_password("Enter password: ")?,
    };
    require_password_length(&password)?;
    match accounts
        .create_user(NewUser {
            username,
            email,
            display_name,
            role,
            password: Some(password),
        })
        .await
    {
        Ok(user) => {
            out(format_args!("✓ User created successfully"));
            out(format_args!(
                "  Email:    {}",
                user.email.as_deref().unwrap_or("-")
            ));
            out(format_args!(
                "  Username: {}",
                user.username.as_deref().unwrap_or("-")
            ));
            out(format_args!("  Role:     {}", user.role.as_str()));
            Ok(())
        }
        Err(error) => {
            err(format_args!("✗ Failed to create user:"));
            print_errors(&error);
            Err(CliFailure::Reported)
        }
    }
}

async fn delete_user(accounts: &Accounts, identifier: &str) -> Result<(), CliFailure> {
    let Some(user) = find_user(accounts, identifier).await? else {
        err(format_args!("✗ User not found: {identifier}"));
        return Err(CliFailure::Reported);
    };
    let display = display_of(&user);
    // `Mix.Tasks.Mydia.User` calls `Accounts.delete_user/1`, which has no
    // last-admin guard (the REST route does).
    match accounts.delete_user_unguarded(user.id).await {
        Ok(()) => {
            out(format_args!("✓ User deleted: {display}"));
            Ok(())
        }
        Err(error) => {
            err(format_args!("✗ Failed to delete user:"));
            print_errors(&error);
            Err(CliFailure::Reported)
        }
    }
}

async fn reset_password(
    accounts: &Accounts,
    identifier: &str,
    password: Option<String>,
) -> Result<(), CliFailure> {
    let Some(user) = find_user(accounts, identifier).await? else {
        err(format_args!("✗ User not found: {identifier}"));
        return Err(CliFailure::Reported);
    };
    if user.auth_type == AuthType::Oidc {
        err(format_args!(
            "✗ Cannot set password for OIDC-only user: {identifier}"
        ));
        err(format_args!(
            "  This user authenticates via OIDC and has no local password."
        ));
        return Err(CliFailure::Reported);
    }
    let password = match password {
        Some(password) => password,
        None => prompt_password("Enter new password: ")?,
    };
    require_password_length(&password)?;
    match accounts.set_password(user.id, &password).await {
        Ok(()) => {
            out(format_args!(
                "✓ Password updated for: {}",
                display_of(&user)
            ));
            Ok(())
        }
        Err(error) => {
            err(format_args!("✗ Failed to update password:"));
            print_errors(&error);
            Err(CliFailure::Reported)
        }
    }
}

async fn set_role(accounts: &Accounts, identifier: &str, role: &str) -> Result<(), CliFailure> {
    let role = parse_role(role)?;
    let Some(user) = find_user(accounts, identifier).await? else {
        err(format_args!("✗ User not found: {identifier}"));
        return Err(CliFailure::Reported);
    };
    match accounts.set_role(&cli_admin(), user.id, role).await {
        Ok(_) => {
            out(format_args!(
                "✓ Role set to {} for: {}",
                role.as_str(),
                display_of(&user)
            ));
            Ok(())
        }
        Err(error) => {
            err(format_args!("✗ Failed to change role:"));
            print_errors(&error);
            Err(CliFailure::Reported)
        }
    }
}

async fn reset_2fa(accounts: &Accounts, identifier: &str) -> Result<(), CliFailure> {
    let Some(user) = find_user(accounts, identifier).await? else {
        err(format_args!("✗ User not found: {identifier}"));
        return Err(CliFailure::Reported);
    };
    let display = display_of(&user);
    if user.has_totp || user.passkey_count > 0 {
        match accounts.reset_second_factors(user.id).await {
            Ok(()) => {
                out(format_args!(
                    "✓ Two-factor authentication turned off for: {display}"
                ));
                Ok(())
            }
            Err(error) => {
                err(format_args!("✗ Failed to reset two-factor authentication:"));
                print_errors(&error);
                Err(CliFailure::Reported)
            }
        }
    } else {
        out(format_args!(
            "{display} does not have two-factor authentication enabled"
        ));
        Ok(())
    }
}

/// Runs one `mydia plugin` subcommand.
pub async fn run_plugin_command(
    opts: LoadOptions,
    command: PluginCommand,
) -> Result<(), CliFailure> {
    match command {
        PluginCommand::Install {
            wasm,
            manifest,
            approve,
        } => install_plugin(&opts, &wasm, &manifest, approve).await,
    }
}

fn read_local(path: &Path, what: &str) -> Result<Vec<u8>, CliFailure> {
    std::fs::read(path).map_err(|error| {
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
            std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
            _ => error.to_string(),
        };
        let message = format!("cannot read {what} {}: {reason}", path.display());
        err(format_args!("Error: {message}"));
        CliFailure::Reported
    })
}

// Installs through the running server's local admin channel when one is up,
// so the plugin lands in the live registry without a restart; with no server
// it boots the database and installs offline.
async fn install_plugin(
    opts: &LoadOptions,
    wasm_path: &Path,
    manifest_path: &Path,
    approve: bool,
) -> Result<(), CliFailure> {
    // Read the files before booting, as the Elixir task does.
    let wasm = read_local(wasm_path, "package")?;
    let manifest_bytes = read_local(manifest_path, "manifest")?;
    let manifest_text = String::from_utf8(manifest_bytes).map_err(|_| {
        err(format_args!("Error: manifest is not valid JSON"));
        CliFailure::Reported
    })?;
    let manifest = Manifest::parse_str(&manifest_text).map_err(|error| {
        err(format_args!("Error: {}", error.message));
        CliFailure::Reported
    })?;
    let source_url = std::fs::canonicalize(wasm_path)
        .map(|path| format!("file://{}", path.display()))
        .ok();
    let manifest_map = manifest.to_map();

    match try_install(
        opts,
        manifest_map.clone(),
        &wasm,
        approve,
        source_url.clone(),
    )
    .await
    {
        ChannelInstall::NotRunning => {}
        ChannelInstall::Installed(ChannelResult::Active { slug, version }) => {
            print_installed_active(&slug, &version);
            return Ok(());
        }
        ChannelInstall::Installed(ChannelResult::Inactive) => {
            print_installed_inactive();
            return Ok(());
        }
        ChannelInstall::Failed(message) => {
            err(format_args!("Error: {message}"));
            return Err(CliFailure::Reported);
        }
    }

    let (db, config) = boot(opts).await?;
    let ctx = ProvideCtx {
        db,
        events: EventBus::new(16),
        clock: Arc::new(SystemClock),
        config,
    };
    let result = install_offline(&ctx, manifest_map, wasm, approve, source_url).await;
    ctx.db.close().await;
    result
}

async fn install_offline(
    ctx: &ProvideCtx,
    manifest_map: serde_json::Value,
    wasm: Vec<u8>,
    approve: bool,
    source_url: Option<String>,
) -> Result<(), CliFailure> {
    let mut services = ServicesBuilder::default();
    PluginsFeature
        .provide(ctx, &mut services)
        .map_err(CliFailure::Message)?;
    let built = services.build();
    let service = built
        .get::<PluginsService>()
        .ok_or_else(|| CliFailure::Message("the plugin service is not available".to_owned()))?;
    match service
        .install_sideload(manifest_map, wasm, approve, source_url)
        .await
    {
        Ok(Activation::Inactive | Activation::Disabled) => {
            print_installed_inactive();
            Ok(())
        }
        Ok(Activation::Active(plugin)) => {
            print_installed_active(&plugin.slug, &plugin.version);
            Ok(())
        }
        Err(error) => {
            err(format_args!("Error: {}", error.message));
            Err(CliFailure::Reported)
        }
    }
}

fn print_installed_inactive() {
    out(format_args!(
        "Installed inactive. Approve its capabilities in Admin > Plugins."
    ));
}

fn print_installed_active(slug: &str, version: &str) {
    out(format_args!("Installed and activated {slug} {version}."));
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use clap::CommandFactory as _;

    use super::*;

    #[derive(clap::Parser)]
    struct Probe {
        #[command(subcommand)]
        command: UserCommand,
    }

    #[test]
    fn service_paths_are_absolute_and_install_creates_the_data_root() {
        let cwd = std::env::current_dir().unwrap();
        let absolute = cwd.join("mydia.yml");
        assert_eq!(absolute_path(&absolute), absolute);
        assert_eq!(
            absolute_path(Path::new("config/config.yml")),
            cwd.join("config/config.yml")
        );

        // A relative data root and config file become absolute against the cwd.
        let relative = LoadOptions {
            config_file: PathBuf::from("config/config.yml"),
            env: std::collections::HashMap::from([(
                "MYDIA_DATA_DIR".to_owned(),
                "relative/data-root".to_owned(),
            )]),
        };
        let (data_root, config_file) = service_paths(&relative, false).unwrap();
        assert_eq!(data_root, cwd.join("relative/data-root"));
        assert_eq!(config_file, cwd.join("config/config.yml"));

        // `mydia service install` creates a missing data root.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing/nested/data-root");
        assert!(!missing.exists());
        let opts = LoadOptions {
            config_file: dir.path().join("config.yml"),
            env: std::collections::HashMap::from([(
                "MYDIA_DATA_DIR".to_owned(),
                missing.display().to_string(),
            )]),
        };
        let (data_root, _) = service_paths(&opts, true).unwrap();
        assert_eq!(data_root, missing);
        assert!(data_root.is_dir());
    }

    #[test]
    fn role_parsing_and_labels_match_elixir() {
        assert_eq!(Role::parse("admin"), Some(Role::Admin));
        assert_eq!(Role::parse("user"), Some(Role::User));
        assert_eq!(Role::parse("readonly"), Some(Role::Readonly));
        assert_eq!(Role::parse("guest"), Some(Role::Guest));
        assert_eq!(VALID_ROLES.join(", "), "admin, user, readonly, guest");
        assert_eq!(auth_label(AuthType::Local), "Local");
        assert_eq!(auth_label(AuthType::Oidc), "OIDC");
        assert_eq!(auth_label(AuthType::Both), "Local + SSO");
        // All subcommands parse: reset-2fa uses its hyphenated name.
        let cmd = Probe::command();
        assert!(cmd.find_subcommand("reset-2fa").is_some());
        assert!(cmd.find_subcommand("reset-password").is_some());
        assert!(cmd.find_subcommand("set-role").is_some());
        assert!(cmd.find_subcommand("list").is_some());
        assert!(cmd.find_subcommand("add").is_some());
        assert!(cmd.find_subcommand("delete").is_some());
    }
}
