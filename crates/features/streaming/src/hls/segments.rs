//! The complete segment layout of a session, computed from the media
//! duration before ffmpeg has written anything
//! (`Mydia.Streaming.SegmentPlan`). Every segment the FULL playlist names
//! is addressable from the start; whether its bytes exist yet is the
//! session's problem.

use std::fmt::Write as _;

/// Segment length, seconds. ffmpeg's `-hls_time` reads this too, so the
/// playlist and the encoder never disagree.
pub const SEGMENT_SECONDS: u32 = 4;

/// A session's segment grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentPlan {
    pub duration: f64,
    pub count: u32,
}

impl SegmentPlan {
    /// `SegmentPlan.build/1`: `None` for an unknown or non-positive
    /// duration (the session then falls back to the windowed playlist).
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a positive duration in seconds over 4 fits u32"
    )]
    pub fn build(duration: f64) -> Option<Self> {
        (duration.is_finite() && duration > 0.0).then(|| Self {
            duration,
            count: (duration / f64::from(SEGMENT_SECONDS)).ceil() as u32,
        })
    }

    /// The media time at which segment `index` begins.
    pub fn start_time(&self, index: u32) -> f64 {
        f64::from(index * SEGMENT_SECONDS)
    }

    /// The segment containing `seconds`, clamped into the plan at both ends.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..count"
    )]
    pub fn index_for_time(&self, seconds: f64) -> u32 {
        let index = (seconds.max(0.0) / f64::from(SEGMENT_SECONDS)).trunc();
        (index as u32).min(self.count - 1)
    }

    /// The declared length of segment `index`; only the last is short.
    pub fn duration_of(&self, index: u32) -> f64 {
        if index == self.count - 1 {
            self.duration - f64::from(index * SEGMENT_SECONDS)
        } else {
            f64::from(SEGMENT_SECONDS)
        }
    }

    /// The complete, terminated VOD media playlist.
    pub fn playlist(&self) -> String {
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{SEGMENT_SECONDS}\n\
             #EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n"
        );
        for index in 0..self.count {
            let _ = write!(
                out,
                "#EXTINF:{:.6},\n{}\n",
                self.duration_of(index),
                segment_name(index)
            );
        }
        out.push_str("#EXT-X-ENDLIST\n");
        out
    }
}

/// The synthetic FULL playlist of a `duration`-second file: uniform 4 s
/// segments, the last one short, `#EXT-X-ENDLIST`. `None` when the
/// duration is unknown or not positive.
pub fn full_playlist(duration: f64) -> Option<String> {
    SegmentPlan::build(duration).map(|plan| plan.playlist())
}

/// `segment_00042.ts`: five digits, so ffmpeg's `segment_%05d.ts` writes it.
pub fn segment_name(index: u32) -> String {
    format!("segment_{index:05}.ts")
}

/// `SegmentPlan.index_from_name/1`: the index of `segment_NNNNN.ts`
/// (exactly five digits), else `None`.
pub fn index_from_name(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("segment_")?.strip_suffix(".ts")?;
    (digits.len() == 5 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}
