import type { PluginConfig, PluginStoreItem } from "./api";

/** A store version of an installed plugin. */
export type RowOffer = { item: PluginStoreItem; kind: "update" | "replace" | "other_source" };
export type InstalledEntry = { plugin: PluginConfig; offers: RowOffer[] };
export type Sections = {
  ready: InstalledEntry[];
  installed: InstalledEntry[];
  available: PluginStoreItem[];
};

/** Two sources may list the same slug, so a slug alone does not name an entry. */
export function catalogKey(item: PluginStoreItem): string {
  return item.source_id ? `src-${item.source_id}-${item.slug}` : `official-${item.slug}`;
}

function offerOf(item: PluginStoreItem): RowOffer | null {
  switch (item.state) {
    case "update":
    case "replace":
    case "other_source":
      return { item, kind: item.state };
    default:
      return null;
  }
}

/**
 * Sorts the plugins into the page's sections. The installed list decides what
 * is installed: the store answer can be older than the last install.
 */
export function sortPlugins(installed: PluginConfig[], catalog: PluginStoreItem[]): Sections {
  const slugs = new Set(installed.map((plugin) => plugin.slug));
  const entries = installed.map((plugin) => ({
    plugin,
    offers: catalog
      .filter((item) => item.slug === plugin.slug)
      .map(offerOf)
      .filter((offer) => offer !== null),
  }));
  return {
    ready: entries.filter((entry) => entry.plugin.needs_setup),
    installed: entries.filter((entry) => !entry.plugin.needs_setup),
    available: catalog.filter(
      (item) => !slugs.has(item.slug) && item.state !== "installed" && item.state !== "bundled",
    ),
  };
}
