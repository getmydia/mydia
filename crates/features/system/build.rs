//! Bundles `priv/changelog/<version>.md` at compile time, sorted newest first.
#![allow(clippy::print_stdout, reason = "build script cargo directives")]

use std::cmp::Ordering;
use std::env;
use std::error::Error;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Eq, PartialEq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

fn parse_semver(input: &str) -> Option<SemVer> {
    let without_build = input.split_once('+').map_or(input, |(head, _)| head);
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_owned())),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(pa), Some(pb)) => compare_pre(pa, pb),
            },
            ord => ord,
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = std::process::Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map_or_else(
            || "rustc unknown".to_owned(),
            |text| {
                let mut words = text.split_whitespace();
                format!(
                    "{} {}",
                    words.next().unwrap_or("rustc"),
                    words.next().unwrap_or("unknown")
                )
            },
        );
    println!("cargo:rustc-env=MYDIA_RUSTC_VERSION={version}");
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let changelog_dir = manifest_dir.join("priv").join("changelog");
    println!("cargo:rerun-if-changed={}", changelog_dir.display());

    let mut items: Vec<(SemVer, String, String)> = Vec::new();
    if changelog_dir.is_dir() {
        for entry in fs::read_dir(&changelog_dir)? {
            let entry = entry?;
            let path: PathBuf = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            let version_string = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            let semver = parse_semver(&version_string).ok_or_else(|| {
                format!(
                    "Invalid changelog filename: {} (must be bare semver without v prefix)",
                    path.display()
                )
            })?;
            let markdown = fs::read_to_string(&path)?;
            items.push((semver, version_string, markdown));
        }
    }

    items.sort_by(|a, b| b.0.cmp(&a.0));

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let dest = Path::new(&out_dir).join("changelog_entries.rs");
    let mut out = fs::File::create(&dest)?;
    writeln!(out, "pub static BUNDLED: &[(&str, &str)] = &[")?;
    for (_, version, markdown) in &items {
        writeln!(out, "    ({version:?}, {markdown:?}),")?;
    }
    writeln!(out, "];")?;
    Ok(())
}
