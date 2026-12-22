//! `Mydia.Library.Hdr`: a file's HDR facts as a base plus the Dolby Vision
//! record, built from ffprobe's video stream and optional frame side data.

use serde_json::Value;

/// The display-compatible base layer, stored in `media_files.hdr_format`
/// as Elixir's `Ecto.Enum` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrBase {
    Hdr10,
    Hdr10Plus,
    Hlg,
}

impl HdrBase {
    /// The stored enum text: `hdr10`, `hdr10_plus` or `hlg`.
    pub fn as_str(self) -> &'static str {
        match self {
            HdrBase::Hdr10 => "hdr10",
            HdrBase::Hdr10Plus => "hdr10_plus",
            HdrBase::Hlg => "hlg",
        }
    }
}

/// `%Hdr{base, dv_profile, bl_compat_id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hdr {
    pub base: Option<HdrBase>,
    pub dv_profile: Option<i64>,
    pub bl_compat_id: Option<i64>,
}

impl Hdr {
    /// `Hdr.from_ffprobe/2`: the transfer function gives the base, a DOVI
    /// record's compatibility id overrides it, and frame side data can
    /// promote a plain HDR10 base to HDR10+.
    pub fn from_ffprobe(video_stream: &Value, frame_side_data: &[Value]) -> Hdr {
        if !video_stream.is_object() {
            return Hdr::default();
        }
        let dovi = dovi_record(video_stream);
        let dv_profile = dovi.and_then(|d| to_int(d.get("dv_profile")));
        let bl_compat_id = dovi.and_then(|d| to_int(d.get("dv_bl_signal_compatibility_id")));
        let base = dv_base(transfer_base(video_stream), dv_profile, bl_compat_id);
        let base = match (base, dv_profile) {
            (Some(HdrBase::Hdr10), None) if hdr10_plus(frame_side_data) => Some(HdrBase::Hdr10Plus),
            (base, _) => base,
        };
        Hdr {
            base,
            dv_profile,
            bl_compat_id,
        }
    }

    /// `Hdr.needs_frame_probe?/1`: only a plain HDR10 result can still
    /// become HDR10+.
    pub fn needs_frame_probe(&self) -> bool {
        self.base == Some(HdrBase::Hdr10) && self.dv_profile.is_none()
    }
}

/// `Hdr.hdr10_plus?/1`: a case-insensitive substring test on each entry's
/// `side_data_type`.
pub fn hdr10_plus(side_data: &[Value]) -> bool {
    side_data.iter().any(|entry| {
        let label = match entry.get("side_data_type") {
            Some(Value::String(s)) => s.to_lowercase(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string().to_lowercase(),
        };
        label.contains("hdr10+") || label.contains("smpte2094-40")
    })
}

fn dovi_record(stream: &Value) -> Option<&Value> {
    match stream.get("side_data_list") {
        Some(Value::Array(list)) => list.iter().find(|d| d.get("dv_profile").is_some()),
        Some(single @ Value::Object(_)) => single.get("dv_profile").map(|_| single),
        _ => None,
    }
}

fn transfer_base(stream: &Value) -> Option<HdrBase> {
    match stream.get("color_transfer").and_then(Value::as_str) {
        Some("smpte2084") => Some(HdrBase::Hdr10),
        Some("arib-std-b67") => Some(HdrBase::Hlg),
        _ => None,
    }
}

fn dv_base(transfer: Option<HdrBase>, dv: Option<i64>, bl: Option<i64>) -> Option<HdrBase> {
    match (dv, bl) {
        (Some(5), _) | (Some(_), Some(0 | 2)) => None,
        (Some(_), Some(1)) => Some(HdrBase::Hdr10),
        (Some(_), Some(4)) => Some(HdrBase::Hlg),
        _ => transfer,
    }
}

/// Elixir's `to_int/1`: an integer, or the leading integer of a string.
pub(crate) fn to_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => leading_int(s),
        _ => None,
    }
}

/// `Integer.parse/1`'s accepted prefix: an optional sign and digits.
pub(crate) fn leading_int(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start_digits = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == start_digits {
        return None;
    }
    s[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transfer_gives_the_base() {
        assert_eq!(
            Hdr::from_ffprobe(&json!({"color_transfer": "smpte2084"}), &[]).base,
            Some(HdrBase::Hdr10)
        );
        assert_eq!(
            Hdr::from_ffprobe(&json!({"color_transfer": "arib-std-b67"}), &[]).base,
            Some(HdrBase::Hlg)
        );
        assert_eq!(
            Hdr::from_ffprobe(
                &json!({"color_transfer": "bt709", "color_primaries": "bt2020"}),
                &[]
            ),
            Hdr::default()
        );
    }

    #[test]
    fn dolby_vision_overrides_the_base() {
        let dv = |profile: i64, compat: i64, transfer: &str| {
            Hdr::from_ffprobe(
                &json!({"color_transfer": transfer, "side_data_list": [
                    {"side_data_type": "DOVI configuration record", "dv_profile": profile,
                     "dv_bl_signal_compatibility_id": compat}]}),
                &[],
            )
        };
        let p81 = dv(8, 1, "smpte2084");
        assert_eq!(
            (p81.base, p81.dv_profile, p81.bl_compat_id),
            (Some(HdrBase::Hdr10), Some(8), Some(1))
        );
        assert_eq!(dv(8, 4, "bt709").base, Some(HdrBase::Hlg));
        assert_eq!(dv(5, 0, "smpte2084").base, None);
        assert_eq!(dv(7, 2, "smpte2084").base, None);
        assert_eq!(dv(8, 9, "smpte2084").base, Some(HdrBase::Hdr10));
        assert!(!dv(8, 1, "smpte2084").needs_frame_probe());
    }

    #[test]
    fn frame_side_data_promotes_hdr10() {
        let stream = json!({"color_transfer": "smpte2084"});
        assert!(Hdr::from_ffprobe(&stream, &[]).needs_frame_probe());
        let side = [json!({"side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)"})];
        assert_eq!(
            Hdr::from_ffprobe(&stream, &side).base,
            Some(HdrBase::Hdr10Plus)
        );
        assert!(!hdr10_plus(&[
            json!({"side_data_type": "Mastering display metadata"})
        ]));
    }

    #[test]
    fn string_ints_parse_like_integer_parse() {
        assert_eq!(leading_int("8abc"), Some(8));
        assert_eq!(leading_int("-3"), Some(-3));
        assert_eq!(leading_int("x"), None);
    }
}
