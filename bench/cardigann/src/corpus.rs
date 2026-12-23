//! The definitions a run covers, at one commit, and what to search on each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use mydia_indexers::definitions::{DEFINITIONS_PATH, GITHUB_REPO, USER_AGENT};
use mydia_net::{Client, RawRequest};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Yaml;
use tokio::task::JoinSet;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Definitions downloaded at the same time.
const PARALLEL: usize = 8;

/// A search that no title is needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Query {
    pub label: &'static str,
    pub term: &'static str,
}

pub type Settings = BTreeMap<String, String>;

#[derive(Debug, Clone)]
pub struct Definition {
    pub id: String,
    pub name: String,
    pub yaml: String,
    /// `public`, `semi-private` or `private`.
    pub kind: String,
    /// It asks for a wait between requests.
    pub delayed: bool,
    pub queries: [Query; 2],
    pub settings: Settings,
}

/// A definition the run leaves out, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Corpus {
    pub commit: String,
    pub definitions: Vec<Definition>,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Clone, Default)]
pub struct CorpusOptions {
    /// A commit or branch. The head of `master` when `None`.
    pub commit: Option<String>,
    pub cache_dir: PathBuf,
    pub credentials: BTreeMap<String, Settings>,
    pub only: Option<Vec<String>>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct File {
    name: String,
    download_url: String,
}

impl File {
    fn id(&self) -> &str {
        self.name.trim_end_matches(".yml")
    }
}

/// The definitions of Prowlarr/Indexers, in id order. A private one is left out
/// unless `credentials` has an entry for it.
pub async fn load(net: &Client, api_base: &str, opts: &CorpusOptions) -> anyhow::Result<Corpus> {
    let repo = format!("{api_base}/repos/{GITHUB_REPO}");
    let commit = resolve(net, &repo, opts.commit.as_deref().unwrap_or("master")).await?;
    let dir = opts.cache_dir.join(&commit);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut files = listing(net, &repo, &commit, &dir).await?;
    files.sort_by(|a, b| a.id().cmp(b.id()));
    if let Some(only) = &opts.only {
        if let Some(id) = only
            .iter()
            .find(|id| !files.iter().any(|file| file.id() == *id))
        {
            bail!("there is no definition {id} at {commit}");
        }
        files.retain(|file| only.iter().any(|id| id == file.id()));
    }

    let limit = opts.limit.unwrap_or(usize::MAX);
    let mut corpus = Corpus {
        commit,
        definitions: Vec::new(),
        skipped: Vec::new(),
    };
    for files in files.chunks(PARALLEL) {
        for (id, yaml) in fetch_all(net, files, &dir).await? {
            let definition = yaml.and_then(|yaml| read_definition(&id, yaml, &opts.credentials));
            match definition {
                Ok(definition) => corpus.definitions.push(definition),
                Err(reason) => corpus.skipped.push(Skipped { id, reason }),
            }
        }
        if corpus.definitions.len() >= limit {
            corpus.definitions.truncate(limit);
            break;
        }
    }
    Ok(corpus)
}

async fn resolve(net: &Client, repo: &str, name: &str) -> anyhow::Result<String> {
    let is_commit = |text: &str| text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit());
    if is_commit(name) {
        return Ok(name.to_owned());
    }
    let body = get(net, &format!("{repo}/commits/{name}"))
        .await
        .map_err(|error| anyhow!("asking GitHub for the commit of {name}: {error}"))?;
    let body: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    body["sha"]
        .as_str()
        .filter(|sha| is_commit(sha))
        .map(str::to_owned)
        .with_context(|| format!("GitHub names no commit for {name}"))
}

async fn listing(net: &Client, repo: &str, commit: &str, dir: &Path) -> anyhow::Result<Vec<File>> {
    let path = dir.join("_listing.json");
    let cached = std::fs::read_to_string(&path).ok();
    if let Some(files) = cached.and_then(|text| serde_json::from_str(&text).ok()) {
        return Ok(files);
    }
    let url = format!("{repo}/contents/{DEFINITIONS_PATH}?ref={commit}");
    let body = get(net, &url)
        .await
        .map_err(|error| anyhow!("asking GitHub for the definitions: {error}"))?;
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&body).context("reading GitHub's list of definitions")?;
    let files: Vec<File> = entries
        .into_iter()
        .filter(|entry| entry["type"] == "file")
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .filter(|file: &File| {
            Path::new(&file.name)
                .extension()
                .is_some_and(|ext| ext == "yml")
                && !file.name.contains(['/', '\\'])
        })
        .collect();
    write_whole(&path, &serde_json::to_string(&files)?)?;
    Ok(files)
}

/// Each file's definition or why it is missing, in the order given.
async fn fetch_all(
    net: &Client,
    files: &[File],
    dir: &Path,
) -> anyhow::Result<Vec<(String, Result<String, String>)>> {
    let mut downloads = JoinSet::new();
    for (index, file) in files.iter().cloned().enumerate() {
        let (net, path) = (net.clone(), dir.join(&file.name));
        downloads.spawn(async move {
            let id = file.id().to_owned();
            if let Ok(yaml) = std::fs::read_to_string(&path) {
                return Ok((index, id, Ok(yaml)));
            }
            let yaml = get(&net, &file.download_url)
                .await
                .map_err(|error| format!("not downloaded: {error}"));
            if let Ok(yaml) = &yaml {
                write_whole(&path, yaml)?;
            }
            anyhow::Ok((index, id, yaml))
        });
    }
    let mut fetched = downloads
        .join_all()
        .await
        .into_iter()
        .collect::<anyhow::Result<Vec<_>>>()?;
    fetched.sort_by_key(|(index, ..)| *index);
    Ok(fetched
        .into_iter()
        .map(|(_, id, yaml)| (id, yaml))
        .collect())
}

/// Through a temporary file, so that an interrupted run leaves no half of a
/// file in the cache.
fn write_whole(path: &Path, text: &str) -> anyhow::Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text)
        .and_then(|()| std::fs::rename(&partial, path))
        .with_context(|| format!("writing {}", path.display()))
}

async fn get(net: &Client, url: &str) -> Result<String, String> {
    let request = RawRequest::get(url, TIMEOUT).header("user-agent", USER_AGENT);
    let reply = net.raw(request).await.map_err(|error| error.to_string())?;
    if reply.status != 200 {
        return Err(format!("HTTP {}", reply.status));
    }
    String::from_utf8(reply.body).map_err(|_| "not UTF-8".to_owned())
}

fn read_definition(
    file_id: &str,
    yaml: String,
    credentials: &BTreeMap<String, Settings>,
) -> Result<Definition, String> {
    let doc: Yaml = serde_yaml::from_str(&yaml).map_err(|_| "not readable as YAML".to_owned())?;
    let text = |key: &str| doc.get(key).and_then(scalar);
    let id = text("id").unwrap_or_else(|| file_id.to_owned());
    let kind = text("type").unwrap_or_else(|| "public".to_owned());
    let settings = credentials.get(&id).or_else(|| credentials.get(file_id));
    if kind != "public" && settings.is_none() {
        return Err(format!("{kind}, and no credentials given"));
    }
    let has_mode = |mode: &str| {
        doc.get("caps")
            .and_then(|caps| caps.get("modes"))
            .is_some_and(|modes| modes.get(mode).is_some())
    };
    let (label, term) = if has_mode("movie-search") {
        ("movie", "1080p")
    } else if has_mode("tv-search") {
        ("tv", "S01E01")
    } else {
        ("generic", "2024")
    };
    let delay = text("requestDelay").or_else(|| text("requestdelay"));
    Ok(Definition {
        name: text("name").unwrap_or_else(|| id.clone()),
        delayed: delay
            .and_then(|delay| delay.parse::<f64>().ok())
            .is_some_and(|seconds| seconds > 0.0),
        queries: [
            Query { label, term },
            Query {
                label: "rss",
                term: "",
            },
        ],
        settings: settings.cloned().unwrap_or_default(),
        id,
        yaml,
        kind,
    })
}

/// Settings per definition id, from YAML or JSON. An error does not quote the
/// text, which holds passwords.
pub fn parse_credentials(text: &str) -> anyhow::Result<BTreeMap<String, Settings>> {
    let refused = || {
        anyhow!(
            "the credentials file must map each definition id to its settings, each a text or number"
        )
    };
    let raw: BTreeMap<String, BTreeMap<String, Yaml>> =
        serde_yaml::from_str(text).map_err(|_| refused())?;
    raw.into_iter()
        .map(|(id, settings)| {
            let settings = settings
                .into_iter()
                .map(|(name, value)| Some((name, scalar(&value)?)))
                .collect::<Option<Settings>>()
                .ok_or_else(refused)?;
            Ok((id, settings))
        })
        .collect()
}

fn scalar(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) => Some(text.clone()),
        Yaml::Number(number) => Some(number.to_string()),
        Yaml::Bool(switch) => Some(switch.to_string()),
        _ => None,
    }
}
