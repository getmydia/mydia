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

use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::time::{Instant, error::Elapsed, timeout_at};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, ResourceLimiter, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

pub use config::{CONFIG_VERSION, config};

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

/// How often running guests get a chance to yield to the async runtime.
const EPOCH_TICK: Duration = Duration::from_millis(10);

const MEMORY_LIMIT: usize = 512 * 1024 * 1024;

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

/// The loaded guest. Clones share the compiled code.
#[derive(Clone)]
pub struct Guest {
    /// Holds the only lasting references to its engine: dropping the last
    /// clone ends the ticker thread.
    pre: Arc<bindings::CardigannPre<State>>,
    memory_limit: usize,
}

impl Guest {
    /// Hashes the file, then deserializes it. Blocking.
    ///
    /// The file stays mapped while the guest lives: replace it by renaming
    /// another over it, never by writing into it.
    pub fn load(path: &Path, sha256: &str) -> Result<Self, LoadError> {
        if !sha256_hex(path)?.eq_ignore_ascii_case(sha256) {
            return Err(LoadError::ChecksumMismatch);
        }
        let engine = Engine::new(&config(None)?).map_err(incompatible)?;
        #[allow(
            unsafe_code,
            reason = "wasmtime has no safe way to load precompiled code"
        )]
        // SAFETY: deserializing trusts the file to be unmodified wasmtime
        // output. The caller's checksum pins it to a file `precompile` wrote,
        // and wasmtime itself rejects one made by another version or for
        // another configuration or CPU.
        let component = unsafe { Component::deserialize_file(&engine, path) };
        let component = component.map_err(incompatible)?;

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

        start_ticker(&engine)?;
        Ok(Self {
            pre: Arc::new(pre),
            memory_limit: MEMORY_LIMIT,
        })
    }

    /// Lowers the memory each call may use, to test what happens past it.
    #[doc(hidden)]
    #[must_use]
    pub fn with_memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = bytes;
        self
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

/// Advances the engine's epoch until the engine is gone. A thread rather than
/// a task, because a guest that keeps every runtime worker busy is exactly
/// what it has to interrupt.
fn start_ticker(engine: &Engine) -> io::Result<()> {
    let engine = engine.weak();
    std::thread::Builder::new()
        .name("cardigann-epoch".to_owned())
        .spawn(move || {
            while let Some(engine) = engine.upgrade() {
                engine.increment_epoch();
                drop(engine);
                std::thread::sleep(EPOCH_TICK);
            }
        })?;
    Ok(())
}

/// Only the cause: what wasmtime wraps it in names the file's full path.
fn incompatible(error: impl Into<wasmtime::Error>) -> LoadError {
    LoadError::Incompatible(error.into().root_cause().to_string())
}

fn sha256_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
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

/// What one call's store holds.
struct State {
    host: Arc<dyn Host>,
    wasi: WasiCtx,
    table: ResourceTable,
    memory: MemoryBudget,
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
