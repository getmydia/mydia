//! The command line.

use std::path::PathBuf;

use clap::Parser;
use percent_encoding::percent_decode_str;
use url::Url;

/// Compares both library indexer engines with a real Prowlarr.
#[derive(Debug, Parser)]
#[command(name = "cardigann-bench")]
pub struct Args {
    /// Run only these definitions.
    #[arg(long, value_name = "ID,ID", value_delimiter = ',')]
    pub only: Option<Vec<String>>,
    /// Run the first N definitions that can run, in id order.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// The commit of Prowlarr/Indexers. Its newest one by default.
    #[arg(long, value_name = "SHA")]
    pub commit: Option<String>,
    /// YAML or JSON with the settings of private trackers, by definition id.
    #[arg(long, value_name = "FILE")]
    pub credentials: Option<PathBuf>,
    #[arg(long, value_name = "URL", default_value = "http://127.0.0.1:9696")]
    pub prowlarr_url: String,
    /// Read from `$PROWLARR_API_KEY`, then from `bench/cardigann/data/config.xml`
    /// by default.
    #[arg(long, value_name = "KEY")]
    pub prowlarr_api_key: Option<String>,
    /// Where the report goes. A new folder in
    /// `~/.cache/mydia-cardigann-bench/out` by default.
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
    /// Update the file that the badges on the Indexers page are drawn from.
    /// Takes a full run.
    #[arg(long, conflicts_with_all = ["only", "limit"])]
    pub write_support: bool,
}

/// Prowlarr's API key, from its `config.xml`.
#[must_use]
pub fn api_key_in(config_xml: &str) -> Option<String> {
    let (_, rest) = config_xml.split_once("<ApiKey>")?;
    let (key, _) = rest.split_once("</ApiKey>")?;
    Some(key.trim().to_owned()).filter(|key| !key.is_empty())
}

/// The password in an address such as `http://user:password@host`.
#[must_use]
pub fn password_in(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let password = percent_decode_str(url.password()?).decode_utf8_lossy();
    Some(password.into_owned())
}
