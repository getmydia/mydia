# UI parity visual harness

Differential browser comparison of the Rust SPA against the Elixir LiveView UI at the
commit in `crates/kernel/db/baseline/BASELINE.toml`.

## Quick start

```bash
# one screen, live against Elixir and write its baseline
scripts/ui-parity.sh --live --screen library.home

# one feature batch, live
scripts/ui-parity.sh --live --slice library

# after baselines exist: compare against cached Elixir baselines (SPA only)
scripts/ui-parity.sh --slice library

# rebuild the SPA and Rust binary first (default), skip with --no-build
scripts/ui-parity.sh
```

Options:

- `--live` start Elixir and the SPA together and compare directly; writes baselines.
- `--refresh-baselines` recapture Elixir baselines for the selected screens.
- `--slice <batch>` / `--screen <id>` restrict work.
- `--seed <full|empty|fresh>` restrict to one seed.
- `--out-dir <dir>` artifact parent (default `web/visual/out/<timestamp>`).
- `--no-build` skip `pnpm build` and `cargo build -p mydia-server`.
- `--keep` keep the temporary server databases and logs.
- `--elixir <path>` checkout of the `elixir` branch, such as `../mydia-elixir` (default
  `MYDIA_ELIXIR`, else `../mydia`).

Output is written under `web/visual/out/<run>/<seed>/`: `elixir/`, `spa/`, `diff/`,
`result.json`, `report.md`, and `report.html`. Exit code is non-zero when any selected
screen differs or a state cannot be reached.

## What counts as identical

For each screen, state, viewport, theme and seed:

- Elixir and SPA screenshots (initial viewport and full page) must have equal dimensions
  and zero differing pixels outside declared masks. `pixelmatch` ignores anti-aliased
  pixels (`includeAA: false`, colour threshold 0.1).
- Visible body text, headings, and interactive controls (role + accessible name + link
  href) must match as multisets.
- The document title must match.
- Catalogued states must be reachable through the same semantic locator.

The model diff also records landmark geometry and root theme attributes for diagnosis.

## Seeds

`parity/elixir/ui-seed.exs` runs in the Elixir checkout's `MIX_ENV=test` build (fixtures are
compiled there). Because the app boots and queries tables, seeding is two phases:

1. `mix run --no-start parity/elixir/ui-seed.exs migrate` against a fresh partition database.
2. `mix run parity/elixir/ui-seed.exs seed <full|empty|fresh>` with the app started.

`full` seeds an admin, editor and guest user, a TOTP user, the Elixir
`MobileLayoutSeed` data (media, downloads, collections, admin rows) plus requests,
import lists, an import candidate, a media server, a subtitle provider, a storage
backend, remote devices and an API key. `empty` creates only the admin; `fresh` creates
no admin (for `/setup`). IDs and credentials are written as JSON beside the cached seed.

Seeds are cached under `~/.cache/mydia-rs-ui/seeds/<revision>.{db,json}`. The revision
hashes the seed script, the Elixir baseline commit and the seed kind, so changing the
seed script re-seeds.

## Baselines

Elixir captures are cached per screen entry under
`~/.cache/mydia-rs-ui/baselines/<key>/` (`elixir-viewport.png`, `elixir-full.png`,
`model.json`, `meta.json`). The key hashes the Elixir commit, seed revision,
Elixir asset hash, screen path, state, viewport size, theme and browser version.
Missing entries make the script start Elixir for that seed and write the baseline.
`--live` always compares directly and refreshes the baselines it captures.

Elixir runs from the replay prod build cache under
`~/.cache/mydia-rs-replay/build-sqlite`. Build the Elixir UI first, or the compiled
CSS/JS will predate the baseline commit and pixel diffs will include stale fonts and
icons:

```bash
(cd "${MYDIA_ELIXIR:-../mydia}" && mix assets.build)
```

The compiled assets are hardlinked between the checkout and the replay cache; the
harness hashes `priv/static/assets/{css/app.css,js/app.js}` into every baseline key
and warns when the source CSS is newer than the compiled CSS. The script warns when
the Elixir checkout's HEAD differs from the baseline commit. It sets `PHX_CHECK_ORIGIN=false`
and `PHX_HOST=127.0.0.1` (LiveView's websocket origin check otherwise rejects
`127.0.0.1:<port>`), and points both servers at a closed loopback metadata relay so
server renders stay deterministic.

## Catalog

One module per batch under `web/visual/screens/`, registered in `catalog.mjs`:

```js
{
  id: "library.media_detail",
  parityPage: "page:/media/:id",   // parity/inventory.json surface
  slice: "library",
  seed: "full",                    // default full
  auth: "admin",                   // default admin; none skips login
  path: "/media/{movie}",          // {id} from the seed JSON
  spaPath: "/media/{movie}",       // only when the SPA has the screen at another path
  viewports: ["desktop", "phone"], // 1920x1080, 375x812
  themes: ["mydia-dark"],
  states: [
    { name: "manual-search", viewports: ["desktop"], steps: [
      { click: { css: "#manual-search-button" } },
      { wait: { css: "#manual-search-modal" } },
    ] },
  ],
  masks: [
    { selector: "video", reason: "video decode surface is not deterministic" },
  ],
  exclude: { reason: "why this screen is not tested" },
}
```

Steps support `{ visitQuery }`, `{ click }`, `{ wait }`, `{ fill: { target, value } }`,
`{ press }` and `{ waitMs }`. Locators can be CSS (`{ css }`), role/name (`{ role, name }`),
label, text, placeholder, or test id. State steps must not mutate server data.

Masks hide matching elements on both sides with `visibility: hidden` (layout preserved)
before screenshots and model extraction. Every mask needs a reason and must name one
dynamic field (relative timestamp, uptime, video surface); never mask static content.

`web/visual/coverage.test.mjs` fails when a `page:*` parity surface has no catalog entry,
when a screen references an unknown surface, when ids/states collide, or when an
exclusion or mask lacks a reason. It runs with `pnpm -C web test`.

## Adding screens and states

1. Add the catalog entry under the owning batch file (and reference the parity page id).
2. Run `scripts/ui-parity.sh --live --slice <batch> --screen <id>` (or `--refresh-baselines`).
   If the Elixir baseline capture fails, fix the state locator or seed before debugging the
   SPA diff.
3. Use `report.md` / `diff/*.png` to fix the page. Do not add masks to hide static gaps.
4. Re-run the slice without `--live` until every item reports `identical`.

## Artifacts and notes

- The harness does not edit tracked Elixir source; building Elixir UI assets writes
  untracked `priv/static/assets` (hardlinked into the replay cache).
- The Rust server is built into `$root/target` by default so each worktree bakes in
  its own `web/dist`; override with `MYDIA_UI_TARGET_DIR` if you deliberately share a
  target directory.
- Browser external requests are aborted; non-local image requests receive a fixed SVG.
- Time-dependent fields must be pinned by URL (calendar takes `?date=YYYY-MM-DD&view=...`)
  or masked with a reason.
- The differential run is local/manual (Elixir is not in the nix dev shell, same as
  `scripts/relay-replay.sh`). The coverage test runs in `pnpm -C web test`.
