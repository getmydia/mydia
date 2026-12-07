import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/playback/playback_plan.dart';
import 'package:player/core/playback/stats/playback_stats.dart';
import 'package:player/core/playback/stats/stats_metrics.dart';
import 'package:player/core/playback/stats/stats_report.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/domain/models/quality_rung.dart';
import 'package:player/l10n/gen/app_localizations_en.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/player/stats_context_builder.dart';

const _hdrOutput = OutputDescriptionInfo(
  hdr: true,
  transfer: 'pq',
  primaries: 'bt2020',
  maxLuminance: 1000,
  referenceLuminance: 406,
);

const _sdrOutput = OutputDescriptionInfo(hdr: false, transfer: 'srgb');

const _sample = StatsSample(
  bufferedAhead: Duration(seconds: 10),
  position: Duration(minutes: 1),
);

StatsContext _context({
  OutputDescriptionInfo? description = _hdrOutput,
  String? appliedTransfer = 'pq',
  ColorParams? appliedOutputColor,
  HdrTonemapper? by = HdrTonemapper.player,
  String format = 'HDR10',
}) => StatsContext(
  mode: PlaybackMode.direct,
  qualityLabel: 'Original',
  duration: const Duration(minutes: 90),
  hdr: StatsHdr(format: format, by: by),
  outputDescription: description,
  appliedTransfer: appliedTransfer,
  appliedOutputColor: appliedOutputColor,
);

final _en = AppLocalizationsEn();

String _row(StatsSample sample, StatsContext context, StatsRowId id) =>
    _en.statsValue(
      statsRows(
        sample,
        context,
        StatsDensity.full,
      ).firstWhere((row) => row.id == id).value,
    );

void main() {
  test('hdr source on an hdr output reads hdrOutput with PQ and peak', () {
    expect(
      statsHdrFor(_sample, _context()),
      const StatsHdr(
        format: 'HDR10',
        by: HdrTonemapper.hdrOutput,
        transfer: 'PQ',
        peakNits: 1000,
      ),
    );
    expect(
      _row(_sample, _context(), StatsRowId.hdr),
      'HDR10, HDR output, PQ, peak 1000 nits',
    );
  });

  test('rpu applied on the dolbyvision matrix', () {
    const applied = StatsSample(
      bufferedAhead: Duration.zero,
      position: Duration.zero,
      outputColormatrix: 'dolbyvision',
    );
    // The source matrix alone is not evidence the RPU was used.
    const sourceOnly = StatsSample(
      bufferedAhead: Duration.zero,
      position: Duration.zero,
      colormatrix: 'dolbyvision',
    );
    expect(statsHdrFor(applied, _context())!.rpuApplied, isTrue);
    expect(statsHdrFor(sourceOnly, _context())!.rpuApplied, isFalse);
    expect(
      _row(applied, _context(), StatsRowId.hdr),
      'HDR10, RPU applied, HDR output, PQ, peak 1000 nits',
    );
  });

  test('sdr output reads playerLibplacebo', () {
    expect(
      statsHdrFor(
        _sample,
        _context(description: _sdrOutput, appliedTransfer: 'srgb'),
      ),
      const StatsHdr(format: 'HDR10', by: HdrTonemapper.playerLibplacebo),
    );
  });

  test('an hlg source on an hdr output reads the applied PQ target', () {
    // The plugin targets PQ on an HDR output whatever the source's transfer.
    expect(
      _row(_sample, _context(format: 'HLG'), StatsRowId.hdr),
      'HLG, HDR output, PQ, peak 1000 nits',
    );
  });

  test('an output with no known peak names the format alone', () {
    const unknownPeak = OutputDescriptionInfo(
      hdr: true,
      transfer: 'pq',
      primaries: 'bt2020',
      referenceLuminance: 203,
    );
    final context = _context(description: unknownPeak);
    expect(statsHdrFor(_sample, context), const StatsHdr(format: 'HDR10'));
    expect(_row(_sample, context, StatsRowId.hdr), 'HDR10');
  });

  test('an output with no known peak keeps the measured rpu', () {
    const applied = StatsSample(
      bufferedAhead: Duration.zero,
      position: Duration.zero,
      outputColormatrix: 'dolbyvision',
    );
    final context = _context(appliedTransfer: null);
    expect(
      statsHdrFor(applied, context),
      const StatsHdr(format: 'HDR10', rpuApplied: true),
    );
  });

  test('rpu applied on an sdr output reads playerLibplacebo', () {
    const applied = StatsSample(
      bufferedAhead: Duration.zero,
      position: Duration.zero,
      outputColormatrix: 'dolbyvision',
    );
    expect(
      statsHdrFor(
        applied,
        _context(description: _sdrOutput, appliedTransfer: 'auto'),
      ),
      const StatsHdr(
        format: 'HDR10',
        by: HdrTonemapper.playerLibplacebo,
        rpuApplied: true,
      ),
    );
  });

  test('the color row output side is the applied target', () {
    const source = StatsSample(
      bufferedAhead: Duration.zero,
      position: Duration.zero,
      sourceColor: ColorParams(primaries: 'bt.2020', gamma: 'pq'),
    );
    final applied = appliedOutputColorOf(
      const AppliedTarget(
        primaries: 'bt.2020',
        transfer: 'pq',
        peak: 1000,
        tagged: true,
      ),
    );
    expect(
      _row(source, _context(appliedOutputColor: applied), StatsRowId.color),
      _en.statsColorSourceToOutput(
        'bt.2020, pq',
        'bt.2020, pq, ${_en.statsColorPeak('1000')}',
      ),
    );
  });

  test('an auto target names no output side', () {
    expect(
      appliedOutputColorOf(
        const AppliedTarget(
          primaries: 'auto',
          transfer: 'auto',
          peak: null,
          tagged: false,
        ),
      ),
      isNull,
    );
    expect(appliedOutputColorOf(null), isNull);
  });

  test('a server transcode stays the server\'s', () {
    expect(
      statsHdrFor(_sample, _context(by: HdrTonemapper.server))!.by,
      HdrTonemapper.server,
    );
  });

  test('display row carries the description', () {
    expect(
      _row(_sample, _context(), StatsRowId.display),
      'PQ bt.2020, ref 406 nits, max 1000 nits',
    );
    expect(
      _row(_sample, _context(description: _sdrOutput), StatsRowId.display),
      'SDR',
    );
  });

  test('the copied stats carry the same text', () {
    final text = statsClipboardText(_sample, _context(), appVersion: '1.0');
    expect(text, contains('HDR: HDR10, HDR output, PQ, peak 1000 nits'));
    expect(text, contains('Display: PQ bt.2020, ref 406 nits, max 1000 nits'));
  });

  test('without a description the macOS wording is untouched', () {
    final context = _context(description: null, appliedTransfer: null);
    expect(statsHdrFor(_sample, context), context.hdr);
    expect(
      statsRows(
        _sample,
        context,
        StatsDensity.full,
      ).any((row) => row.id == StatsRowId.display),
      isFalse,
    );
  });

  StatsContext build({
    SurfaceIneligibleReason? reason,
    ({String format, int? dvProfile})? sourceHdr = (
      format: 'HDR10',
      dvProfile: null,
    ),
  }) => buildStatsContext(
    plan: const DirectPlayPlan(reason: PlanReason.directPlayAccepted),
    isDownloadedSource: false,
    selectedQuality: QualityRung.original,
    effectiveQuality: null,
    duration: const Duration(minutes: 90),
    lastFallback: null,
    knownFailures: const {},
    sourceHeight: 2160,
    sourceCodec: 'hevc',
    sourceHdr: sourceHdr,
    sourceBitrateKbps: 30000,
    sourceContainer: 'mkv',
    videoTrack: null,
    audioTrack: null,
    linkLabel: null,
    linkHealthy: true,
    surfaceIneligibleReason: reason,
  );

  test('why row says noHdrColorManagement when wayland lacks it', () {
    final context = build(reason: SurfaceIneligibleReason.noColorManagement);
    expect(context.why, const StatsWhyPlain(StatsWhyKind.noHdrColorManagement));
    expect(
      _en.statsWhyText(context.why!),
      'Compositor has no HDR colour management',
    );
  });

  test('other ineligible reasons and SDR sources have no Why', () {
    expect(build(reason: SurfaceIneligibleReason.notWayland).why, isNull);
    expect(build().why, isNull);
    expect(
      build(
        reason: SurfaceIneligibleReason.noColorManagement,
        sourceHdr: null,
      ).why,
      isNull,
    );
  });
}
