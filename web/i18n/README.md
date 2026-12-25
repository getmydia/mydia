# Translating the web UI

The web UI is translated with gettext files, written on Weblate (see
[`TRANSLATING.md`](../../TRANSLATING.md)). This file is for developers writing
UI code. The player app is translated separately, with ARB files: see
[`player/docs/l10n.md`](../../player/docs/l10n.md).

## Writing translatable text

- `t`, `pt`, `nt` and `npt` come from `useT()` in a component, or straight from
  `src/i18n` in a handler or helper. The msgid is the English text:
  `t("Library")`.
- One msgid per whole sentence. Never build a sentence from translated pieces.
- Values go in variables: `t("Added %{title}", { title })`.
- Counts use `t.nt("%{count} file", "%{count} files", n)`; `count` is filled in.
  Keep `%{count}` in the singular too: some languages use the singular form for
  21, 31 and so on.
- Ambiguous short words take a context: `t.pt("tv", "Season")`.
- Inline markup inside a sentence: use a variable with plain text. Split a
  sentence only around a link or button, translating each piece as a whole
  phrase.
- A msgid must be a literal, or an expression whose type is one (a conditional,
  a field of an `as const` table). In a table typed otherwise, mark the text
  with `msgid("Movies")` (or `msgid("Status", "list column")` with a context)
  and show it with `t(row.label)`. Never call `t` at module level: it runs
  before a language is set.
- Do not translate user or media data, log messages, API error codes or
  anything sent to the player.

## Server messages

The server answers in English. Show its messages through `errorText(e, fallback)`
(`features/accounts/adminUi.tsx`) for a failed call, or `serverText(message)`
(`src/i18n/serverMessages.ts`) for any other text. They translate what
`src/i18n/serverMessageList.ts` lists, filling numbers and names back in, and a
validation after its field's name (`host can't be blank`); anything else shows
as the server sent it. When you add a message to the server that users see, add
it to that list.

The list's `VALIDATION_MESSAGES` and `ERROR_MESSAGES` are the `errors` domain.
Its `SERVER_TEXTS` (setting labels and the like) are in `default`, where their
translations already are: moving a msgid between domains drops them.

## Files and checks

- `*.pot` are generated: run `pnpm -C web i18n:extract` after changing UI text
  and commit them.
- Never edit or merge `.po` files by hand. Weblate's "Update PO files to match
  POT (msgmerge)" add-on, on the `default` and `errors` components, merges new
  `.pot` strings into every language and opens pull requests. Without it a
  language never sees new strings.
- Keep msgmerge's fuzzy matching off on both components (Settings, Files, "File
  format parameters"): a guess is not shown, so the text would stay English.
- Nothing else is committed. The Vite plugin (`plugin.ts`) builds each
  language's catalog, and the language picker's percentages, from the `.po`
  files. A msgid without a translation shows in English.
- `i18n.test.ts` runs with the web tests. It fails on a stale `.pot`, a msgid
  that is not a literal, English in JSX (text, `title`, `placeholder`,
  `aria-label`, `alt` and component props) that is not translated, a
  translation whose placeholders differ from its msgid (only a plural form
  used for 1 alone may leave out `%{count}`), and a fuzzy entry with a
  translation. It and the build fail on a `Plural-Forms` header that is more
  than arithmetic on `n` or names a form that does not exist. Product names, formats and units are allowed by the
  `UNTRANSLATED` list in `source.ts`; a code sample goes in a constant typed
  `string`.

## Locale

`resolveLocale` (`src/i18n/index.ts`) decides the language: the user's
`interface_language`, then the browser's, then `ui.default_locale`
(`DEFAULT_UI_LANGUAGE`), then English. A bare tag (`pt`, `pt-PT`) matches the
first language with that prefix (`pt_BR`).

To add a language that Weblate has started, add its code to `LOCALES` in
`crates/features/settings/src/settings.rs`, which the server validates against
(a test fails until then), and its own name to `NATIVE_NAMES` in
`src/i18n/languages.ts` if it is missing and to the one in
`src/features/settings/LanguageSection.tsx`, which lists the default language.
