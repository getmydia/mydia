import { type Catalog, catalogs } from "virtual:i18n";
import { useSyncExternalStore } from "react";

export type Vars = Record<string, string | number>;

export const SUPPORTED_LOCALES: readonly string[] = ["en", ...Object.keys(catalogs)];

const ENGLISH: Catalog = { messages: {}, plural: (n) => (n === 1 ? 0 : 1) };

let locale = "en";
let catalog = ENGLISH;
let version = 0;
const listeners = new Set<() => void>();

let loadToken = 0;

export async function setLocale(code: string): Promise<void> {
  const token = ++loadToken;
  const entry = Object.hasOwn(catalogs, code) ? catalogs[code] : undefined;
  const next = entry ? (await entry.load()).default : ENGLISH;
  if (token !== loadToken) {
    return; // a newer setLocale superseded this one
  }
  locale = entry ? code : "en";
  catalog = next;
  version++;
  for (const l of listeners) {
    l();
  }
}

export function getLocale(): string {
  return locale;
}

function interpolate(s: string, vars?: Vars): string {
  if (!vars) {
    return s;
  }
  return s.replace(/%\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

const CTX = "\u0004";

declare const MSGID: unique symbol;
/** A text marked with [`msgid`]. */
export type Msgid = string & { readonly [MSGID]: true };

/**
 * Marks a text for translation where it is written, in a table, to be shown
 * later with `t(row.label)`; `context` is its msgctxt, if any. The extractor
 * finds a text only as a literal, so `t` of a plain `string` fails its check.
 * gettext calls this `gettext_noop`.
 */
export const msgid = (text: string, context?: string): Msgid =>
  (context === undefined ? text : context + CTX + text) as Msgid;

/** A msgid's English text, without its context. */
export const english = (id: string): string => id.slice(id.indexOf(CTX) + 1);

export function t(id: string, vars?: Vars): string {
  return pt("", id, vars);
}

/** Context-aware lookup (gettext `pgettext`): `context` is the msgctxt. */
export function pt(context: string, id: string, vars?: Vars): string {
  const e = catalog.messages[context ? context + CTX + id : id];
  const first = Array.isArray(e) ? e[0] : undefined;
  const s = typeof e === "string" ? e : (first ?? english(id));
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
  const e = catalog.messages[context ? context + CTX + singular : singular];
  if (Array.isArray(e) && e.length > 0) {
    const form = e[Math.min(catalog.plural(n), e.length - 1)];
    if (form !== undefined) {
      return interpolate(form, all);
    }
  }
  return interpolate(n === 1 ? singular : plural, all);
}

function normalize(tag: string): string | null {
  const t0 = tag.replace("-", "_");
  const exact = SUPPORTED_LOCALES.find((l) => l.toLowerCase() === t0.toLowerCase());
  if (exact) {
    return exact;
  }
  const lang = language(t0);
  return SUPPORTED_LOCALES.find((l) => language(l) === lang) ?? null;
}

/** The lowercased language part of a `ll_CC` tag (the whole tag when it has no `_`). */
function language(tag: string): string {
  const cut = tag.indexOf("_");
  return (cut === -1 ? tag : tag.slice(0, cut)).toLowerCase();
}

export function resolveLocale(o: {
  preference: string;
  browser: readonly string[];
  instanceDefault: string;
}): string {
  if (o.preference && o.preference !== "auto") {
    const p = normalize(o.preference);
    if (p) {
      return p;
    }
  }
  for (const b of o.browser) {
    const m = normalize(b);
    if (m) {
      return m;
    }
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
  return Object.assign((id: string, vars?: Vars) => t(id, vars), { pt, nt, npt });
}
