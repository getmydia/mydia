//! Single-byte charset conversion between UTF-8 and the `encoding:` a
//! Cardigann definition declares (`Mydia.Indexers.Cardigann.Charset`).

use encoding_rs::{
    Encoding, ISO_8859_2, WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1255,
    WINDOWS_1256,
};

fn encoding_for(encoding: &str) -> Option<&'static Encoding> {
    let normalized = encoding.to_uppercase().replace(['-', '_'], "");
    match normalized.as_str() {
        "ISO88591" | "LATIN1" => Some(WINDOWS_1252),
        "ISO88592" => Some(ISO_8859_2),
        "TIS620" | "ISO885911" => Some(WINDOWS_874),
        "WINDOWS874" => Some(WINDOWS_874),
        "WINDOWS1250" => Some(WINDOWS_1250),
        "WINDOWS1251" => Some(WINDOWS_1251),
        "WINDOWS1252" | "CP1252" => Some(WINDOWS_1252),
        "WINDOWS1255" => Some(WINDOWS_1255),
        "WINDOWS1256" => Some(WINDOWS_1256),
        _ => None,
    }
}

/// Decode `bytes` from `encoding` to UTF-8. UTF-8, missing and unsupported
/// encodings pass through as lossy UTF-8 (`Charset.decode/2`).
#[must_use]
pub fn decode(bytes: &[u8], encoding: &str) -> String {
    match encoding_for(encoding) {
        Some(encoding) => encoding.decode_without_bom_handling(bytes).0.into_owned(),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Encode a UTF-8 `value` into `encoding` (`Charset.encode/2`). UTF-8, missing
/// and unsupported encodings, and a value with a character the charset cannot
/// represent, return the UTF-8 bytes unchanged.
#[must_use]
pub fn encode(value: &str, encoding: &str) -> Vec<u8> {
    let Some(encoding) = encoding_for(encoding) else {
        return value.as_bytes().to_vec();
    };
    let (bytes, _, had_errors) = encoding.encode(value);
    if had_errors {
        value.as_bytes().to_vec()
    } else {
        bytes.into_owned()
    }
}
