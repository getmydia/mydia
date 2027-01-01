import '../../graphql/queries/subtitle_search.graphql.dart';

/// A subtitle offered by a provider, not yet downloaded.
class SubtitleCandidate {
  /// Opaque signed handle. Pass back to downloadSubtitle. Valid 15 minutes.
  final String token;

  /// ISO 639-1 language code.
  final String language;

  /// The provider's file name, usually naming the release it matches.
  final String? releaseName;

  final String format;
  final double? rating;
  final int? downloadCount;
  final bool hearingImpaired;

  /// The provider matched this by media file hash, the strongest signal.
  final bool hashMatch;

  final int score;
  final String providerName;

  const SubtitleCandidate({
    required this.token,
    required this.language,
    this.releaseName,
    required this.format,
    this.rating,
    this.downloadCount,
    required this.hearingImpaired,
    required this.hashMatch,
    required this.score,
    required this.providerName,
  });

  /// Build from one `subtitleSearch` result.
  ///
  /// Every field is carried across rather than recomputed client-side:
  /// [score] in particular is the server's ranking, which weighs a hash
  /// match and the provider's own rating together, and re-deriving it here
  /// would let the two drift apart silently.
  factory SubtitleCandidate.fromGraphQL(
    Query$SubtitleSearch$subtitleSearch$results result,
  ) {
    return SubtitleCandidate(
      token: result.token,
      language: result.language,
      releaseName: result.releaseName,
      format: result.format,
      rating: result.rating,
      downloadCount: result.downloadCount,
      hearingImpaired: result.hearingImpaired,
      hashMatch: result.hashMatch,
      score: result.score,
      providerName: result.providerName,
    );
  }

  /// ISO 639-1 codes of the languages a provider is likely to offer, in the
  /// order the subtitle search sheet shows them as chips.
  ///
  /// Names are not kept here: widgets turn a code into the viewer's language
  /// with `AppLocalizations.languageName`.
  static const searchLanguages = [
    'en',
    'es',
    'fr',
    'de',
    'it',
    'pt',
    'ru',
    'ja',
    'ko',
    'zh',
    'ar',
    'hi',
    'nl',
    'pl',
    'sv',
    'tr',
  ];

  /// The further languages the sheet offers behind "More languages", by English
  /// name. Together with [searchLanguages] these are the web UI's languages
  /// (`web/src/app/languages.ts`).
  static const moreSearchLanguages = [
    'sq',
    'eu',
    'bn',
    'bs',
    'bg',
    'ca',
    'hr',
    'cs',
    'da',
    'et',
    'fi',
    'gl',
    'ka',
    'el',
    'he',
    'hu',
    'is',
    'id',
    'lv',
    'lt',
    'mk',
    'ms',
    'ml',
    'no',
    'fa',
    'ro',
    'sr',
    'sk',
    'sl',
    'tl',
    'ta',
    'te',
    'th',
    'uk',
    'ur',
    'vi',
  ];

  /// Maps an ISO 639-2 code, as reported for embedded tracks, to ISO 639-1,
  /// which is what provider search expects.
  static String? toIso6391(String code) {
    if (code.length == 2) return code;
    return const {
      'eng': 'en',
      'spa': 'es',
      'fra': 'fr',
      'fre': 'fr',
      'deu': 'de',
      'ger': 'de',
      'ita': 'it',
      'por': 'pt',
      'rus': 'ru',
      'jpn': 'ja',
      'kor': 'ko',
      'chi': 'zh',
      'zho': 'zh',
      'ara': 'ar',
      'hin': 'hi',
      'nld': 'nl',
      'dut': 'nl',
      'pol': 'pl',
      'swe': 'sv',
      'tur': 'tr',
    }[code];
  }
}

/// The outcome of consulting one provider during a search.
class SubtitleProviderStatus {
  final String name;
  final int? quotaRemaining;
  final int? quotaTotal;
  final String? error;

  const SubtitleProviderStatus({
    required this.name,
    this.quotaRemaining,
    this.quotaTotal,
    this.error,
  });

  /// Build from one `subtitleSearch` provider entry.
  ///
  /// A provider that failed still arrives in the payload, carrying its
  /// reason in [error] -- that is the whole point of reporting statuses
  /// alongside results, so a viewer seeing nothing can tell "the provider
  /// is out of quota" from "there are no subtitles for this file".
  factory SubtitleProviderStatus.fromGraphQL(
    Query$SubtitleSearch$subtitleSearch$providers provider,
  ) {
    return SubtitleProviderStatus(
      name: provider.name,
      quotaRemaining: provider.quotaRemaining,
      quotaTotal: provider.quotaTotal,
      error: provider.error,
    );
  }

  bool get failed => error != null;

  String? get quotaLabel {
    final remaining = quotaRemaining;
    final total = quotaTotal;
    if (remaining == null || total == null) return null;
    return '$remaining of $total left today';
  }
}
