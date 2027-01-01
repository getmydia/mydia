/**
 * The languages offered for audio, subtitles and metadata, by ISO 639-1 code:
 * the common ones first, then the rest by name. The player's list is
 * `SubtitleCandidate` (`player/lib/domain/models/subtitle_candidate.dart`).
 */
export const LANGUAGES: readonly (readonly [code: string, name: string])[] = [
  ["en", "English"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["ja", "Japanese"],
  ["zh", "Chinese"],
  ["sq", "Albanian"],
  ["ar", "Arabic"],
  ["eu", "Basque"],
  ["bn", "Bengali"],
  ["bs", "Bosnian"],
  ["bg", "Bulgarian"],
  ["ca", "Catalan"],
  ["hr", "Croatian"],
  ["cs", "Czech"],
  ["da", "Danish"],
  ["nl", "Dutch"],
  ["et", "Estonian"],
  ["fi", "Finnish"],
  ["gl", "Galician"],
  ["ka", "Georgian"],
  ["el", "Greek"],
  ["he", "Hebrew"],
  ["hi", "Hindi"],
  ["hu", "Hungarian"],
  ["is", "Icelandic"],
  ["id", "Indonesian"],
  ["ko", "Korean"],
  ["lv", "Latvian"],
  ["lt", "Lithuanian"],
  ["mk", "Macedonian"],
  ["ms", "Malay"],
  ["ml", "Malayalam"],
  ["no", "Norwegian"],
  ["fa", "Persian"],
  ["pl", "Polish"],
  ["ro", "Romanian"],
  ["ru", "Russian"],
  ["sr", "Serbian"],
  ["sk", "Slovak"],
  ["sl", "Slovenian"],
  ["sv", "Swedish"],
  ["tl", "Tagalog"],
  ["ta", "Tamil"],
  ["te", "Telugu"],
  ["th", "Thai"],
  ["tr", "Turkish"],
  ["uk", "Ukrainian"],
  ["ur", "Urdu"],
  ["vi", "Vietnamese"],
];

/** The languages that get a permanent chip; the rest sit behind a "more" control. */
export const COMMON_LANGUAGES: readonly string[] = ["en", "es", "fr", "de", "it", "pt", "ja", "zh"];

/** A language code's name, or the code itself when it is not offered. */
export const languageName = (code: string): string =>
  LANGUAGES.find(([known]) => known === code)?.[1] ?? code;
