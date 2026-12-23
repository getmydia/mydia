//! A `WebVTT` body as a list of cues, so part of a track can be picked out by
//! time.

use crate::offset;

/// One cue of a `WebVTT` body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    /// The timing line and the text, after the cue identifier when there is one.
    pub block: String,
}

/// The cues of `vtt`. A blank line inside a cue's text splits it into blocks
/// without a timing line, which stay with that cue; such blocks before the
/// first cue (header, NOTE, STYLE) are dropped.
pub fn parse(vtt: &str) -> Vec<Cue> {
    let vtt = vtt.replace("\r\n", "\n");
    let mut cues: Vec<Cue> = Vec::new();
    for block in vtt.split("\n\n") {
        if let Some((start_ms, end_ms)) = offset::vtt_times(block) {
            cues.push(Cue {
                start_ms,
                end_ms,
                block: block.trim_start_matches('\n').to_owned(),
            });
        } else if let Some(last) = cues.last_mut() {
            last.block.push_str("\n\n");
            last.block.push_str(block);
        }
    }
    for cue in &mut cues {
        cue.block.truncate(cue.block.trim_end_matches('\n').len());
    }
    cues
}

/// A `WebVTT` body of `cues`.
pub fn render(cues: &[Cue]) -> String {
    let mut body = String::from("WEBVTT\n");
    for cue in cues {
        body.push('\n');
        body.push_str(&cue.block);
        body.push('\n');
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start_ms: i64, end_ms: i64, block: &str) -> Cue {
        Cue {
            start_ms,
            end_ms,
            block: block.to_owned(),
        }
    }

    #[test]
    fn parse_reads_times_with_and_without_hours() {
        let cues = parse(
            "WEBVTT\n\n00:01.500 --> 00:02.000\nshort\n\n\
             01:00:00.000 --> 01:00:01.000\nlong\n",
        );
        assert_eq!((cues[0].start_ms, cues[0].end_ms), (1500, 2000));
        assert_eq!(cues[1].start_ms, 3_600_000);
    }

    #[test]
    fn a_block_without_timing_stays_with_its_cue() {
        let vtt = "WEBVTT\r\n\r\nNOTE made up\r\n\r\nSTYLE\r\n::cue { color: red }\r\n\r\n\
                   00:01.000 --> 00:02.000\r\nabove\r\n\r\nbelow\r\n";
        let cues = parse(vtt);
        assert_eq!(
            cues,
            [cue(1000, 2000, "00:01.000 --> 00:02.000\nabove\n\nbelow")]
        );
        assert_eq!(
            render(&cues),
            "WEBVTT\n\n00:01.000 --> 00:02.000\nabove\n\nbelow\n"
        );
    }

    #[test]
    fn render_of_no_cues_is_a_bare_header() {
        assert_eq!(render(&[]), "WEBVTT\n");
    }

    #[test]
    fn render_then_parse_is_identity() {
        let cues = vec![
            cue(1000, 2000, "00:01.000 --> 00:02.000\none"),
            cue(3000, 4000, "00:03.000 --> 00:04.000\ntwo\nlines"),
            cue(5000, 6000, "00:05.000 --> 00:06.000 align:start\nthree"),
        ];
        assert_eq!(parse(&render(&cues)), cues);
    }
}
