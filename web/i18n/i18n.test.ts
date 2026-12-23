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
  parsePluralForms,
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

/** `en` is the source language: its file has no plural formula to read. */
const pluralForm = (locale: string): ((n: number) => number) =>
  locale === "en"
    ? (n) => (n === 1 ? 0 : 1)
    : (new Function("n", `return Number(${pluralExpression(locale)})`) as (n: number) => number);

type FormForOne = { index: number; onlyForOne: boolean };

/** The plural form `locale` uses for 1. One used for no other count may spell it out. */
function formForOne(locale: string): FormForOne {
  const form = pluralForm(locale);
  const index = form(1);
  return { index, onlyForOne: [...Array(1001).keys()].every((n) => n === 1 || form(n) !== index) };
}

/** Whether a translation lacks or invents a placeholder. */
function wrongPlaceholders(m: Message, one: FormForOne): boolean {
  const expected = placeholders(m.plural ?? m.msgid);
  // Where the English for one has no %{count}, a translator cannot know to add it.
  const mayOmitCount = m.plural !== null && (one.onlyForOne || !m.msgid.includes("%{count}"));
  return m.msgstr.some((text, i) => {
    const found = placeholders(text);
    const omits = mayOmitCount && i === one.index && !found.includes("%{count}");
    return found.join() !== expected.filter((p) => !omits || p !== "%{count}").join();
  });
}

const directories = readdirSync(I18N_DIR, { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => entry.name);

describe.each(directories)("the %s translations", (locale) => {
  const files = DOMAINS.map((domain) => poPath(locale, domain)).filter((path) => existsSync(path));
  const messages = files.flatMap(readMessages).filter((m) => m.msgid !== "");

  it("keep every placeholder", () => {
    const one = formForOne(locale);
    const wrong = messages.filter((m) => isTranslated(m) && wrongPlaceholders(m, one));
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
  expect([1, 2, 5, 11, 21].map(pluralForm("sr"))).toEqual([0, 1, 2, 2, 0]);
  expect([0, 1, 2].map(pluralForm("es"))).toEqual([1, 0, 1]);
});

it("lets only a form used for one alone leave the count out", () => {
  // Serbian's first form also serves 21.
  const files = (locale: string, one: string): boolean =>
    wrongPlaceholders(
      {
        context: null,
        msgid: "%{count} file",
        plural: "%{count} files",
        msgstr: locale === "sr" ? [one, "%{count} b", "%{count} c"] : [one, "%{count} b"],
        fuzzy: false,
      },
      formForOne(locale),
    );
  expect(files("es", "un archivo")).toBe(false);
  expect(files("sr", "a")).toBe(true);
  expect(files("sr", "%{count} a")).toBe(false);
});

it.each([
  ["calls something", "nplurals=2; plural=n(1);"],
  ["calls something for one count", "nplurals=2; plural=n==5000 ? (n)(1) : 0;"],
  ["assigns", "nplurals=2; plural=(n=1);"],
  ["is no formula", "nplurals=2; plural=n ? 1;"],
  ["names a form that does not exist", "nplurals=2; plural=n%10==1 ? 0 : 2;"],
  ["divides by zero", "nplurals=2; plural=n%0;"],
  ["uses another name", "nplurals=2; plural=alert;"],
  ["is missing", "nplurals=2;"],
])("refuses a plural formula that %s", (_, forms) => {
  expect(() => parsePluralForms(`Language: xx\nPlural-Forms: ${forms}\n`)).toThrow();
});
