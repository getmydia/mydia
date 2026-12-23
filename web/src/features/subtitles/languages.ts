/**
 * `MydiaWeb.Languages`: display names for the ISO 639-1 codes the subtitle
 * search and upload modals offer. Presentation data, as in Elixir.
 */
export const SUBTITLE_LANGUAGES: readonly (readonly [string, string])[] = [
  ["en", "English"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["zh", "Chinese"],
  ["hi", "Hindi"],
  ["ru", "Russian"],
  ["ar", "Arabic"],
  ["th", "Thai"],
  ["tr", "Turkish"],
  ["pl", "Polish"],
  ["nl", "Dutch"],
  ["sv", "Swedish"],
  ["da", "Danish"],
  ["no", "Norwegian"],
  ["fi", "Finnish"],
];

/** The languages that get a permanent chip in the subtitle search modal. */
export const COMMON_SUBTITLE_LANGUAGES = ["en", "es", "fr", "de", "it", "pt", "ja", "zh"] as const;

export function subtitleLanguageName(code: string): string {
  return SUBTITLE_LANGUAGES.find(([c]) => c === code)?.[1] ?? code;
}
