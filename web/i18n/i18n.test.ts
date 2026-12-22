import { existsSync, readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { SERVER_TEXTS } from "../src/i18n/serverMessageList.ts";
import {
  DOMAINS,
  formatPot,
  I18N_DIR,
  isTranslated,
  locales,
  type Message,
  messageKey,
  parsePo,
  pluralExpression,
  poPath,
  potPath,
  readMessages,
  toCatalog,
} from "./po.ts";
import { scan } from "./source.ts";

const source = scan();

describe("the source", () => {
  it("passes only literal texts to the translation functions", () => {
    expect(source.problems).toEqual([]);
  });

  it("shows no text without translating it", () => {
    // Wrap it in t(). A name or a unit goes in UNTRANSLATED (source.ts).
    expect(source.untranslated).toEqual([]);
  });

  it.each(DOMAINS)("matches %s.pot (run `pnpm -C web i18n:extract`)", (domain) => {
    const committed = readFileSync(potPath(domain), "utf8");
    const current = formatPot(source.templates[domain]);
    // Lines rather than one string: the whole file would drown the difference.
    const lines = new Set(committed.split("\n"));
    expect(current.split("\n").filter((line) => !lines.has(line))).toEqual([]);
    expect(committed === current).toBe(true);
  });
});

it("offers translators the label of every setting on the settings page", () => {
  // The server sends these labels in English; the page translates them.
  const features = `${I18N_DIR}/../../crates/features`;
  const page = readFileSync(`${I18N_DIR}/../src/features/settings/SettingsPage.tsx`, "utf8");
  const labels = readdirSync(features)
    .map((slice) => `${features}/${slice}/src/settings.rs`)
    .filter((path) => existsSync(path))
    .flatMap((path) => [
      ...readFileSync(path, "utf8").matchAll(
        /SettingDef::new\(\s*"([^"]+)",\s*"[^"]*",\s*"([^"]+)"/g,
      ),
    ])
    .filter(([, key]) => page.includes(`"${key}"`))
    .map(([, , label]) => label);
  expect(labels.length).toBeGreaterThan(0);
  expect(
    labels.filter((label) => !(SERVER_TEXTS as readonly string[]).includes(label ?? "")),
  ).toEqual([]);
});

const placeholders = (text: string): string[] => [...new Set(text.match(/%\{\w+\}/g) ?? [])].sort();

/** The placeholders a translation lacks or invents; a form for one may spell out the count. */
function wrongPlaceholders(m: Message): boolean {
  if (m.plural === null) {
    return placeholders(m.msgstr[0] ?? "").join() !== placeholders(m.msgid).join();
  }
  const withoutCount = (texts: string[]) => texts.filter((p) => p !== "%{count}").join();
  const expected = withoutCount(placeholders(m.plural));
  return m.msgstr.some((form) => withoutCount(placeholders(form)) !== expected);
}

const directories = readdirSync(I18N_DIR, { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => entry.name);

describe.each(directories)("the %s translations", (locale) => {
  const files = DOMAINS.map((domain) => poPath(locale, domain)).filter((path) => existsSync(path));
  const messages = files.flatMap(readMessages).filter((m) => m.msgid !== "");

  it("keep every placeholder", () => {
    const wrong = messages.filter((m) => isTranslated(m) && wrongPlaceholders(m));
    expect(wrong.map((m) => [m.msgid, ...m.msgstr])).toEqual([]);
  });

  it("hold no fuzzy guess", () => {
    // The app does not show one, so the text would silently stay English.
    const fuzzy = messages.filter((m) => m.fuzzy && m.msgstr.some((s) => s !== ""));
    expect(fuzzy.map((m) => m.msgid)).toEqual([]);
  });
});

it("knows every translated language on the server", () => {
  // The server offers and validates the locales it lists.
  const settings = readFileSync(
    `${I18N_DIR}/../../crates/features/settings/src/settings.rs`,
    "utf8",
  );
  const listed = /LOCALES: [^=]*= &?\[([^\]]*)\]/.exec(settings)?.[1] ?? "";
  for (const locale of locales()) {
    expect(listed).toContain(`"${locale}"`);
  }
});

describe("parsePo", () => {
  const parsed = parsePo(
    [
      '# A comment\n#, fuzzy\nmsgid "Guess"\nmsgstr "Conjetura"',
      'msgctxt "list column"\nmsgid "Status"\nmsgstr "Estado"',
      'msgid ""\n"A \\"long\\" "\n"text\\n"\nmsgstr ""\n"Un texto "\n"largo\\n"',
      'msgid "%{count} file"\nmsgid_plural "%{count} files"\nmsgstr[0] "%{count} archivo"\nmsgstr[1] "%{count} archivos"',
      'msgid "Empty"\nmsgstr ""',
      '#~ msgid "Old"\n#~ msgstr "Viejo"',
    ].join("\n\n"),
  );

  it("reads contexts, plurals and continued lines, leaving out fuzzy and empty entries", () => {
    expect(toCatalog(parsed)).toEqual({
      "list column\u0004Status": "Estado",
      'A "long" text\n': "Un texto largo\n",
      "%{count} file": ["%{count} archivo", "%{count} archivos"],
    });
  });

  it("reads back what formatPot writes", () => {
    const entry = {
      context: "menu",
      msgid: 'Open "it"\n',
      plural: null,
      references: ["b", "a", "b"],
    };
    const text = formatPot([
      entry,
      { ...entry, context: null, msgid: "%{count} a", plural: "%{count} b" },
    ]);
    expect(text).toContain("#: a\n#: b\n");
    expect(parsePo(text).slice(1).map(messageKey)).toEqual(["%{count} a", 'menu\u0004Open "it"\n']);
  });
});

it("reads each language's plural formula", () => {
  const form = (locale: string, n: number) =>
    Number(new Function("n", `return ${pluralExpression(locale)}`)(n));
  expect([1, 2, 5, 11, 21].map((n) => form("sr", n))).toEqual([0, 1, 2, 2, 0]);
  expect([0, 1, 2].map((n) => form("es", n))).toEqual([1, 0, 1]);
});
