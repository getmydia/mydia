//! Conversion and offset goldens, written by hand from `format.ex` and
//! `offset.ex`.
#![allow(
    clippy::unwrap_used,
    reason = "test: an unexpected result must fail the test"
)]

use mydia_media::Tools;
use mydia_subtitles::SubtitlesError;
use mydia_subtitles::format::convert;
use mydia_subtitles::offset::shift;

#[tokio::test]
async fn srt_to_vtt_and_back_match_elixir_goldens() {
    let srt = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nHello, world\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nBye\r\n";
    let vtt = convert(srt, "srt", "vtt").await.unwrap();
    assert_eq!(
        vtt,
        "WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.500\nHello, world\n\n2\n00:00:03.000 --> 00:00:04.000\nBye\n"
    );

    let vtt = "WEBVTT\n\nNOTE c\n\nintro\n00:01.000 --> 00:02.500 align:start\nHello\n\n00:03.000 --> 01:00:04.000\nBye\n";
    // The final block keeps its trailing newline and the body ends with one
    // more, as `vtt_to_srt/1` does.
    assert_eq!(
        convert(vtt, "vtt", "srt").await.unwrap(),
        "1\n00:00:01,000 --> 00:00:02,500 align:start\nHello\n\n2\n00:00:03,000 --> 01:00:04,000\nBye\n\n"
    );
}

#[tokio::test]
async fn same_format_is_normalised_and_images_are_refused() {
    assert_eq!(
        convert("\u{feff}a\r\nb", "srt", "srt").await.unwrap(),
        "a\nb"
    );
    assert!(matches!(
        convert("x", "pgs", "srt").await,
        Err(SubtitlesError::ImageSubtitle)
    ));
    assert!(matches!(
        convert("x", "srt", "vobsub").await,
        Err(SubtitlesError::ImageSubtitle)
    ));
}

#[tokio::test]
async fn ass_to_srt_goes_through_ffmpeg() {
    if Tools::from_env().is_err() {
        assert!(
            std::env::var_os("MYDIA_REQUIRE_FFMPEG").is_none(),
            "ffmpeg is required"
        );
        return;
    }
    let ass = "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,20\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hello\n";
    let srt = convert(ass, "ass", "srt").await.unwrap();
    assert!(srt.contains("00:00:01,000 --> 00:00:02,000"), "{srt}");
    assert!(srt.contains("Hello"));
}

#[test]
fn offset_shift_clamps_and_drops() {
    let srt = "1\n00:00:01,000 --> 00:00:03,000\nfirst\n\n2\n00:00:03,000 --> 00:00:04,000\nsecond 00:00:09,000\n";
    // Cue 1's start is clamped to zero; its end stays above zero.
    assert_eq!(
        shift(srt, "srt", -2000),
        "1\n00:00:00,000 --> 00:00:01,000\nfirst\n\n2\n00:00:01,000 --> 00:00:02,000\nsecond 00:00:09,000\n"
    );
    // A cue whose end lands below zero is dropped, the rest renumbered.
    let dropped =
        "1\n00:00:01,000 --> 00:00:02,000\ngone\n\n2\n00:00:03,000 --> 00:00:04,000\nkept\n";
    assert_eq!(
        shift(dropped, "srt", -2500),
        "1\n00:00:00,500 --> 00:00:01,500\nkept\n"
    );
    assert_eq!(shift(dropped, "srt", 0), dropped);
    assert_eq!(shift(dropped, "sub", 500), dropped);

    let vtt =
        "WEBVTT\n\nNOTE x\n\nid\n00:01.000 --> 00:02.000\ngone\n\n00:03.000 --> 00:04.000\nkept\n";
    assert_eq!(
        shift(vtt, "vtt", -2500),
        "WEBVTT\n\nNOTE x\n\n00:00:00.500 --> 00:00:01.500\nkept\n"
    );
}

#[test]
fn ass_offset_respects_format_line() {
    let ass = "[Events]\nFormat: Layer, Style, End, Start, Text\nDialogue: 0,Default,0:00:02.00,0:00:01.00,Hi, there 0:00:09.00\nDialogue: 0,Default,0:00:01.00,0:00:00.50,gone\n[Other]\nFormat: Start, End\n";
    assert_eq!(
        shift(ass, "ass", 1000),
        "[Events]\nFormat: Layer, Style, End, Start, Text\nDialogue: 0,Default,0:00:03.00,0:00:02.00,Hi, there 0:00:09.00\nDialogue: 0,Default,0:00:02.00,0:00:01.50,gone\n[Other]\nFormat: Start, End\n"
    );
    // A negative shift clamps the start and drops a line ending before zero.
    assert_eq!(
        shift(ass, "ass", -1500),
        "[Events]\nFormat: Layer, Style, End, Start, Text\nDialogue: 0,Default,0:00:00.50,0:00:00.00,Hi, there 0:00:09.00\n[Other]\nFormat: Start, End\n"
    );
}
