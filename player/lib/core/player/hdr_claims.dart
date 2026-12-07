/// Which HDR formats each platform tells the server it renders correctly.
///
/// The server direct-plays an HDR file only to a client sharing a token with
/// it, and tonemaps to SDR otherwise, so a claim here is a promise that the
/// picture is right. Tokens are the server's: `dolby_vision`, `hdr10+`,
/// `hdr10`, `hlg`. The legacy `hdr10plus` is still accepted by the server but
/// must not be sent.
library;

import 'video_output.dart';

/// What macOS, iOS and Linux claim with the texture output, and Linux when
/// the libmpv render API has no gpu-next: mpv's `gpu` output renders PQ and HLG
/// transfer curves correctly (HDR10+ plays as HDR10 with its dynamic metadata
/// ignored). Dolby Vision is not claimed: mpv only reaches the HDR10 base
/// layer of profile 8 and renders profile 5 with wrong colours. See
/// [linuxHdrFormats] for the Linux gpu-next claim.
const List<String> nativeHdrFormats = ['hdr10+', 'hdr10', 'hlg'];

/// Android: claims what the native mpv path claims until an on-device check
/// confirms or refutes that the zero-copy `hwdec=mediacodec` path renders
/// HDR10 and HLG correctly. If a check shows washed-out (grey, low contrast)
/// or clipped (flat white) output, set this to `[]` so the server tonemaps
/// HDR to SDR instead. `player/docs/playback.md` ("HDR claims") has the
/// procedure.
const List<String> androidHdrFormats = nativeHdrFormats;

/// Web: the browser can only show HDR when the display is HDR capable
/// ([highDynamicRange], `(dynamic-range: high)`) and the decoder reports the
/// transfer function as supported ([pq] for HDR10 and HDR10+, [hlg] for HLG).
List<String> webHdrFormats({
  required bool highDynamicRange,
  required bool pq,
  required bool hlg,
}) {
  if (!highDynamicRange) return const [];
  return [
    if (pq) ...['hdr10+', 'hdr10'],
    if (hlg) 'hlg',
  ];
}

/// Whether Dolby Vision has been checked on real Linux hardware with the
/// gpu-next render API. It has (2026-12-06, an RX 6650 XT under Mutter 48):
/// Jellyfin's public profile 5 clip and a generated profile 8.1 clip kept
/// the `dolbyvision` matrix through mpv's filter chain on the Wayland
/// surface, with colours matching ffmpeg's libplacebo reference, and the
/// Flatpak's libmpv reported gpu-next and the same matrix. See
/// `player/docs/playback.md`, "Linux video output".
const bool linuxDolbyVisionVerified = true;

/// The `hdrFormats` Linux sends for [path].
///
/// Dolby Vision is claimed only on [VideoOutputPath.surface], with a libmpv
/// that has the gpu-next render API ([gpuNextRenderer]), once
/// [dolbyVisionVerified]. The texture claims [nativeHdrFormats] even on a
/// gpu-next libmpv. media_kit creates its render context without
/// `MPV_RENDER_PARAM_RENDERER`, so mpv tries gpu-next first and falls back
/// to `gpu`, which ignores the Dolby Vision metadata, only when gpu-next is
/// unavailable. Nobody has verified that the RPU survives media_kit's
/// texture, so it claims none. Anything else claims [nativeHdrFormats],
/// which is what Linux claimed before.
List<String> linuxHdrFormats(
  VideoOutputPath path, {
  required bool gpuNextRenderer,
  bool dolbyVisionVerified = linuxDolbyVisionVerified,
}) {
  if (path == VideoOutputPath.surface &&
      gpuNextRenderer &&
      dolbyVisionVerified) {
    return const ['dolby_vision', ...nativeHdrFormats];
  }
  return nativeHdrFormats;
}
