import { validCountry } from "../metadata/countries";

/** The first region the browser's languages name, when Mydia lists that country. */
export function guessCountry(languages: readonly string[]): string | null {
  for (const tag of languages) {
    try {
      const { region } = new Intl.Locale(tag);
      if (validCountry(region)) {
        return region;
      }
    } catch {
      // not a language tag
    }
  }
  return null;
}
