/// What the stats panel shows, split into the part that is measured every
/// second and the part the screen already knows.
///
/// Two types rather than one because they have different lifetimes and
/// different owners: [StatsSample] comes from
/// `PlaybackStatsCollector`, which can be unit tested without a plan or a
/// `Player`, and [StatsContext] is composed by `PlayerScreen` from the
/// plan, the track list and the p2p status.
library;

import '../../../domain/models/quality_rung.dart';
import '../health_sample.dart' show ColorParams;
import '../playback_memory.dart' show FailureReason;

export '../health_sample.dart' show ColorParams;

/// How the current source is reaching the decoder.
enum PlaybackMode {
  /// The file's own bytes, no server-side work.
  direct,

  /// An HLS session stream-copying the original streams.
  copy,

  /// An HLS session re-encoding.
  transcode,

  /// A downloaded file playing off local storage. No server, so no
  /// throughput and no link.
  localFile,
}

/// One point in the 60-second history behind the sparkline.
class StatsPoint {
  const StatsPoint({required this.bufferedMs, this.throughputKbps});

  /// Null where the platform reports no throughput, which the sparkline
  /// draws as a gap rather than as zero.
  final int? throughputKbps;
  final int bufferedMs;
}

/// The measured second.
class StatsSample {
  const StatsSample({
    required this.bufferedAhead,
    required this.position,
    this.droppedFrames,
    this.droppedFramesTotal,
    this.throughputKbps,
    this.targetGamma,
    this.colormatrix,
    this.outputColormatrix,
    this.sourceColor,
    this.outputColor,
    this.softwareRendering,
    this.history = const [],
  });

  /// Whether frames are drawn on the CPU rather than the GPU. Null where
  /// the platform does not say (only Linux does).
  final bool? softwareRendering;

  /// The decoded source's colour (`video-params`). Null off native or
  /// before the first frame.
  final ColorParams? sourceColor;

  /// What the video output draws to (`video-target-params`). Null off
  /// native or before the output is up.
  final ColorParams? outputColor;

  /// mpv's `video-target-params/gamma` (`pq`, `hlg`, `srgb`...): the
  /// transfer mpv is drawing to. Null off native or when unset.
  final String? targetGamma;

  /// mpv's `video-params/colormatrix` (`dolbyvision` when an RPU is in
  /// use). Null off native or when unset.
  final String? colormatrix;

  /// mpv's `video-out-params/colormatrix` (`dolbyvision` once the RPU has
  /// been applied). Null off native or when unset.
  final String? outputColormatrix;

  /// Frames dropped since the previous sample. Null on the first sample of
  /// a source, and null wherever the engine reports no counters.
  final int? droppedFrames;

  /// Frames dropped since this source opened. Not a count of frames shown.
  final int? droppedFramesTotal;

  /// Measured delivery throughput. Null off native, null for a local file,
  /// and null once the last good reading has gone stale.
  final int? throughputKbps;

  /// How far past [position] the player has buffered. Never negative.
  final Duration bufferedAhead;
  final Duration position;

  /// Oldest first, at most 60 entries.
  final List<StatsPoint> history;
}

/// The sentences of the Why row that carry no data.
enum StatsWhyKind {
  containerNotDirect,
  copyRejectedByMime,
  serverReencoding,
  browserReencodes,
  switchedEarlier,
  recentStall,

  /// macOS: the HDR video surface failed to start on this app version, so
  /// playback uses media_kit's texture.
  macSurfaceFallback,

  /// Linux: Wayland is up but the compositor has no colour management, so an
  /// HDR source cannot reach the HDR surface.
  noHdrColorManagement,
}

/// Why the panel says the current delivery is not the obvious one, as data.
/// `AppFormatters.statsWhyText` words it in the viewer's language and
/// `statsClipboardText` words it in English for bug reports.
sealed class StatsWhy {
  const StatsWhy();
}

/// A sentence with nothing to fill in.
final class StatsWhyPlain extends StatsWhy {
  const StatsWhyPlain(this.kind);
  final StatsWhyKind kind;

  @override
  bool operator ==(Object other) =>
      other is StatsWhyPlain && other.kind == kind;

  @override
  int get hashCode => kind.hashCode;
}

/// The viewer capped the quality at [rung].
final class StatsWhyCapped extends StatsWhy {
  const StatsWhyCapped(this.rung);
  final QualityRung rung;

  @override
  bool operator ==(Object other) =>
      other is StatsWhyCapped && other.rung == rung;

  @override
  int get hashCode => rung.hashCode;
}

/// A decode failure remembered for [codec] is why the file is transcoded.
final class StatsWhyRemembered extends StatsWhy {
  const StatsWhyRemembered(this.codec);
  final String codec;

  @override
  bool operator ==(Object other) =>
      other is StatsWhyRemembered && other.codec == codec;

  @override
  int get hashCode => codec.hashCode;
}

/// The connection stalled [minutes] ago (at least one) and capped the plan.
final class StatsWhyStalled extends StatsWhy {
  const StatsWhyStalled(this.minutes);
  final int minutes;

  @override
  bool operator ==(Object other) =>
      other is StatsWhyStalled && other.minutes == minutes;

  @override
  int get hashCode => minutes.hashCode;
}

/// The adaptation policy switched to transcoding for [reason].
final class StatsWhyFallback extends StatsWhy {
  const StatsWhyFallback(this.reason);
  final FailureReason reason;

  @override
  bool operator ==(Object other) =>
      other is StatsWhyFallback && other.reason == reason;

  @override
  int get hashCode => reason.hashCode;
}

/// The viewer's quality choice and what it resolved to.
class StatsQuality {
  const StatsQuality({required this.selected, this.effective});

  final QualityRung selected;

  /// The rung the server reported applying. Only read when [selected] is Auto.
  final QualityRung? effective;
}

/// Who maps an HDR source, and to what.
///
/// [player] and [server] are spec 1's two cases. The macOS video surface
/// adds [playerLibplacebo] (libplacebo maps it down to SDR) and [edr] (no
/// mapping: the HDR picture goes to the screen in EDR). The Linux surface
/// adds [hdrOutput] (no mapping: the HDR picture goes to an HDR output).
enum HdrTonemapper { player, server, playerLibplacebo, edr, hdrOutput }

/// The source's HDR format and who tonemaps it.
class StatsHdr {
  const StatsHdr({
    required this.format,
    this.by,
    this.transfer,
    this.headroom,
    this.peakNits,
    this.rpuApplied = false,
  });

  /// The server's display string (`HDR10`, `Dolby Vision 8`), English.
  final String format;

  /// Null when who tonemaps is not known, so the row shows the format alone.
  final HdrTonemapper? by;

  /// The output transfer, `PQ` or `HLG`. Only set when [by] is
  /// [HdrTonemapper.edr] or [HdrTonemapper.hdrOutput].
  final String? transfer;

  /// The screen's EDR headroom. Only set when [by] is [HdrTonemapper.edr].
  final double? headroom;

  /// The output's peak luminance in nits. Only set when [by] is
  /// [HdrTonemapper.hdrOutput].
  final double? peakNits;

  /// mpv reports the `dolbyvision` color matrix: the RPU is in use.
  final bool rpuApplied;

  @override
  bool operator ==(Object other) =>
      other is StatsHdr &&
      other.format == format &&
      other.by == by &&
      other.transfer == transfer &&
      other.headroom == headroom &&
      other.peakNits == peakNits &&
      other.rpuApplied == rpuApplied;

  @override
  int get hashCode =>
      Object.hash(format, by, transfer, headroom, peakNits, rpuApplied);
}

/// What the Linux compositor says the output is: its image description, as
/// the plugin parses it. Names are the plugin's (`pq`, `bt2020`).
class OutputDescriptionInfo {
  const OutputDescriptionInfo({
    required this.hdr,
    this.transfer,
    this.primaries,
    this.maxLuminance,
    this.referenceLuminance,
  });

  /// Whether the output is in HDR mode.
  final bool hdr;
  final String? transfer;
  final String? primaries;

  /// The panel's peak in nits, or the description's when the compositor does
  /// not know the panel's.
  final double? maxLuminance;

  /// The output's reference (SDR white) luminance in nits.
  final double? referenceLuminance;

  @override
  bool operator ==(Object other) =>
      other is OutputDescriptionInfo &&
      other.hdr == hdr &&
      other.transfer == transfer &&
      other.primaries == primaries &&
      other.maxLuminance == maxLuminance &&
      other.referenceLuminance == referenceLuminance;

  @override
  int get hashCode =>
      Object.hash(hdr, transfer, primaries, maxLuminance, referenceLuminance);
}

/// What the screen knows without measuring.
class StatsContext {
  const StatsContext({
    required this.mode,
    required this.qualityLabel,
    this.quality,
    required this.duration,
    this.why,
    this.whyDetail,
    this.sourceLabel,
    this.videoLabel,
    this.hdr,
    this.outputHeadroom,
    this.outputPotentialHeadroom,
    this.outputDescription,
    this.appliedTransfer,
    this.appliedOutputColor,
    this.decoderLabel,
    this.hardwareDecode,
    this.audioLabel,
    this.linkLabel,
    this.linkHealthy = true,
  });

  final PlaybackMode mode;

  /// The viewer's choice and what it resolved to, for example
  /// `Auto -> 1080p` or `Original`. English, for the clipboard: the panel
  /// words [quality] when it is set and falls back to this text otherwise.
  final String qualityLabel;

  /// The same choice as data, for the panel to word in the viewer's language.
  final StatsQuality? quality;
  final Duration duration;

  /// Why a mode that is not the obvious one was chosen. Null when there is
  /// nothing to say, which drops the row.
  final StatsWhy? why;

  /// The raw adaptation detail behind [why], for the clipboard only.
  final String? whyDetail;

  /// The file as the server describes it, for example
  /// `2160p hevc - 14.2 Mb/s - mkv`.
  final String? sourceLabel;

  /// What the decoder is actually handling, for example
  /// `1920x1080 h264 - 23.976 fps`.
  final String? videoLabel;

  /// The source's HDR format and who tonemaps it. Null for an SDR source or
  /// an unknown format, which drops the row.
  final StatsHdr? hdr;

  /// The screen's EDR headroom on the macOS video surface. Null on the
  /// texture path, and on the surface until the plugin reports the screen;
  /// either way the row keeps spec 1's HDR wording.
  final double? outputHeadroom;

  /// The most headroom the screen can ever offer, beside [outputHeadroom]
  /// in the Display row. Null wherever [outputHeadroom] is.
  final double? outputPotentialHeadroom;

  /// The output's description on the Linux surface. Null everywhere else,
  /// and on the surface until the plugin reports the output.
  final OutputDescriptionInfo? outputDescription;

  /// The transfer the Linux plugin applied to the surface (`pq`, `hlg`,
  /// `auto`...), as it names it. The render API has no
  /// `video-target-params`, so this is where the output side comes from.
  /// Null off the Linux surface and until the plugin has answered.
  final String? appliedTransfer;

  /// The whole target the Linux plugin applied (`target-prim`, `target-trc`,
  /// `target-peak`), the Color row's output side where the sample has no
  /// `video-target-params`. Null off the Linux surface, until the plugin
  /// has answered, and while mpv picks the target itself (`auto`).
  final ColorParams? appliedOutputColor;

  /// mpv's `decoder-desc`. Null on web.
  final String? decoderLabel;

  /// Whether [decoderLabel] names a hardware decoder. Null when unknown.
  final bool? hardwareDecode;

  /// The selected audio track, for example `eac3 5.1 - 48 kHz - eng`.
  final String? audioLabel;

  /// How the bytes are arriving, for example `direct p2p - 1 peer`. Null
  /// for a local file.
  final String? linkLabel;

  /// False on a relayed link, which colours the row's dot.
  final bool linkHealthy;
}
