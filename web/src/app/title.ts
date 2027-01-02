import { useEffect, useLayoutEffect } from "react";
import { t } from "../i18n";

/**
 * Document titles as Elixir's root layout renders them:
 * `<.live_title default="Mydia" suffix=" · Mydia">`, so a page titled
 * "Calendar" reads `Calendar · Mydia` and a page with no title reads `Mydia`.
 */
export function formatTitle(title: string | null | undefined): string {
  return title ? `${title} · Mydia` : "Mydia";
}

/**
 * The fixed `page_title` each Elixir LiveView assigns on mount, by path.
 * Pages whose title depends on data (a movie, a collection, a plugin page)
 * are absent: they call `usePageTitle` themselves.
 */
const ROUTE_TITLES: Record<string, () => string> = {
  "/": () => t("Home"),
  "/discover": () => t("Discover"),
  "/movies": () => t("Movies"),
  "/tv": () => t("TV Shows"),
  "/sections/new": () => t("Add a section"),
  "/import": () => t("Import Media"),
  "/review": () => t("Import Media"),
  "/search": () => t("Search Media"),
  "/downloads": () => t("Downloads"),
  "/calendar": () => t("Calendar"),
  "/activity": () => t("Activity"),
  "/collections": () => t("Collections"),
  "/requests": () => t("My Requests"),
  "/profile": () => t("Profile & Preferences"),
  "/changelog": () => t("What's new"),
  "/integrations": () => t("Integrations"),
  "/devices": () => t("Devices"),
  "/setup": () => t("Welcome to Mydia"),
  "/welcome": () => t("Welcome to Mydia"),
  "/admin/dashboard": () => t("Dashboard"),
  "/admin/status": () => t("Configuration - Status"),
  "/admin/settings": () => t("Configuration - Settings"),
  "/admin/quality": () => t("Configuration - Quality"),
  "/admin/quality/profiles": () => t("Configuration - Quality Profiles"),
  "/admin/custom-formats": () => t("Custom Formats"),
  "/admin/clients": () => t("Configuration - Download Clients"),
  "/admin/indexers": () => t("Configuration - Indexers"),
  "/admin/subtitle-providers": () => t("Configuration - Subtitle Providers"),
  "/admin/library-paths": () => t("Configuration - Library Paths"),
  "/admin/duplicates": () => t("Configuration - Duplicates"),
  "/admin/trash": () => t("Configuration - Trash"),
  "/admin/smart-space": () => t("Administration - Smart Space"),
  "/admin/media-servers": () => t("Configuration - Media Servers"),
  "/admin/storage-backends": () => t("Configuration - Storage"),
  "/admin/plugins": () => t("Plugins"),
  "/admin/path-mappings": () => t("Configuration - Path Mappings"),
  "/admin/remote-access": () => t("Configuration - Player Access"),
  "/admin/api-keys": () => t("Configuration - API Keys"),
  "/admin/import-lists": () => t("Import Lists"),
  "/admin/jobs": () => t("Background Jobs"),
  "/admin/requests": () => t("Manage Requests"),
  "/admin/users": () => t("Manage Users"),
  "/admin/release-blacklist": () => t("Release Blacklist"),
};

/** The fixed Elixir title of `pathname`, or null when the page sets its own. */
export function routeTitle(pathname: string): string | null {
  const path = pathname.length > 1 ? pathname.replace(/\/+$/, "") : pathname;
  const fixed = ROUTE_TITLES[path];
  if (fixed) {
    return fixed();
  }
  // The sign-in pages render under the auth layout, titled "Mydia".
  if (path.startsWith("/auth/")) {
    return "Mydia";
  }
  if (/^\/plugins\/[^/]+\/activity$/.test(path)) {
    return t("Activity");
  }
  return null;
}

/**
 * Sets the route's fixed title when the path changes (`Mydia` for a page that
 * sets its own). A layout effect, so it runs before any page's `usePageTitle`
 * (a passive effect) and never overwrites it.
 */
export function useRouteTitle(pathname: string, locale: string) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-title when the locale changes, since routeTitle translates
  useLayoutEffect(() => {
    document.title = formatTitle(routeTitle(pathname));
  }, [pathname, locale]);
}

/**
 * Titles the current page `<title> · Mydia`, as a LiveView's `page_title`
 * assign. Pass null or undefined while the title is unknown (data loading):
 * the route's fixed title, or `Mydia`, stays.
 */
export function usePageTitle(title: string | null | undefined) {
  useEffect(() => {
    if (title) {
      document.title = formatTitle(title);
    }
  }, [title]);
}
