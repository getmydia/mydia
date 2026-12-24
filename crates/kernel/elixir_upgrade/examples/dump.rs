//! Prints the normalised content of a database Elixir upgraded, for
//! `scripts/elixir-upgrade/fixtures.py`.
//!
//! Usage: `dump <start.sql> <database url>`, where `start.sql` is the text the
//! database had before it was upgraded.
#![allow(
    clippy::print_stdout,
    reason = "a command line tool: its output is the result"
)]

#[path = "../tests/support/mod.rs"]
mod support;

use mydia_db::{DbConfig, connect};
use support::dump::{KnownIds, dump};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(start), Some(url)) = (args.next(), args.next()) else {
        return Err("usage: dump <start.sql> <database url>".into());
    };
    let known = KnownIds::in_sql(&std::fs::read_to_string(start)?);
    let db = connect(&DbConfig { url, pool_size: 1 }).await?;
    println!("{}", dump(&db, &known, true).await);
    Ok(())
}
