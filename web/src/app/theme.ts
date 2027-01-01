/**
 * Applies a user's theme preferences to `<html>`, as Elixir's
 * `theme_html_attrs/1` and `assets/js/theme.mjs` do: `data-theme` (the
 * active daisyUI theme), `data-color-scheme` (for the `dark:` variant),
 * `data-theme-mode`, and `data-radius` unless the radius is `theme`.
 * Ids and fallbacks follow `Mydia.Accounts.Themes`.
 */
import type { components } from "../api/schema";

export type CustomTheme = components["schemas"]["ThemeChoice"];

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
/** The bases of the imported themes, by id (`setCustomThemes`). */
let customLight: Record<string, string> = {};
let customDark: Record<string, string> = {};
let registered: readonly CustomTheme[] = [];
const lightBases = () => ({ ...LIGHT, ...customLight });
const darkBases = () => ({ ...DARK, ...customDark });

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
let currentSource: "user" | "default" = "default";

function resolve() {
  const root = document.documentElement;
  const mode = pick(current.theme, MODES, "system");
  const lights = lightBases();
  const darks = darkBases();
  const light = pick(current.light_theme, Object.keys(lights), "mydia-light");
  const dark = pick(current.dark_theme, Object.keys(darks), "mydia-dark");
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
  const base = (slot === "dark" ? darks[id] : lights[id]) ?? "";
  root.style.backgroundColor = base;
  setThemeColor(base);
}

/** The browser chrome colour follows the active theme (`theme_color_meta/1`). */
function setThemeColor(color: string) {
  let meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "theme-color";
    document.head.append(meta);
  }
  meta.content = color;
}

const MIRROR = "mydia-theme";

/** The server's themes are registered: the mirror's copies are no longer needed. */
let themesLoaded = false;

function isCustomTheme(value: unknown): value is CustomTheme {
  const c = value as Partial<Record<keyof CustomTheme, unknown>> | null;
  return (
    typeof c?.id === "string" &&
    typeof c.scheme === "string" &&
    typeof c.base === "string" &&
    typeof c.css === "string"
  );
}

/**
 * The browser's last-known choice (`localStorage["mydia-theme"]`, the mirror
 * Elixir's root layout script keeps), for pages with no user and until the
 * user is known. Ignored unless every field is a known value. The mirror also
 * holds the imported themes the choice names, so a page opens in one without
 * showing the default until the server's list arrives.
 */
function readMirror(): ThemePrefs {
  try {
    const m = JSON.parse(localStorage.getItem(MIRROR) ?? "null") as Record<string, unknown> | null;
    if (!m || !MODES.includes(m.mode as string)) {
      return {};
    }
    if (!themesLoaded && Array.isArray(m.custom)) {
      registerThemes(m.custom.filter(isCustomTheme));
    }
    if (
      !(typeof m.light === "string" && m.light in lightBases()) ||
      !(typeof m.dark === "string" && m.dark in darkBases())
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
  const lights = lightBases();
  const darks = darkBases();
  const light = pick(current.light_theme, Object.keys(lights), "mydia-light");
  const dark = pick(current.dark_theme, Object.keys(darks), "mydia-dark");
  try {
    localStorage.setItem(
      MIRROR,
      JSON.stringify({
        mode: root.dataset.themeMode,
        light,
        dark,
        lightBase: lights[light],
        darkBase: darks[dark],
        radius: root.dataset.radius ?? "theme",
        custom: registered.filter((c) => c.id === light || c.id === dark),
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
  currentSource = source;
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

const STYLE_ID = "custom-themes-css";

/**
 * Registers imported themes: a stylesheet rule for each, as
 * `custom_theme_styles/1` puts in Elixir's root layout, and their ids and
 * bases for the theme choice. The declarations are validated by the server.
 */
function registerThemes(themes: readonly CustomTheme[]) {
  registered = themes;
  const bases = (scheme: string) =>
    Object.fromEntries(themes.filter((c) => c.scheme === scheme).map((c) => [c.id, c.base]));
  customLight = bases("light");
  customDark = bases("dark");
  let style = document.getElementById(STYLE_ID);
  if (!style) {
    style = document.createElement("style");
    style.id = STYLE_ID;
    document.head.append(style);
  }
  style.textContent = themes.map((theme) => `[data-theme="${theme.id}"]{${theme.css}}`).join("\n");
}

/** Registers the instance's imported themes and applies the choice again. */
export function setCustomThemes(themes: readonly CustomTheme[]) {
  themesLoaded = true;
  registerThemes(themes);
  // A choice that named one of them applied as the default until now.
  applyTheme(current, currentSource);
}
