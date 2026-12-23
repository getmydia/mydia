//! See `README.md`.
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command says what it does"
)]

use std::collections::HashMap;
use std::io::stderr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;

use anyhow::{Context as _, anyhow};
use chrono::Utc;
use clap::Parser as _;
use mydia_cardigann_bench::cli::{Args, api_key_in, password_in};
use mydia_cardigann_bench::corpus::{self, CorpusOptions, Settings, parse_credentials};
use mydia_cardigann_bench::engines::{Builtin, Prowlarr, ProwlarrBased};
use mydia_cardigann_bench::metrics::{Engine, Row, compute};
use mydia_cardigann_bench::oracle::{Oracle, PINNED_VERSION};
use mydia_cardigann_bench::redact::Redactor;
use mydia_cardigann_bench::report::{self, Results, RunInfo};
use mydia_cardigann_bench::runner::{Contestants, run};
use mydia_cardigann_bench::support::write_support;
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::SystemClock;
use mydia_db::{Db, DbConfig, connect, migrate};
use mydia_indexers::cardigann::engine::EngineSource as _;
use mydia_indexers::cardigann::prowlarr::{Artifact, ProwlarrSource};
use mydia_indexers::definitions::GITHUB_API_BASE;
use mydia_net::Client;
use tracing_subscriber::EnvFilter;

const HERE: &str = env!("CARGO_MANIFEST_DIR");
const SUPPORT_FILE: &str = "../../crates/features/indexers/src/cardigann/engine_support.json";

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let secrets = match Secrets::read(&args) {
        Ok(secrets) => secrets,
        Err(error) => return fail(&error, &Redactor::default()),
    };
    let redactor = secrets.redactor();
    let panics = redactor.clone();
    std::panic::set_hook(Box::new(move |info| eprintln!("{}", panics.panic(info))));
    let log = redactor.clone();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("error")),
        )
        .with_writer(move || LogWriter(log.clone()))
        .init();
    match bench(args, secrets, &redactor).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(&error, &redactor),
    }
}

fn fail(error: &anyhow::Error, redactor: &Redactor) -> ExitCode {
    eprintln!("{}", redactor.clean(&format!("{error:#}")));
    ExitCode::FAILURE
}

struct LogWriter(Redactor);

impl std::io::Write for LogWriter {
    fn write(&mut self, text: &[u8]) -> std::io::Result<usize> {
        self.0.writer(stderr()).write(text)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        stderr().flush()
    }
}

struct Secrets {
    prowlarr_key: String,
    prowlarr_password: Option<String>,
    credentials: std::collections::BTreeMap<String, Settings>,
}

impl Secrets {
    fn read(args: &Args) -> anyhow::Result<Self> {
        let credentials = match &args.credentials {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?;
                parse_credentials(&text)?
            }
            None => std::collections::BTreeMap::new(),
        };
        Ok(Self {
            prowlarr_key: prowlarr_key(args)?,
            prowlarr_password: password_in(&args.prowlarr_url),
            credentials,
        })
    }

    fn redactor(&self) -> Redactor {
        let settings = self.credentials.values().flat_map(Settings::values);
        let prowlarr = [&self.prowlarr_key]
            .into_iter()
            .chain(&self.prowlarr_password);
        Redactor::new(settings.chain(prowlarr).cloned())
    }
}

fn prowlarr_key(args: &Args) -> anyhow::Result<String> {
    let given = args.prowlarr_api_key.clone();
    let from_env = || std::env::var("PROWLARR_API_KEY").ok();
    if let Some(key) = given.or_else(from_env).filter(|key| !key.is_empty()) {
        return Ok(key);
    }
    let path = Path::new(HERE).join("data/config.xml");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|config| api_key_in(&config))
        .ok_or_else(|| {
            anyhow!(
                "there is no Prowlarr API key in bench/cardigann/data/config.xml. Start Prowlarr \
                 with `docker compose -f bench/cardigann/docker-compose.yml up -d`, or give the \
                 key in PROWLARR_API_KEY."
            )
        })
}

async fn bench(args: Args, secrets: Secrets, redactor: &Redactor) -> anyhow::Result<()> {
    let started = Utc::now();
    let mydia_commit = mydia_commit();
    let cache = std::env::home_dir()
        .context("there is no home folder for the cache")?
        .join(".cache/mydia-cardigann-bench");
    let out = args.out.unwrap_or_else(|| {
        cache
            .join("out")
            .join(started.format("%Y%m%dT%H%M%SZ").to_string())
    });

    let oracle = Oracle::new(Client::direct(), &args.prowlarr_url, secrets.prowlarr_key);
    oracle.check().await?;

    let work = tempfile::tempdir()?;
    let db = database(work.path()).await?;
    let config = config(&cache, &db).await?;
    let limited = args.only.is_some() || args.limit.is_some();
    let corpus = corpus::load(
        &Client::new(&config.current()),
        GITHUB_API_BASE,
        &CorpusOptions {
            commit: args.commit,
            cache_dir: cache,
            credentials: secrets.credentials,
            only: args.only,
            limit: args.limit,
        },
    )
    .await?;

    let clock = Arc::new(SystemClock);
    let source = ProwlarrSource::new(Artifact::pinned(), db.clone(), config.clone(), clock);
    let file = source.deliver(&|_, _| {}).await?;
    let engine = source.load(&file).await?;
    let contestants = Contestants {
        prowlarr: Arc::new(Prowlarr(Arc::new(oracle))),
        builtin: Arc::new(Builtin {
            db: db.clone(),
            config: config.clone(),
        }),
        prowlarr_based: Arc::new(ProwlarrBased { db, config, engine }),
    };

    eprintln!("{} definitions", corpus.definitions.len());
    let (rows, downloads) = run(&corpus, &contestants, redactor, progress).await;
    let results = Results {
        run: RunInfo {
            date: started.date_naive(),
            mydia_commit,
            prowlarr_version: PINNED_VERSION.to_owned(),
            definitions_commit: corpus.commit,
            limited,
        },
        metrics: compute(&rows, &downloads),
        rows,
        downloads,
        skipped: corpus.skipped,
    };
    report::write(&out, &results)?;
    println!("{}", out.join("report.md").display());
    if args.write_support {
        let path = Path::new(HERE).join(SUPPORT_FILE);
        write_support(&path, &results.run, &results.metrics)
            .context("the badges were not updated")?;
        println!("{}", path.display());
    }
    Ok(())
}

fn progress(row: &Row) {
    let found = Engine::ALL.map(|engine| match &row.outcome(engine).result {
        Ok(releases) => releases.len().to_string(),
        Err(failure) => failure.kind.clone(),
    });
    eprintln!("{} {}: {}", row.id, row.query, found.join(" / "));
}

async fn database(dir: &Path) -> anyhow::Result<Db> {
    let db = connect(&DbConfig {
        url: format!("sqlite://{}", dir.join("bench.db").display()),
        pool_size: 5,
    })
    .await?;
    migrate(&db, Vec::new()).await?;
    Ok(db)
}

/// Mydia's defaults, whatever this shell or folder configures, except for an
/// engine file built by hand. The downloaded one stays in the cache.
async fn config(cache: &Path, db: &Db) -> anyhow::Result<ConfigHandle> {
    let mut env = HashMap::from([(
        "MYDIA_DATA_DIR".to_owned(),
        cache
            .to_str()
            .context("the cache's path is not UTF-8")?
            .to_owned(),
    )]);
    let own = "CARDIGANN_ENGINE_PATH";
    env.extend(std::env::var(own).ok().map(|path| (own.to_owned(), path)));
    let options = LoadOptions {
        config_file: PathBuf::from("/nonexistent/config.yml"),
        env,
    };
    Ok(ConfigHandle::new(load(&options, db).await?, options))
}

/// The commit this checkout is at, and whether anything changed since.
fn mydia_commit() -> String {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(HERE)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    match git(&["status", "--porcelain"]).as_deref() {
        Some("") => commit,
        _ => format!("{commit} with changes"),
    }
}
