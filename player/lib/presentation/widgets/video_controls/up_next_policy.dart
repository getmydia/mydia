import 'package:meta/meta.dart';

import '../../../domain/models/media_segment.dart';
import '../../../domain/sources/playback_sequence.dart';
import '../../../l10n/l10n.dart';
import 'up_next_countdown.dart';

/// Fallback trigger window, used only when no credits segment was detected
/// for the file.
///
/// A remaining-time window tracks real credits length far better than a
/// percentage of total runtime does: real credits run roughly the same
/// length (tens of seconds) on a 20-minute sitcom and a 90-minute movie
/// alike, while a fixed percentage of runtime does not — the 90% heuristic
/// this replaced fired 7 minutes before the end of a 70-minute episode,
/// long before credits actually rolled. Jellyfin's Android TV client, the
/// one other client in the space with an in-player next-episode prompt,
/// avoids the guess entirely by waiting for the item to actually finish;
/// that loses the "still-plenty-of-runtime-left" auto-play countdown Mydia
/// already offers via real credits detection, so this keeps a small
/// prediction window rather than none for files without detection data.
const upNextFallbackWindow = Duration(seconds: 60);

/// The no-credits window for a scene of a sequence: 10% of [duration], at
/// least [kUpNextCountdown] and at most [upNextFallbackWindow].
///
/// Scenes have no credits segment, and many run under a minute, so the
/// fixed 60s window would put the prompt up at the start of a short clip
/// and the countdown would leave it while still playing. The lower bound
/// keeps the prompt up long enough to read on a clip of any length.
///
/// The window only decides when the prompt appears. A scene never leaves on
/// a timer: its ring tracks the scene's own time left, and the next scene
/// starts when the file actually ends (UpNextController.onPlaybackCompleted).
Duration sceneUpNextWindow(Duration duration) {
  final tenth = duration * 0.1;
  if (tenth < kUpNextCountdown) return kUpNextCountdown;
  if (tenth > upNextFallbackWindow) return upNextFallbackWindow;
  return tenth;
}

/// Whether [segments] carry a detected credits segment, which is what lets
/// Up Next trust the credits start rather than guess with
/// [upNextFallbackWindow].
bool hasCreditsSegment(List<MediaSegment> segments) =>
    segments.any((segment) => segment.type == SegmentType.credits);

/// Decides whether the "Up Next" overlay should be offered at [position],
/// given a [duration] for the file.
///
/// A detected credits segment is the trigger once the server found one for
/// this file: waiting for real credits beats guessing, which used to fire
/// the overlay while the episode was still mid-scene whenever the credits
/// ran long or a cold open pushed them later than usual. Only when no
/// credits segment was detected does [upNextFallbackWindow] before the real
/// end stand in on its own. For a [sequence] (scenes) that window is
/// [sceneUpNextWindow] instead.
bool shouldOfferUpNext({
  required List<MediaSegment> segments,
  required Duration position,
  required Duration duration,
  bool sequence = false,
}) {
  // A single pass, comparing raw milliseconds: this runs on every position
  // tick, and `segments` rarely holds more than an intro and a credits
  // marker, but there is no reason to walk the list twice or allocate a
  // `Duration` per comparison when an int compare does the same job.
  final positionMs = position.inMilliseconds;
  var hasCredits = false;
  for (final segment in segments) {
    if (segment.type != SegmentType.credits) continue;
    hasCredits = true;
    if (positionMs >= segment.startMs) return true;
  }
  if (hasCredits) return false;
  if (duration <= Duration.zero) return false;
  final window = sequence ? sceneUpNextWindow(duration) : upNextFallbackWindow;
  return duration - position <= window;
}

/// Whether an auto-countdown firing should be suppressed after the viewer
/// dismissed up-next for this file.
///
/// Manual next-episode actions ignore [autoPlayCancelled]; only the countdown
/// path checks it, as a belt against a fire that was scheduled before
/// UpNextController.cancel ran.
bool shouldBlockAutoPlayNext({
  required bool autoPlayCancelled,
  required bool fromAutoCountdown,
}) => fromAutoCountdown && autoPlayCancelled;

/// The minimal shape [resolveInSeasonNext] and [resolveSeasonPremiere] need
/// from an episode.
///
/// Deliberately not the generated `Query$SeasonEpisodes$seasonEpisodes` type:
/// keeping the resolvers off the GraphQL layer is what lets them be unit
/// tested without a client, a schema, or codegen having run. `player_screen`
/// owns the one-line adaptation.
@immutable
class UpNextCandidate {
  const UpNextCandidate({
    required this.id,
    required this.seasonNumber,
    required this.episodeNumber,
    required this.title,
    required this.fileIds,
    this.thumbnailUrl,
  });

  final String id;
  final int seasonNumber;
  final int episodeNumber;

  /// Null when the server gave the episode no title; the prompt then reads
  /// "Episode N".
  final String? title;

  /// Ids of the playable files for this episode, in the order the server
  /// returned them. An empty list means the episode cannot be played, which
  /// is why both resolvers return null for it.
  final List<String> fileIds;

  final String? thumbnailUrl;
}

/// A next episode that is known to be playable.
///
/// There is no way to construct one without a [fileId], which is the point:
/// `UpNextController.onPositionTick` used to offer an episode whose `files`
/// list was empty, and `UpNextController.playNext` would then return silently
/// after the countdown had already drained. A prompt that appears is now a
/// prompt that can be fulfilled.
@immutable
class UpNextTarget {
  const UpNextTarget({
    required this.episodeId,
    required this.fileId,
    required this.seasonNumber,
    required this.episodeNumber,
    required this.title,
    this.thumbnailUrl,
    this.crossesSeason = false,
  }) : scene = null;

  /// The next scene of a sequence. The episode fields are zeroed: a scene
  /// has no season, and [scene] is what navigation and the prompt read.
  UpNextTarget.scene(SequenceNeighbour this.scene)
    : episodeId = '',
      fileId = scene.item.defaultVersionId ?? '',
      seasonNumber = 0,
      episodeNumber = 0,
      title = scene.item.title,
      thumbnailUrl = null,
      crossesSeason = false;

  /// Set only for a scene target; see [UpNextTarget.scene].
  final SequenceNeighbour? scene;

  final String episodeId;
  final String fileId;
  final int seasonNumber;
  final int episodeNumber;

  /// Null when the server gave the episode no title.
  final String? title;
  final String? thumbnailUrl;

  /// Whether reaching this target leaves the season the viewer is watching.
  /// Drives [eyebrow] and, in `player_screen`, the season number written into
  /// the route.
  final bool crossesSeason;

  String get episodeCode => 'S${seasonNumber}E$episodeNumber';

  String eyebrow(AppLocalizations l10n) =>
      crossesSeason ? l10n.videoUpNextSeason : l10n.nextUpNextUp;

  /// The resting pill's single line of text.
  String pillLabel(AppLocalizations l10n) =>
      l10n.videoUpNextPill(eyebrow(l10n), scene != null ? title! : episodeCode);

  /// The title written into the player route, matching the format
  /// `UpNextController.playNext` already builds.
  String get routeTitle => scene != null
      ? title!
      : title == null
      ? episodeCode
      : '$episodeCode - $title';
}

UpNextTarget? _toTarget(
  UpNextCandidate candidate, {
  required bool crossesSeason,
}) {
  if (candidate.fileIds.isEmpty) return null;
  return UpNextTarget(
    episodeId: candidate.id,
    fileId: candidate.fileIds.first,
    seasonNumber: candidate.seasonNumber,
    episodeNumber: candidate.episodeNumber,
    title: candidate.title,
    thumbnailUrl: candidate.thumbnailUrl,
    crossesSeason: crossesSeason,
  );
}

/// The episode after [currentIndex] in [episodes], or null when there is none
/// or it has no file.
UpNextTarget? resolveInSeasonNext(
  List<UpNextCandidate> episodes,
  int currentIndex,
) {
  if (currentIndex < 0) return null;
  final nextIndex = currentIndex + 1;
  if (nextIndex >= episodes.length) return null;
  return _toTarget(episodes[nextIndex], crossesSeason: false);
}

/// Whether up-next may offer the next season's premiere, given that
/// [resolveInSeasonNext] found nothing for the episode at [currentIndex].
///
/// Only from the season's real last episode. [resolveInSeasonNext] also
/// returns null when the next episode has no file, or when the current one is
/// missing from the list, and treating either as "season over" skipped the
/// rest of the season.
///
/// Never from season 0. Specials are not a season in watch order, and
/// `0 + 1` sent a viewer finishing a special back to S1E1.
bool mayCrossIntoNextSeason({
  required int? seasonNumber,
  required int currentIndex,
  required int episodeCount,
}) =>
    seasonNumber != null &&
    seasonNumber >= 1 &&
    currentIndex >= 0 &&
    currentIndex == episodeCount - 1;

/// The premiere of [episodes], or null when the season is empty, holds only
/// specials, or its premiere has no file.
///
/// The premiere is the lowest [UpNextCandidate.episodeNumber] at or above 1,
/// never a special numbered 0. If that episode has no file the season is not
/// offered at all, rather than skipping forward to whichever episode happens
/// to be on disk — "next season" that starts at episode 4 is not next season.
UpNextTarget? resolveSeasonPremiere(List<UpNextCandidate> episodes) {
  UpNextCandidate? premiere;
  for (final candidate in episodes) {
    if (candidate.episodeNumber < 1) continue;
    if (premiere == null || candidate.episodeNumber < premiere.episodeNumber) {
      premiere = candidate;
    }
  }
  if (premiere == null) return null;
  return _toTarget(premiere, crossesSeason: true);
}
