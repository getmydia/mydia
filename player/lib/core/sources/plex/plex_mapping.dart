/// Plex `MediaContainer` JSON to neutral models. Pure functions; every
/// field Plex may omit is treated as optional.
library;

import '../../../domain/models/media_segment.dart';
import '../../../domain/sources/collection.dart';
import '../../../domain/sources/item.dart';
import '../../../domain/sources/library.dart';
import '../source.dart';

const plexSortOptions = [
  SortOption(id: 'titleSort', name: SortName.title, shared: SharedSort.title),
  SortOption(
    id: 'addedAt',
    name: SortName.recentlyAdded,
    descendingByDefault: true,
    shared: SharedSort.added,
  ),
  SortOption(
    id: 'originallyAvailableAt',
    name: SortName.releaseDate,
    descendingByDefault: true,
    shared: SharedSort.released,
  ),
  SortOption(
    id: 'audienceRating',
    name: SortName.rating,
    descendingByDefault: true,
  ),
  SortOption(
    id: 'lastViewedAt',
    name: SortName.lastWatched,
    descendingByDefault: true,
  ),
];

const plexFilterOptions = [
  FilterOption(id: 'unwatched', name: FilterName.unwatched),
];

ItemKind? plexItemKind(String? type) => switch (type) {
  'movie' => ItemKind.movie,
  'show' => ItemKind.show,
  'season' => ItemKind.season,
  'episode' => ItemKind.episode,
  'clip' => ItemKind.video,
  _ => null,
};

Library? plexLibrary(SourceId sourceId, Map<String, dynamic> d) {
  final key = d['key'];
  if (key is! String) return null;
  final kind = switch (d['type']) {
    'movie' =>
      '${d['agent']}'.contains('none')
          ? LibraryKind.videos
          : LibraryKind.movies,
    'show' => LibraryKind.shows,
    _ => null,
  };
  if (kind == null) return null;
  return Library(
    ref: LibraryRef(sourceId: sourceId, id: key),
    title: d['title'] as String?,
    kind: kind,
    sortOptions: plexSortOptions,
    filterOptions: plexFilterOptions,
  );
}

int? _seconds(Object? ms) => ms is num ? (ms / 1000).round() : null;

DateTime? _epoch(Object? seconds) => seconds is num
    ? DateTime.fromMillisecondsSinceEpoch((seconds * 1000).round(), isUtc: true)
    : null;

ArtworkRef? _art(Object? path) =>
    path is String && path.isNotEmpty ? ArtworkRef(path) : null;

String? _firstPartId(Map<String, dynamic> m) {
  final media = m['Media'];
  if (media is! List || media.isEmpty || media.first is! Map) return null;
  final parts = (media.first as Map)['Part'];
  if (parts is! List || parts.isEmpty || parts.first is! Map) return null;
  final id = (parts.first as Map)['id'];
  return id == null ? null : '$id';
}

/// A Plex person's `thumb` is an absolute metadata-static URL, not a server
/// path. `artwork()` hands it to `/photo/:/transcode?url=`, which accepts
/// remote URLs, so it needs no special case.
List<Person> _roles(Object? list) => [
  for (final r in (list is List ? list : const []))
    if (r is Map && r['tag'] is String)
      Person(
        name: r['tag'] as String,
        role: r['role'] as String?,
        photo: _art(r['thumb']),
      ),
];

ItemRef? _parentRef(SourceId sourceId, ItemKind kind, Object? key) =>
    key is String
    ? ItemRef(sourceId: sourceId, kind: kind, externalId: key)
    : null;

ItemSummary? plexSummary(SourceId sourceId, Map<String, dynamic> m) {
  final kind = plexItemKind(m['type'] as String?);
  final id = m['ratingKey'];
  if (kind == null || id is! String) return null;
  final leafCount = m['leafCount'] as int?;
  final viewed = m['viewedLeafCount'] as int?;
  final watched = switch (kind) {
    ItemKind.show || ItemKind.season =>
      leafCount != null && leafCount > 0 && (viewed ?? 0) >= leafCount,
    _ => ((m['viewCount'] as int?) ?? 0) > 0,
  };
  final index = m['index'] as int?;
  final parentIndex = m['parentIndex'] as int?;
  final episode = kind == ItemKind.episode;
  return ItemSummary(
    ref: ItemRef(sourceId: sourceId, kind: kind, externalId: id),
    title: m['title'] as String? ?? '',
    subtitle: switch (kind) {
      ItemKind.episode => episodeSubtitle(parentIndex, index),
      // "Season 1" alone says nothing in a rail.
      ItemKind.season => m['parentTitle'] as String?,
      _ => null,
    },
    showTitle: episode ? m['grandparentTitle'] as String? : null,
    year: m['year'] as int?,
    // An episode's own thumb is a landscape still: the show's poster suits a
    // poster frame, and the still suits a backdrop.
    poster: _art(episode ? m['grandparentThumb'] ?? m['thumb'] : m['thumb']),
    backdrop: _art(episode ? m['thumb'] ?? m['art'] : m['art']),
    durationSeconds: _seconds(m['duration']),
    userState: UserState(
      watched: watched,
      progressSeconds: _seconds(m['viewOffset']),
    ),
    childCount: m['childCount'] as int? ?? leafCount,
    index: index,
    parentIndex: parentIndex,
    overview: m['summary'] as String?,
    airDate: m['originallyAvailableAt'] as String?,
    defaultVersionId: _firstPartId(m),
    sortTitle: m['titleSort'] as String?,
    addedAt: _epoch(m['addedAt']),
    lastPlayedAt: _epoch(m['lastViewedAt']),
    externalIds: plexExternalIds(m['Guid']),
  );
}

/// A `collection` entry of a grouped library listing. Kept out of
/// [plexSummary], so search, rails and children never answer one. Its `thumb`
/// is the poster set in Plex, else the mosaic Plex draws.
ItemSummary? plexCollectionItem(SourceId sourceId, Map<String, dynamic> m) {
  final id = m['ratingKey'];
  if (m['type'] != 'collection' || id is! String) return null;
  return ItemSummary(
    ref: ItemRef(sourceId: sourceId, kind: ItemKind.collection, externalId: id),
    title: m['title'] as String? ?? '',
    poster: _art(m['thumb']),
    backdrop: _art(m['art']),
    childCount: m['childCount'] as int?,
    overview: m['summary'] as String?,
    sortTitle: m['titleSort'] as String?,
    addedAt: _epoch(m['addedAt']),
  );
}

SourceCollection? plexCollection(SourceId sourceId, Map<String, dynamic> m) {
  final item = plexCollectionItem(sourceId, m);
  if (item == null) return null;
  return SourceCollection(
    sourceId: sourceId,
    id: item.ref.externalId,
    name: item.title,
    description: item.overview,
    // Plex sends the string `1`, or nothing.
    smart: '${m['smart']}' == '1',
    itemCount: item.childCount ?? 0,
    posters: [?item.poster],
  );
}

/// The catalogue ids in a Plex `Guid` array (`tmdb://42`, `imdb://tt...`).
/// Plex only sends it when asked with `includeGuids=1`.
ExternalIds plexExternalIds(Object? guids) {
  String? tmdb, tvdb, imdb;
  for (final g in guids is List ? guids : const []) {
    final id = g is Map ? g['id'] : null;
    if (id is! String) continue;
    final sep = id.indexOf('://');
    if (sep <= 0 || sep + 3 >= id.length) continue;
    final value = id.substring(sep + 3);
    switch (id.substring(0, sep)) {
      case 'tmdb':
        tmdb ??= value;
      case 'tvdb':
        tvdb ??= value;
      case 'imdb':
        imdb ??= value;
    }
  }
  return ExternalIds(tmdb: tmdb, tvdb: tvdb, imdb: imdb);
}

List<String> _tags(Object? list) => [
  for (final t in (list is List ? list : const []))
    if (t is Map && t['tag'] is String) t['tag'] as String,
];

MediaVersion? plexVersion(Map<String, dynamic> media) {
  final parts = media['Part'];
  if (parts is! List || parts.isEmpty) return null;
  final part = (parts.first as Map).cast<String, dynamic>();
  final partId = part['id'];
  if (partId == null) return null;
  return MediaVersion(
    id: '$partId',
    container: (part['container'] ?? media['container']) as String?,
    videoCodec: media['videoCodec'] as String?,
    audioCodec: media['audioCodec'] as String?,
    height: media['height'] as int?,
    bitrateKbps: media['bitrate'] as int?,
    durationSeconds: _seconds(part['duration'] ?? media['duration']),
    streamPath: part['key'] as String?,
    streams: [
      for (final s
          in (part['Stream'] is List ? part['Stream'] as List : const []))
        if (s is Map && (s['streamType'] == 2 || s['streamType'] == 3))
          MediaStreamInfo(
            id: '${s['id']}',
            kind: s['streamType'] == 2
                ? MediaStreamKind.audio
                : MediaStreamKind.subtitle,
            codec: s['codec'] as String?,
            language: s['languageCode'] as String?,
            title: s['displayTitle'] as String?,
            isDefault: s['selected'] == true || s['default'] == true,
            externalPath: s['key'] as String?,
          ),
    ],
  );
}

ItemDetail plexDetail(SourceId sourceId, Map<String, dynamic> m) {
  final summary = plexSummary(sourceId, m);
  if (summary == null) {
    throw ArgumentError('not a playable Plex item: ${m['type']}');
  }
  final rating = (m['audienceRating'] ?? m['rating']) as num?;
  return ItemDetail(
    summary: summary,
    overview: m['summary'] as String?,
    genres: _tags(m['Genre']),
    people: [..._tags(m['Role']), ..._tags(m['Director'])],
    studio: m['studio'] as String?,
    cast: _roles(m['Role']),
    contentRating: m['contentRating'] as String?,
    show: switch (summary.ref.kind) {
      ItemKind.episode => _parentRef(
        sourceId,
        ItemKind.show,
        m['grandparentRatingKey'],
      ),
      ItemKind.season => _parentRef(
        sourceId,
        ItemKind.show,
        m['parentRatingKey'],
      ),
      _ => null,
    },
    season: summary.ref.kind == ItemKind.episode
        ? _parentRef(sourceId, ItemKind.season, m['parentRatingKey'])
        : null,
    rating: rating?.toDouble(),
    versions: [
      for (final media in (m['Media'] is List ? m['Media'] as List : const []))
        if (media is Map) plexVersion(media.cast<String, dynamic>()),
    ].whereType<MediaVersion>().toList(),
  );
}

/// Intro and credits markers of one `Metadata` entry fetched with
/// `includeMarkers=1`. Offsets are already milliseconds.
List<MediaSegment> plexSegments(Map<String, dynamic> metadata) => [
  for (final m in (metadata['Marker'] as List? ?? const []))
    if (m is Map)
      MediaSegment(
        type: switch (m['type']) {
          'intro' => SegmentType.intro,
          'credits' => SegmentType.credits,
          'commercial' => SegmentType.commercial,
          _ => SegmentType.unknown,
        },
        startMs: (m['startTimeOffset'] as num?)?.toInt() ?? 0,
        endMs: (m['endTimeOffset'] as num?)?.toInt() ?? 0,
      ),
].where((s) => s.actionable).toList();
