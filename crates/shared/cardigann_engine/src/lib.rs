//! Runs Prowlarr's Cardigann engine, compiled to a WebAssembly component, on
//! wasmtime.
//!
//! This crate knows nothing about Mydia. The caller supplies a [`Host`] that
//! makes the guest's HTTP requests, which are its only way out: its WASI
//! context has no network, files, environment or standard streams.
//!
//! It only loads files the `precompile` binary wrote. Every call gets a fresh
//! instance, so nothing carries over between trackers or users.

mod config;
pub mod ticker;

use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::time::{Instant, error::Elapsed, timeout_at};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, ResourceLimiter, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

pub use config::{CONFIG_VERSION, config};
use ticker::{Ticker, Ticking};

mod bindings {
    #![allow(clippy::pedantic, unused_qualifications, reason = "generated code")]

    wasmtime::component::bindgen!({
        path: "../cardigann_guest/wit",
        world: "cardigann",
        imports: { "mydia:cardigann/host.http-request": async },
        exports: { default: async },
    });
}

pub use bindings::mydia::cardigann::types::{
    DownloadOut, DownloadPayload, EngineError, Header, HttpError, HttpReq, HttpResp, Query,
    QueryKind, Release, SearchOut, Session, Setting,
};

const MEMORY_LIMIT: usize = 512 * 1024 * 1024;

/// The least the guest takes for a definition.
const CHECK_DEFINITION: &str = "
id: check
name: Check
language: en-US
type: public
encoding: UTF-8
links: [https://check.invalid/]
caps: {modes: {search: [q]}}
settings: []
search: {paths: [{path: search}], rows: {selector: tr}, fields: {title: {selector: td}}}
";

/// What the guest can reach.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    async fn http_request(&self, req: HttpReq) -> Result<HttpResp, HttpError>;
    fn log(&self, level: LogLevel, message: &str);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// The numbering of `host.log` in the WIT file.
    fn from_wit(level: u8) -> Self {
        match level {
            0 => Self::Trace,
            1 => Self::Debug,
            2 => Self::Info,
            3 => Self::Warn,
            _ => Self::Error,
        }
    }
}

/// One call's inputs.
pub struct Call<'a> {
    pub host: Arc<dyn Host>,
    /// The indexer definition, as YAML.
    pub definition: &'a str,
    pub settings: Vec<Setting>,
    pub session: Session,
    pub deadline: Instant,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("could not read the compiled engine: {0}")]
    Io(#[from] io::Error),
    #[error("the compiled engine does not match its checksum")]
    ChecksumMismatch,
    #[error("the compiled engine does not run on this server: {0}")]
    Incompatible(String),
    /// Neither as a mapped file nor from memory.
    #[error("the system does not let the compiled engine run: {0}")]
    NotAllowed(String),
}

#[derive(thiserror::Error)]
pub enum CallError {
    #[error("the engine did not start: {0}")]
    Instantiate(String),
    #[error("the engine crashed: {0}")]
    Trap(String),
    #[error("the engine needed more memory than it is allowed")]
    MemoryLimit,
    #[error("the engine ran out of time")]
    Deadline,
    /// The message leaves out the payload, which can quote a tracker's page or
    /// URL and so must not reach the logs by accident.
    #[error("the engine reported an error")]
    Guest(EngineError),
}

/// Written by hand to leave out the guest's text, as the message above does.
impl fmt::Debug for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Instantiate(reason) => f.debug_tuple("Instantiate").field(reason).finish(),
            Self::Trap(reason) => f.debug_tuple("Trap").field(reason).finish(),
            Self::MemoryLimit => f.write_str("MemoryLimit"),
            Self::Deadline => f.write_str("Deadline"),
            Self::Guest(_) => f.write_str("Guest(..)"),
        }
    }
}

/// Why a guest was loaded into memory instead of being mapped from its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InMemory {
    /// The system does not let a mapped file run where this one is.
    NotRunnable,
    /// Other accounts can write to the file or replace it.
    WritableByOthers,
}

/// The loaded guest. Clones share the compiled code.
#[derive(Clone)]
pub struct Guest {
    pre: Arc<bindings::CardigannPre<State>>,
    /// Advances the engine's epoch. Dropping the last clone ends its thread.
    ticker: Arc<Ticker>,
    memory_limit: usize,
    in_memory: Option<InMemory>,
}

impl Guest {
    /// Hashes the file, then deserializes it. Blocking.
    ///
    /// The file stays mapped while the guest lives: replace it by renaming
    /// another over it, never by writing into it. Where the system does not let
    /// a mapped file run, as in a directory mounted `noexec`, the guest is
    /// loaded into memory instead ([`Self::in_memory`]).
    ///
    /// The checksum says what the file held when it was read, and the mapping
    /// shows what it holds after that: whoever can write to the file or its
    /// directory could have their code run with the server's rights. So on Unix
    /// the guest is loaded into memory when an account other than the server's
    /// own and root can. Elsewhere the caller has to see to that.
    pub fn load(path: &Path, sha256: &str) -> Result<Self, LoadError> {
        let engine = Engine::new(&config(None)?).map_err(incompatible)?;
        #[expect(
            unsafe_code,
            reason = "wasmtime has no safe way to load precompiled code"
        )]
        let (component, in_memory) = load_verified(
            path,
            sha256,
            // SAFETY: deserializing trusts what it is given to be unmodified
            // wasmtime output. The caller's checksum, checked just before,
            // pins it to a file `precompile` wrote, and wasmtime itself rejects
            // one made by another version or for another configuration or CPU.
            |path| unsafe { Component::deserialize_file(&engine, path) },
            // SAFETY: the same, for bytes whose checksum was checked where they
            // are now.
            |bytes| unsafe { Component::deserialize(&engine, bytes) },
        )?;

        let mut linker = Linker::<State>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(incompatible)?;
        bindings::mydia::cardigann::host::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| {
            state
        })
        .map_err(incompatible)?;
        let pre = linker
            .instantiate_pre(&component)
            .and_then(bindings::CardigannPre::new)
            .map_err(incompatible)?;

        let ticker = Ticker::start(move || engine.increment_epoch())?;
        Ok(Self {
            pre: Arc::new(pre),
            ticker: Arc::new(ticker),
            memory_limit: MEMORY_LIMIT,
            in_memory,
        })
    }

    /// Why the compiled code takes up memory of its own, if it does.
    #[must_use]
    pub fn in_memory(&self) -> Option<InMemory> {
        self.in_memory
    }

    /// Lowers the memory each call may use, to test what happens past it.
    #[doc(hidden)]
    #[must_use]
    pub fn with_memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = bytes;
        self
    }

    /// Whether the guest starts and answers at all, with the smallest call there
    /// is. It asks the host for nothing.
    pub async fn check(&self, deadline: Instant) -> Result<(), CallError> {
        let mut store = self.store(Arc::new(NoHost));
        let guest = self.instantiate(&mut store, deadline).await?;
        let result = timeout_at(
            deadline,
            guest
                .mydia_cardigann_engine()
                .call_capabilities(&mut store, CHECK_DEFINITION),
        )
        .await;
        finish(result, &store).map(drop)
    }

    pub async fn search(&self, call: Call<'_>, query: Query) -> Result<SearchOut, CallError> {
        let mut store = self.store(call.host);
        let guest = self.instantiate(&mut store, call.deadline).await?;
        let result = timeout_at(
            call.deadline,
            guest.mydia_cardigann_engine().call_search(
                &mut store,
                call.definition,
                &call.settings,
                &query,
                &call.session,
            ),
        )
        .await;
        let out = finish(result, &store)?;
        // The guest catches .NET's out-of-memory exception while it parses and
        // answers with an empty page. With releases, the garbage collector
        // made room after the refusal and the answer is good.
        if out.releases.is_empty() && store.data().memory.refused {
            return Err(CallError::MemoryLimit);
        }
        Ok(out)
    }

    pub async fn download(&self, call: Call<'_>, link: &str) -> Result<DownloadOut, CallError> {
        let mut store = self.store(call.host);
        let guest = self.instantiate(&mut store, call.deadline).await?;
        let result = timeout_at(
            call.deadline,
            guest.mydia_cardigann_engine().call_download(
                &mut store,
                call.definition,
                &call.settings,
                link,
                &call.session,
            ),
        )
        .await;
        finish(result, &store)
    }

    fn store(&self, host: Arc<dyn Host>) -> Store<State> {
        let mut store = Store::new(
            self.pre.engine(),
            State {
                host,
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                memory: MemoryBudget {
                    left: self.memory_limit,
                    refused: false,
                },
                _ticking: self.ticker.call(),
            },
        );
        store.limiter(|state| &mut state.memory);
        store.set_epoch_deadline(1);
        // Tokio's yield, not wasmtime's own `Yield`: that one wakes the task at
        // once, and the runtime then runs it up to 61 times before it looks at
        // timers and sockets again, stalling them for over half a second.
        store.epoch_deadline_callback(|_| {
            Ok(UpdateDeadline::YieldCustom(
                1,
                Box::pin(tokio::task::yield_now()),
            ))
        });
        store
    }

    async fn instantiate(
        &self,
        store: &mut Store<State>,
        deadline: Instant,
    ) -> Result<bindings::Cardigann, CallError> {
        // `timeout_at` runs the guest first, and a fast one can finish before
        // it yields.
        if Instant::now() >= deadline {
            return Err(CallError::Deadline);
        }
        match timeout_at(deadline, self.pre.instantiate_async(&mut *store)).await {
            Err(_) => Err(CallError::Deadline),
            Ok(Err(_)) if store.data().memory.refused => Err(CallError::MemoryLimit),
            Ok(Err(error)) => Err(CallError::Instantiate(error.root_cause().to_string())),
            Ok(Ok(guest)) => Ok(guest),
        }
    }
}

fn finish<T>(
    result: Result<wasmtime::Result<Result<T, EngineError>>, Elapsed>,
    store: &Store<State>,
) -> Result<T, CallError> {
    match result {
        Err(_) => Err(CallError::Deadline),
        // A trap, or the guest's own report of the exception it caught.
        Ok(Err(_) | Ok(Err(_))) if store.data().memory.refused => Err(CallError::MemoryLimit),
        Ok(Err(error)) => Err(CallError::Trap(error.root_cause().to_string())),
        Ok(Ok(result)) => result.map_err(CallError::Guest),
    }
}

/// Only the cause: what wasmtime wraps it in names the file's full path.
fn incompatible(error: impl Into<wasmtime::Error>) -> LoadError {
    LoadError::Incompatible(error.into().root_cause().to_string())
}

/// Checks the file and maps it. When the system does not let a mapped file run,
/// or other accounts can write to it, reads it into memory and loads those
/// bytes, once they have the checksum too.
/// Returns why, if it came to that.
fn load_verified<T>(
    path: &Path,
    sha256: &str,
    map: impl FnOnce(&Path) -> wasmtime::Result<T>,
    copy: impl FnOnce(&[u8]) -> wasmtime::Result<T>,
) -> Result<(T, Option<InMemory>), LoadError> {
    let verify = |found: &str| {
        let matches = found.eq_ignore_ascii_case(sha256);
        matches.then_some(()).ok_or(LoadError::ChecksumMismatch)
    };
    let mut denied = None;
    if !exposed(path) {
        verify(&sha256_hex(File::open(path)?)?)?;
        match map(path) {
            Ok(loaded) => return Ok((loaded, None)),
            Err(error) if permission_denied(&error) => {
                denied = Some(error.root_cause().to_string());
            }
            Err(error) => return Err(incompatible(error)),
        }
    }
    let bytes = std::fs::read(path)?;
    // Also after the check above: the file may have changed since.
    verify(&sha256_hex(bytes.as_slice())?)?;
    match (copy(&bytes), denied) {
        (Ok(loaded), Some(_)) => Ok((loaded, Some(InMemory::NotRunnable))),
        (Ok(loaded), None) => Ok((loaded, Some(InMemory::WritableByOthers))),
        (Err(error), Some(denied)) => Err(LoadError::NotAllowed(format!(
            "{denied}, and from memory: {}",
            error.root_cause()
        ))),
        // The one way that was tried, so its failure is judged like a mapping's.
        (Err(error), None) if permission_denied(&error) => {
            Err(LoadError::NotAllowed(error.root_cause().to_string()))
        }
        (Err(error), None) => Err(incompatible(error)),
    }
}

/// Whether an account other than the server's own and root can change the file,
/// or put another in its place. A link to it can be replaced as well. What
/// cannot be told counts as a yes: loading from memory is always safe.
#[cfg(unix)]
fn exposed(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    let account = rustix::process::geteuid().as_raw();
    let writable = |path: &Path| {
        std::fs::metadata(path).map_or(true, |found| {
            others_can_write(found.uid(), found.mode(), account)
        })
    };
    let dir_writable = |path: &Path| match path.parent() {
        Some(dir) if dir.as_os_str().is_empty() => writable(Path::new(".")),
        Some(dir) => writable(dir),
        None => true,
    };
    writable(path)
        || dir_writable(path)
        || path.canonicalize().map_or(true, |file| dir_writable(&file))
}

/// There is no mode to go by elsewhere.
#[cfg(not(unix))]
fn exposed(_path: &Path) -> bool {
    false
}

/// The write bits of the group and of everyone. An owner can write whatever the
/// mode says, since they can change it.
#[cfg(unix)]
fn others_can_write(owner: u32, mode: u32, account: u32) -> bool {
    mode & 0o022 != 0 || (owner != account && owner != 0)
}

/// Goes by the text: the error type is that of whichever version of a system
/// library wasmtime uses, and all of them print the error as std does.
fn permission_denied(error: &wasmtime::Error) -> bool {
    error.chain().any(|cause| {
        let text = cause.to_string();
        let code = text.rsplit_once("(os error ").map(|(_, code)| code);
        code.and_then(|code| code.strip_suffix(')')?.parse().ok())
            .is_some_and(|code| {
                io::Error::from_raw_os_error(code).kind() == io::ErrorKind::PermissionDenied
            })
    })
}

fn sha256_hex(mut file: impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

struct NoHost;

#[async_trait]
impl Host for NoHost {
    async fn http_request(&self, _req: HttpReq) -> Result<HttpResp, HttpError> {
        Err(HttpError::Blocked("there is no network here".to_owned()))
    }

    fn log(&self, _level: LogLevel, _message: &str) {}
}

/// What one call's store holds.
struct State {
    host: Arc<dyn Host>,
    wasi: WasiCtx,
    table: ResourceTable,
    memory: MemoryBudget,
    /// Here because no guest code can run without a store, and nothing is left
    /// of the call once its store is dropped.
    _ticking: Ticking,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl bindings::mydia::cardigann::types::Host for State {}

impl bindings::mydia::cardigann::host::Host for State {
    async fn http_request(&mut self, req: HttpReq) -> Result<HttpResp, HttpError> {
        self.host.http_request(req).await
    }

    fn log(&mut self, level: u8, message: String) {
        self.host.log(LogLevel::from_wit(level), &message);
    }
}

/// Counts down over all of a call's memories and tables together:
/// `StoreLimits` would allow each of them the whole limit.
struct MemoryBudget {
    left: usize,
    /// The guest only sees a failed allocation and then traps, reports an
    /// error or returns nothing, so this remembers why.
    refused: bool,
}

impl MemoryBudget {
    fn grant(&mut self, bytes: usize) -> bool {
        let Some(left) = self.left.checked_sub(bytes) else {
            self.refused = true;
            return false;
        };
        self.left = left;
        true
    }
}

impl ResourceLimiter for MemoryBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(self.grant(desired.saturating_sub(current)))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let elements = desired.saturating_sub(current);
        Ok(self.grant(elements.saturating_mul(size_of::<usize>())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const DENIED: [i32; 2] = [1, 13];
    #[cfg(windows)]
    const DENIED: [i32; 1] = [5];

    fn system_error(code: i32) -> wasmtime::Error {
        let error = wasmtime::Error::from(io::Error::from_raw_os_error(code));
        error.context("unable to make memory executable")
    }

    /// A file and its checksum.
    fn engine_file() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guest.cwasm");
        std::fs::write(&path, b"compiled").unwrap();
        #[cfg(unix)]
        set_mode(&path, 0o600);
        let sha256 = sha256_hex(b"compiled".as_slice()).unwrap();
        (dir, path, sha256)
    }

    #[test]
    fn a_file_that_may_be_mapped_is_not_copied() {
        let (_dir, path, sha256) = engine_file();
        let loaded = load_verified(&path, &sha256, |_| Ok("mapped"), |_| Ok("copied"));
        assert_eq!(loaded.unwrap(), ("mapped", None));
    }

    #[test]
    fn a_file_that_may_not_run_is_loaded_from_memory() {
        for code in DENIED {
            let (_dir, path, sha256) = engine_file();
            let denied = |_: &Path| Err(system_error(code));
            let loaded = load_verified(&path, &sha256, denied, |bytes| Ok(bytes.to_vec()));
            let expected = (b"compiled".to_vec(), Some(InMemory::NotRunnable));
            assert_eq!(loaded.unwrap(), expected);
        }
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A mapping shows whatever is written to the file after the check.
    #[cfg(unix)]
    #[test]
    fn a_file_others_can_write_is_not_mapped() {
        let copied = Some(InMemory::WritableByOthers);
        for (dir_mode, file_mode, expected) in [
            (0o700, 0o600, None),
            (0o755, 0o644, None),
            (0o770, 0o600, copied),
            (0o703, 0o600, copied),
            (0o700, 0o620, copied),
            (0o700, 0o602, copied),
        ] {
            let (dir, path, sha256) = engine_file();
            // One link to it is safe, the other is not.
            let elsewhere = tempfile::tempdir().unwrap();
            let link = elsewhere.path().join("engine");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            set_mode(&path, file_mode);
            set_mode(dir.path(), dir_mode);
            for path in [&path, &link] {
                let loaded = load_verified(path, &sha256, |_| Ok(()), |_| Ok(()));
                assert_eq!(loaded.unwrap().1, expected, "{dir_mode:o} {file_mode:o}");
            }
            let wrong: Result<((), _), _> =
                load_verified(&path, &"0".repeat(64), |_| Ok(()), |_| Ok(()));
            assert!(matches!(wrong, Err(LoadError::ChecksumMismatch)));
            set_mode(elsewhere.path(), 0o777);
            let loaded = load_verified(&link, &sha256, |_| Ok(()), |_| Ok(()));
            assert_eq!(loaded.unwrap().1, copied);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_of_another_account_is_not_mapped() {
        for (owner, mode, expected) in [
            (1000, 0o755, false),
            (0, 0o755, false),
            (1001, 0o755, true),
            (0, 0o775, true),
            (1000, 0o757, true),
        ] {
            assert_eq!(
                others_can_write(owner, mode, 1000),
                expected,
                "{owner} {mode:o}"
            );
        }
    }

    /// Between the check of the file and the read for memory.
    #[test]
    fn bytes_that_changed_meanwhile_are_not_loaded() {
        let (_dir, path, sha256) = engine_file();
        let swapped = |path: &Path| {
            std::fs::write(path, b"somebody else's").unwrap();
            Err(system_error(DENIED[0]))
        };
        let loaded: Result<((), _), _> =
            load_verified(&path, &sha256, swapped, |_| unreachable!("not verified"));
        assert!(
            matches!(loaded, Err(LoadError::ChecksumMismatch)),
            "{loaded:?}"
        );
    }

    /// Nor is a file that was never the right one, by either way.
    #[test]
    fn a_wrong_file_is_never_loaded() {
        let (_dir, path, _) = engine_file();
        let loaded: Result<((), _), _> = load_verified(
            &path,
            &"0".repeat(64),
            |_| unreachable!("not verified"),
            |_| unreachable!("not verified"),
        );
        assert!(
            matches!(loaded, Err(LoadError::ChecksumMismatch)),
            "{loaded:?}"
        );
    }

    #[test]
    fn a_system_that_forbids_both_is_not_an_incompatible_engine() {
        let (dir, path, sha256) = engine_file();
        let denied = || Err::<(), _>(system_error(DENIED[0]));
        let loaded = load_verified(&path, &sha256, |_| denied(), |_| denied());
        let Err(LoadError::NotAllowed(reason)) = loaded else {
            unreachable!("{loaded:?}");
        };
        assert!(reason.contains("and from memory: "), "{reason}");
        assert!(!reason.contains(&*dir.path().to_string_lossy()), "{reason}");
    }

    /// Another version, configuration or CPU fails from memory just the same.
    #[test]
    fn an_incompatible_engine_is_not_tried_from_memory() {
        let (_dir, path, sha256) = engine_file();
        let others = [
            wasmtime::Error::msg("compiled with an incompatible version"),
            // No such file, or the system cannot find the file.
            system_error(2),
        ];
        for error in others {
            let loaded: Result<((), _), _> =
                load_verified(&path, &sha256, |_| Err(error), |_| unreachable!("no use"));
            assert!(
                matches!(loaded, Err(LoadError::Incompatible(_))),
                "{loaded:?}"
            );
        }
    }
}
