//! `MetadataRelay.SubDL.FileId`: a `SubDL` archive path as the opaque `id` the
//! subtitle contract carries.
//!
//! `SubDL` has no stable file id, only an archive path such as
//! `/subtitle/3602674-8520054.zip`, so the path itself (query string dropped)
//! is the id, base64url without padding. Decoding is a trust boundary: only a
//! path of the exact shape `/subtitle/<name>.zip`, with no slash in the name,
//! is accepted, so the download route never fetches an arbitrary URL.

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD};
use mydia_core::error::{Classify, ErrorKind};

/// `{:error, :invalid_file_id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid file id")]
pub struct InvalidFileId;

impl Classify for InvalidFileId {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Invalid
    }
}

/// `Base.url_decode64(id, padding: false)`: input without padding, or with
/// complete padding (`YQ==`, not `YQ=`); unused trailing bits are ignored.
const UNPADDED: GeneralPurpose = decoder(DecodePaddingMode::RequireNone);
const PADDED: GeneralPurpose = decoder(DecodePaddingMode::RequireCanonical);

const fn decoder(padding: DecodePaddingMode) -> GeneralPurpose {
    GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(padding)
            .with_decode_allow_trailing_bits(true),
    )
}

fn url_decode64(id: &[u8]) -> Option<Vec<u8>> {
    let engine = if id.contains(&b'=') { PADDED } else { UNPADDED };
    engine.decode(id).ok()
}

/// `FileId.encode/1`: drops the query string (`SubDL` appends the search's
/// `api_key` to every result url, and this is the one place that keeps it out
/// of responses), then base64url without padding.
pub fn encode(url: &str) -> String {
    let path = url.split('?').next().unwrap_or("");
    URL_SAFE_NO_PAD.encode(path.as_bytes())
}

/// `FileId.decode/1`: the archive path, if `id` decodes to
/// `\A/subtitle/[A-Za-z0-9._-]+\.zip\z`.
pub fn decode(id: &[u8]) -> Result<String, InvalidFileId> {
    let path = url_decode64(id).ok_or(InvalidFileId)?;
    if !is_archive_path(&path) {
        return Err(InvalidFileId);
    }
    String::from_utf8(path).map_err(|_| InvalidFileId)
}

fn is_archive_path(path: &[u8]) -> bool {
    let Some(name) = path
        .strip_prefix(b"/subtitle/")
        .and_then(|rest| rest.strip_suffix(b".zip"))
    else {
        return false;
    };
    !name.is_empty()
        && name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Base.url_decode64(s, padding: false)` at the pin, per input.
    #[test]
    fn decoder_matches_elixir_base_url_decode64_without_padding() {
        let cases: &[(&str, Option<&[u8]>)] = &[
            ("YQ", Some(b"a")),
            ("YQ==", Some(b"a")),
            ("YR", Some(b"a")),
            ("YQ=", None),
            ("Y", None),
            ("", Some(b"")),
            ("YWJj", Some(b"abc")),
            ("a+b/", None),
            ("a-b_", Some(&[107, 230, 255])),
            ("YQ\n", None),
        ];
        for (input, expected) in cases {
            let got = url_decode64(input.as_bytes());
            assert_eq!(got.as_deref(), *expected, "input {input:?}");
        }
    }
}
