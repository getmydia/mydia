# Custom theme import and export

Discussion: getmydia/mydia#1575 ("Mydia Theme / Color Scheme Editor").

## Goal

Let an instance carry themes beyond the 14 built-ins, and let people share
them, without building a theme editor into Mydia. daisyUI's online theme
generator is the editor: an admin pastes its output into Mydia, and Mydia
exports the same format.

Success means: an admin copies CSS from the daisyUI theme generator, pastes
it into Admin › Settings › Themes, and every user can then pick that theme in
their light or dark slot. Exporting it yields a block the generator and other
Mydia instances accept.

## Decisions

- **Instance-wide.** Admins import, rename, export and delete. Users only pick.
- **daisyUI's own theme CSS is the format.** No Mydia-specific schema.
- **No editor.** No color pickers, gradients, fonts or custom CSS box.

## Non-goals

- Per-user themes.
- Exporting built-in themes (their variables live only in compiled CSS, and
  they are already public as daisyUI or Catppuccin themes).
- Pushing new CSS into open pages; they see a new theme after a full page load.
- The Flutter player, which has its own theme system.
- The hover animations suggested in the discussion's comment.

## Input format

daisyUI 5 themes are a name, a color scheme and 28 variables:

- 20 colors: `--color-{base-100,base-200,base-300,base-content}` and
  `--color-{primary,secondary,accent,neutral,info,success,warning,error}` each
  with a `-content` pair.
- `--radius-selector`, `--radius-field`, `--radius-box`
- `--size-selector`, `--size-field`
- `--border`
- `--depth`, `--noise`

The parser accepts any of:

1. The generator's block: `@plugin "daisyui/theme" { name: "x"; ... }`
2. A bare body: `{ name: "x"; ... }` or just the declarations.
3. The CDN form: `[data-theme="x"] { color-scheme: dark; ... }` (the name comes
   from the selector), including daisyUI's longer
   `:root:has(input.theme-controller[value=x]:checked),[data-theme="x"]` selector.

## Storage

Table `custom_themes` (all text columns `:text`):

| column | notes |
| --- | --- |
| `id` | primary key |
| `slug` | unique, `^[a-z0-9]+(-[a-z0-9]+)*$`, at most 40 chars |
| `label` | display name, 1..60 chars, no `;`, `{`, `}`, `\` or control characters (they would break the exported block) |
| `scheme` | `light` or `dark` |
| `variables` | JSON map, only validated entries |
| `base` | `--color-base-100` as `#rrggbb` |
| timestamps | |

The theme id used in `data-theme` and in user preferences is
`custom-<slug>`. The prefix keeps a custom theme from ever shadowing a
built-in id.

Pick a real migration timestamp and run the duplicate check from `AGENTS.md`.

## Parser: `Mydia.Accounts.Themes.Import`

`parse(css :: binary) :: {:ok, %Import.Result{}} | {:error, [error]}`

1. Reject input over 64 KB.
2. Strip `/* */` comments. Extract the body between the first `{` and its
   matching `}`, or treat the whole input as the body when there are no braces.
   Read the name from the selector in form 3.
3. Split the body on `;` into `key: value` pairs, trimming whitespace.
4. `name`: unquoted, becomes `label`. `slug` is derived from it: downcase,
   non-alphanumerics to `-`, collapse and trim dashes. An empty slug is an
   error.
5. `color-scheme`: `light` or `dark`, defaulting to `light`.
6. `default`, `prefersdark`, `themecontroller`: ignored.
7. Each of the 28 known variables keeps its value only if it matches the value
   allowlist below. A known variable with a bad value is an error naming the
   variable.
8. Any other key is dropped and listed in `Result.ignored` so the UI can say so.
9. All 20 `--color-*` variables are required; one error lists every missing
   color. Our daisyUI build has no `:root` fallback, so a missing color would
   be unset on the page (transparent controls), and the import preview would
   hide it by inheriting the admin's own theme.
10. The 8 non-color variables default to daisyUI's values when absent:
    `--radius-selector: 0.5rem`, `--radius-field: 0.25rem`,
    `--radius-box: 0.5rem`, `--size-selector: 0.25rem`,
    `--size-field: 0.25rem`, `--border: 1px`, `--depth: 1`, `--noise: 0`.
    A stored theme always carries all 28 variables.

Value allowlist, anchored, case-insensitive:

- Colors: `oklch(` / `oklab(` / `rgb(` / `rgba(` / `hsl(` / `hsla(` followed by
  only digits, `.`, `%`, `deg`, spaces, `,` and `/` then `)`; or `#` with 3, 4,
  6 or 8 hex digits. Each number must be a plain decimal (no exponent) of at
  most 1,000,000 in magnitude, and the color must convert to hex, which needs
  exactly three components plus an optional numeric alpha: `a b c` or
  `a b c / alpha`, or the legacy `a, b, c[, alpha]` for rgb and hsl.
- Radius and size: a non-negative number with `rem` or `px`, or `0`.
- `--border`: a non-negative number with `px` or `rem`.
- `--depth`, `--noise`: `0` or `1`.

Nothing outside that grammar reaches the page. This is the guard against CSS
injection (`}`, `;`, `url(`, `expression(`, `</style>`, `@import`).

`Result`: `label`, `slug`, `scheme`, `variables`, `ignored`.

## Context

`Mydia.Accounts.CustomThemes`:

- `list/0`, `get_by_slug/1`
- `import(css, opts)` parses and inserts. A slug that already exists returns
  `{:error, :exists, result}` unless `replace: true`. A new slug is refused
  with `{:error, [message]}` once 50 themes exist (`max_themes/0`); replacing
  an existing one still works. The layout's render cap of 50 is a backstop.
- `rename(theme, label)` changes the label only; the slug and so the stored
  selections stay put.
- `delete(theme)`
- `selection_count(theme)` counts users whose light or dark slot is that id,
  for the delete confirmation.
- `export(theme)` renders the canonical block:

  ```css
  @plugin "daisyui/theme" {
    name: "<label>";
    default: false;
    prefersdark: false;
    color-scheme: <scheme>;
    --color-base-100: ...;
    ...
  }
  ```

  Variables are emitted in the fixed order of the list above.

Every write refreshes the cache and broadcasts on PubSub so other nodes
refresh theirs.

## Catalogue

`Mydia.Accounts.Themes`:

- `builtin/0` holds today's static list.
- `all/0`, `light/0`, `dark/0` and `get/1` return built-ins followed by custom
  themes, read from a `:persistent_term` cache. `CustomThemes.list/0` loads it
  lazily on the first read after boot or after a write erased it, and serves
  the cached list after that. If the load fails (a database outage), `list/0`
  logs a warning and returns `[]` without caching, so the next read retries.
- `default/1` looks up `mydia-light` and `mydia-dark` in `builtin/0` directly,
  so a default resolves even when custom themes cannot load.
- `Theme` gains `custom: false`. A custom theme's `base` is its
  `--color-base-100` converted to six-digit hex at import and stored in a
  `base` column. It must be hex: the pre-paint script in `root.html.heex`
  discards a localStorage mirror whose bases fail `^#[0-9a-fA-F]{6}$`, and
  `base` also paints the launch background and `<meta name="theme-color">`.
  The generator emits `oklch()`, so import converts every allowed color form.

A deleted theme needs no cleanup. `Themes.selection/4` already resolves a
stored id that is no longer listed to the default for its slot, and
`UserPreference`'s stale-value rule already tolerates it.

## Rendering

`MydiaWeb.Layouts.custom_theme_styles/1`, placed in `root.html.heex`, renders
one `<style>` with a rule per custom theme:

```css
[data-theme="custom-ocean"] { color-scheme: dark; --color-base-100: ...; }
```

It is in the root layout so logged-out pages, the inline pre-paint script
(which may restore a `custom-*` id from localStorage) and the profile previews
(elements with their own `data-theme`) all see it.

`theme_html_attrs/1` also writes `data-custom-light-themes` and
`data-custom-dark-themes` on `<html>`: the space-separated ids of the custom
themes that got a rule (the same set, after the slug check and the cap), split
by scheme. The pre-paint script ignores the whole mirror when its light or
dark id starts with `custom-` and is not in that slot's list, and keeps the
server defaults instead, so a theme deleted since the mirror was written never
leaves a logged-out page with every `--color-*` unset, and a theme replaced by
one of the other scheme never lands in the wrong slot.
`assets/js/theme.mjs` only writes the mirror, so it needs no such check. Values are already
validated and names are fixed, so the output is safe; the component still
refuses anything not in the cache's validated shape.

## Admin UI

A "Themes" section in Admin › Settings, as `theme_settings.ex` and
`theme_components.ex` beside the language, proxy and VPN sections.

- List: a swatch strip (base-100, primary, secondary, accent), label, a
  light/dark badge, and Export, Rename and Delete actions.
- Import modal: a textarea, an optional `.css` upload (`allow_upload`, one
  file, 64 KB, uploaded as soon as it is chosen; its contents replace the
  textarea's, so the preview and the save read the same CSS), a link to the
  daisyUI theme generator, and a preview card
  rendered with `data-theme` set to the parsed theme as soon as the input
  parses. Parse errors and ignored keys are listed under the textarea. A slug
  collision asks whether to replace.
- Delete confirms with the count from `selection_count/1`.

Stable DOM ids for tests: `#custom-themes`, `#custom-theme-<slug>`,
`#import-theme-form`, `#import-theme-preview`.

## Export

`GET /admin/themes/:slug/export.css` behind the admin pipeline returns
`CustomThemes.export/1` as `text/css` with
`content-disposition: attachment; filename="<slug>.css"`.

## Testing

- Parser: the generator's sample block, the bare and CDN forms, comments,
  defaults for missing non-color variables, missing colors, exponent notation
  refused, unknown keys ignored,
  and injection attempts rejected (`}` and `;` in values, `url(`,
  `expression(`, `</style>`, `@import`, an unknown property).
- Round trip: `export |> parse` reproduces label, scheme and variables.
- Context: import, replace, rename, delete, the cache refreshes, and a deleted
  theme's slot falls back to the default.
- `ThemesCssParityTest` checks `Themes.builtin/0` instead of `all/0`.
- Layout: the style tag is present on a logged-out page once a theme exists.
- LiveView: import with preview, a parse error, a slug collision, rename and
  delete, by the DOM ids above.
- Controller: export returns the attachment, and non-admins get 403.

## Docs

A page in `docs/` on making a theme with the daisyUI theme generator,
importing it, and sharing the exported file.
