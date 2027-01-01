import 'dart:async';

import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:material_ui/material_ui.dart';

import '../../core/player/subtitle_language_prefs.dart';
import '../../core/theme/colors.dart';
import '../../core/theme/depth_tokens.dart';
import '../../core/theme/palette.dart';
import '../../domain/models/subtitle_candidate.dart';
import '../../domain/models/subtitle_search_outcome.dart';
import '../../domain/models/subtitle_track.dart';
import '../../l10n/l10n.dart';
import 'osd_sheet.dart';
import 'subtitle_search_results.dart';
import 'subtitle_size_stepper.dart';

export '../../domain/models/subtitle_search_outcome.dart';

/// What the subtitle sheet resolved to when it closed.
///
/// Three outcomes, not the `SubtitleTrack?` this sheet used to return.
/// `showModalBottomSheet` resolves to `null` on a barrier tap or a back
/// gesture, which made a dismissal indistinguishable from choosing "Off" --
/// harmless while the sheet only ever returned instantly, but not once
/// picking a track can itself take a while: a viewer backing out of the
/// sheet while a pick is still resolving must leave that pick alone, not
/// silently turn subtitles off. `player_screen.dart` switches on which of
/// these three it got instead of guessing from a null.
sealed class SubtitleTrackSelection {
  const SubtitleTrackSelection();
}

/// The viewer picked a track, whether it was already on the file or was
/// just downloaded.
final class SubtitleTrackPicked extends SubtitleTrackSelection {
  final SubtitleTrack track;
  const SubtitleTrackPicked(this.track);
}

/// The viewer picked "Off".
final class SubtitleTrackOff extends SubtitleTrackSelection {
  const SubtitleTrackOff();
}

/// The sheet closed with no choice made: a barrier tap or a back gesture.
final class SubtitleTrackSelectionCancelled extends SubtitleTrackSelection {
  const SubtitleTrackSelectionCancelled();
}

enum _SheetMode { tracks, searching, results, downloading }

/// The line to show a viewer for [error]: its own message when it was
/// written for one, and [fallback] for everything else.
String _viewerMessage(AppLocalizations l10n, Object error, String fallback) {
  if (error is! SubtitleActionException) return fallback;
  final issue = error.issue;
  return issue == null
      ? error.message ?? fallback
      : l10n.subtitleIssueText(issue);
}

/// Shows a bottom sheet for selecting a subtitle track, or for searching for
/// and downloading one that is not already on the file.
///
/// Never resolves to a bare `null`: see [SubtitleTrackSelection] for why a
/// dismissal is reported distinctly from choosing "Off".
Future<SubtitleTrackSelection> showSubtitleTrackSelector(
  BuildContext context,
  List<SubtitleTrack> tracks,
  SubtitleTrack? currentTrack, {
  required Future<SubtitleSearchOutcome> Function(List<String>) onSearch,
  required Future<SubtitleTrack> Function(SubtitleCandidate) onDownload,
  required ValueListenable<int?> subtitleDelayMs,
  required bool canSaveDelay,
  required Future<void> Function(int deltaMs) onNudgeSubtitleDelay,
  required Future<void> Function() onResetSubtitleDelay,
  required Future<void> Function() onSaveSubtitleDelay,
}) async {
  final result = await showOsdBottomSheet<SubtitleTrackSelection>(
    context: context,
    isScrollControlled: true,
    builder: (context) => SubtitleTrackSelectorSheet(
      tracks: tracks,
      currentTrack: currentTrack,
      onSearch: onSearch,
      onDownload: onDownload,
      subtitleDelayMs: subtitleDelayMs,
      canSaveDelay: canSaveDelay,
      onNudgeSubtitleDelay: onNudgeSubtitleDelay,
      onResetSubtitleDelay: onResetSubtitleDelay,
      onSaveSubtitleDelay: onSaveSubtitleDelay,
    ),
  );
  return result ?? const SubtitleTrackSelectionCancelled();
}

/// Bottom sheet widget for subtitle track selection and search.
class SubtitleTrackSelectorSheet extends StatefulWidget {
  final List<SubtitleTrack> tracks;
  final SubtitleTrack? currentTrack;
  final Future<SubtitleSearchOutcome> Function(List<String>) onSearch;
  final Future<SubtitleTrack> Function(SubtitleCandidate) onDownload;

  /// The delay row's current total (stored + live nudge), or `null` to
  /// hide the row entirely -- no track selected, or the stored offsets
  /// never loaded. A `ValueListenable`, not a plain value, because this
  /// sheet is a separate route from `player_screen.dart`'s own build
  /// method: a `setState` there would never reach a widget rebuilt here.
  final ValueListenable<int?> subtitleDelayMs;

  /// Whether the row's Save button should be offered at all, computed by
  /// the caller from `canSaveSubtitleDelay(currentTrack?.id)`
  /// (`subtitle_track_builder.dart`) -- false for an mpv-native track,
  /// whose id the next session's mpv probe has no reason to reproduce. Not
  /// itself reactive: unlike [subtitleDelayMs], [currentTrack] cannot
  /// change while this sheet is open (picking a different track closes it),
  /// so a plain bool captured at construction is enough. The nudge and
  /// Reset stay available regardless -- the delay still applies for the
  /// current session; only persistence is unavailable.
  final bool canSaveDelay;

  final Future<void> Function(int deltaMs) onNudgeSubtitleDelay;
  final Future<void> Function() onResetSubtitleDelay;
  final Future<void> Function() onSaveSubtitleDelay;

  const SubtitleTrackSelectorSheet({
    super.key,
    required this.tracks,
    this.currentTrack,
    required this.onSearch,
    required this.onDownload,
    required this.subtitleDelayMs,
    required this.canSaveDelay,
    required this.onNudgeSubtitleDelay,
    required this.onResetSubtitleDelay,
    required this.onSaveSubtitleDelay,
  });

  /// The empty state's search button.
  ///
  /// A key rather than a type finder, because `FilledButton.icon` builds a
  /// private `_FilledButtonWithIcon` and `find.byType(FilledButton)` compares
  /// `runtimeType` exactly, so it would match nothing.
  static const Key emptySearchKey = Key('subtitle-sheet-empty-search');

  @override
  State<SubtitleTrackSelectorSheet> createState() =>
      _SubtitleTrackSelectorSheetState();
}

class _SubtitleTrackSelectorSheetState
    extends State<SubtitleTrackSelectorSheet> {
  _SheetMode _mode = _SheetMode.tracks;
  List<String> _languages = SubtitleLanguagePrefs.defaults;
  SubtitleSearchOutcome? _outcome;
  String? _error;

  /// Whether the chips include [SubtitleCandidate.moreSearchLanguages].
  bool _showAllLanguages = false;

  /// Separate from [_error]: that field belongs to the search/download flow
  /// (`_SheetMode.results`), which this delay row is not part of -- it stays
  /// visible in `_SheetMode.tracks` regardless of what a search attempt is
  /// doing.
  String? _delayError;

  @override
  void initState() {
    super.initState();
    unawaited(_loadLanguages());
  }

  Future<void> _loadLanguages() async {
    final languages = await SubtitleLanguagePrefs.load();
    if (!mounted) return;
    setState(() => _languages = languages);
  }

  Future<void> _search() async {
    setState(() {
      _mode = _SheetMode.searching;
      _error = null;
    });
    try {
      final outcome = await widget.onSearch(_languages);
      if (!mounted) return;
      setState(() {
        _outcome = outcome;
        final issue = outcome.issue;
        _error = issue == null
            ? outcome.error
            : context.l10n.subtitleIssueText(issue);
        _mode = _SheetMode.results;
      });
    } catch (e) {
      // An arbitrary exception's own text is never shown to a viewer -- a
      // transport failure stringifies to an `OperationException` dump.
      // Logged instead, the same split `player_screen.dart`'s own
      // subtitle-fetch failure uses. Only a [SubtitleActionException],
      // whose message was written for a viewer, is rendered as-is.
      debugPrint('[SubtitleTrackSelectorSheet] Search failed: $e');
      if (!mounted) return;
      setState(() {
        _outcome = const SubtitleSearchOutcome(results: [], providers: []);
        _error = _viewerMessage(
          context.l10n,
          e,
          context.l10n.subtitleSearchFailed,
        );
        _mode = _SheetMode.results;
      });
    }
  }

  void _toggleLanguage(String code) {
    // A search already in flight owns the languages it was called with;
    // changing them here would not affect that request.
    if (_mode == _SheetMode.searching) return;

    final isRemoving = _languages.contains(code);
    // At least one language has to stay selected -- an empty list would
    // silently re-run the search against nothing rather than refuse the tap.
    if (isRemoving && _languages.length == 1) return;

    final languages = isRemoving
        ? _languages.where((l) => l != code).toList()
        : [..._languages, code];
    setState(() => _languages = languages);
    unawaited(SubtitleLanguagePrefs.save(languages));

    // Results already on screen reflect the old language list, and leaving
    // them up would silently mislabel them as matching the new one.
    if (_mode == _SheetMode.results) {
      unawaited(_search());
    }
  }

  Future<void> _download(SubtitleCandidate candidate) async {
    // A second tap -- another result, or the same one twice -- while the
    // first is still in flight must not issue a second download. `_mode` is
    // set synchronously below, before anything is awaited, so this is safe
    // even against two taps landing in the same frame.
    if (_mode == _SheetMode.downloading) return;

    setState(() {
      _mode = _SheetMode.downloading;
      _error = null;
    });
    try {
      final track = await widget.onDownload(candidate);
      if (!mounted) return;
      Navigator.of(context).pop(SubtitleTrackPicked(track));
    } catch (e) {
      debugPrint('[SubtitleTrackSelectorSheet] Download failed: $e');
      if (!mounted) return;
      setState(() {
        _mode = _SheetMode.results;
        _error = _viewerMessage(
          context.l10n,
          e,
          context.l10n.subtitleDownloadFailed,
        );
      });
    }
  }

  // The three delay-row actions below all wrap a caller-supplied `Future<void>
  // Function()`-shaped callback that `_SubtitleDelayRow` otherwise wires
  // straight to an IconButton/TextButton's `onPressed`. `onPressed` is a
  // `VoidCallback`, so a bare `() => onNudge(-100)` would discard the
  // returned Future -- Dart allows it (a `T Function()` is assignable to
  // `void Function()`), but any rejection then escapes as an unhandled
  // exception with no error state anywhere in the sheet. Each handler here
  // awaits its action and turns a rejection into `_delayError` instead.

  Future<void> _handleNudge(int deltaMs) async {
    setState(() => _delayError = null);
    try {
      await widget.onNudgeSubtitleDelay(deltaMs);
    } catch (e) {
      debugPrint('[SubtitleTrackSelectorSheet] Delay nudge failed: $e');
      if (!mounted) return;
      setState(() {
        _delayError = _viewerMessage(
          context.l10n,
          e,
          context.l10n.subtitleDelayAdjustFailed,
        );
      });
    }
  }

  Future<void> _handleReset() async {
    setState(() => _delayError = null);
    try {
      await widget.onResetSubtitleDelay();
    } catch (e) {
      debugPrint('[SubtitleTrackSelectorSheet] Delay reset failed: $e');
      if (!mounted) return;
      setState(() {
        _delayError = _viewerMessage(
          context.l10n,
          e,
          context.l10n.subtitleDelayResetFailed,
        );
      });
    }
  }

  Future<void> _handleSave() async {
    setState(() => _delayError = null);
    try {
      await widget.onSaveSubtitleDelay();
    } catch (e) {
      debugPrint('[SubtitleTrackSelectorSheet] Delay save failed: $e');
      if (!mounted) return;
      setState(() {
        _delayError = _viewerMessage(
          context.l10n,
          e,
          context.l10n.subtitleDelaySaveFailed,
        );
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    return Material(
      type: MaterialType.transparency,
      child: Container(
        padding: const EdgeInsets.symmetric(vertical: 20),
        constraints: BoxConstraints(
          maxHeight: MediaQuery.of(context).size.height * 0.85,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20),
              child: Text(
                context.l10n.commonSubtitles,
                style: Theme.of(context).textTheme.titleLarge?.copyWith(
                  color: palette.textPrimary,
                  fontWeight: FontWeight.bold,
                ),
              ),
            ),
            const SizedBox(height: 16),
            Flexible(child: _buildBody(context)),
          ],
        ),
      ),
    );
  }

  Widget _buildBody(BuildContext context) {
    return switch (_mode) {
      _SheetMode.tracks => _buildTracks(context),
      _SheetMode.searching => _buildProgress(
        context.l10n.subtitleSearchSearching,
      ),
      _SheetMode.downloading => _buildProgress(
        context.l10n.subtitleSearchDownloading,
      ),
      _SheetMode.results => _buildResults(context),
    };
  }

  Widget _buildTracks(BuildContext context) {
    final palette = context.palette;
    return SingleChildScrollView(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _TrackTile(
            title: context.l10n.commonOff,
            isSelected: widget.currentTrack == null,
            onTap: () => Navigator.of(context).pop(const SubtitleTrackOff()),
          ),
          const Divider(color: DepthTokens.osdDivider, height: 1),
          // The state a subtitle-less file now lands in every time, since the
          // button that opens this sheet is no longer gated on the track
          // count. A grey line stating the problem would be a dead end; the
          // search that fixes it belongs right here rather than below the
          // delay row and a divider.
          //
          // `width: double.infinity` is what lets the inner column centre:
          // the enclosing column is `crossAxisAlignment: start`, so an
          // intrinsically-sized child would sit hard against the left edge.
          // `mainAxisSize: min` is required too, because this sits inside a
          // `SingleChildScrollView` and the vertical constraint is unbounded.
          if (widget.tracks.isEmpty)
            SizedBox(
              width: double.infinity,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(20, 28, 20, 28),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.center,
                  children: [
                    Text(
                      context.l10n.subtitleNoTracks,
                      style: TextStyle(color: palette.textSecondary),
                      textAlign: TextAlign.center,
                    ),
                    const SizedBox(height: 16),
                    FilledButton.icon(
                      key: SubtitleTrackSelectorSheet.emptySearchKey,
                      onPressed: _search,
                      icon: const Icon(Icons.search),
                      label: Text(context.l10n.subtitleSearchOnline),
                      // Explicit colours, not the ambient theme: the sheet
                      // sits on the dark OSD material, so a themed button
                      // would inherit the wrong contrast.
                      style: FilledButton.styleFrom(
                        backgroundColor: palette.textPrimary,
                        foregroundColor: palette.background,
                      ),
                    ),
                  ],
                ),
              ),
            )
          else
            ...widget.tracks.map(
              (track) => _TrackTile(
                title: context.l10n.subtitleTrackName(track),
                subtitle: track.embedded
                    ? context.l10n.subtitleTrackEmbedded
                    : context.l10n.subtitleTrackExternal,
                isSelected: widget.currentTrack?.id == track.id,
                onTap: () =>
                    Navigator.of(context).pop(SubtitleTrackPicked(track)),
              ),
            ),
          // Hidden entirely (delayMs null) with no track selected or the
          // stored offsets never loaded -- see `subtitleDelayMs`'s dartdoc.
          // Reactive because a keyboard nudge or the initial load can
          // change the value while this sheet is already open.
          ValueListenableBuilder<int?>(
            valueListenable: widget.subtitleDelayMs,
            builder: (context, delayMs, _) {
              if (delayMs == null) return const SizedBox.shrink();
              return Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Divider(color: DepthTokens.osdDivider, height: 1),
                  _SubtitleDelayRow(
                    delayMs: delayMs,
                    canSave: widget.canSaveDelay,
                    onNudge: _handleNudge,
                    onReset: _handleReset,
                    onSave: _handleSave,
                  ),
                  if (_delayError != null)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(20, 4, 20, 0),
                      child: Text(
                        _delayError!,
                        style: const TextStyle(color: AppColors.warningText),
                      ),
                    ),
                ],
              );
            },
          ),
          // Always shown: the size applies to whichever track is picked
          // next, and it is a device setting, not a per-track one.
          const Divider(color: DepthTokens.osdDivider, height: 1),
          const SubtitleSizeStepper(),
          // Only with tracks present. With none, the empty state above is
          // already the search affordance, and two in one sheet reads as two
          // different actions.
          if (widget.tracks.isNotEmpty) ...[
            const Divider(color: DepthTokens.osdDivider, height: 1),
            ListTile(
              leading: Icon(Icons.search, color: palette.textSecondary),
              title: Text(
                context.l10n.subtitleSearchOnline,
                style: TextStyle(color: palette.textPrimary),
              ),
              onTap: _search,
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildProgress(String label) {
    final palette = context.palette;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 40),
      child: Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            CircularProgressIndicator(color: palette.primaryOnOsd),
            const SizedBox(height: 16),
            Text(label, style: TextStyle(color: palette.textSecondary)),
          ],
        ),
      ),
    );
  }

  Widget _buildResults(BuildContext context) {
    final outcome =
        _outcome ?? const SubtitleSearchOutcome(results: [], providers: []);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: TextButton.icon(
            onPressed: () => setState(() => _mode = _SheetMode.tracks),
            icon: const Icon(Icons.arrow_back, size: 18),
            label: Text(context.l10n.subtitleBackToTracks),
            style: TextButton.styleFrom(
              foregroundColor: context.palette.textSecondary,
            ),
          ),
        ),
        _buildLanguageChips(),
        if (_error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 0),
            child: Text(
              _error!,
              style: const TextStyle(color: AppColors.warningText),
            ),
          ),
        const SizedBox(height: 12),
        Flexible(
          child: SubtitleSearchResults(
            results: outcome.results,
            providers: outcome.providers,
            languages: _languages,
            onSelect: _download,
          ),
        ),
      ],
    );
  }

  Widget _buildLanguageChips() {
    // The curated roster plus whatever is actually selected: a device
    // locale outside the roster (rarer languages the curated list omits)
    // must still get a chip, or it would be silently unremovable. Built as
    // a set so the extra language does not appear twice when it is already
    // in the roster.
    final codes = {
      ...SubtitleCandidate.searchLanguages,
      if (_showAllLanguages) ...SubtitleCandidate.moreSearchLanguages,
      ..._languages,
    };
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // Every language together is taller than a phone's sheet, so the
        // chips scroll on their own and leave room for the results.
        ConstrainedBox(
          constraints: BoxConstraints(
            maxHeight: MediaQuery.sizeOf(context).height * 0.35,
          ),
          child: SingleChildScrollView(
            padding: const EdgeInsets.symmetric(horizontal: 20),
            child: Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                for (final code in codes)
                  _LanguageChip(
                    key: ValueKey('language-chip-$code'),
                    code: code,
                    isSelected: _languages.contains(code),
                    onTap: () => _toggleLanguage(code),
                  ),
              ],
            ),
          ),
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: TextButton.icon(
            onPressed: () =>
                setState(() => _showAllLanguages = !_showAllLanguages),
            icon: Icon(
              _showAllLanguages ? Icons.expand_less : Icons.expand_more,
              size: 18,
            ),
            label: Text(
              _showAllLanguages
                  ? context.l10n.subtitleSearchFewerLanguages
                  : context.l10n.subtitleSearchMoreLanguages,
            ),
            style: TextButton.styleFrom(
              foregroundColor: context.palette.textSecondary,
            ),
          ),
        ),
      ],
    );
  }
}

class _LanguageChip extends StatelessWidget {
  final String code;
  final bool isSelected;
  final VoidCallback onTap;

  const _LanguageChip({
    super.key,
    required this.code,
    required this.isSelected,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final label = context.l10n.languageName(code) ?? code.toUpperCase();
    return Material(
      color: isSelected
          ? palette.primaryOnOsd
          : Colors.white.withValues(alpha: 0.06),
      borderRadius: BorderRadius.circular(20),
      child: InkWell(
        onTap: onTap,
        borderRadius: BorderRadius.circular(20),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
          child: Text(
            label,
            style: TextStyle(
              color: isSelected ? palette.onPrimary : palette.textPrimary,
              fontSize: 13,
              fontWeight: isSelected ? FontWeight.w600 : FontWeight.normal,
            ),
          ),
        ),
      ),
    );
  }
}

/// Individual track selection tile.
class _TrackTile extends StatelessWidget {
  final String title;
  final String? subtitle;
  final bool isSelected;
  final VoidCallback onTap;

  const _TrackTile({
    required this.title,
    this.subtitle,
    required this.isSelected,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    return ListTile(
      title: Text(
        title,
        style: TextStyle(
          color: palette.textPrimary,
          fontWeight: isSelected ? FontWeight.bold : FontWeight.normal,
        ),
      ),
      subtitle: subtitle != null
          ? Text(subtitle!, style: TextStyle(color: palette.textSecondary))
          : null,
      trailing: isSelected
          ? Icon(Icons.check, color: palette.primaryOnOsd)
          : null,
      onTap: onTap,
    );
  }
}

/// The delay row: steppers, the current value, Reset and Save -- the same
/// actions the `z`/`shift+z` keyboard shortcut reaches on desktop, so touch
/// and TV have an equivalent way in.
class _SubtitleDelayRow extends StatelessWidget {
  final int delayMs;

  /// Whether to offer Save at all -- see `canSaveDelay`'s dartdoc on
  /// [SubtitleTrackSelectorSheet] for why an mpv-native track omits it
  /// while keeping the steppers and Reset.
  final bool canSave;
  final Future<void> Function(int deltaMs) onNudge;
  final Future<void> Function() onReset;
  final Future<void> Function() onSave;

  const _SubtitleDelayRow({
    required this.delayMs,
    required this.canSave,
    required this.onNudge,
    required this.onReset,
    required this.onSave,
  });

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8),
            child: Text(
              context.l10n.subtitleDelayTitle,
              style: TextStyle(color: palette.textSecondary, fontSize: 13),
            ),
          ),
          Row(
            children: [
              IconButton(
                key: const ValueKey('subtitle-delay-decrement'),
                icon: Icon(
                  Icons.remove_circle_outline,
                  color: palette.textPrimary,
                ),
                tooltip: context.l10n.subtitleDelayAmount('-100'),
                onPressed: () => onNudge(-100),
              ),
              Expanded(
                child: Center(
                  child: Text(
                    context.l10n.subtitleDelayAmount(
                      '${delayMs >= 0 ? '+' : ''}$delayMs',
                    ),
                    style: TextStyle(
                      color: palette.textPrimary,
                      fontWeight: FontWeight.bold,
                    ),
                  ),
                ),
              ),
              IconButton(
                key: const ValueKey('subtitle-delay-increment'),
                icon: Icon(
                  Icons.add_circle_outline,
                  color: palette.textPrimary,
                ),
                tooltip: context.l10n.subtitleDelayAmount('+100'),
                onPressed: () => onNudge(100),
              ),
            ],
          ),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton(
                key: const ValueKey('subtitle-delay-reset'),
                onPressed: onReset,
                child: Text(context.l10n.commonReset),
              ),
              if (canSave)
                TextButton(
                  key: const ValueKey('subtitle-delay-save'),
                  onPressed: onSave,
                  child: Text(context.l10n.commonSave),
                ),
            ],
          ),
        ],
      ),
    );
  }
}
