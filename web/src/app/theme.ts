/**
 * Applies a user's theme preferences to `<html>`, as Elixir's
 * `theme_html_attrs/1` and `assets/js/theme.mjs` do: `data-theme` (the
 * active daisyUI theme), `data-color-scheme` (for the `dark:` variant),
 * `data-theme-mode`, and `data-radius` unless the radius is `theme`.
 * Ids and fallbacks follow `Mydia.Accounts.Themes`.
 */
const LIGHT: Record<string, string> = {
  "mydia-light": "#f8fafc",
  nord: "#eceff4",
  emerald: "#ffffff",
  "zinc-light": "#ffffff",
};
const DARK: Record<string, string> = {
  "mydia-dark": "#0f172a",
  "mydia-oled": "#000000",
  dim: "#2a303c",
  dracula: "#282a36",
  night: "#0f172a",
  sunset: "#121c22",
  frappe: "#303446",
  macchiato: "#24273a",
  mocha: "#1e1e2e",
  "zinc-dark": "#09090b",
};
const MODES = ["system", "light", "dark"];
const RADII = ["theme", "sharp", "soft", "round"];

export type ThemePrefs = {
  theme?: unknown;
  light_theme?: unknown;
  dark_theme?: unknown;
  radius?: unknown;
};

function pick(value: unknown, allowed: readonly string[], fallback: string): string {
  return typeof value === "string" && allowed.includes(value) ? value : fallback;
}

let media: MediaQueryList | null = null;
let current: ThemePrefs = {};

function resolve() {
  const root = document.documentElement;
  const mode = pick(current.theme, MODES, "system");
  const light = pick(current.light_theme, Object.keys(LIGHT), "mydia-light");
  const dark = pick(current.dark_theme, Object.keys(DARK), "mydia-dark");
  const radius = pick(current.radius, RADII, "theme");
  const prefersDark = media?.matches ?? false;
  const slot = mode === "dark" || (mode !== "light" && prefersDark) ? "dark" : "light";
  const id = slot === "dark" ? dark : light;

  root.dataset.themeMode = mode;
  root.dataset.theme = id;
  root.dataset.colorScheme = slot;
  if (radius === "theme") {
    delete root.dataset.radius;
  } else {
    root.dataset.radius = radius;
  }
  // `id` was picked from the keys of the slot's map, so the lookup always hits.
  root.style.backgroundColor = (slot === "dark" ? DARK[id] : LIGHT[id]) ?? "";
}

const MIRROR = "mydia-theme";

/**
 * The browser's last-known choice (`localStorage["mydia-theme"]`, the mirror
 * Elixir's root layout script keeps), for pages with no user. Ignored unless
 * every field is a known value.
 */
function readMirror(): ThemePrefs {
  try {
    const m = JSON.parse(localStorage.getItem(MIRROR) ?? "null") as Record<string, unknown> | null;
    if (!m || !MODES.includes(m.mode as string)) {
      return {};
    }
    if (
      !(typeof m.light === "string" && m.light in LIGHT) ||
      !(typeof m.dark === "string" && m.dark in DARK)
    ) {
      return {};
    }
    return { theme: m.mode, light_theme: m.light, dark_theme: m.dark, radius: m.radius };
  } catch {
    return {};
  }
}

function writeMirror() {
  const root = document.documentElement;
  try {
    localStorage.setItem(
      MIRROR,
      JSON.stringify({
        mode: root.dataset.themeMode,
        light: pick(current.light_theme, Object.keys(LIGHT), "mydia-light"),
        dark: pick(current.dark_theme, Object.keys(DARK), "mydia-dark"),
        lightBase: LIGHT[pick(current.light_theme, Object.keys(LIGHT), "mydia-light")],
        darkBase: DARK[pick(current.dark_theme, Object.keys(DARK), "mydia-dark")],
        radius: root.dataset.radius ?? "theme",
      }),
    );
  } catch {
    // storage disabled: nothing to remember
  }
}

/**
 * Applies `prefs`: a signed-in user's preferences (`source` "user", also
 * remembered in the browser), or, with no user, the browser's last-known
 * choice over the defaults (`source` "default"), as Elixir's
 * `data-theme-source` does.
 */
export function applyTheme(prefs: ThemePrefs, source: "user" | "default" = "user") {
  current = source === "user" ? prefs : readMirror();
  if (!media && typeof window !== "undefined" && typeof window.matchMedia === "function") {
    media = window.matchMedia("(prefers-color-scheme: dark)");
    media.addEventListener?.("change", resolve);
  }
  resolve();
  if (source === "user") {
    writeMirror();
  }
}
