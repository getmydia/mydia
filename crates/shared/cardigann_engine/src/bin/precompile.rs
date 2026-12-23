//! Compiles the Cardigann guest for every platform the server runs on.
//!
//! The server only loads files made here: compiling the guest at run time
//! would take a small server tens of seconds and over a gigabyte of memory.

#![allow(clippy::print_stdout, reason = "command-line tool")]

use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use mydia_cardigann_engine::{CONFIG_VERSION, config};
use sha2::{Digest, Sha256};
use wasmtime::Engine;

/// Asset platform name and target triple.
const PLATFORMS: [(&str, &str); 4] = [
    ("linux-x86_64", "x86_64-unknown-linux-gnu"),
    ("linux-aarch64", "aarch64-unknown-linux-gnu"),
    ("macos-aarch64", "aarch64-apple-darwin"),
    ("windows-x86_64", "x86_64-pc-windows-msvc"),
];

const CARGO_LOCK: &str = include_str!("../../../../../Cargo.lock");

const USAGE: &str = "usage: precompile --wasm <file> --guest-hash <16 hex digits> --out <dir>";

struct Args {
    wasm: PathBuf,
    guest_hash: String,
    out: PathBuf,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args(std::env::args().skip(1))?;
    let wasm = fs::read(&args.wasm)?;
    let wasmtime = locked_wasmtime_version().ok_or("Cargo.lock names no wasmtime version")?;
    let hash = &args.guest_hash;
    fs::create_dir_all(&args.out)?;

    let mut pin = format!(
        "guest = \"{hash}\"\nwasmtime = \"{wasmtime}\"\nconfig = {CONFIG_VERSION}\n\n\
         # SHA-256 of each uncompressed .cwasm\n[sha256]\n"
    );
    for (platform, triple) in PLATFORMS {
        let engine = Engine::new(&config(Some(triple))?)?;
        let compiled = engine.precompile_component(&wasm)?;
        let name = format!("cardigann-{hash}-wasmtime{wasmtime}-cfg{CONFIG_VERSION}-{platform}");

        let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
        gzip.write_all(&compiled)?;
        let compressed = gzip.finish()?;
        fs::write(args.out.join(format!("{name}.cwasm.gz")), &compressed)?;

        write!(pin, "{platform} = \"")?;
        for byte in Sha256::digest(&compiled) {
            write!(pin, "{byte:02x}")?;
        }
        pin.push_str("\"\n");
        println!(
            "{name}: {} bytes, {} compressed",
            compiled.len(),
            compressed.len()
        );
    }
    fs::write(args.out.join("ARTIFACT.toml"), pin)?;
    Ok(())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let (mut wasm, mut guest_hash, mut out) = (None, None, None);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match flag.as_str() {
            "--wasm" => wasm = Some(value.into()),
            "--guest-hash" => guest_hash = Some(value),
            "--out" => out = Some(value.into()),
            _ => return Err(format!("unknown option {flag}\n{USAGE}")),
        }
    }
    let guest_hash = guest_hash.ok_or(USAGE)?;
    // It becomes part of file names and of the TOML written above.
    if guest_hash.len() != 16 || !guest_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(USAGE.to_owned());
    }
    Ok(Args {
        wasm: wasm.ok_or(USAGE)?,
        guest_hash,
        out: out.ok_or(USAGE)?,
    })
}

/// The wasmtime version this binary was built with: compiled files load only
/// into exactly that version, and wasmtime exports no version constant.
fn locked_wasmtime_version() -> Option<&'static str> {
    let mut lines = CARGO_LOCK.lines();
    lines.find(|line| *line == "name = \"wasmtime\"")?;
    lines
        .next()?
        .strip_prefix("version = \"")?
        .strip_suffix('"')
}
