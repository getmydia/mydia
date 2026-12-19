import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { screens } from "./catalog.mjs";

const WEB_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ROOT_DIR = path.resolve(WEB_DIR, "..");

const DEFAULTS = {
  auth: "admin",
  seed: "full",
  states: [],
  viewports: ["desktop", "phone"],
  themes: ["mydia-dark"],
};
const allScreens = screens.map((screen) => ({ ...DEFAULTS, ...screen }));

function stateList(screen) {
  return [{ name: "default", steps: [] }, ...(screen.states || [])];
}

describe("UI parity catalog", () => {
  it("maps every parity page surface", () => {
    const inventory = JSON.parse(
      fs.readFileSync(path.join(ROOT_DIR, "parity", "inventory.json"), "utf8"),
    );
    const pages = inventory.filter((entry) => entry.kind === "page").map((entry) => entry.id);
    const mapped = new Set(allScreens.map((screen) => screen.parityPage).filter(Boolean));

    const missing = pages.filter((page) => !mapped.has(page));
    expect(missing).toEqual([]);

    const unknown = allScreens
      .filter((screen) => screen.parityPage && !pages.includes(screen.parityPage))
      .map((screen) => `${screen.id}:${screen.parityPage}`);
    expect(unknown).toEqual([]);
  });

  it("has a unique id per screen and state", () => {
    const ids = allScreens.map((screen) => screen.id);
    const duplicates = ids.filter((id, index) => ids.indexOf(id) !== index);
    expect(duplicates).toEqual([]);

    for (const screen of allScreens) {
      const names = stateList(screen).map((state) => state.name);
      const stateDuplicates = names.filter((name, index) => names.indexOf(name) !== index);
      expect(stateDuplicates, `${screen.id} duplicate states`).toEqual([]);
    }
  });

  it("declares valid slices, seeds, auth modes, viewports and themes", () => {
    for (const screen of allScreens) {
      expect(typeof screen.id).toBe("string");
      expect(typeof screen.path).toBe("string");
      expect(typeof screen.slice).toBe("string");
      expect(["full", "empty", "fresh"].includes(screen.seed), screen.id).toBe(true);
      expect(["admin", "user", "guest", "none", "totp"].includes(screen.auth), screen.id).toBe(
        true,
      );
      expect(screen.viewports.length, screen.id).toBeGreaterThan(0);
      for (const viewport of screen.viewports) {
        expect(["desktop", "phone"].includes(viewport), `${screen.id}:${viewport}`).toBe(true);
      }
      expect(screen.themes.length).toBeGreaterThan(0);
      for (const theme of screen.themes) {
        expect(typeof theme).toBe("string");
      }
    }
  });

  it("documents every exclusion and mask with a reason", () => {
    for (const screen of allScreens) {
      if (screen.exclude) {
        expect(typeof screen.exclude.reason).toBe("string");
        expect(screen.exclude.reason.trim().length).toBeGreaterThan(0);
      }
      for (const mask of screen.masks || []) {
        expect(typeof mask.reason).toBe("string");
        expect(mask.reason.trim().length).toBeGreaterThan(0);
        expect(Boolean(mask.selector || mask.elixirSelector || mask.spaSelector)).toBe(true);
      }
    }
  });
});
