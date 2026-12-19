import { useSyncExternalStore } from "react";

type Vars = Record<string, string | number>;
type Entry = string | string[];
type Catalog = Record<string, Entry>;

export const SUPPORTED_LOCALES = ["en", "es", "pt_BR", "sr", "cnr"] as const;

const loaders: Partial<Record<string, () => Promise<{ default: Catalog }>>> = {
  es: () => import("./locales/es.json"),
  pt_BR: () => import("./locales/pt_BR.json"),
  sr: () => import("./locales/sr.json"),
  cnr: () => import("./locales/cnr.json"),
};

// Order of CLDR categories matching each locale's gettext `Plural-Forms`
// msgstr[n] index. Categories not listed map to the last form.
const PLURAL_ORDER: Record<string, string[]> = {
  es: ["one", "other"],
  pt_BR: ["one", "other"], // plural=n > 1: 0 and 1 share form 0, as CLDR pt `one`
  sr: ["one", "few", "other"],
  cnr: ["one", "few", "other"],
};

let locale = "en";
let catalog: Catalog = {};
let version = 0;
const listeners = new Set<() => void>();
let rules = new Intl.PluralRules("en");

function intlTag(code: string): string {
  // Intl does not know `cnr` in all runtimes; its plural rules equal sr's.
  const tag = code.replace("_", "-");
  return Intl.PluralRules.supportedLocalesOf([tag]).length > 0 ? tag : tag === "cnr" ? "sr" : "en";
}

let loadToken = 0;

export async function setLocale(code: string): Promise<void> {
  const token = ++loadToken;
  const load = loaders[code];
  const next = load ? (await load()).default : {};
  if (token !== loadToken) return; // a newer setLocale superseded this one
  locale = load ? code : "en";
  catalog = next;
  rules = new Intl.PluralRules(intlTag(locale));
  version++;
  listeners.forEach((l) => l());
}

export function getLocale(): string {
  return locale;
}

function interpolate(s: string, vars?: Vars): string {
  if (!vars) return s;
  return s.replace(/%\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

const CTX = "\u0004";

export function t(msgid: string, vars?: Vars): string {
  return pt("", msgid, vars);
}

/** Context-aware lookup (gettext `pgettext`): `context` is the Elixir msgctxt. */
export function pt(context: string, msgid: string, vars?: Vars): string {
  const e = catalog[context ? context + CTX + msgid : msgid];
  const s = typeof e === "string" ? e : Array.isArray(e) ? e[0]! : msgid;
  return interpolate(s, vars);
}

export function nt(singular: string, plural: string, n: number, vars?: Vars): string {
  return npt("", singular, plural, n, vars);
}

export function npt(
  context: string,
  singular: string,
  plural: string,
  n: number,
  vars?: Vars,
): string {
  const all = { ...vars, count: n };
  const e = catalog[context ? context + CTX + singular : singular];
  if (Array.isArray(e) && e.length > 0) {
    const order = PLURAL_ORDER[locale] ?? ["one", "other"];
    const idx = order.indexOf(rules.select(n));
    return interpolate(e[idx === -1 ? e.length - 1 : Math.min(idx, e.length - 1)]!, all);
  }
  return interpolate(n === 1 ? singular : plural, all);
}

function normalize(tag: string): string | null {
  const t0 = tag.replace("-", "_");
  const exact = SUPPORTED_LOCALES.find((l) => l.toLowerCase() === t0.toLowerCase());
  if (exact) return exact;
  const lang = t0.split("_")[0]!.toLowerCase();
  return SUPPORTED_LOCALES.find((l) => l.split("_")[0]!.toLowerCase() === lang) ?? null;
}

export function resolveLocale(o: {
  preference: string;
  browser: readonly string[];
  instanceDefault: string;
}): string {
  if (o.preference && o.preference !== "auto") {
    const p = normalize(o.preference);
    if (p) return p;
  }
  for (const b of o.browser) {
    const m = normalize(b);
    if (m) return m;
  }
  return (o.instanceDefault && normalize(o.instanceDefault)) || "en";
}

export function useT(): typeof t & { pt: typeof pt; nt: typeof nt; npt: typeof npt } {
  useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => version,
  );
  return Object.assign((msgid: string, vars?: Vars) => t(msgid, vars), { pt, nt, npt });
}
