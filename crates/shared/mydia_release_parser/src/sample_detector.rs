#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::path_parser;
use crate::{DetectionMethod, ParsedFileInfo};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detection {
    pub is_sample: bool,
    pub is_trailer: bool,
    pub is_extra: bool,
    pub detection_method: Option<DetectionMethod>,
    pub detected_folder: Option<String>,
}

static SAMPLE_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"[.\-_\s]sample(?:\s*\d+)?$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static TRAILER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"[.\-_\s]trailer(?:\s*\d+)?$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static EXTRA_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(
        r"[.\-_\s](?:featurette(?:\s*\d+)?|deleted(?:\s+scenes?)?|behind\s*the\s*scenes?|interview(?:s)?|(?:bonus|extra)(?:\s*\d+)?|short(?:s)?|other|scene(?:s)?(?:\s*\d+)?)$",
    )
    .unicode(false)
    .case_insensitive(true)
    .build()
    .expect("static pattern")
});

pub fn detect(path: &str) -> Detection {
    detect_by_folder(path).unwrap_or_else(|| detect_by_filename(path))
}

pub fn skip_detection(path: &str) -> bool {
    let extension = path_parser::extname(path).to_lowercase();
    matches!(
        extension.as_str(),
        ".flv" | ".strm" | ".iso" | ".img" | ".m2ts"
    )
}

pub fn apply_detection(info: ParsedFileInfo, path: &str) -> ParsedFileInfo {
    if skip_detection(path) {
        return info;
    }
    let detection = detect(path);
    ParsedFileInfo {
        is_sample: detection.is_sample,
        is_trailer: detection.is_trailer,
        is_extra: detection.is_extra,
        detection_method: detection.detection_method,
        detected_folder: detection.detected_folder,
        ..info
    }
}

fn detect_by_folder(path: &str) -> Option<Detection> {
    for component in path_parser::split_path(path) {
        let folder_name = component.to_lowercase();
        if matches!(folder_name.as_str(), "sample" | "samples") {
            return Some(Detection {
                is_sample: true,
                is_trailer: false,
                is_extra: false,
                detection_method: Some(DetectionMethod::Folder),
                detected_folder: Some(component),
            });
        }
        if matches!(folder_name.as_str(), "trailers" | "trailer") {
            return Some(Detection {
                is_sample: false,
                is_trailer: true,
                is_extra: false,
                detection_method: Some(DetectionMethod::Folder),
                detected_folder: Some(component),
            });
        }
        if matches!(
            folder_name.as_str(),
            "behind the scenes"
                | "deleted scenes"
                | "featurettes"
                | "interviews"
                | "scenes"
                | "shorts"
                | "other"
                | "extras"
        ) {
            return Some(Detection {
                is_sample: false,
                is_trailer: false,
                is_extra: true,
                detection_method: Some(DetectionMethod::Folder),
                detected_folder: Some(component),
            });
        }
    }
    None
}

fn detect_by_filename(path: &str) -> Detection {
    let filename = path_parser::rootname(&path_parser::basename(path));
    if SAMPLE_PATTERN.is_match(&filename) {
        Detection {
            is_sample: true,
            is_trailer: false,
            is_extra: false,
            detection_method: Some(DetectionMethod::Filename),
            detected_folder: None,
        }
    } else if TRAILER_PATTERN.is_match(&filename) {
        Detection {
            is_sample: false,
            is_trailer: true,
            is_extra: false,
            detection_method: Some(DetectionMethod::Filename),
            detected_folder: None,
        }
    } else if EXTRA_PATTERN.is_match(&filename) {
        Detection {
            is_sample: false,
            is_trailer: false,
            is_extra: true,
            detection_method: Some(DetectionMethod::Filename),
            detected_folder: None,
        }
    } else {
        Detection::default()
    }
}
