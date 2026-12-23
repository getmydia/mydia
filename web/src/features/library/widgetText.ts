import type { useT } from "../../i18n";
import type { WidgetKey } from "./homeLayout";

/** Each Home section's name and description. */
export const widgetText = (t: ReturnType<typeof useT>): Record<WidgetKey, [string, string]> => ({
  hero: [t("Trending hero"), t("Trending movies and TV shows with trailers")],
  library_stats: [t("Library stats"), t("Movies, TV shows, downloads, and storage counters")],
  system_health: [
    t("System health"),
    t("Health status for clients, indexers, media servers, duplicates, and trash"),
  ],
  quick_actions: [t("Quick actions"), t("Shortcuts to add, import, or request media")],
  recently_added: [t("Recently added"), t("Recently added movies and TV shows")],
  shelves: [t("Picked for you"), t("Suggestions from your plugins, such as the Assistant")],
  recently_added_movies: [t("Recently added movies"), t("Recently added movies only")],
  recently_added_tv: [t("Recently added TV shows"), t("Recently added TV shows only")],
  trending_movies: [t("Trending movies"), t("Trending movies rail")],
  trending_tv: [t("Trending TV shows"), t("Trending TV shows rail")],
  regional: [t("In your country"), t("What's in cinemas and on your streaming services")],
  episodes: [t("Your activity"), t("Recently aired and coming soon episodes")],
});
