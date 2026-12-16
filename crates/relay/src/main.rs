//! `mydia-relay`: loads the configuration and exits (HTTP arrives in a later task).

#![allow(
    clippy::print_stderr,
    reason = "the binary reports a bad configuration on stderr"
)]

use mydia_relay::config::Config;

fn main() {
    if let Err(error) = Config::from_env(|name| std::env::var(name).ok()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
