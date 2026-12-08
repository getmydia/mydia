/// One second of playback health, as the policy sees it.
library;

class HealthSample {
  const HealthSample({
    required this.at,
    required this.position,
    required this.bufferedAhead,
    required this.buffering,
    required this.playing,
    this.droppedFrames,
    this.throughputKbps,
    this.fault = false,
    this.interrupted = false,
  });

  /// Time since the monitor started or was last reset.
  final Duration at;
  final Duration position;

  /// How far past [position] the player has buffered. Never negative.
  final Duration bufferedAhead;
  final bool buffering;
  final bool playing;

  /// Frames dropped since the previous sample. Null when unknown, which the
  /// policy treats as unknown and never as zero.
  final int? droppedFrames;

  /// Measured delivery throughput. Null off native, or when mpv has none.
  final int? throughputKbps;

  /// An error event arrived since the previous sample.
  final bool fault;

  /// A track switch or seek happened since the previous sample. mpv
  /// rebuffers after either, and that says nothing about the link.
  final bool interrupted;

  @override
  String toString() =>
      'HealthSample(at: ${at.inSeconds}s, '
      'pos: ${position.inSeconds}s, ahead: ${bufferedAhead.inSeconds}s, '
      'buffering: $buffering, playing: $playing, dropped: $droppedFrames, '
      'kbps: $throughputKbps, fault: $fault, interrupted: $interrupted)';
}

/// One end of mpv's colour pipeline, as mpv names it: `video-params/*` for
/// the decoded source, `video-target-params/*` for what the output draws.
class ColorParams {
  const ColorParams({this.primaries, this.gamma, this.peakNits});

  /// `bt.709`, `bt.2020`, `display-p3`...
  final String? primaries;

  /// The transfer: `bt.1886`, `srgb`, `pq`, `hlg`...
  final String? gamma;

  /// `max-luma` in nits. mpv reports 203 (SDR white) for SDR, so only a PQ
  /// or HLG end has a peak worth showing.
  final double? peakNits;

  bool get isHdr => gamma == 'pq' || gamma == 'hlg';

  bool get isEmpty => primaries == null && gamma == null;

  @override
  bool operator ==(Object other) =>
      other is ColorParams &&
      other.primaries == primaries &&
      other.gamma == gamma &&
      other.peakNits == peakNits;

  @override
  int get hashCode => Object.hash(primaries, gamma, peakNits);
}

/// Cumulative counters read from the engine.
class FrameStats {
  const FrameStats({
    required this.droppedFrames,
    this.throughputKbps,
    this.targetGamma,
    this.colormatrix,
    this.outputColormatrix,
    this.sourceColor,
    this.outputColor,
    this.softwareRendering,
  });

  /// Whether the video output fell back to drawing frames on the CPU, for
  /// the stats panel. Null where the platform does not say, which is every
  /// platform but Linux (see `forks/media_kit_video/PATCHES.md` in
  /// getmydia/media_kit_hdr).
  final bool? softwareRendering;

  /// The decoded source's colour, for the stats panel. Null when unset.
  final ColorParams? sourceColor;

  /// What the video output draws to, for the stats panel. Null when unset.
  final ColorParams? outputColor;

  /// Total frames dropped since the source opened.
  final int droppedFrames;
  final int? throughputKbps;

  /// mpv's `video-target-params/gamma`, for the stats panel. Null when unset.
  final String? targetGamma;

  /// mpv's `video-params/colormatrix`, for the stats panel. Null when unset.
  final String? colormatrix;

  /// mpv's `video-out-params/colormatrix`, which reads `dolbyvision` once the
  /// RPU has been applied. Null when unset.
  final String? outputColormatrix;
}
