import 'dart:async';

import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/subtitle_delay.dart';

import 'probed_tracks.dart';

/// A media_kit player with no decoder behind it, carrying mpv's own track
/// list and recording what it was asked to show.
///
/// Modelled on `player_screen_source_switch_test.dart`'s `_Decoder`, which
/// replaces only what a widget test cannot provide: mpv/FFI, and the native
/// video output. Everything else is media_kit's real `Player`.
class ProbedPlayer extends PlatformPlayer implements SubtitleDelaySink {
  ProbedPlayer() : super(configuration: const PlayerConfiguration());

  /// The one subtitle track [open] reports the container to hold.
  static const defaultSubtitle = SubtitleTrack('1', 'Japanese', 'jpn');

  /// VideoController waits on a native output this test never renders.
  /// Leaving the handle unresolved keeps texture/FFI calls out of the test.
  final _handle = Completer<int>();

  @override
  Future<int> get handle => _handle.future;

  /// Every subtitle track the screen handed to the player, in order.
  ///
  /// A second apply of the *same* track cannot be seen in the `SubtitleContent`
  /// requests: `_mediaKitSubtitleTrackMap` caches the body per track id, so
  /// the second fetch is a cache hit rather than a request. This is what a
  /// test that needs to see whether the preference applied again has to read.
  final selectedSubtitleTracks = <SubtitleTrack>[];

  /// Every `sub-delay` the screen sent, in milliseconds and in order.
  final subtitleDelays = <int>[];

  @override
  Future<void> setSubtitleDelay(int delayMs) async =>
      subtitleDelays.add(delayMs);

  /// Every media the screen opened on this player, in order.
  final openedMedia = <Media>[];

  /// Whether the screen has opened a source on this player yet, so a test can
  /// wait for the load to reach the point its own detection pass follows.
  bool opened = false;

  /// When set, [setSubtitleTrack] records its track and then waits for this,
  /// so a test can land a track-list revision *while* a selection is still in
  /// flight. That window is what `_preferenceAppliedForPlayback`'s placement
  /// before the await exists for.
  Completer<void>? holdSubtitleTrack;

  /// How many of the next [setSubtitleTrack] calls throw once recorded.
  int failSubtitleTracks = 0;

  @override
  Future<void> open(Playable playable, {bool play = true}) async {
    opened = true;
    openedMedia.add(playable as Media);
    state = state.copyWith(
      duration: const Duration(seconds: 90),
      position: Duration.zero,
      playing: false,
      // A new file starts with no selection and no cue.
      track: const Track(),
      subtitle: const PlayerState().subtitle,
    );
    durationController.add(state.duration);
    positionController.add(state.position);
    playingController.add(false);
    // What mpv publishes as soon as it has probed the file: a real
    // video/audio track too, not just the subtitle one, or `awaitRealTracks`
    // (see `tracks_ready.dart`) never sees a real track and every open waits
    // out its full timeout.
    state = state.copyWith(
      tracks: probedTracks(subtitle: const [defaultSubtitle]),
    );
    tracksController.add(state.tracks);
  }

  /// Stands in for media_kit revising the track list, which it does several
  /// times per playback as mpv's probe progresses.
  void publishSubtitleTracks(List<SubtitleTrack> tracks) {
    state = state.copyWith(tracks: Tracks(subtitle: tracks));
    tracksController.add(state.tracks);
  }

  /// The cue on screen, as mpv's `sub-text` reports it: empty between cues.
  void showCue(String text) {
    state = state.copyWith(subtitle: [text, '']);
    subtitleController.add(state.subtitle);
  }

  /// What mpv reports once a frame has decoded: `player.stream.width` is the
  /// screen's first-frame signal, and the embedded preference's backstop is
  /// timed from it.
  void emitFirstFrame() => widthController.add(1920);

  /// Clears the cue on screen before the track loads and records the track
  /// as current after, as media_kit does.
  @override
  Future<void> setSubtitleTrack(SubtitleTrack track) async {
    selectedSubtitleTracks.add(track);
    if (failSubtitleTracks > 0) {
      failSubtitleTracks--;
      throw StateError('sub-add failed');
    }
    state = state.copyWith(subtitle: const PlayerState().subtitle);
    if (!subtitleController.isClosed) subtitleController.add(state.subtitle);
    await holdSubtitleTrack?.future;
    state = state.copyWith(track: state.track.copyWith(subtitle: track));
    if (!trackController.isClosed) trackController.add(state.track);
  }

  @override
  Future<void> play() async {
    state = state.copyWith(playing: true);
    playingController.add(true);
  }

  @override
  Future<void> pause() async {
    state = state.copyWith(playing: false);
    playingController.add(false);
  }

  @override
  Future<void> seek(Duration position) async {
    state = state.copyWith(position: position);
    positionController.add(position);
  }
}
