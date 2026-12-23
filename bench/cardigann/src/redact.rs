//! Keeps passwords and keys out of everything the benchmark writes.

use std::io::{self, Write};
use std::panic::PanicHookInfo;

use crate::metrics::Failure;

/// The most characters of an error that a report quotes.
const DETAIL_LIMIT: usize = 300;
const REMOVED: &str = "[removed]";

#[derive(Clone, Default)]
pub struct Redactor {
    /// Longest first, so that no secret leaves the rest of a longer one behind.
    secrets: Vec<String>,
}

impl Redactor {
    /// Empty values and switches (`true`, `false`) are no secrets.
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<String> = secrets
            .into_iter()
            .filter(|secret| !matches!(secret.as_str(), "" | "true" | "false"))
            .collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        Self { secrets }
    }

    /// `text` without the secrets, also where a URL or JSON encodes them.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(next) = rest.chars().next() {
            let found = self
                .secrets
                .iter()
                .find_map(|secret| encoded_len(rest.as_bytes(), secret.as_bytes()));
            if let Some(len) = found {
                out.push_str(REMOVED);
                rest = rest.get(len..).unwrap_or_default();
            } else {
                out.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
        out
    }

    /// What a panic hook may print.
    #[must_use]
    pub fn panic(&self, info: &PanicHookInfo<'_>) -> String {
        self.clean(&info.to_string())
    }

    /// The failure with its detail cleaned, and only then cut.
    #[must_use]
    pub fn failure(&self, failure: Failure) -> Failure {
        let detail = self.clean(&failure.detail);
        Failure {
            detail: detail.chars().take(DETAIL_LIMIT).collect(),
            ..failure
        }
    }
}

impl Redactor {
    /// Cleans whatever is written to `out`, a line or more at a time.
    pub fn writer<W: Write>(&self, out: W) -> Cleaned<'_, W> {
        Cleaned {
            redactor: self,
            out,
        }
    }
}

pub struct Cleaned<'a, W> {
    redactor: &'a Redactor,
    out: W,
}

impl<W: Write> Write for Cleaned<'_, W> {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        let clean = self.redactor.clean(&String::from_utf8_lossy(text));
        self.out.write_all(clean.as_bytes())?;
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// How many bytes `secret` takes at the start of `text`, each of its bytes
/// plain, percent-encoded or escaped with a backslash.
fn encoded_len(text: &[u8], secret: &[u8]) -> Option<usize> {
    let Some((&byte, secret)) = secret.split_first() else {
        return Some(0);
    };
    let escaped = matches!(byte, b'"' | b'\\' | b'/') && text.starts_with(&[b'\\', byte]);
    let percent = text.first() == Some(&b'%')
        && text
            .get(1..3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            == Some(byte);
    let plain = text.first() == Some(&byte) || (byte == b' ' && text.first() == Some(&b'+'));
    [(escaped, 2), (percent, 3), (plain, 1)]
        .into_iter()
        .filter(|(fits, _)| *fits)
        .find_map(|(_, len)| Some(len + encoded_len(text.get(len..)?, secret)?))
}
