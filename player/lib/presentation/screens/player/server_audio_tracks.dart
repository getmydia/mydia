/// The browser player's audio list, built from the server's stream analysis.
///
/// media_kit's web backend never publishes audio tracks: its `tracks` stream
/// emits an empty `Tracks()` for every file (`web/player/real.dart` in
/// media_kit 1.2.6), so `detectAudioTracks` always found nothing in a browser
/// and the selector said there were no audio tracks. A web playback is always
/// an HLS session (`PlanReason.webNeverDirectPlays`) carrying the one audio
/// stream the server chose, so the full list has to come from the server, and
/// switching means asking the server for a session with another language.
library;

import 'package:collection/collection.dart';

import '../../../core/language/language_equivalents.dart';
import '../../../domain/models/audio_track.dart';
import '../../../domain/models/media_stream.dart';

/// The server's audio streams as app tracks, and the one its HLS session is
/// playing.
typedef ServerAudioTracks = ({List<AudioTrack> tracks, AudioTrack? selected});

/// The id a server stream gets. Prefixed so it can never be mistaken for an
/// mpv track id, which is a bare number.
String serverAudioTrackId(int? index) => 'server:${index ?? '?'}';

/// Maps the audio streams in [streams] onto app tracks and marks the one the
/// server picks for [preferences].
///
/// The pick mirrors `Mydia.Streaming.AudioTrackSelector.select/3`, minus the
/// operator's `prefer_default_track` switch, which the player cannot see:
/// commentary is set aside while anything else exists; each preference is
/// tried in order, ties breaking toward the flagged stream, then the most
/// channels, then the earliest; failing that the flagged stream, then the
/// first. [preferences] is the offer's `preferredAudioLanguages`, which the
/// server has already resolved (`"original"` included).
ServerAudioTracks serverAudioTracks(
  List<MediaStream> streams, {
  required List<String> preferences,
}) {
  final audio = [
    for (final s in streams)
      if (s.type == MediaStreamType.audio) s,
  ];
  final tracks = [
    for (final s in audio)
      AudioTrack(
        id: serverAudioTrackId(s.index),
        language: (s.language == null || s.language!.isEmpty)
            ? 'und'
            : s.language!,
        title: s.title,
        isDefault: s.isDefault,
      ),
  ];
  if (audio.isEmpty) return (tracks: tracks, selected: null);

  final picked = _pick(audio, preferences);
  return (
    tracks: tracks,
    selected: tracks.firstWhereOrNull(
      (t) => t.id == serverAudioTrackId(picked.index),
    ),
  );
}

MediaStream _pick(List<MediaStream> audio, List<String> preferences) {
  final features = audio.where((s) => !s.isCommentary).toList();
  final candidates = features.isEmpty ? audio : features;

  for (final preference in preferences) {
    final wanted = canonicalLanguage(preference);
    if (wanted.isEmpty) continue;
    final matching = [
      for (final s in candidates)
        if (canonicalLanguage(s.language ?? '') == wanted) s,
    ];
    if (matching.isNotEmpty) return _best(matching);
  }

  return candidates.firstWhereOrNull((s) => s.isDefault) ?? candidates.first;
}

/// The flagged stream, then the most channels, then the earliest.
MediaStream _best(List<MediaStream> matching) {
  var best = matching.first;
  for (final s in matching.skip(1)) {
    if (_rank(s) > _rank(best)) best = s;
  }
  return best;
}

int _rank(MediaStream s) => (s.isDefault ? 1000 : 0) + (s.channels ?? 0);
