//! Installs the baseline schema into a database, for entity generation:
//! `cargo run -p mydia-db --example install-baseline -- <database url>`.
#![allow(clippy::print_stdout, reason = "command-line tool")]

use mydia_db::{DbConfig, connect, migrate};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::args()
        .nth(1)
        .ok_or("usage: install-baseline <database url>")?;
    let db = connect(&DbConfig { url, pool_size: 1 }).await?;
    let outcome = migrate(&db, vec![]).await?;
    println!("{outcome:?}");
    Ok(())
}
