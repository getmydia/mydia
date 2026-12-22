/**
 * The gettext catalogs: reading `.po` files, writing `.pot` templates and
 * turning translations into the catalogs the app loads. Used by the Vite
 * plugin, the extractor and the checks; never bundled into the app.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

export const I18N_DIR = import.meta.dirname;
export const DOMAINS = ["default", "errors"] as const;
export type Domain = (typeof DOMAINS)[number];

/** Separates a msgctxt from its msgid in a catalog key, as in a `.mo` file. */
const CTX = "\u0004";

export type Message = {
  context: string | null;
  msgid: string;
  plural: string | null;
  /** One string, or one per plural form. */
  msgstr: string[];
  fuzzy: boolean;
};

export type Catalog = Record<string, string | string[]>;

/** A message's catalog key. */
export const messageKey = (m: { context: string | null; msgid: string }): string =>
  m.context === null ? m.msgid : m.context + CTX + m.msgid;

const ESCAPES: Record<string, string> = { n: "\n", r: "\r", t: "\t" };

function unquote(line: string): string {
  const quoted = /^"(.*)"$/.exec(line.trim())?.[1];
  if (quoted === undefined) {
    throw new Error(`not a quoted PO string: ${line}`);
  }
  return quoted.replace(/\\(.)/g, (_, c: string) => ESCAPES[c] ?? c);
}

const quote = (s: string): string =>
  `"${s.replace(/[\\"]/g, "\\$&").replace(/\n/g, "\\n").replace(/\r/g, "\\r").replace(/\t/g, "\\t")}"`;

/** Every live entry, the header (`msgid ""`) included; obsolete `#~` entries are comments. */
export function parsePo(text: string): Message[] {
  const messages: Message[] = [];
  let current = null as Message | null;
  let fuzzy = false;
  let append: (s: string) => void = () => {
    throw new Error("PO string outside an entry");
  };
  const start = (): Message => {
    const entry: Message = { context: null, msgid: "", plural: null, msgstr: [], fuzzy };
    fuzzy = false;
    messages.push(entry);
    current = entry;
    return entry;
  };
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) {
      current = null;
      fuzzy = line !== "" && (fuzzy || /^#,.*\bfuzzy\b/.test(line));
      continue;
    }
    if (line.startsWith('"')) {
      append(unquote(line));
      continue;
    }
    const [, keyword, index, rest = ""] =
      /^(msgctxt|msgid_plural|msgid|msgstr)(?:\[(\d+)\])?\s*(".*")$/.exec(line) ?? [];
    // An entry starts at its msgctxt, or at a msgid that follows no msgctxt.
    const entry =
      current === null ||
      keyword === "msgctxt" ||
      (keyword === "msgid" && current.msgstr.length > 0)
        ? start()
        : current;
    switch (keyword) {
      case "msgctxt":
        entry.context = "";
        append = (s) => {
          entry.context += s;
        };
        break;
      case "msgid":
        append = (s) => {
          entry.msgid += s;
        };
        break;
      case "msgid_plural":
        entry.plural = "";
        append = (s) => {
          entry.plural += s;
        };
        break;
      case "msgstr": {
        const i = Number(index ?? 0);
        entry.msgstr[i] = "";
        append = (s) => {
          entry.msgstr[i] += s;
        };
        break;
      }
      default:
        throw new Error(`unexpected PO line: ${line}`);
    }
    append(unquote(rest));
  }
  return messages;
}

/** Whether an entry's translation is shown: every form filled, and not fuzzy. */
export const isTranslated = (m: Message): boolean =>
  !m.fuzzy && m.msgstr.length > 0 && m.msgstr.every((s) => s !== "");

/** The translated entries, keyed for `web/src/i18n`; everything else falls back to English. */
export function toCatalog(messages: Message[]): Catalog {
  const catalog: Catalog = {};
  for (const m of messages) {
    if (m.msgid !== "" && isTranslated(m)) {
      catalog[messageKey(m)] = m.plural === null ? (m.msgstr[0] ?? "") : m.msgstr;
    }
  }
  return catalog;
}

export const poPath = (locale: string, domain: Domain): string =>
  join(I18N_DIR, locale, "LC_MESSAGES", `${domain}.po`);

export const potPath = (domain: Domain): string => join(I18N_DIR, `${domain}.pot`);

/**
 * The translated languages. `en` is not one: a msgid is the English text, and
 * `en/` only holds the empty file Weblate keeps for the source language.
 */
export const locales = (): string[] =>
  readdirSync(I18N_DIR)
    .filter((name) => name !== "en" && DOMAINS.some((d) => existsSync(poPath(name, d))))
    .sort();

export const readMessages = (path: string): Message[] =>
  existsSync(path) ? parsePo(readFileSync(path, "utf8")) : [];

/** Both domains of a language; a msgid in both keeps its `default` translation. */
export const readCatalog = (locale: string): Catalog => ({
  ...toCatalog(readMessages(poPath(locale, "errors"))),
  ...toCatalog(readMessages(poPath(locale, "default"))),
});

/**
 * A `Plural-Forms` formula, `n` to the index of its `msgstr[]`, as JavaScript.
 * It comes from a public translation platform and ends up in the bundle, so
 * this throws unless it is arithmetic on `n` alone (no call, no assignment)
 * that names one of the `nplurals` forms for every count.
 */
export function parsePluralForms(header: string): string {
  const [, nplurals, plural] =
    /^Plural-Forms:.*\bnplurals=(\d+);.*\bplural=([^;\n]+)/m.exec(header) ?? [];
  const formula = plural?.trim() ?? "";
  const arithmetic =
    /^(?:\bn\b|[\d\s()?:%]|[=!<>]=|[<>]|&&|\|\|)+$/.test(formula) && !/[\dn)]\s*\(/.test(formula);
  if (!arithmetic) {
    throw new Error(`missing or unsupported Plural-Forms: ${formula}`);
  }
  const form = new Function("n", `return Number(${formula})`) as (n: number) => number;
  // Real formulas repeat every 100, or single out multiples of a million.
  for (const n of [...Array(1001).keys(), 1_000_000]) {
    const index = form(n);
    if (!Number.isInteger(index) || index < 0 || index >= Number(nplurals)) {
      throw new Error(`Plural-Forms names no form for ${n}: ${formula}`);
    }
  }
  return formula;
}

/** A language's plural formula, from whichever of its catalogs has started. */
export function pluralExpression(locale: string): string {
  const path = DOMAINS.map((d) => poPath(locale, d)).find((p) => existsSync(p));
  const header = path && readMessages(path).find((m) => m.msgid === "")?.msgstr[0];
  try {
    return parsePluralForms(header ?? "");
  } catch (e) {
    throw new Error(`web/i18n/${locale}: ${(e as Error).message}`);
  }
}

/** The keys of every message the app can show, from the templates. */
export const templateKeys = (): string[] =>
  DOMAINS.flatMap((d) => readMessages(potPath(d)))
    .filter((m) => m.msgid !== "")
    .map(messageKey);

export type TemplateEntry = {
  context: string | null;
  msgid: string;
  plural: string | null;
  references: string[];
};

const POT_HEADER = `# Generated by \`pnpm -C web i18n:extract\`; do not edit (web/i18n/README.md).
msgid ""
msgstr ""
"Content-Type: text/plain; charset=UTF-8\\n"
"Content-Transfer-Encoding: 8bit\\n"
`;

/** A `.pot` file: sorted by msgid then context, no line numbers, so unrelated edits never change it. */
export function formatPot(entries: TemplateEntry[]): string {
  const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
  const sorted = [...entries].sort(
    (a, b) => order(a.msgid, b.msgid) || order(a.context ?? "", b.context ?? ""),
  );
  const blocks = sorted.map((e) =>
    [
      ...[...new Set(e.references)].sort(order).map((r) => `#: ${r}`),
      ...(e.context === null ? [] : [`msgctxt ${quote(e.context)}`]),
      `msgid ${quote(e.msgid)}`,
      ...(e.plural === null
        ? ['msgstr ""']
        : [`msgid_plural ${quote(e.plural)}`, 'msgstr[0] ""', 'msgstr[1] ""']),
    ].join("\n"),
  );
  return `${[POT_HEADER.trimEnd(), ...blocks].join("\n\n")}\n`;
}
