// The browser player's audio list. media_kit's web backend publishes an empty
// track list for every file, so on the web the list comes from the streams the
// server analysed, and the track on screen is whichever one the server's HLS
// session picked from the viewer's language preferences.

import 'package:flutter_test/flutter_test.dart';
import 'package:player/domain/models/media_stream.dart';
import 'package:player/presentation/screens/player/server_audio_tracks.dart';

const _video = MediaStream(index: 0, type: MediaStreamType.video);
const _italian = MediaStream(
  index: 1,
  type: MediaStreamType.audio,
  language: 'ita',
  isDefault: true,
  channels: 6,
);
const _english = MediaStream(
  index: 2,
  type: MediaStreamType.audio,
  language: 'eng',
  title: 'English 5.1',
  channels: 6,
);
const _englishStereo = MediaStream(
  index: 3,
  type: MediaStreamType.audio,
  language: 'en',
  channels: 2,
);
const _commentary = MediaStream(
  index: 4,
  type: MediaStreamType.audio,
  language: 'eng',
  title: 'Director commentary',
  isCommentary: true,
  channels: 2,
);
const _subtitle = MediaStream(
  index: 5,
  type: MediaStreamType.subtitle,
  language: 'eng',
);

void main() {
  group('serverAudioTracks', () {
    test('lists only audio streams, in container order', () {
      final result = serverAudioTracks(const [
        _video,
        _italian,
        _english,
        _subtitle,
      ], preferences: const []);

      expect(result.tracks.map((t) => t.language), ['ita', 'eng']);
      expect(result.tracks.map((t) => t.title), [null, 'English 5.1']);
      expect(result.tracks.map((t) => t.isDefault), [true, false]);
    });

    test('gives each track an id that cannot collide with an mpv id', () {
      final result = serverAudioTracks(const [
        _italian,
        _english,
      ], preferences: const []);

      expect(result.tracks.map((t) => t.id), ['server:1', 'server:2']);
    });

    test('an untagged stream reads as undetermined', () {
      final result = serverAudioTracks(const [
        MediaStream(index: 1, type: MediaStreamType.audio),
      ], preferences: const []);

      expect(result.tracks.single.language, 'und');
    });

    test('nothing to list without audio streams', () {
      final result = serverAudioTracks(const [
        _video,
        _subtitle,
      ], preferences: const []);

      expect(result.tracks, isEmpty);
      expect(result.selected, isNull);
    });
  });

  group('selected, mirroring the server pick', () {
    String? selectedId(List<MediaStream> streams, List<String> preferences) =>
        serverAudioTracks(streams, preferences: preferences).selected?.id;

    test('the first preference with a matching track wins', () {
      expect(selectedId(const [_italian, _english], const ['eng']), 'server:2');
    });

    test('later preferences are tried when the first matches nothing', () {
      expect(
        selectedId(const [_italian, _english], const ['fre', 'eng']),
        'server:2',
      );
    });

    test('two- and three-letter codes name the same language', () {
      expect(selectedId(const [_italian, _english], const ['en']), 'server:2');
    });

    test('within a language, the most channels wins', () {
      expect(
        selectedId(const [_englishStereo, _english], const ['eng']),
        'server:2',
      );
    });

    test('commentary is never picked while anything else matches', () {
      expect(
        selectedId(const [_commentary, _italian], const ['eng']),
        'server:1',
      );
    });

    test('with no matching preference, the default flag decides', () {
      expect(selectedId(const [_english, _italian], const []), 'server:1');
    });

    test('with no flag either, the first stream', () {
      expect(
        selectedId(const [_english, _englishStereo], const []),
        'server:2',
      );
    });
  });
}
