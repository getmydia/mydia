#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdrBase {
    Hdr10,
    Hdr10Plus,
    Hlg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseHdr {
    DolbyVision,
    Base(HdrBase),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hdr {
    pub base: Option<HdrBase>,
    pub dv_profile: Option<i32>,
    pub bl_compat_id: Option<i32>,
}

pub fn from_release_token(token: &str) -> ReleaseHdr {
    let cleaned: String = token
        .to_lowercase()
        .chars()
        .filter(|ch| {
            !matches!(
                ch,
                '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '.' | '_' | '-'
            )
        })
        .collect();
    match cleaned.as_str() {
        "dv" | "dovi" | "dolbyvision" => ReleaseHdr::DolbyVision,
        "hdr10+" | "hdr10plus" => ReleaseHdr::Base(HdrBase::Hdr10Plus),
        "hdr10" | "hdr" => ReleaseHdr::Base(HdrBase::Hdr10),
        "hlg" => ReleaseHdr::Base(HdrBase::Hlg),
        _ => ReleaseHdr::Unknown,
    }
}

impl Hdr {
    pub fn dolby_vision(&self) -> bool {
        self.dv_profile.is_some()
    }

    pub fn profile_tokens(&self) -> Vec<String> {
        let mut tokens = Vec::new();
        if self.dolby_vision() {
            tokens.push("dolby_vision".to_string());
        }
        match self.base {
            Some(HdrBase::Hdr10Plus) => {
                tokens.push("hdr10+".to_string());
                tokens.push("hdr10".to_string());
            }
            Some(HdrBase::Hdr10) => tokens.push("hdr10".to_string()),
            Some(HdrBase::Hlg) => tokens.push("hlg".to_string()),
            None => {}
        }
        tokens
    }

    pub fn display(&self) -> Option<String> {
        if self.dolby_vision() {
            Some("Dolby Vision".to_string())
        } else {
            match self.base {
                Some(HdrBase::Hdr10Plus) => Some("HDR10+".to_string()),
                Some(HdrBase::Hdr10) => Some("HDR10".to_string()),
                Some(HdrBase::Hlg) => Some("HLG".to_string()),
                None => None,
            }
        }
    }

    pub fn sdr(&self) -> bool {
        self.profile_tokens().is_empty()
    }
}

pub fn display(hdr: &Hdr) -> Option<String> {
    hdr.display()
}

pub fn display_for(base: Option<HdrBase>, dolby_vision: bool) -> Option<String> {
    Hdr {
        base,
        dv_profile: dolby_vision.then_some(8),
        bl_compat_id: None,
    }
    .display()
}

pub fn bases() -> [HdrBase; 3] {
    [HdrBase::Hdr10, HdrBase::Hdr10Plus, HdrBase::Hlg]
}

pub fn profile_format_strings() -> [&'static str; 4] {
    ["dolby_vision", "hdr10+", "hdr10", "hlg"]
}
