/**
 * Poster-grid density (`MydiaWeb.GridDensityComponents`).
 *
 * Elixir stores the choice in a per-browser cookie through
 * `MydiaWeb.Plugs.GridDensityCookie`; the SPA keeps it in `localStorage`
 * under the same name. The class strings are complete literals so Tailwind's
 * scanner generates every column rule.
 */
export type GridDensity = "comfortable" | "compact" | "dense";

export const GRID_DENSITIES: readonly GridDensity[] = ["comfortable", "compact", "dense"];

export const DEFAULT_GRID_DENSITY: GridDensity = "comfortable";

export const GRID_DENSITY_STORAGE_KEY = "mydia_grid_density";

const GRID_COLUMNS: Record<GridDensity, string> = {
  comfortable: "grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 xl:grid-cols-6",
  compact: "grid-cols-3 sm:grid-cols-4 md:grid-cols-6 lg:grid-cols-7 xl:grid-cols-8",
  dense: "grid-cols-3 sm:grid-cols-6 md:grid-cols-8 lg:grid-cols-10 xl:grid-cols-12",
};

export function isGridDensity(value: unknown): value is GridDensity {
  return typeof value === "string" && (GRID_DENSITIES as readonly string[]).includes(value);
}

export function gridColumnsClass(density: GridDensity | string | null | undefined): string {
  return isGridDensity(density) ? GRID_COLUMNS[density] : GRID_COLUMNS[DEFAULT_GRID_DENSITY];
}

export function readGridDensity(): GridDensity {
  try {
    const stored = window.localStorage.getItem(GRID_DENSITY_STORAGE_KEY);
    return isGridDensity(stored) ? stored : DEFAULT_GRID_DENSITY;
  } catch {
    return DEFAULT_GRID_DENSITY;
  }
}

export function writeGridDensity(density: GridDensity): void {
  try {
    window.localStorage.setItem(GRID_DENSITY_STORAGE_KEY, density);
  } catch {
    // A browser refusing storage keeps the in-memory choice for this page.
  }
}
