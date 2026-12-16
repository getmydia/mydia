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
  if (radius === "theme") delete root.dataset.radius;
  else root.dataset.radius = radius;
  root.style.backgroundColor = slot === "dark" ? DARK[id]! : LIGHT[id]!;
}

/** Applies `prefs` (a user's preferences, or `{}` for the defaults). */
export function applyTheme(prefs: ThemePrefs) {
  current = prefs;
  if (!media && typeof window !== "undefined" && typeof window.matchMedia === "function") {
    media = window.matchMedia("(prefers-color-scheme: dark)");
    media.addEventListener?.("change", resolve);
  }
  resolve();
}
