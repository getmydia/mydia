//! Pinned media-tool builds (spec section 4.2). The URL and SHA-256 pair is
//! the pin: a build is downloaded from these exact URLs, never from a
//! mutable "latest".

use mydia_media::ToolName;

/// The archive format of a pinned build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

impl ArchiveKind {
    /// The download file extension (without the leading dot).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }
}

/// One pinned build: the tools it provides, its version, URL, SHA-256 and
/// archive format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedArtifact {
    pub tools: &'static [ToolName],
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub kind: ArchiveKind,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
static MACOS_AARCH64: [PinnedArtifact; 3] = [
    PinnedArtifact {
        tools: &[ToolName::Ffmpeg],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/ffmpeg.zip",
        sha256: "1f66e9a690a7f1c9e60b012379f8869c11818d1797f45b21dbb2f2564ba61ae1",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Ffprobe],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/ffprobe.zip",
        sha256: "6ef2df5f575042923a28537ab37adf936f28bf3e7b85de23a1447ed447ec1dbd",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Fpcalc],
        version: "1.6.2",
        url: "https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-macos-arm64.tar.gz",
        sha256: "f3bc56cb42d89a01237bb3f3629329e4ec75f7c1b0217acf6e9bf952ac47979b",
        kind: ArchiveKind::TarGz,
    },
];

#[cfg(all(windows, target_arch = "x86_64"))]
static WINDOWS_X86_64: [PinnedArtifact; 2] = [
    PinnedArtifact {
        tools: &[ToolName::Ffmpeg, ToolName::Ffprobe],
        version: "9.0.2",
        url: "https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.zip",
        sha256: "60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Fpcalc],
        version: "1.6.2",
        url: "https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-windows-x86_64.zip",
        sha256: "b74369726676670af3ab0eadff45f960cf969fdf4a87a971ba37eaf8d530e874",
        kind: ArchiveKind::Zip,
    },
];

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static LINUX_X86_64: [PinnedArtifact; 3] = [
    PinnedArtifact {
        tools: &[ToolName::Ffmpeg],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/linux/amd64/1795205506_9.1/ffmpeg.zip",
        sha256: "707d4fa675932cc310e39e1506ac9224049786119689e345fed1c453a8a0896e",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Ffprobe],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/linux/amd64/1795205506_9.1/ffprobe.zip",
        sha256: "5e4c53c9c86d6371027efa83d62c2cea00e02ded0234d8cc952d06c9259e4b33",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Fpcalc],
        version: "1.6.2",
        url: "https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-linux-x86_64.tar.gz",
        sha256: "c968ad4a0821592a79b158fb2e1f46cbe0a22a0a1dbc0743c67d68e75d15d2bb",
        kind: ArchiveKind::TarGz,
    },
];

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
static LINUX_AARCH64: [PinnedArtifact; 3] = [
    PinnedArtifact {
        tools: &[ToolName::Ffmpeg],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/linux/arm64/1795204341_9.1/ffmpeg.zip",
        sha256: "e42242dd20b01cf9fe6cff1902b6e5e72be07c2b551d95abc8f332cdb0ff7d86",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Ffprobe],
        version: "9.1",
        url: "https://ffmpeg.martin-riedl.de/download/linux/arm64/1795204341_9.1/ffprobe.zip",
        sha256: "a1561aa2136bce9f51dac9b13be4480466a3031f82907d551619dcdc3b867ccc",
        kind: ArchiveKind::Zip,
    },
    PinnedArtifact {
        tools: &[ToolName::Fpcalc],
        version: "1.6.2",
        url: "https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-linux-arm64.tar.gz",
        sha256: "3aa1498126ed272d805bc9d081c77965c9e1e1a0891bb112c13b56ef2ad47bad",
        kind: ArchiveKind::TarGz,
    },
];

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact] {
    &MACOS_AARCH64
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact] {
    &WINDOWS_X86_64
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact] {
    &LINUX_X86_64
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact] {
    &LINUX_AARCH64
}

/// Every other target (Intel macOS, Windows ARM, other Linux architectures)
/// has no pinned build and reports `unsupported`.
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64"),
)))]
pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact] {
    &[]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_lower_hex_chars(value: &str) -> bool {
        value
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    }

    #[test]
    fn entries_are_well_formed() {
        for artifact in artifacts_for_current_platform() {
            assert!(!artifact.tools.is_empty(), "{artifact:?}");
            assert!(!artifact.version.is_empty(), "{artifact:?}");
            let url = url::Url::parse(artifact.url).unwrap_or_else(|e| {
                panic!("invalid URL {}: {e}", artifact.url);
            });
            assert!(matches!(url.scheme(), "http" | "https"), "{}", artifact.url);
            assert_eq!(artifact.sha256.len(), 64, "{}", artifact.url);
            assert!(
                is_lower_hex_chars(artifact.sha256),
                "hash is not 64 lowercase hex chars: {}",
                artifact.sha256
            );
            let expected_suffix = match artifact.kind {
                ArchiveKind::Zip => ".zip",
                ArchiveKind::TarGz => ".tar.gz",
            };
            assert!(
                artifact.url.ends_with(expected_suffix),
                "{:?} kind with {}",
                artifact.kind,
                artifact.url
            );
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn platform_selection_matches_cfg() {
        let tools: Vec<ToolName> = artifacts_for_current_platform()
            .iter()
            .flat_map(|a| a.tools.iter().copied())
            .collect();
        assert_eq!(
            tools,
            [ToolName::Ffmpeg, ToolName::Ffprobe, ToolName::Fpcalc]
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn platform_selection_matches_cfg() {
        let artifacts = artifacts_for_current_platform();
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[0].tools, [ToolName::Ffmpeg, ToolName::Ffprobe]);
        assert_eq!(artifacts[0].version, "9.0.2");
        assert_eq!(artifacts[1].tools, [ToolName::Fpcalc]);
        assert_eq!(artifacts[1].version, "1.6.2");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn platform_selection_matches_cfg() {
        let tools: Vec<ToolName> = artifacts_for_current_platform()
            .iter()
            .flat_map(|a| a.tools.iter().copied())
            .collect();
        assert_eq!(
            tools,
            [ToolName::Ffmpeg, ToolName::Ffprobe, ToolName::Fpcalc]
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    #[test]
    fn platform_selection_matches_cfg() {
        let tools: Vec<ToolName> = artifacts_for_current_platform()
            .iter()
            .flat_map(|a| a.tools.iter().copied())
            .collect();
        assert_eq!(
            tools,
            [ToolName::Ffmpeg, ToolName::Ffprobe, ToolName::Fpcalc]
        );
    }

    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    #[test]
    fn platform_selection_matches_cfg() {
        assert!(artifacts_for_current_platform().is_empty());
    }
}
