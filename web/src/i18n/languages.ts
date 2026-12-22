import { catalogs } from "virtual:i18n";

/**
 * Languages by their own name, so a language Weblate adds shows properly from
 * its first translation (its code shows otherwise).
 */
const NATIVE_NAMES: Record<string, string> = {
  ar: "العربية",
  cnr: "Crnogorski",
  cs: "Čeština",
  da: "Dansk",
  de: "Deutsch",
  es: "Español",
  fi: "Suomi",
  fr: "Français",
  he: "עברית",
  hu: "Magyar",
  it: "Italiano",
  ja: "日本語",
  ko: "한국어",
  nb_NO: "Norsk bokmål",
  nl: "Nederlands",
  pl: "Polski",
  pt: "Português",
  pt_BR: "Português (Brasil)",
  ru: "Русский",
  sr: "Српски",
  sv: "Svenska",
  tr: "Türkçe",
  uk: "Українська",
  zh_Hans: "简体中文",
  zh_Hant: "繁體中文",
};

/** The interface languages and how to list them, with how much of each is translated. */
export const LANGUAGES: [code: string, label: string][] = [
  ["en", "English"],
  ...Object.entries(catalogs).map(([code, { completion }]): [string, string] => [
    code,
    `${NATIVE_NAMES[code] ?? code} · ${completion}%`,
  ]),
];
