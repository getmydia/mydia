/**
 * `Mydia.Metadata.Countries`: the countries a user can set as their Discover
 * home country, as `[ISO 3166-1 alpha-2 code, English name]`, sorted by name.
 * Curated like Elixir's list: TMDB takes any code, but a 249-entry menu buries
 * the few dozen countries with meaningful cinema and streaming data.
 */
export const COUNTRIES: readonly (readonly [string, string])[] = [
  ["AR", "Argentina"],
  ["AU", "Australia"],
  ["AT", "Austria"],
  ["BE", "Belgium"],
  ["BR", "Brazil"],
  ["CA", "Canada"],
  ["CL", "Chile"],
  ["CN", "China"],
  ["CO", "Colombia"],
  ["CZ", "Czechia"],
  ["DK", "Denmark"],
  ["EG", "Egypt"],
  ["FI", "Finland"],
  ["FR", "France"],
  ["DE", "Germany"],
  ["GR", "Greece"],
  ["HK", "Hong Kong"],
  ["HU", "Hungary"],
  ["IS", "Iceland"],
  ["IN", "India"],
  ["ID", "Indonesia"],
  ["IR", "Iran"],
  ["IE", "Ireland"],
  ["IL", "Israel"],
  ["IT", "Italy"],
  ["JP", "Japan"],
  ["MX", "Mexico"],
  ["NL", "Netherlands"],
  ["NZ", "New Zealand"],
  ["NG", "Nigeria"],
  ["NO", "Norway"],
  ["PH", "Philippines"],
  ["PL", "Poland"],
  ["PT", "Portugal"],
  ["RO", "Romania"],
  ["RU", "Russia"],
  ["ZA", "South Africa"],
  ["KR", "South Korea"],
  ["ES", "Spain"],
  ["SE", "Sweden"],
  ["CH", "Switzerland"],
  ["TW", "Taiwan"],
  ["TH", "Thailand"],
  ["TR", "Turkey"],
  ["UA", "Ukraine"],
  ["GB", "United Kingdom"],
  ["US", "United States"],
];

const NAMES = new Map<string, string>(COUNTRIES);

/** Whether `code` is a listed, uppercase alpha-2 code. */
export const validCountry = (code: unknown): code is string =>
  typeof code === "string" && NAMES.has(code);

/** Display name for a code, falling back to the code itself when unknown. */
export const countryName = (code: string): string => NAMES.get(code) ?? code;

/** Flag emoji for an uppercase alpha-2 code (regional indicator symbols); anything else is empty. */
export function countryFlag(code: string): string {
  if (!/^[A-Z]{2}$/.test(code)) {
    return "";
  }
  return String.fromCodePoint(...[...code].map((c) => c.charCodeAt(0) - 65 + 0x1f1e6));
}
