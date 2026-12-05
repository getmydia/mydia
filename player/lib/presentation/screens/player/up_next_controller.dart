import 'dart:async';

import 'package:flutter/foundation.dart';

import '../../../domain/sources/playback_sequence.dart';
import '../../widgets/video_controls/up_next_countdown.dart';
import '../../widgets/video_controls/up_next_policy.dart';
import 'session/playback_session_types.dart';

/// Whether the player is playing now, and its play/pause stream. Null when
/// there is no player.
typedef PlayingSignal = ({bool playing, Stream<bool> changes});

/// Leaves for another episode. The screen saves progress and routes.
typedef EpisodeNavigator = Future<void> Function(
  String episodeId,
  String fileId,
  String title, {
  required int seasonNumber,
});

/// The season being played, the "Up Next" prompt and its countdown, and
/// previous/next navigation.
///
/// A sequence ([setSequence]), the previous and next item of the listing a
/// scene was opened from, takes over from the season while it is set.
///
/// Holds no `BuildContext` and no `ref`. Every load-generation check stays
/// in the screen: [setSeason] is only ever handed a current answer.
class UpNextController {
  UpNextController({
    required this.fetchSeason,
    required this.isDownloaded,
    required this.navigate,
    required this.navigateSequence,
    required this.playingSignal,
    required this.isEpisode,
    required this.hasShow,
    required this.seasonNumber,
    required this.isDownloadedSource,
    required this.mounted,
    required this.onChanged,
  });

  final Future<List<PlaybackEpisode>?> Function(int seasonNumber) fetchSeason;

  /// Whether [episodeId] is on this device. May throw; a failure means no
  /// offer.
  final Future<bool> Function(String episodeId) isDownloaded;
  final EpisodeNavigator navigate;

  /// Leaves for a neighbour of the sequence. The screen saves progress and
  /// routes.
  final Future<void> Function(SequenceNeighbour n) navigateSequence;
  final PlayingSignal? Function() playingSignal;
  final bool Function() isEpisode;
  final bool Function() hasShow;
  final int? Function() seasonNumber;
  final bool Function() isDownloadedSource;
  final bool Function() mounted;

  /// Rebuild the screen. Called only while [mounted].
  final VoidCallback onChanged;

  List<PlaybackEpisode>? _seasonEpisodes;
  int? _currentIndex;
  SequenceNeighbours? _sequence;

  /// The next season's episodes, fetched lazily the first time the viewer
  /// reaches the end of the current season.
  List<PlaybackEpisode>? _nextSeasonEpisodes;

  /// Whether the next-season lookup has run, whatever its outcome.
  ///
  /// Separate from [_nextSeasonEpisodes] being null, because "fetched and
  /// there is no next season" and "not fetched yet" must not look the same:
  /// [onPositionTick] runs on every position tick, so conflating them
  /// would refetch a missing season several times a second.
  bool _nextSeasonResolved = false;

  bool _showing = false;
  bool _cancelled = false;

  /// Whether [onPlaybackCompleted] already advanced out of this file.
  bool _completionHandled = false;

  /// Whether a navigation has started for this file (see [_go]). The screen
  /// saves progress before it routes, and the file ending meanwhile must not
  /// start a second navigation that lands somewhere the viewer did not ask
  /// for.
  bool get _navigating => _navigation != null;

  /// The navigation in flight, as an identity token: one settling late after
  /// a [reset] must not clear the flag of a navigation started since.
  Object? _navigation;

  /// The file's time left and a scene's prompt window, from [trackEnd].
  Duration? _endRemaining;
  Duration _sceneWindow = kUpNextCountdown;

  /// Whether the file has a detected credits segment, from the last
  /// [onPositionTick]. Without one the prompt opened on a guess (the last
  /// [upNextFallbackWindow]), so it rides to the real end of the file instead
  /// of leaving on a timer that would cut off whatever plays after the guess.
  bool _creditsKnown = true;

  /// Whether the prompt on screen waits for the file to end, set in [_show]:
  /// an episode with no credits segment, whose ring tracks the time left and
  /// whose next episode starts in [onPlaybackCompleted].
  bool _awaitingEnd = false;

  /// Set when the file ended before the prompt for a no-credits episode
  /// could open: the next-season fetch or the download check was still in
  /// flight, or the fallback window never opened at all because the runtime
  /// the screen was given overshoots the file. [_show] then advances at once.
  bool _advanceWhenShown = false;

  /// The resolved next episode, or null when nothing is on offer. Non-null
  /// implies playable: `UpNextTarget` cannot be built without a file id.
  UpNextTarget? _target;

  UpNextCountdown? _countdown;

  /// Tracks the player's playing stream while the prompt is up, so a pause
  /// holds the countdown and a resume releases it. Created alongside the
  /// countdown in [_show] and torn down everywhere the countdown is:
  /// [cancel], [playNext], [playPrevious], and [dispose]. There is no other
  /// playing-stream listener in the screen for it to piggyback on: the old
  /// countdown polled the player's playing state inside its own tick, which
  /// is exactly the coupling [UpNextCountdown] was built without.
  StreamSubscription<bool>? _playingSub;

  bool get showing => _showing;
  UpNextTarget? get target => _target;
  UpNextCountdown? get countdown => _countdown;

  /// Whether a sequence is set; see [setSequence].
  bool get hasSequence => _sequence != null;

  /// Whether a previous item exists: in the sequence when one is set, else
  /// in the current season's episode list.
  bool get hasPrevious {
    final sequence = _sequence;
    if (sequence != null) return sequence.previous != null;
    return _seasonEpisodes != null &&
        _currentIndex != null &&
        _currentIndex! > 0;
  }

  /// Whether a next item exists: in the sequence when one is set, else in
  /// the current season's episode list.
  bool get hasNext {
    final sequence = _sequence;
    if (sequence != null) return sequence.next != null;
    return _seasonEpisodes != null &&
        _currentIndex != null &&
        _currentIndex! < _seasonEpisodes!.length - 1;
  }

  /// Pure; the screen wraps it in `setState`.
  void setSequence(SequenceNeighbours neighbours) => _sequence = neighbours;

  /// Pure; the screen wraps it in `setState`.
  void clearSequence() => _sequence = null;

  /// Pure; the screen wraps it in `setState`.
  void setSeason(
    List<PlaybackEpisode> episodes, {
    required String currentEpisodeId,
  }) {
    _seasonEpisodes = episodes;
    _currentIndex = episodes.indexWhere((ep) => ep.id == currentEpisodeId);
    // No position tick follows the end of the file, so an end that arrived
    // before the season did resolves its target now. In a microtask, outside
    // the caller's `setState`, since resolving may rebuild and navigate.
    if (_advanceWhenShown) {
      scheduleMicrotask(() {
        if (_advanceWhenShown) onPositionTick(creditsKnown: _creditsKnown);
      });
    }
  }

  /// Pure; the screen wraps it in `setState`.
  void clearSeason() {
    _seasonEpisodes = null;
    _currentIndex = null;
  }

  /// Forgets the next-season lookup, for a media change.
  void resetNextSeason() {
    _nextSeasonEpisodes = null;
    _nextSeasonResolved = false;
  }

  /// Feeds the playback position to the prompt, on every position tick.
  /// Neither a scene nor an episode without a credits segment advances on a
  /// timer: the ring shows the file's own time left, and
  /// [onPlaybackCompleted] is what moves on.
  void trackEnd({required Duration position, required Duration duration}) {
    if (duration <= Duration.zero) return;
    _sceneWindow = sceneUpNextWindow(duration);
    final remaining = duration - position;
    _endRemaining = remaining;
    // Back away from the end (a seek): the end that deferred an advance is no
    // longer where the viewer is, and a later real end must be able to
    // advance again.
    if (remaining > sceneEndTolerance) dropDeferredAdvance();
    if (_sequence != null || _awaitingEnd) _countdown?.setRemaining(remaining);
  }

  /// Forgets an end of the file that is still resolving its next episode
  /// (see [_advanceWhenShown]), for a seek back into the file. A later real
  /// end advances again.
  void dropDeferredAdvance() {
    if (!_advanceWhenShown) return;
    _advanceWhenShown = false;
    _completionHandled = false;
  }

  /// The player reached the end of the file. For a scene of a sequence, and
  /// for an episode with no credits segment, this is the only automatic way
  /// to the next item, so it can never leave before the file ends. A
  /// dismissed prompt blocks it; an episode with credits is left to its
  /// credits countdown.
  ///
  /// [creditsKnown] is whether the file has a detected credits segment, as
  /// for [onPositionTick]. An episode without one advances here even when
  /// its prompt has not opened yet: the prompt is resolved first, and [_show]
  /// moves on as soon as it has a target.
  void onPlaybackCompleted({bool creditsKnown = true}) {
    if (_completionHandled || _navigating) return;
    final sequence = _sequence;
    if (sequence != null && sequence.next == null) return;
    if (sequence == null && creditsKnown && !_awaitingEnd) return;
    // mpv also reports the end of a stream that died mid-file. Only a known
    // position near the end counts as the file finishing.
    final remaining = _endRemaining;
    if (remaining != null && remaining > sceneEndTolerance) return;
    if (sequence != null || (_showing && _target != null)) {
      _completionHandled = true;
      playNext(fromAutoCountdown: true);
      return;
    }
    if (_cancelled) return;
    _completionHandled = true;
    _advanceWhenShown = true;
    onPositionTick(creditsKnown: false);
  }

  /// Show the "Up Next" overlay if conditions are met. Called on position
  /// ticks once [shouldOfferUpNext] says the credits have started.
  ///
  /// [creditsKnown] is whether the file has a detected credits segment (see
  /// [hasCreditsSegment]). Without one, the prompt waits for the end of the
  /// file rather than counting down.
  void onPositionTick({bool creditsKnown = true}) {
    _creditsKnown = creditsKnown;
    if (_showing || _cancelled) return;

    // A sequence has no season to cross and is never downloaded playback
    // (download routes carry no sequence), so its next is offered as is.
    final sequence = _sequence;
    if (sequence != null) {
      final next = sequence.next;
      if (next != null) _show(UpNextTarget.scene(next), scene: true);
      return;
    }

    if (!isEpisode()) return;

    // Check if there's a next episode
    if (_seasonEpisodes == null || _currentIndex == null) {
      return;
    }

    var target = resolveInSeasonNext(
      _candidates(_seasonEpisodes!),
      _currentIndex!,
    );

    if (target == null) {
      if (!mayCrossIntoNextSeason(
        seasonNumber: seasonNumber(),
        currentIndex: _currentIndex!,
        episodeCount: _seasonEpisodes!.length,
      )) {
        return;
      }
      // End of the season. Offer the next season's premiere, if there is one.
      if (!_nextSeasonResolved) {
        unawaited(_fetchNextSeason());
        return; // The next position tick picks it up.
      }
      final nextSeason = _nextSeasonEpisodes;
      if (nextSeason == null || nextSeason.isEmpty) return;
      target = resolveSeasonPremiere(_candidates(nextSeason));
      if (target == null) return;
    }

    // Offline/local playback can only ever autoplay into a next episode
    // that is itself already on disk: the next one existing in the season
    // is not enough, since there may be no connection to stream or fetch it
    // when the countdown lands.
    if (isDownloadedSource()) {
      unawaited(_showIfDownloaded(target));
      return;
    }

    _show(target);
  }

  Future<void> _fetchNextSeason() async {
    if (_nextSeasonResolved) return;
    final season = seasonNumber();
    if (!hasShow() || season == null) {
      _nextSeasonResolved = true;
      return;
    }
    _nextSeasonResolved = true;

    // No offer is the right failure mode: this runs fired-and-forgotten off
    // a position tick, with no caller waiting on a result.
    final episodes = await fetchSeason(season + 1);
    if (episodes == null || !mounted()) return;
    _nextSeasonEpisodes = episodes;
    // No position tick follows the end of the file, so an end that arrived
    // while this fetch ran resolves the premiere here.
    if (_advanceWhenShown) onPositionTick(creditsKnown: _creditsKnown);
  }

  /// The download-gated half of [onPositionTick].
  ///
  /// Re-checks [showing] and the cancel flag after the lookup: both can
  /// change while the (async) download-manager query is in flight, e.g. the
  /// viewer already dismissed a still-pending offer some other way.
  Future<void> _showIfDownloaded(UpNextTarget target) async {
    final bool downloaded;
    try {
      downloaded = await isDownloaded(target.episodeId);
    } catch (e) {
      // Simply not offering Up Next is the right failure mode here: this
      // runs fired-and-forgotten off a position tick, with no return value
      // and no caller waiting on it, so there is nothing to propagate an
      // error to.
      debugPrint('[PlayerScreen] Could not check next-episode download: $e');
      return;
    }

    if (!mounted() || !downloaded) return;
    if (_showing || _cancelled) return;

    _show(target);
  }

  void _show(UpNextTarget target, {bool scene = false}) {
    _countdown?.dispose();
    final UpNextCountdown countdown;
    _awaitingEnd = !scene && !_creditsKnown;
    if (scene || _awaitingEnd) {
      countdown = UpNextCountdown.tracking(
        total: scene ? _sceneWindow : upNextFallbackWindow,
      );
      final remaining = _endRemaining;
      if (remaining != null) countdown.setRemaining(remaining);
    } else {
      countdown = UpNextCountdown(
        onElapsed: bindUpNextCountdownElapsed(playNext),
      );
    }
    _countdown = countdown;

    if (!mounted()) return;
    _target = target;
    _showing = true;
    onChanged();

    // Playback being paused is its own hold, so a viewer who pauses during
    // the credits does not come back to a different episode. A live
    // subscription, not a one-shot check: a pause or resume that happens
    // while the prompt is already up must reach the countdown too.
    _playingSub?.cancel();
    final signal = playingSignal();
    if (signal != null) {
      if (!signal.playing) countdown.hold(UpNextHold.paused);
      _playingSub = signal.changes.listen((playing) {
        playing
            ? countdown.release(UpNextHold.paused)
            : countdown.hold(UpNextHold.paused);
      });
    }
    countdown.start();

    if (_advanceWhenShown) {
      _advanceWhenShown = false;
      playNext(fromAutoCountdown: true);
    }
  }

  /// Stops the up-next countdown and its play/pause listener.
  void _stopTimers() {
    _countdown?.cancel();
    _playingSub?.cancel();
    _playingSub = null;
  }

  /// Forgets the up-next prompt entirely, for a file that has not offered it.
  /// Pure; callers wrap it in `setState` when mounted.
  void reset() {
    _stopTimers();
    _countdown?.dispose();
    _countdown = null;
    _target = null;
    _showing = false;
    _cancelled = false;
    _completionHandled = false;
    _navigation = null;
    _endRemaining = null;
    _sceneWindow = kUpNextCountdown;
    _creditsKnown = true;
    _awaitingEnd = false;
    _advanceWhenShown = false;
  }

  /// Cancel the prompt and the countdown, for the rest of this file.
  void cancel() {
    // Synchronous, before any setState: a dismiss that only lands next frame
    // can lose to a fire scheduled this one.
    _stopTimers();
    _advanceWhenShown = false;
    if (!mounted()) return;
    _showing = false;
    _cancelled = true;
    onChanged();
  }

  /// Play the next episode immediately.
  ///
  /// [fromAutoCountdown] is true only when the up-next countdown elapsed on
  /// its own. Manual transport, keyboard, and remote actions pass false so
  /// a prior dismiss of auto-play does not block explicit navigation.
  void playNext({bool fromAutoCountdown = false}) {
    _countdown?.cancel();
    _playingSub?.cancel();
    _playingSub = null;

    // Re-check after the countdown: [cancel] may have run between
    // the fire being scheduled and this executing. Manual next is unaffected.
    if (shouldBlockAutoPlayNext(
      autoPlayCancelled: _cancelled,
      fromAutoCountdown: fromAutoCountdown,
    )) {
      return;
    }

    final sequence = _sequence;
    if (sequence != null) {
      final next = sequence.next;
      if (next != null) unawaited(_goSequence(next));
      return;
    }

    final target = _target;
    if (target != null) {
      unawaited(
        _goEpisode(
          target.episodeId,
          target.fileId,
          target.routeTitle,
          seasonNumber: target.seasonNumber,
        ),
      );
      return;
    }

    // Keyboard PageDown and the transport's next button reach this with no
    // prompt showing, so the in-season lookup still has to happen here.
    final episodes = _seasonEpisodes;
    final index = _currentIndex;
    if (episodes == null || index == null) return;
    final resolved = resolveInSeasonNext(_candidates(episodes), index);
    if (resolved == null) return;
    unawaited(
      _goEpisode(
        resolved.episodeId,
        resolved.fileId,
        resolved.routeTitle,
        seasonNumber: resolved.seasonNumber,
      ),
    );
  }

  /// Play the previous episode immediately.
  void playPrevious() {
    _countdown?.cancel();
    _playingSub?.cancel();
    _playingSub = null;

    final sequence = _sequence;
    if (sequence != null) {
      final previous = sequence.previous;
      if (previous != null) unawaited(_goSequence(previous));
      return;
    }

    if (_seasonEpisodes == null || _currentIndex == null) {
      return;
    }

    final previousIndex = _currentIndex! - 1;
    if (previousIndex < 0) {
      return;
    }

    final previousEpisode = _seasonEpisodes![previousIndex];
    final files = previousEpisode.fileIds;
    if (files == null || files.isEmpty) {
      return;
    }

    final firstFileId = files.first;
    if (firstFileId == null) {
      return;
    }

    final title =
        'S${previousEpisode.seasonNumber}E${previousEpisode.episodeNumber}${previousEpisode.title != null ? ' - ${previousEpisode.title}' : ''}';
    unawaited(
      _goEpisode(
        previousEpisode.id,
        firstFileId,
        title,
        seasonNumber: previousEpisode.seasonNumber,
      ),
    );
  }

  /// Navigates to [neighbour], blocking [onPlaybackCompleted] from then on.
  ///
  /// A navigation that routed stays marked until [reset]: the old player is
  /// still up between the route change and the file switch, and its end must
  /// not start a second navigation. Only a failure clears the mark, so a
  /// later end of this file can still advance; the end that already passed
  /// is not replayed.
  Future<void> _goSequence(SequenceNeighbour neighbour) =>
      _go(() => navigateSequence(neighbour));

  /// Navigates to an episode, blocking [onPlaybackCompleted] the same way
  /// [_goSequence] does: an episode with no credits segment advances at the
  /// end of the file, and that must not override a Previous or Next the
  /// viewer chose while the screen was still saving progress.
  Future<void> _goEpisode(
    String episodeId,
    String fileId,
    String title, {
    required int seasonNumber,
  }) =>
      _go(() => navigate(episodeId, fileId, title, seasonNumber: seasonNumber));

  Future<void> _go(Future<void> Function() navigation) async {
    final token = Object();
    _navigation = token;
    try {
      await navigation();
    } catch (e, stack) {
      debugPrint('[UpNext] Navigation failed: $e');
      debugPrintStack(stackTrace: stack);
      if (identical(_navigation, token)) _navigation = null;
    }
  }

  /// The viewer did something; resets the countdown's race guard.
  void noteInput() => _countdown?.noteInput();

  /// The prompt has the viewer's attention (focus or hover).
  void setEngaged(bool engaged) => engaged
      ? _countdown?.hold(UpNextHold.engaged)
      : _countdown?.release(UpNextHold.engaged);

  /// Adapts the generated season-episode rows to the shape the resolvers in
  /// `up_next_policy.dart` take. Keeping the resolvers off the GraphQL layer
  /// is what makes them unit testable without codegen having run.
  List<UpNextCandidate> _candidates(List<PlaybackEpisode> episodes) {
    return episodes
        .map(
          (episode) => UpNextCandidate(
            id: episode.id,
            seasonNumber: episode.seasonNumber,
            episodeNumber: episode.episodeNumber,
            title: episode.title,
            fileIds: (episode.fileIds ?? const <String?>[])
                .whereType<String>()
                .toList(),
            thumbnailUrl: episode.thumbnailUrl,
          ),
        )
        .toList();
  }

  void dispose() {
    _countdown?.dispose();
    _playingSub?.cancel();
    _playingSub = null;
  }
}

/// How close to the end the last position must be for a completion to
/// count as the file finishing rather than its stream dying.
@visibleForTesting
const sceneEndTolerance = Duration(seconds: 3);

/// The countdown's `onElapsed` callback, bound so a fire is always marked
/// as automatic.
///
/// A tear-off of [UpNextController.playNext] would pass `fromAutoCountdown:
/// false` (the default), which is exactly the regression this helper exists
/// to prevent: after a dismiss, an elapsed countdown would navigate. Tests
/// pin this binding independently of mounting `PlayerScreen`.
@visibleForTesting
VoidCallback bindUpNextCountdownElapsed(
  void Function({bool fromAutoCountdown}) playNext,
) =>
    () => playNext(fromAutoCountdown: true);
