// A real Jellyfin and a real libmpv: a player with only a Jellyfin source
// direct plays a file this device decodes, with its audio and subtitle
// tracks, instead of making the server transcode it (#1585).
//
// The movie, seeded by `scripts/e2e/seed-jellyfin.sh`, is HEVC Main 10 with
// two EAC3 5.1 tracks (Italian, English) and an embedded English SubRip
// track. Before the fix nothing started the decoder probe unless a Mydia
// source was set up, so PlaybackInfo carried the h264/aac floor and Jellyfin
// refused direct play and remux alike.
//
// CI runs it first in `all_tests.dart`, before anything boots the app, so
// the probe it waits on is the one the session's own provider read starts.
// Without JELLYFIN_URL it registers one skipped test.

import 'dart:convert';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/playback/playback_plan.dart';
import 'package:player/core/player/device_profile_provider.dart';
import 'package:player/core/sources/jellyfin/jellyfin_auth.dart';
import 'package:player/core/sources/jellyfin/jellyfin_client.dart';
import 'package:player/core/sources/jellyfin/jellyfin_identity.dart';
import 'package:player/core/sources/jellyfin/jellyfin_media_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/source_http.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/presentation/screens/player/session/jellyfin_playback_session.dart';
import 'package:player/presentation/screens/player/session/playback_session_types.dart';
import 'package:player/presentation/screens/player/session/source_playback_sessions.dart';

import '../test/core/sources/fixed_connection.dart';
import 'helpers/e2e_env.dart';
import 'helpers/test_bootstrap.dart';

final _url = e2eSetting(
  Platform.environment,
  'JELLYFIN_URL',
  const String.fromEnvironment('JELLYFIN_URL'),
);
final _user = e2eSetting(
  Platform.environment,
  'JELLYFIN_USER',
  const String.fromEnvironment('JELLYFIN_USER'),
);
final _password = e2eSetting(
  Platform.environment,
  'JELLYFIN_PASSWORD',
  const String.fromEnvironment('JELLYFIN_PASSWORD'),
);

const _identity = JellyfinIdentity(
  deviceId: 'mydia-e2e-player',
  version: '0.0.0',
  deviceName: 'Mydia Player E2E',
);

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  if (_url.isEmpty) {
    test('jellyfin playback', () {}, skip: 'JELLYFIN_URL is not set');
    return;
  }

  setUpAll(ensureTestBootstrap);

  testWidgets('a Jellyfin-only player direct plays HEVC with its tracks', (
    tester,
  ) async {
    await tester.runAsync(() async {
      final base = Uri.parse(_url);
      final http = SourceHttp();
      final signedIn = await JellyfinAuth(
        http: http,
        base: base,
        identity: _identity,
      ).withPassword(_user, _password);
      final info = await jellyfinPublicInfo(http, base);
      final source = _jellyfinSource(base, http, signedIn, info.id);
      addTearDown(source.dispose);

      final movie = await _findMovie(source);
      final detail = await source.item(movie);
      final version = detail.versions.single;
      expect(version.videoCodec, 'hevc', reason: 'the fixture must be HEVC');
      expect(version.audioCodec, 'eac3', reason: 'the fixture must be EAC3');

      // The fixture still reproduces #1585: the floor a session sends with
      // no probed profile gets neither direct play nor remux.
      final floor = JellyfinPlaybackSession(
        source: source,
        item: movie,
        fileId: version.id,
      );
      final floorOffer = (await floor.candidates(CandidateScope.file)).offer!;
      expect(floorOffer.candidates.map((c) => c.strategy), ['TRANSCODE']);

      // The app's path: the provider read starts the probe (as `MyApp`
      // does), and the session waits for it before asking Jellyfin.
      final container = ProviderContainer();
      addTearDown(container.dispose);
      final session = playbackSessionFor(
        source,
        movie,
        version.id,
        proxy: () => throw UnsupportedError('no proxy in this test'),
        profiles: container.read(deviceProfileHolderProvider),
      ) as JellyfinPlaybackSession;
      final offer = (await session.candidates(CandidateScope.file)).offer!;
      expect(
        offer.candidates.first.strategy,
        'DIRECT_PLAY',
        reason: 'Jellyfin refused direct play for a file mpv decodes',
      );

      final prep = await session.prepareStreaming(
        owner: Object(),
        onProgress: (_) {},
        isCurrent: () => true,
      );
      final stream = await (prep as StreamingReady).setup
          .createTransport(relayed: false)
          .open(
            const DirectPlayPlan(reason: PlanReason.directPlayAccepted),
            fileId: version.id,
            startAt: Duration.zero,
          );
      expect(Uri.parse(stream.url).path, endsWith('/stream'));

      // mpv's properties, read directly as playback_rig.dart does: what the
      // decoder and demuxer see, not media_kit's view of them.
      final log = <String>[];
      final player = Player(
        configuration: const PlayerConfiguration(logLevel: MPVLogLevel.warn),
      );
      addTearDown(player.dispose);
      final logs = player.stream.log.listen(
        (l) => log.add('${l.prefix}: ${l.level}: ${l.text.trimRight()}'),
      );
      addTearDown(logs.cancel);
      final native = player.platform as NativePlayer;
      Future<String> prop(String name) async =>
          (await native.getProperty(name)).trim();
      Future<String> state() async =>
          'time-pos=${await prop('time-pos')} '
          'duration=${await prop('duration')} '
          'idle=${await prop('idle-active')} '
          'eof=${await prop('eof-reached')} '
          'paused-for-cache=${await prop('paused-for-cache')}\n'
          'mpv log:\n${log.join('\n')}';

      // The VM has no sound card and this player no video surface, so
      // nothing paces playback: mpv runs the 10 s file out at once and goes
      // idle. A null audio output plays in real time, and keep-open holds
      // the last frame instead of unloading the file.
      await native.setProperty('ao', 'null');
      await native.setProperty('keep-open', 'yes');
      await player.open(Media(stream.url, httpHeaders: stream.headers));
      await _until(
        'playback past 2 s',
        () async => (double.tryParse(await prop('time-pos')) ?? 0) > 2.0,
        describe: state,
      );

      // What the demuxer found in the bytes Jellyfin sent: the original
      // HEVC and EAC3, where a transcode would carry h264. (Without a video
      // surface media_kit leaves the video track off, so nothing decodes
      // it here; playback_test.dart covers decoding and rendering.)
      final tracks = (jsonDecode(await prop('track-list')) as List)
          .cast<Map<String, dynamic>>();
      expect(tracks.where((t) => t['type'] == 'video').map((t) => t['codec']), [
        'hevc',
      ], reason: 'Jellyfin did not send the original HEVC stream');
      final audio = tracks.where((t) => t['type'] == 'audio').toList();
      expect(audio.map((t) => t['lang']), ['ita', 'eng']);
      expect(audio.map((t) => t['codec']), ['eac3', 'eac3']);
      expect(
        tracks
            .where((t) => t['type'] == 'sub' && t['external'] != true)
            .map((t) => t['lang']),
        ['eng'],
        reason: 'the embedded SubRip track is missing',
      );

      final english = audio.firstWhere((t) => t['lang'] == 'eng');
      await native.setProperty('aid', '${english['id']}');
      await _until(
        'the English track selected',
        () async => await prop('aid') == '${english['id']}',
        describe: state,
      );
    });
  });
}

JellyfinMediaSource _jellyfinSource(
  Uri base,
  SourceHttp http,
  JellyfinSession signedIn,
  String serverId,
) {
  final record = SourceAccountRecord(
    account: ProviderAccount(
      id: 'jf-e2e',
      kind: SourceKind.jellyfin,
      displayName: signedIn.userName,
      storageNamespace: 'source/jf-e2e',
      activeProfileId: signedIn.userId,
    ),
    profiles: [
      SourceProfile(
        id: signedIn.userId,
        accountId: 'jf-e2e',
        name: signedIn.userName,
        isOwner: true,
      ),
    ],
    servers: [
      SourceServer(
        id: serverId,
        accountId: 'jf-e2e',
        profileId: signedIn.userId,
        name: 'E2E',
        connections: [ServerConnection(uri: base)],
      ),
    ],
    addedAtMs: 0,
  );
  return JellyfinMediaSource(
    source: record.sources.single,
    client: JellyfinClient(
      connection: FixedConnection(base),
      http: http,
      identity: () async => _identity,
      token: () async => signedIn.accessToken,
      userId: signedIn.userId,
      onUnauthorized: () => fail('Jellyfin rejected the token'),
    ),
  );
}

Future<ItemRef> _findMovie(JellyfinMediaSource source) async {
  final hits = await source.search('Harbor Lights');
  final movie = hits.where((h) => h.ref.kind == ItemKind.movie).firstOrNull;
  if (movie == null) fail('the seeded movie is not in Jellyfin: $hits');
  return movie.ref;
}

Future<void> _until(
  String what,
  Future<bool> Function() done, {
  required Future<String> Function() describe,
  Duration timeout = const Duration(seconds: 60),
}) async {
  final deadline = DateTime.now().add(timeout);
  while (!await done()) {
    if (DateTime.now().isAfter(deadline)) {
      fail('timed out waiting for $what; ${await describe()}');
    }
    await Future<void>.delayed(const Duration(milliseconds: 200));
  }
}
