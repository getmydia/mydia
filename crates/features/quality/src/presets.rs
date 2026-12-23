//! Default quality profile definitions (`Mydia.Settings.DefaultQualityProfiles`).

use crate::standards::QualityStandards;

/// The seeded profile chosen as the first-boot default
/// (`@seeded_default_profile_name`).
pub const SEEDED_DEFAULT_PROFILE_NAME: &str = "Any";

/// Definition of a shipped default quality profile.
#[derive(Debug, Clone)]
pub struct DefaultProfileSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub upgrades_allowed: bool,
    pub upgrade_until_score: i32,
    pub quality_standards: QualityStandards,
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_owned()).collect()
}

fn cam_excluded() -> Vec<String> {
    s(&["CAM", "Telesync", "Telecine", "Screener", "Workprint"])
}

/// The 8 shipped default quality profiles (`DefaultQualityProfiles.defaults/0`).
#[expect(
    clippy::too_many_lines,
    reason = "declarative table of the 8 shipped default profiles"
)]
pub fn default_profiles() -> Vec<DefaultProfileSpec> {
    vec![
        DefaultProfileSpec {
            name: SEEDED_DEFAULT_PROFILE_NAME,
            upgrades_allowed: true,
            upgrade_until_score: 95,
            description: "Any quality, no size limits. Maximizes availability.",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                preferred_resolutions: Some(s(&["360p", "480p", "576p", "720p", "1080p", "2160p"])),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "SD",
            upgrades_allowed: true,
            upgrade_until_score: 45,
            description: "Standard Definition up to 480p/DVD quality. Limited to 2GB.",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                max_resolution: Some("576p".to_owned()),
                preferred_resolutions: Some(s(&["480p", "576p"])),
                preferred_sources: Some(s(&["DVD", "DVDRip", "SDTV"])),
                movie_max_size_mb: Some(2048),
                episode_max_size_mb: Some(1024),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "HD-720p",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "720p HD content. Balanced quality and file size (1-5GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("720p".to_owned()),
                max_resolution: Some("720p".to_owned()),
                preferred_resolutions: Some(s(&["720p"])),
                preferred_sources: Some(s(&["BluRay", "WEB-DL", "HDTV"])),
                preferred_video_codecs: Some(s(&["h264", "h265"])),
                movie_min_size_mb: Some(1024),
                movie_max_size_mb: Some(5120),
                episode_min_size_mb: Some(512),
                episode_max_size_mb: Some(2560),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "HD-1080p",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "1080p Full HD content. Standard high quality (2-15GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("1080p".to_owned()),
                max_resolution: Some("1080p".to_owned()),
                preferred_resolutions: Some(s(&["1080p"])),
                preferred_sources: Some(s(&["BluRay", "WEB-DL"])),
                preferred_video_codecs: Some(s(&["h265", "h264"])),
                movie_min_size_mb: Some(2048),
                movie_max_size_mb: Some(15360),
                episode_min_size_mb: Some(1024),
                episode_max_size_mb: Some(7680),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "Full HD",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "Strict 1080p with high-quality sources only (4-20GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("1080p".to_owned()),
                max_resolution: Some("1080p".to_owned()),
                preferred_resolutions: Some(s(&["1080p"])),
                preferred_sources: Some(s(&["REMUX", "BluRay"])),
                preferred_video_codecs: Some(s(&["h265", "h264"])),
                movie_min_size_mb: Some(4096),
                movie_max_size_mb: Some(20480),
                episode_min_size_mb: Some(2048),
                episode_max_size_mb: Some(10240),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "Remux-1080p",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "Lossless 1080p REMUX releases. Premium quality (20-40GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("1080p".to_owned()),
                max_resolution: Some("1080p".to_owned()),
                preferred_resolutions: Some(s(&["1080p"])),
                preferred_sources: Some(s(&["REMUX"])),
                preferred_video_codecs: Some(s(&["h265", "h264"])),
                preferred_audio_codecs: Some(s(&["truehd", "dts-hd", "atmos"])),
                movie_min_size_mb: Some(20480),
                movie_max_size_mb: Some(40960),
                episode_min_size_mb: Some(10240),
                episode_max_size_mb: Some(20480),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "4K/UHD",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "Ultra HD 2160p/4K content. Maximum quality (15-80GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("2160p".to_owned()),
                max_resolution: Some("2160p".to_owned()),
                preferred_resolutions: Some(s(&["2160p"])),
                preferred_sources: Some(s(&["REMUX", "BluRay", "WEB-DL"])),
                preferred_video_codecs: Some(s(&["h265", "av1"])),
                preferred_audio_codecs: Some(s(&["atmos", "truehd", "dts-hd"])),
                hdr_formats: Some(s(&["dolby_vision", "hdr10+", "hdr10"])),
                movie_min_size_mb: Some(15360),
                movie_max_size_mb: Some(81920),
                episode_min_size_mb: Some(7680),
                episode_max_size_mb: Some(40960),
                ..QualityStandards::default()
            },
        },
        DefaultProfileSpec {
            name: "Remux-2160p",
            upgrades_allowed: false,
            upgrade_until_score: 85,
            description: "Lossless 4K REMUX releases. Ultimate quality (40-100GB).",
            quality_standards: QualityStandards {
                excluded_sources: Some(cam_excluded()),
                min_resolution: Some("2160p".to_owned()),
                max_resolution: Some("2160p".to_owned()),
                preferred_resolutions: Some(s(&["2160p"])),
                preferred_sources: Some(s(&["REMUX"])),
                preferred_video_codecs: Some(s(&["h265", "av1"])),
                preferred_audio_codecs: Some(s(&["atmos", "truehd", "dts-hd"])),
                hdr_formats: Some(s(&["dolby_vision", "hdr10+", "hdr10"])),
                movie_min_size_mb: Some(40960),
                movie_max_size_mb: Some(102_400),
                episode_min_size_mb: Some(20480),
                episode_max_size_mb: Some(51200),
                ..QualityStandards::default()
            },
        },
    ]
}
