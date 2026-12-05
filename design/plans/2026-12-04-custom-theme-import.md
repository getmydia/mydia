# Custom Theme Import and Export Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Admins import daisyUI theme CSS into Mydia, every user can pick those themes, and admins can export them in the same format.

**Architecture:** A pure parser turns pasted CSS into validated variables, a `custom_themes` table stores them, and a `:persistent_term` cache feeds `Mydia.Accounts.Themes`, so the existing pickers, preferences and stale-id fallback work unchanged. The root layout renders an inline `<style>` per custom theme. The admin UI is a section of Admin › Settings, and export is a plain controller download.

**Tech Stack:** Elixir, Phoenix LiveView 1.2, Ecto (SQLite and PostgreSQL), daisyUI 5.

**Spec:** `design/specs/2026-12-04-custom-theme-import-design.md`

## Global Constraints

- Migration columns use `:text`, never `:string`. Ids are `:binary_id` like the other tables.
- Pick a real migration timestamp and run the duplicate-version check from `AGENTS.md` before committing the migration.
- A custom theme's id is `"custom-" <> slug`. The slug matches `^[a-z0-9]+(-[a-z0-9]+)*$`, at most 40 chars. The label is 1..60 chars.
- Import input is at most 64 KB (65_536 bytes), for both paste and upload.
- `base` is always `#rrggbb`, lowercase.
- UI strings go through `gettext`. No em dashes in copy or docs. Never use real movie or TV titles in fixtures.
- Run git from the worktree with devenv loaded; verify each commit with `git show --stat`.

## Review Focus

1. **A pasted value that breaks out of its declaration** (`red; } body { display:none`, `</style><script>`): the parser must reject it, and the rendered `<style>` must never contain `}` or `<` beyond its own rule structure. Tests in Task 1 and Task 4.
2. **A theme a user has selected is deleted or replaced with the other scheme**: the slot falls back to its default and nothing crashes. Test in Task 3.
3. **An out-of-gamut or extreme oklch base** (`oklch(100% 0.4 30)`, `oklch(0% 0 0)`): conversion clamps to valid hex and never raises. Test in Task 1.
4. **The cache is empty on a fresh node, or stale after a write in another test**: the first read loads from the database, and every write resets the cache. Test in Task 2.
5. **Two themes whose names give the same slug** ("Ocean Blue" and "ocean-blue"): the second import reports a collision instead of silently overwriting. Test in Task 2.

---

### Task 1: Parser and color conversion

**Files:**
- Create: `lib/mydia/accounts/themes/import.ex`
- Create: `lib/mydia/accounts/themes/color.ex`
- Test: `test/mydia/accounts/themes/import_test.exs`
- Test: `test/mydia/accounts/themes/color_test.exs`

**Interfaces:**
- Produces:
  - `Mydia.Accounts.Themes.Import.variables/0 :: [String.t()]`: the 28 names, in the spec's order (base-100, base-200, base-300, base-content, then primary, secondary, accent, neutral, info, success, warning, error each followed by its `-content`, then radius-selector, radius-field, radius-box, size-selector, size-field, border, depth, noise).
  - `Import.parse(css :: binary) :: {:ok, %Import.Result{}} | {:error, [String.t()]}`
  - `%Import.Result{label: String.t(), slug: String.t(), scheme: :light | :dark, variables: %{String.t() => String.t()}, base: String.t(), ignored: [String.t()]}`
  - `Import.valid_value?(name :: String.t(), value :: String.t()) :: boolean` (Task 4 reuses it as a second check)
  - `Color.to_hex(value :: String.t()) :: {:ok, String.t()} | :error`

- [ ] **Step 1: Write the failing parser tests**

Fixture: the daisyUI docs sample block (all 28 variables, `name: "mytheme"`, `color-scheme: light`) as a module attribute, renamed `"Harbor Dusk"`. Tests:

```elixir
test "parses the generator block" do
  assert {:ok, r} = Import.parse(@generator_block)
  assert r.label == "Harbor Dusk"
  assert r.slug == "harbor-dusk"
  assert r.scheme == :light
  assert map_size(r.variables) == 28
  assert r.variables["--color-base-100"] == "oklch(98% 0.02 240)"
  assert r.base =~ ~r/^#[0-9a-f]{6}$/
  assert r.ignored == []
end

test "accepts a bare body and the CDN selector form" do
  assert {:ok, %{slug: "harbor-dusk"}} = Import.parse(~s(name: "Harbor Dusk"; --color-base-100: #fff; --color-base-content: #111;))
  assert {:ok, %{slug: "night-pier", scheme: :dark}} =
           Import.parse(~s|:root:has(input.theme-controller[value=night-pier]:checked),[data-theme="night-pier"] { color-scheme: dark; --color-base-100: #000; --color-base-content: #eee; }|)
end

test "strips comments and ignores daisyUI flags" do
  assert {:ok, r} = Import.parse(~s(/* x */ name: "A"; default: true; prefersdark: false; themecontroller: true; --color-base-100: #fff; /* y */ --color-base-content: #000;))
  assert r.ignored == []
end

test "defaults color-scheme to light"
test "drops unknown properties into ignored" do
  # --color-custom: #fff; font-family: x;
  assert r.ignored == ["--color-custom", "font-family"]
end

test "requires base-100 and base-content" do
  assert {:error, [msg]} = Import.parse(~s(name: "A"; --color-primary: #fff;))
  assert msg =~ "--color-base-100"
end

test "rejects input over 64 KB"
test "rejects a name with no letters or digits" # name: "!!!"

for bad <- [
      "red; } body { display:none",
      "url(https://x.test/a.png)",
      "expression(alert(1))",
      "</style><script>alert(1)</script>",
      "oklch(50% 0.1 240) !important",
      "var(--x)",
      "@import url(x)"
    ] do
  test "rejects #{inspect(bad)}" do
    assert {:error, [_ | _]} = Import.parse(~s(name: "A"; --color-base-100: #{unquote(bad)}; --color-base-content: #000;))
  end
end

test "validates non-color variables" do
  assert {:error, _} = Import.parse(base <> "--depth: 2;")
  assert {:error, _} = Import.parse(base <> "--radius-box: -1rem;")
  assert {:ok, _} = Import.parse(base <> "--radius-box: 0; --border: 1.5px; --size-field: 0.28125rem; --noise: 1;")
end
```

Note the `;` in the first bad value splits the declaration: the parser sees `--color-base-100: red` (valid) followed by `} body { display:none` (not a `key: value` pair). Garbage that is not a `key: value` pair must be an error, not silently dropped.

- [ ] **Step 2: Write the failing color tests**

```elixir
test "hex forms normalise to six lowercase digits" do
  assert Color.to_hex("#FFF") == {:ok, "#ffffff"}
  assert Color.to_hex("#11223344") == {:ok, "#112233"}
end
test "oklch white and black", do: assert {Color.to_hex("oklch(100% 0 0)"), Color.to_hex("oklch(0% 0 0)")} == {{:ok, "#ffffff"}, {:ok, "#000000"}}
test "oklch matches a known value", do: assert Color.to_hex("oklch(62.8% 0.2515 258.34)") in [{:ok, "#3b82f6"}, {:ok, "#3b82f5"}, {:ok, "#3c82f6"}]
test "oklch out of gamut clamps", do: assert {:ok, "#" <> _} = Color.to_hex("oklch(100% 0.4 30)")
test "oklch with decimal lightness and alpha", do: assert {:ok, _} = Color.to_hex("oklch(0.5 0.1 240 / 0.5)")
test "rgb, hsl and oklab" do
  assert Color.to_hex("rgb(59 130 246)") == {:ok, "#3b82f6"}
  assert Color.to_hex("hsl(0 100% 50%)") == {:ok, "#ff0000"}
  assert {:ok, _} = Color.to_hex("oklab(0.628 -0.03 -0.2)")
end
test "garbage", do: assert Color.to_hex("blue") == :error
```

- [ ] **Step 3: Run both test files, expect failures (modules undefined)**

Run: `./dev mix test test/mydia/accounts/themes/import_test.exs test/mydia/accounts/themes/color_test.exs`

- [ ] **Step 4: Implement `Color.to_hex/1`**

Lightness `L` is a percent or a 0..1 number; alpha is ignored. Conversion for oklch/oklab (Björn Ottosson's matrices):

```
a = C·cos(h°), b = C·sin(h°)            # oklch only
l_ = L + 0.3963377774a + 0.2158037573b
m_ = L - 0.1055613458a - 0.0638541728b
s_ = L - 0.0894841775a - 1.2914855480b
l, m, s = l_³, m_³, s_³
R =  4.0767416621l - 3.3077115913m + 0.2309699292s
G = -1.2684380046l + 2.6097574011m - 0.3413193965s
B = -0.0041960863l - 0.7034186147m + 1.7076147010s
gamma: x <= 0.0031308 ? 12.92x : 1.055·x^(1/2.4) - 0.055
clamp 0..1, round(x·255), two lowercase hex digits each
```

`rgb()` takes 0..255 numbers or percents. `hsl()` uses the standard HSL→RGB formula. Accept space or comma separators.

- [ ] **Step 5: Implement `Import.parse/1` and `valid_value?/2`**

Value allowlist, anchored and case-insensitive, exactly as the spec says:
- colors: `^(oklch|oklab|rgba?|hsla?)\(\s*[0-9.%deg ,/+-]+\)$` (allow `-` for oklab's a/b and `+`), or `^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$`
- `--radius-*`, `--size-*`: `^(0|\d*\.?\d+(rem|px))$`
- `--border`: `^\d*\.?\d+(px|rem)$`
- `--depth`, `--noise`: `^[01]$`

Steps: size check; strip `/\*.*?\*/`s; if the input has `{`, take the name from `[data-theme="x"]` or `value=x` in the selector when present and use the text between the first `{` and the last `}` as the body. Split on `;`, skip blank parts, split each on the first `:`. A part with no `:`, or whose key is not `[a-z-]+` after trimming, is an error. `name` (strip quotes) becomes the label, unless the selector supplied it. Slug: downcase, `[^a-z0-9]+` → `-`, trim `-`, truncate to 40 chars and trim again. `color-scheme` must be `light` or `dark`. `base` = `Color.to_hex(variables["--color-base-100"])`. Collect every error and return them all.

- [ ] **Step 6: Run both test files, expect them to pass**

Run: `./dev mix test test/mydia/accounts/themes/`

- [ ] **Step 7: Commit**

`feat(themes): parse daisyUI theme CSS into validated variables`

---

### Task 2: Table, schema, context and cache

**Files:**
- Create: `priv/repo/migrations/<timestamp>_create_custom_themes.exs`
- Create: `lib/mydia/accounts/custom_theme.ex`
- Create: `lib/mydia/accounts/custom_themes.ex`
- Create: `lib/mydia/accounts/custom_themes/cache_listener.ex`
- Modify: `lib/mydia/application.ex` (add the listener after `Phoenix.PubSub`)
- Test: `test/mydia/accounts/custom_themes_test.exs`

**Interfaces:**
- Consumes: `Import.parse/1`, `Import.Result`, `Import.variables/0` (Task 1)
- Produces:
  - `%Mydia.Accounts.CustomTheme{id, slug, label, scheme :: "light" | "dark", variables :: map, base, inserted_at, updated_at}`, with `CustomTheme.theme_id(theme) :: "custom-" <> slug`
  - `CustomThemes.list/0 :: [CustomTheme.t()]` ordered by label, served from the cache
  - `CustomThemes.get_by_slug/1 :: CustomTheme.t() | nil`
  - `CustomThemes.import(css, opts \\ []) :: {:ok, CustomTheme.t()} | {:error, :exists, Import.Result.t()} | {:error, [String.t()]} | {:error, Ecto.Changeset.t()}`; `opts[:replace]` true overwrites the row with that slug
  - `CustomThemes.rename(theme, label) :: {:ok, CustomTheme.t()} | {:error, Ecto.Changeset.t()}`
  - `CustomThemes.delete(theme) :: {:ok, CustomTheme.t()}`
  - `CustomThemes.selection_count(theme) :: non_neg_integer()`
  - `CustomThemes.export(theme) :: String.t()`
  - `CustomThemes.reset_cache/0 :: :ok`, and the PubSub topic `"custom_themes"`

- [ ] **Step 1: Write the failing context tests** (`async: false`; `setup` calls `CustomThemes.reset_cache()` and registers it in `on_exit`)

```elixir
test "import stores the parsed theme and list returns it" do
  assert {:ok, t} = CustomThemes.import(@css)   # name "Harbor Dusk", dark
  assert t.slug == "harbor-dusk" and t.scheme == "dark" and t.base =~ ~r/^#[0-9a-f]{6}$/
  assert [%{slug: "harbor-dusk"}] = CustomThemes.list()
end

test "a colliding slug needs replace" do
  {:ok, _} = CustomThemes.import(@css)
  assert {:error, :exists, %Import.Result{slug: "harbor-dusk"}} = CustomThemes.import(String.replace(@css, "Harbor Dusk", "harbor-dusk"))
  assert {:ok, t} = CustomThemes.import(@css_light_variant, replace: true)
  assert t.scheme == "light" and length(CustomThemes.list()) == 1
end

test "parse errors pass through", do: assert {:error, [_ | _]} = CustomThemes.import("nonsense")
test "rename keeps the slug"
test "rename rejects an empty or 61-char label"
test "delete removes it from list"

test "list reloads after the cache is reset without a write" do
  {:ok, _} = CustomThemes.import(@css)
  Repo.delete_all(CustomTheme)        # bypass the context
  assert length(CustomThemes.list()) == 1
  CustomThemes.reset_cache()
  assert CustomThemes.list() == []
end

test "selection_count counts both slots" do
  {:ok, t} = CustomThemes.import(@css)
  # two users with preferences "dark_theme" => "custom-harbor-dusk", one with "light_theme" set to it, one unrelated
  assert CustomThemes.selection_count(t) == 3
end

test "export round-trips" do
  {:ok, t} = CustomThemes.import(@css)
  out = CustomThemes.export(t)
  assert out =~ ~s(@plugin "daisyui/theme" {)
  assert out =~ "color-scheme: dark;"
  assert {:ok, r} = Import.parse(out)
  assert {r.label, r.slug, r.variables} == {t.label, t.slug, t.variables}
end
```

Seed preferences with `Repo.insert!(%UserPreference{user_id: ..., preferences: %{...}})`. That bypasses the changeset, which rejects `custom-*` ids until Task 3 lands.

- [ ] **Step 2: Run, expect failures**

Run: `./dev mix test test/mydia/accounts/custom_themes_test.exs`

- [ ] **Step 3: Write the migration**

`custom_themes`: `id :binary_id` primary key; `slug`, `label`, `scheme`, `base` as `:text, null: false`; `variables :map, null: false`; `timestamps(type: :utc_datetime)`; `create unique_index(:custom_themes, [:slug])`.

- [ ] **Step 4: Implement `CustomTheme` with `changeset/2`**

Cast all five fields; validate required, slug format and length 1..40, label length 1..60, scheme in `~w(light dark)`, base `^#[0-9a-f]{6}$`; `unique_constraint(:slug)`.

- [ ] **Step 5: Implement `CustomThemes`**

- Cache key `{Mydia.Accounts.CustomThemes, :themes}`. `list/0` does `:persistent_term.get(key, nil)`; on `nil` it loads ordered by label and puts the result.
- Every successful write calls `reset_cache/0`, which `:persistent_term.erase`s the key and broadcasts `{:custom_themes_changed}` on `Mydia.PubSub` topic `"custom_themes"`.
- `import/2` maps `Result.scheme` to a string; with `replace: true` it updates the existing row inside the same call.
- `selection_count/1` loads every `UserPreference.preferences` map and counts the users where `"light_theme"` or `"dark_theme"` equals the theme id. Households have few users, so counting in Elixir is fine.
- `export/1` emits exactly:

```
@plugin "daisyui/theme" {
  name: "<label>";
  default: false;
  prefersdark: false;
  color-scheme: <scheme>;
  <name>: <value>;     # one per stored variable, in Import.variables/0 order
}
```

A `"` in the label is written as `'`, so the name stays quoted.

- [ ] **Step 6: Implement `CacheListener`**

A GenServer that subscribes to `"custom_themes"` in `init/1` and erases the cache key on `{:custom_themes_changed}`. It never touches the Repo, so it is safe under the test sandbox. The node that broadcast has already erased its own key, so erasing again is harmless. Add it to `application.ex` directly after `{Phoenix.PubSub, name: Mydia.PubSub}`.

- [ ] **Step 7: Run the duplicate migration check from `AGENTS.md`, then the tests, expect them to pass**

Run: `./dev mix test test/mydia/accounts/custom_themes_test.exs test/mydia/repo/migrations/no_varchar_columns_test.exs`

- [ ] **Step 8: Commit**

`feat(themes): store custom themes with a cached context`

---

### Task 3: Merge custom themes into the catalogue

**Files:**
- Modify: `lib/mydia/accounts/themes/theme.ex` (add `custom: false`; update the moduledoc's note that `base` is hex)
- Modify: `lib/mydia/accounts/themes.ex`
- Modify: `test/mydia_web/themes_css_parity_test.exs` (use `Themes.builtin/0`)
- Test: `test/mydia/accounts/themes_test.exs`, `test/mydia/accounts/theme_preference_test.exs`

**Interfaces:**
- Consumes: `CustomThemes.list/0`, `CustomTheme.theme_id/1` (Task 2)
- Produces: `Themes.builtin/0 :: [Theme.t()]` (today's list). `Themes.all/0`, `light/0`, `dark/0` and `get/1` now include custom themes as `%Theme{id: "custom-<slug>", label:, scheme: :light | :dark, base:, custom: true}`, after the built-ins.

- [ ] **Step 1: Write the failing tests** (`async: false` with the Task 2 cache setup)

```elixir
test "custom themes join their scheme's list" do
  {:ok, _} = CustomThemes.import(@dark_css)  # "Harbor Dusk"
  assert %Theme{custom: true, scheme: :dark} = Themes.get("custom-harbor-dusk")
  assert List.last(Themes.dark()).id == "custom-harbor-dusk"
  refute Enum.any?(Themes.light(), & &1.custom)
  refute Enum.any?(Themes.builtin(), & &1.custom)
end

test "a selected custom theme resolves, and falls back once deleted" do
  {:ok, t} = CustomThemes.import(@dark_css)
  assert Themes.selection("dark", nil, "custom-harbor-dusk", nil).dark.id == "custom-harbor-dusk"
  CustomThemes.delete(t)
  assert Themes.selection("dark", nil, "custom-harbor-dusk", nil).dark.id == "mydia-dark"
end

test "a theme replaced with the other scheme falls back in its old slot"
```

In `theme_preference_test.exs`: `update_preferences` accepts `"dark_theme" => "custom-harbor-dusk"` once that theme exists, and rejects it for `"light_theme"`.

- [ ] **Step 2: Run, expect failures**

Run: `./dev mix test test/mydia/accounts/themes_test.exs test/mydia/accounts/theme_preference_test.exs`

- [ ] **Step 3: Implement**

Rename `@themes` to the body of `builtin/0`; `all/0` is `builtin() ++ Enum.map(CustomThemes.list(), &to_theme/1)`; `light/0`, `dark/0` and `get/1` derive from `all/0`. Update the moduledoc: custom themes come from `Mydia.Accounts.CustomThemes`, and the parity test covers built-ins only.

- [ ] **Step 4: Point the parity test at `Themes.builtin()`**

- [ ] **Step 5: Run the theme tests, the parity test and the profile page tests, expect them to pass**

Run: `./dev mix test test/mydia/accounts/ test/mydia_web/themes_css_parity_test.exs test/mydia_web/live/profile_live`

- [ ] **Step 6: Commit**

`feat(themes): list custom themes beside the built-ins`

---

### Task 4: Render custom theme CSS in the root layout

**Files:**
- Modify: `lib/mydia_web/components/layouts.ex` (add `custom_theme_styles/1`)
- Modify: `lib/mydia_web/components/layouts/root.html.heex` (place it in `<head>` after the app stylesheet link)
- Test: `test/mydia_web/components/custom_theme_styles_test.exs`

**Interfaces:**
- Consumes: `CustomThemes.list/0`, `Import.valid_value?/2`, `Import.variables/0`
- Produces: `MydiaWeb.Layouts.custom_theme_styles(assigns)`, which renders `<style id="custom-themes-css">` or nothing when there are no themes

- [ ] **Step 1: Write the failing tests** (`MydiaWeb.ConnCase, async: false`)

```elixir
test "renders a rule per theme on a logged-out page" do
  {:ok, _} = CustomThemes.import(@css)
  html = conn |> get(~p"/users/log-in") |> html_response(200)
  # @css is a dark theme whose --color-base-100 is oklch(25% 0.02 240)
  assert html =~ ~s([data-theme="custom-harbor-dusk"]{color-scheme:dark;--color-base-100:oklch(25% 0.02 240);)
end

test "renders nothing without custom themes", do: refute(html =~ "custom-themes-css")

test "drops a stored value that no longer validates" do
  {:ok, t} = CustomThemes.import(@css)
  Repo.update!(Ecto.Changeset.change(t, variables: Map.put(t.variables, "--color-primary", "red;}body{x")))
  CustomThemes.reset_cache()
  html = render_component(&Layouts.custom_theme_styles/1, %{})
  refute html =~ "body{"
  assert html =~ "--color-base-100"
end
```

Use the real log-in path from the router.

- [ ] **Step 2: Run, expect failures**

Run: `./dev mix test test/mydia_web/components/custom_theme_styles_test.exs`

- [ ] **Step 3: Implement**

For each theme, build `[data-theme="custom-<slug>"]{color-scheme:<scheme>;` plus `<name>:<value>;` for each variable in `Import.variables/0` order that passes `Import.valid_value?/2`, then `}`. Emit at most 50 themes. Render the joined string with `Phoenix.HTML.raw/1` inside the `<style>`. The values are re-validated, the names come from the fixed list and the slug from its format check, so nothing else can reach the page.

- [ ] **Step 4: Run, expect it to pass**

- [ ] **Step 5: Commit**

`feat(themes): render custom theme CSS in the root layout`

---

### Task 5: Export download

**Files:**
- Create: `lib/mydia_web/controllers/custom_theme_controller.ex`
- Modify: `lib/mydia_web/router.ex` (in the first `scope "/admin"` with `:require_admin`, beside the redirect routes: `get "/themes/:slug/export.css", CustomThemeController, :export`)
- Test: `test/mydia_web/controllers/custom_theme_controller_test.exs`

**Interfaces:**
- Consumes: `CustomThemes.get_by_slug/1`, `CustomThemes.export/1`
- Produces: the path `~p"/admin/themes/#{slug}/export.css"`, used by Task 6

- [ ] **Step 1: Write the failing tests**

```elixir
test "admin downloads the theme" do
  conn = get(admin_conn, ~p"/admin/themes/harbor-dusk/export.css")
  assert response(conn, 200) =~ ~s(name: "Harbor Dusk";)
  assert get_resp_header(conn, "content-type") |> hd() =~ "text/css"
  assert get_resp_header(conn, "content-disposition") == [~s(attachment; filename="harbor-dusk.css")]
end
test "unknown slug is 404"
test "non-admin is refused"   # assert the status the :require_admin plug returns elsewhere in the suite
```

- [ ] **Step 2: Run, expect failures**

- [ ] **Step 3: Implement `export/2`** with `send_download(conn, {:binary, css}, filename: slug <> ".css", content_type: "text/css")`, and 404 via the app's existing not-found path when the slug is unknown.

- [ ] **Step 4: Run, expect them to pass**

- [ ] **Step 5: Commit**

`feat(themes): export a custom theme as daisyUI CSS`

---

### Task 6: Themes section in Admin › Settings

**Files:**
- Create: `lib/mydia_web/live/admin_settings_live/theme_components.ex` (the section and the import modal)
- Create: `lib/mydia_web/live/admin_settings_live/theme_events.ex` (modeled on `proxy_events.ex`)
- Modify: `lib/mydia_web/live/admin_settings_live/index.ex` (assigns, `allow_upload`, delegate `ThemeEvents.events()`)
- Modify: `lib/mydia_web/live/admin_settings_live/components.ex` (render the section in `general_settings_tab`, with a `custom_themes` attr)
- Modify: `lib/mydia_web/live/admin_settings_live/index.html.heex` (pass the attr; render the modal when `@show_theme_modal`)
- Test: `test/mydia_web/live/admin_settings_live_themes_test.exs`

**Interfaces:**
- Consumes: everything in `CustomThemes`, `Import.parse/1`, the export path from Task 5
- Produces: events `~w(open_theme_import close_theme_import validate_theme_import save_theme_import replace_theme rename_theme delete_theme)`; DOM ids `#custom-themes`, `#custom-theme-<slug>`, `#import-theme-button`, `#import-theme-form`, `#import-theme-preview`, `#import-theme-errors`, `#import-theme-collision`, `#rename-theme-form-<slug>`, `#delete-theme-<slug>`, `#export-theme-<slug>`

- [ ] **Step 1: Write the failing LiveView tests** (`MydiaWeb.ConnCase, async: false`; set up like `admin_settings_live_language_test.exs`, plus the cache reset)

```elixir
test "lists custom themes with export links" do
  {:ok, _} = CustomThemes.import(@css)
  {:ok, view, _} = live(conn, ~p"/admin/settings")
  assert has_element?(view, "#custom-theme-harbor-dusk")
  assert has_element?(view, ~s(#export-theme-harbor-dusk[href="/admin/themes/harbor-dusk/export.css"]))
end

test "pasting valid CSS shows a preview and saves" do
  view |> element("#import-theme-button") |> render_click()
  view |> form("#import-theme-form", theme: %{css: @css}) |> render_change()
  assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-harbor-dusk"]))
  view |> form("#import-theme-form", theme: %{css: @css}) |> render_submit()
  assert has_element?(view, "#custom-theme-harbor-dusk")
end

test "parse errors are listed and nothing is saved"   # #import-theme-errors present; CustomThemes.list() == []
test "ignored properties are listed"                  # paste with font-family: x; text mentions font-family
test "a collision asks, and replace overwrites"       # #import-theme-collision, click replace_theme, scheme updated
test "uploading a .css file imports it"               # file_input(view, "#import-theme-form", :theme_file, [...]) |> render_upload
test "rename changes the label"
test "delete confirmation shows how many users picked it" # two users with the dark slot set; the text contains "2"
```

An unsaved theme has no rule in the root `<style>`, so the preview card carries the parsed variables in its inline `style` (built with the Step 3 helper from the unsaved `%Import.Result{}`). It also carries `data-theme="custom-<slug>"`, which makes daisyUI's component styles apply inside it.

- [ ] **Step 2: Run, expect failures**

Run: `./dev mix test test/mydia_web/live/admin_settings_live_themes_test.exs`

- [ ] **Step 3: Extract the rule body builder from Task 4**

Move the per-theme variable string into `MydiaWeb.Layouts.custom_theme_declarations(scheme, variables) :: String.t()`, used by both the `<style>` and the preview's inline `style`.

- [ ] **Step 4: Implement `ThemeEvents` and `ThemeComponents`**

- Section card: a heading "Themes", one line of help ("Make a theme in the daisyUI theme generator, then paste its CSS here.") linking `https://daisyui.com/theme-generator/`, the list (four swatches: base-100, primary, secondary, accent; label; a light/dark badge; Export link, Rename inline form, Delete button with `data-confirm` text naming the selection count), and an Import button. Use `<.button>`, `<.input>`, `<.modal>` and `<.icon>` from core components.
- Modal: a textarea `theme[css]` (`phx-debounce="300"`), a `<.live_file_input upload={@uploads.theme_file} />`, `#import-theme-errors`, the ignored-properties note, and `#import-theme-preview` (a small card showing primary, secondary and accent buttons, a badge and body text).
- `allow_upload(:theme_file, accept: ~w(.css), max_entries: 1, max_file_size: 65_536)`. On submit, an uploaded file's contents win over the textarea.
- `{:error, :exists, result}` keeps the modal open, showing `#import-theme-collision` with a Replace button (`replace_theme`) that calls `import(css, replace: true)`.
- Flash on success: "Imported %{label}". Keep `index.ex` changes to wiring only.

- [ ] **Step 5: Run the new tests and the existing admin settings tests, expect them to pass**

Run: `./dev mix test test/mydia_web/live/admin_settings_live_themes_test.exs test/mydia_web/live/admin_settings_live_test.exs`

- [ ] **Step 6: Drive it once in the browser**

`./dev up -d`, log in as `admin` / `adminadmin`, paste the daisyUI docs sample at `/admin/settings`, pick the theme on the profile page, and check that the page restyles and the launch background matches.

- [ ] **Step 7: Commit**

`feat(themes): import, rename, export and delete themes in admin settings`

---

### Task 7: User docs and precommit

**Files:**
- Create: `docs/using/how-to/custom-themes.md`
- Modify: `mkdocs.yml` (add it under the `using/how-to` nav, after `manage-libraries.md`)
- Modify: `priv/gettext/**` via the extract task, if the project's gettext README asks for it

- [ ] **Step 1: Write the page**

Sections: make a theme in the daisyUI theme generator and copy its CSS; import it in Admin › Settings › Themes (paste or upload); pick it on your profile; export and share it; what is ignored (fonts, gradients, any CSS beyond daisyUI's theme variables); deleting a theme moves its users back to the default. Follow the gettext README for catalog updates.

- [ ] **Step 2: Run `./dev mix precommit` in chunks**

The full suite can exceed the 600s Bash cap; run it in foreground chunks per the local notes. Expected: format, compile with no warnings, and all tests pass.

- [ ] **Step 3: Commit**

`docs(themes): how to import and share a custom theme`
