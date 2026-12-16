//! Settings the `streaming` slice owns. Defaults are Elixir's
//! (`Mydia.Config.Schema` `streaming` embed, envs from `Mydia.Config.Loader`);
//! labels are the Elixir msgids (`AdminSettingsLive.Labels`, or the language
//! rows of `AdminSettingsLive.LanguageComponents`). A key Elixir has no label
//! for is labelled with the key itself, as `Labels.label/1` falls back.

use mydia_config::{SettingDef, SettingKind};

/// Ceiling on a transcode's output height; unset (Elixir's default) means
/// none.
pub const MAX_TRANSCODE_HEIGHT: SettingDef = SettingDef::new(
    "streaming.max_transcode_height",
    "streaming",
    "Max Transcode Height",
    SettingKind::Int,
)
.env(&["MAX_TRANSCODE_HEIGHT"])
.placeholder("no limit");

/// Which audio language a playback picks, most preferred first. `original`
/// resolves per item to its original language.
pub const AUDIO_LANGUAGE: SettingDef = SettingDef::new(
    "streaming.audio_language",
    "streaming",
    "Playback audio",
    SettingKind::List,
)
.env(&["AUDIO_LANGUAGE"])
.default("original,en");

/// Honour the container's default-track flag ahead of `audio_language`.
pub const PREFER_DEFAULT_AUDIO_TRACK: SettingDef = SettingDef::new(
    "streaming.prefer_default_audio_track",
    "streaming",
    "Use the file's default track",
    SettingKind::Bool,
)
.env(&["PREFER_DEFAULT_AUDIO_TRACK"])
.default("false");

/// Which subtitle language to switch on for a show nobody has chosen one
/// for. Empty: no automatic subtitle.
pub const SUBTITLE_LANGUAGE: SettingDef = SettingDef::new(
    "streaming.subtitle_language",
    "streaming",
    "Playback subtitles",
    SettingKind::List,
)
.env(&["SUBTITLE_PLAYBACK_LANGUAGE"])
.default("");

/// `HardwareAccel` backends (`Schema` `Ecto.Enum` values).
pub const HWACCEL_OPTIONS: &[&str] = &["auto", "off", "vaapi"];

/// Which hardware video backend to use: `auto` probes, `off` forces
/// software, `vaapi` names the backend explicitly.
pub const HWACCEL: SettingDef = SettingDef::new(
    "streaming.hwaccel",
    "streaming",
    "streaming.hwaccel",
    SettingKind::Select(HWACCEL_OPTIONS),
)
.env(&["HWACCEL"])
.default("auto");

/// Render node to use on a multi-GPU host; unset picks the first that
/// probes successfully.
pub const HWACCEL_DEVICE: SettingDef = SettingDef::new(
    "streaming.hwaccel_device",
    "streaming",
    "streaming.hwaccel_device",
    SettingKind::String,
)
.env(&["HWACCEL_DEVICE"]);

/// The slice's setting definitions, in the Elixir schema's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        MAX_TRANSCODE_HEIGHT,
        AUDIO_LANGUAGE,
        PREFER_DEFAULT_AUDIO_TRACK,
        SUBTITLE_LANGUAGE,
        HWACCEL,
        HWACCEL_DEVICE,
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn defaults_are_elixirs() {
        let defaults: Vec<_> = defs().iter().map(SettingDef::default_value).collect();
        assert_eq!(
            defaults,
            [
                None,
                Some(json!(["original", "en"])),
                Some(json!(false)),
                Some(json!([])),
                Some(json!("auto")),
                None,
            ]
        );
    }
}
