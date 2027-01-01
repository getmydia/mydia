import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CustomTheme } from "./theme";

const OCEAN: CustomTheme = {
  id: "custom-ocean",
  label: "Ocean",
  scheme: "dark",
  base: "#001122",
  css: "--color-base-100:#001122;",
};
const PREFS = { theme: "dark", dark_theme: OCEAN.id };
const root = document.documentElement;

/** The module as a page load finds it: nothing registered, only the browser's storage. */
async function loadPage() {
  document.getElementById("custom-themes-css")?.remove();
  delete root.dataset.theme;
  vi.resetModules();
  return await import("./theme");
}

beforeEach(() => localStorage.clear());
afterEach(() => {
  localStorage.clear();
  document.getElementById("custom-themes-css")?.remove();
});

it("opens in the last-known imported theme before the server lists it", async () => {
  const first = await loadPage();
  first.setCustomThemes([OCEAN]);
  first.applyTheme(PREFS, "user");

  const second = await loadPage();
  second.applyTheme({}, "default");
  expect(root.dataset.theme).toBe(OCEAN.id);
  expect(document.getElementById("custom-themes-css")?.textContent).toContain(OCEAN.css);

  // The user arrives before the list of themes does.
  second.applyTheme(PREFS, "user");
  expect(root.dataset.theme).toBe(OCEAN.id);
});

it("falls back once the server no longer has the imported theme", async () => {
  const first = await loadPage();
  first.setCustomThemes([OCEAN]);
  first.applyTheme(PREFS, "user");

  const second = await loadPage();
  second.applyTheme({}, "default");
  second.setCustomThemes([]);
  expect(root.dataset.theme).not.toBe(OCEAN.id);
  second.applyTheme(PREFS, "user");
  expect(root.dataset.theme).toBe("mydia-dark");
});

it("ignores malformed imported themes in the browser's storage", async () => {
  localStorage.setItem(
    "mydia-theme",
    JSON.stringify({
      mode: "dark",
      light: "mydia-light",
      dark: OCEAN.id,
      custom: [null, { id: OCEAN.id }],
    }),
  );
  const theme = await loadPage();
  theme.applyTheme({}, "default");
  expect(root.dataset.theme).not.toBe(OCEAN.id);
});
