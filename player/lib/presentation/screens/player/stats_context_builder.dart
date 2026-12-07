/// Composes the stats panel's `StatsContext` from what the player screen
/// already knows.
///
/// A free function with explicit parameters rather than a method on
/// `_PlayerScreenState`, for two reasons: `player_screen.dart` is over
/// 5,000 lines, and the interesting behaviour here is the Why row, which
/// deserves a test that does not need a `Player`.
library;

import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart'
    show HdrAppliedTarget, HdrDisplayInfo, HdrIneligibleReason;

import '../../../core/format/bitrate.dart';
import '../../../core/playback/playback_memory.dart';
import '../../../core/playback/playback_plan.dart';
import '../../../core/playback/playback_planner.dart' show PlanInputs;
import '../../../core/playback/stats/playback_stats.dart';
import '../../../domain/models/quality_rung.dart';
import '../../widgets/media_info/stream_formatters.dart' show formatSampleRate;

/// A fallback the policy performed during this session.
class StatsFallback {
  const StatsFallback({required this.reason, required this.detail});

  final FailureReason reason;

  /// The policy's own detail string, composed for `debugPrint`. It goes to
  /// the clipboard, never to the panel.
  final String detail;
}

StatsContext buildStatsContext({
  required PlaybackPlan? plan,
  required bool isDownloadedSource,
  required QualityRung selectedQuality,
  required QualityRung? effectiveQuality,
  required Duration duration,
  required StatsFallback? lastFallback,
  required Set<FailureKey> knownFailures,
  required int? sourceHeight,
  required String? sourceCodec,
  ({String format, int? dvProfile})? sourceHdr,
  required int? sourceBitrateKbps,
  required String? sourceContainer,
  required VideoTrack? videoTrack,
  required AudioTrack? audioTrack,
  required String? linkLabel,
  required bool linkHealthy,
  StallRecord? recentStall,
  DateTime? now,
  bool videoOutputFellBack = false,
  double? outputHeadroom,
  double? outputPotentialHeadroom,
  OutputDescriptionInfo? outputDescription,
  String? appliedTransfer,
  ColorParams? appliedOutputColor,
  HdrIneligibleReason? surfaceIneligibleReason,
}) {
  final mode = _mode(plan, isDownloadedSource);
  // A fallback only explains the *active* plan when the active plan is
  // still the fallback's own plan. Once a later plan replaces it for a
  // different reason (a manual quality change, a fresh source), the
  // fallback is stale and must not narrate that unrelated plan -- the same
  // class of bug as the stale `_lastFallback` across episodes and the
  // codec-only remembered-failure match this branch already fixed.
  final activeFallback =
      lastFallback != null && plan?.reason == PlanReason.fallbackFromFailure
      ? lastFallback
      : null;
  // A delivery fallback is about this source and wins; otherwise the video
  // output falling back is the less obvious fact, and the rarer one.
  final why = activeFallback == null && videoOutputFellBack
      ? const StatsWhyPlain(StatsWhyKind.macSurfaceFallback)
      : _why(
              plan: plan,
              mode: mode,
              lastFallback: activeFallback,
              selectedQuality: selectedQuality,
              knownFailures: knownFailures,
              sourceHeight: sourceHeight,
              sourceCodec: sourceCodec,
              recentStall: recentStall,
              now: now,
            ) ??
            // Only an HDR source loses anything to a compositor without
            // colour management, and a delivery reason is the more useful
            // thing to say when there is one.
            (sourceHdr != null &&
                    surfaceIneligibleReason ==
                        HdrIneligibleReason.noColorManagement
                ? const StatsWhyPlain(StatsWhyKind.noHdrColorManagement)
                : null);

  return StatsContext(
    mode: mode,
    qualityLabel: _qualityLabel(selectedQuality, effectiveQuality),
    quality: StatsQuality(
      selected: selectedQuality,
      effective: effectiveQuality,
    ),
    duration: duration,
    why: why,
    whyDetail: activeFallback?.detail,
    sourceLabel: mode == PlaybackMode.localFile
        ? null
        : _sourceLabel(
            sourceHeight,
            sourceCodec,
            sourceBitrateKbps,
            sourceContainer,
          ),
    videoLabel: _videoLabel(videoTrack),
    hdr: sourceHdr == null
        ? null
        : StatsHdr(
            format: sourceHdr.dvProfile == null
                ? sourceHdr.format
                : '${sourceHdr.format} ${sourceHdr.dvProfile}',
            // Only a transcode is tonemapped by the server. Direct play,
            // stream copy and a downloaded file all reach the player's own
            // renderer. Dolby Vision profile 5 in a transcode is tonemapped
            // only through libplacebo, which production images lack, so the
            // tonemapper is left unstated.
            by: switch (mode) {
              PlaybackMode.transcode when sourceHdr.dvProfile == 5 => null,
              PlaybackMode.transcode => HdrTonemapper.server,
              _ => HdrTonemapper.player,
            },
          ),
    outputHeadroom: outputHeadroom,
    outputPotentialHeadroom: outputPotentialHeadroom,
    outputDescription: outputDescription,
    appliedTransfer: appliedTransfer,
    appliedOutputColor: appliedOutputColor,
    decoderLabel: videoTrack?.decoder,
    hardwareDecode: _hardwareDecode(videoTrack?.decoder),
    audioLabel: _audioLabel(audioTrack),
    linkLabel: mode == PlaybackMode.localFile ? null : linkLabel,
    linkHealthy: linkHealthy,
  );
}

/// The Linux plugin's report of the output, as the stats panel keeps it.
OutputDescriptionInfo outputDescriptionOf(HdrDisplayInfo info) =>
    OutputDescriptionInfo(
      hdr: info.hdr,
      transfer: info.transfer,
      primaries: info.primaries,
      maxLuminance: info.maxLuminance,
      referenceLuminance: info.referenceLuminance,
    );

/// The Color row's output side from the Linux plugin's applied target, or
/// null while mpv picks the target itself (`auto`), which names nothing.
ColorParams? appliedOutputColorOf(HdrAppliedTarget? target) {
  if (target == null || target.transfer == 'auto') return null;
  return ColorParams(
    primaries: target.primaries == 'auto' ? null : target.primaries,
    gamma: target.transfer,
    peakNits: target.peak,
  );
}

PlaybackMode _mode(PlaybackPlan? plan, bool isDownloadedSource) {
  if (isDownloadedSource || plan == null) return PlaybackMode.localFile;
  return switch (plan) {
    DirectPlayPlan() => PlaybackMode.direct,
    HlsPlan(strategy: HlsStrategy.copy) => PlaybackMode.copy,
    HlsPlan() => PlaybackMode.transcode,
  };
}

/// The Why row, or null when the mode needs no explaining.
///
/// A fallback that actually happened wins: it is the more specific answer
/// and it carries a raw detail worth pasting. Otherwise the sentence comes
/// from the plan's own [PlanReason] -- the rule the planner actually applied
/// -- rather than from guessing it back out of [mode] and [selectedQuality],
/// which is what let a remembered failure at one resolution mislabel an
/// unrelated transcode of a different resolution as the same failure.
StatsWhy? _why({
  required PlaybackPlan? plan,
  required PlaybackMode mode,
  required StatsFallback? lastFallback,
  required QualityRung selectedQuality,
  required Set<FailureKey> knownFailures,
  required int? sourceHeight,
  required String? sourceCodec,
  required StallRecord? recentStall,
  required DateTime? now,
}) {
  if (lastFallback != null) {
    return StatsWhyFallback(lastFallback.reason);
  }
  // A downloaded file may carry a stale plan from before it was recognised
  // as local; `mode` already folds that in, and nothing needs explaining
  // for local playback either way.
  if (mode == PlaybackMode.localFile || plan == null) return null;

  return switch (plan.reason) {
    // Direct play is the obvious case; only `mode == direct` ever reaches
    // it, and that already reads as "nothing to explain".
    PlanReason.directPlayAccepted => null,
    PlanReason.copyAccepted => const StatsWhyPlain(
      StatsWhyKind.containerNotDirect,
    ),
    PlanReason.copyRejectedByMime => const StatsWhyPlain(
      StatsWhyKind.copyRejectedByMime,
    ),
    PlanReason.shapeKnownToFail => _shapeKnownToFailWhy(
      knownFailures,
      sourceHeight,
      sourceCodec,
    ),
    PlanReason.recentStallOnPath => _recentStallWhy(recentStall, now),
    PlanReason.fixedRungRequested => StatsWhyCapped(selectedQuality),
    // All three mean the server offered nothing this device can take as-is,
    // so it re-encodes. On web the plan reports `webNeverDirectPlays` only
    // when there was no copy candidate either: a browser that gets a copy
    // carries `copyAccepted` instead, so this is never "every browser play
    // re-encodes", which is what a browser-specific sentence implied.
    PlanReason.noDirectPlayCandidate ||
    PlanReason.noCopyCandidate ||
    PlanReason.webNeverDirectPlays => const StatsWhyPlain(
      StatsWhyKind.serverReencoding,
    ),
    // Unreachable in practice: `_fallbackToTranscode` sets `lastFallback` in
    // the same breath it sets a plan with this reason, so the
    // `lastFallback != null` branch above always wins first. Kept only so
    // this switch stays exhaustive over `PlanReason`.
    PlanReason.fallbackFromFailure => const StatsWhyPlain(
      StatsWhyKind.switchedEarlier,
    ),
  };
}

/// The Why sentence for [PlanReason.shapeKnownToFail]: the remembered
/// failure that actually explains this transcode, or the generic sentence
/// when nothing in [knownFailures] matches this file's exact shape.
///
/// `FailureKey` (`playback_memory.dart`) and `FileShape`
/// (`playback_plan.dart`) both key remembered failures on codec *and*
/// height bucket together, because the planner does: a plan only carries
/// `shapeKnownToFail` when `knownFailures` contains an entry matching both.
/// Matching on codec alone here would let a failure remembered at one
/// resolution narrate a transcode of a different resolution of the same
/// codec, which is not what happened.
StatsWhy _shapeKnownToFailWhy(
  Set<FailureKey> knownFailures,
  int? sourceHeight,
  String? sourceCodec,
) {
  final remembered = _rememberedFailureCodec(
    knownFailures,
    sourceHeight,
    sourceCodec,
  );
  return remembered == null
      ? const StatsWhyPlain(StatsWhyKind.serverReencoding)
      : StatsWhyRemembered(remembered);
}

/// The Why for [PlanReason.recentStallOnPath]: how long ago the
/// stall that capped this plan happened, when the record is at hand.
StatsWhy _recentStallWhy(StallRecord? stall, DateTime? now) {
  if (stall == null || now == null) {
    return const StatsWhyPlain(StatsWhyKind.recentStall);
  }
  final minutes = now.difference(stall.at).inMinutes;
  return StatsWhyStalled(minutes < 1 ? 1 : minutes);
}

String? _rememberedFailureCodec(
  Set<FailureKey> knownFailures,
  int? sourceHeight,
  String? sourceCodec,
) {
  if (sourceCodec == null) return null;
  final bucket = FileShape.bucketHeight(sourceHeight);
  for (final key in knownFailures) {
    if (key.videoCodec == sourceCodec && key.heightBucket == bucket) {
      return key.videoCodec;
    }
  }
  return null;
}

/// English, for the clipboard; the panel words `StatsContext.quality`.
String _qualityLabel(QualityRung selected, QualityRung? effective) {
  if (selected.isAuto) {
    return effective == null ? 'Auto' : 'Auto -> ${effective.label}';
  }
  return selected.label;
}

String? _sourceLabel(
  int? height,
  String? codec,
  int? bitrateKbps,
  String? container,
) {
  final parts = <String>[if (height != null) '${height}p', ?codec];
  if (parts.isEmpty) return null;
  final tail = <String>[
    if (bitrateKbps != null) formatBitrate(bitrateKbps),
    ?container,
  ];
  return [parts.join(' '), ...tail].join(' - ');
}

String? _videoLabel(VideoTrack? track) {
  if (track == null) return null;
  final size = track.w != null && track.h != null
      ? '${track.w}x${track.h}'
      : null;
  final head = [?size, if (track.codec != null) track.codec!].join(' ');
  if (head.isEmpty) return null;
  final fps = track.fps;
  if (fps == null) return head;
  return '$head - ${_fps(fps)} fps';
}

String? _audioLabel(AudioTrack? track) {
  if (track == null) return null;
  final parts = <String>[
    if (track.codec != null) track.codec!,
    if (track.channels != null) track.channels!,
  ].join(' ');
  // `formatSampleRate` (media_info/stream_formatters.dart) keeps the
  // fraction (44.1 kHz), unlike a bare `~/ 1000` integer divide, which
  // rounds CD audio's 44100 Hz down to a misreported "44 kHz".
  final sampleRateLabel = formatSampleRate(track.samplerate);
  final tail = <String>[
    ?sampleRateLabel,
    if (track.language != null && track.language != 'und') track.language!,
  ];
  if (parts.isEmpty && tail.isEmpty) return null;
  return [if (parts.isNotEmpty) parts, ...tail].join(' - ');
}

/// mpv's `decoder-desc` names the hardware path in parentheses, for
/// example `h264 (vaapi)` or `h264 (mediacodec)`. A bare codec name is
/// software.
bool? _hardwareDecode(String? decoder) {
  if (decoder == null) return null;
  return decoder.contains('(');
}

/// Three decimals where they matter (23.976), none where they do not (25).
String _fps(double fps) {
  final rounded = fps.roundToDouble();
  if ((fps - rounded).abs() < 0.001) return rounded.toInt().toString();
  return fps.toStringAsFixed(3);
}

/// The first candidate's video codec, or null when there is no plan or
/// no candidate names one.
///
/// A plain loop rather than `candidates.map((c) => c.videoCodec)
/// .firstWhere((c) => c != null, orElse: () => null)`: that one-liner
/// does typecheck and behave correctly (both "no match" and "found
/// null" collapse to the same `orElse: () => null`), but it reads as
/// more clever than the job needs.
String? sourceCodecOf(PlanInputs? inputs) {
  if (inputs == null) return null;
  for (final candidate in inputs.candidates) {
    if (candidate.videoCodec != null) return candidate.videoCodec;
  }
  return null;
}

/// The source's HDR format and Dolby Vision profile, from the offer the
/// plan was made from. Null for SDR and for a source the server did not
/// describe.
({String format, int? dvProfile})? sourceHdrOf(PlanInputs? inputs) {
  final format = inputs?.sourceHdrFormat;
  if (format == null || format.isEmpty) return null;
  return (format: format, dvProfile: inputs!.sourceDolbyVisionProfile);
}

/// The container implied by the first candidate's MIME type, matching
/// [sourceCodecOf]'s "first candidate describes the source file" reading
/// (the same one `FileShape.fromCandidates` relies on for the failure
/// memory's key).
///
/// The base type before any `;` is one of the fixed set
/// `CodecString.build_mime_type/3` emits server-side
/// (`lib/mydia/streaming/codec_string.ex`), so this mirrors that mapping
/// rather than inventing one. `video/mp4` covers three source extensions
/// there (mp4, m4v, mov); the candidate does not say which one the file
/// actually was, so all three read as "mp4". Anything unrecognised (or
/// no plan at all) is null, which the Source row already omits
/// gracefully.
String? sourceContainerOf(PlanInputs? inputs) {
  if (inputs == null || inputs.candidates.isEmpty) return null;
  final baseType = inputs.candidates.first.mime.split(';').first.trim();
  return switch (baseType) {
    'video/mp4' => 'mp4',
    'video/x-matroska' => 'mkv',
    'video/webm' => 'webm',
    'video/mp2t' => 'ts',
    'video/x-msvideo' => 'avi',
    _ => null,
  };
}
