import { t } from "../i18n";

/**
 * Every admin page: its hub, icon and path, plus its label and one-line
 * description, as Elixir's `MydiaWeb.AdminNav`. This one list drives the
 * sidebar's Admin hubs and the `AdminPage` header and tabs. Hubs:
 * **Configuration** holds acquisition levers, **Administration** work an
 * operator acts on, **System** the server itself, **Plugins** what they add.
 *
 * Labels are functions, never data, so they follow the active locale.
 */
export type AdminHub = "configuration" | "administration" | "system" | "plugins";

export type AdminPageKey =
  | "quality"
  | "custom_formats"
  | "clients"
  | "indexers"
  | "library_paths"
  | "path_mappings"
  | "subtitle_providers"
  | "media_servers"
  | "storage_backends"
  | "requests"
  | "jobs"
  | "release_blacklist"
  | "duplicates"
  | "trash"
  | "smart_space"
  | "status"
  | "dashboard"
  | "settings"
  | "users"
  | "api_keys"
  | "remote_access"
  | "plugins";

export type AdminNavPage = {
  key: AdminPageKey;
  hub: AdminHub;
  icon: string;
  path: string;
  /** A feature gate: `player` pages hide while the player is off. */
  requires?: "player";
};

/** The hubs, in sidebar order. */
export const ADMIN_HUBS: readonly { key: AdminHub; icon: string }[] = [
  { key: "configuration", icon: "hero-adjustments-horizontal" },
  { key: "administration", icon: "hero-clipboard-document-check" },
  { key: "system", icon: "hero-server" },
  { key: "plugins", icon: "hero-puzzle-piece" },
];

/** Every admin page, grouped by hub, in sidebar order. */
export const ADMIN_PAGES: readonly AdminNavPage[] = [
  { key: "quality", hub: "configuration", icon: "hero-sparkles", path: "/admin/quality" },
  {
    key: "custom_formats",
    hub: "configuration",
    icon: "hero-language",
    path: "/admin/custom-formats",
  },
  { key: "clients", hub: "configuration", icon: "hero-arrow-down-tray", path: "/admin/clients" },
  { key: "indexers", hub: "configuration", icon: "hero-magnifying-glass", path: "/admin/indexers" },
  { key: "library_paths", hub: "configuration", icon: "hero-folder", path: "/admin/library-paths" },
  {
    key: "path_mappings",
    hub: "configuration",
    icon: "hero-arrows-right-left",
    path: "/admin/path-mappings",
  },
  {
    key: "subtitle_providers",
    hub: "configuration",
    icon: "hero-chat-bubble-bottom-center-text",
    path: "/admin/subtitle-providers",
  },
  {
    key: "media_servers",
    hub: "configuration",
    icon: "hero-server-stack",
    path: "/admin/media-servers",
  },
  {
    key: "storage_backends",
    hub: "configuration",
    icon: "hero-circle-stack",
    path: "/admin/storage-backends",
  },
  { key: "requests", hub: "administration", icon: "hero-inbox-stack", path: "/admin/requests" },
  { key: "jobs", hub: "administration", icon: "hero-queue-list", path: "/admin/jobs" },
  {
    key: "release_blacklist",
    hub: "administration",
    icon: "hero-no-symbol",
    path: "/admin/release-blacklist",
  },
  {
    key: "duplicates",
    hub: "administration",
    icon: "hero-document-duplicate",
    path: "/admin/duplicates",
  },
  { key: "trash", hub: "administration", icon: "hero-trash", path: "/admin/trash" },
  { key: "smart_space", hub: "administration", icon: "hero-sparkles", path: "/admin/smart-space" },
  { key: "status", hub: "system", icon: "hero-server", path: "/admin/status" },
  {
    key: "dashboard",
    hub: "system",
    icon: "hero-chart-bar",
    path: "/admin/dashboard",
    requires: "player",
  },
  { key: "settings", hub: "system", icon: "hero-cog-6-tooth", path: "/admin/settings" },
  { key: "users", hub: "system", icon: "hero-users", path: "/admin/users" },
  { key: "api_keys", hub: "system", icon: "hero-key", path: "/admin/api-keys" },
  {
    key: "remote_access",
    hub: "system",
    icon: "hero-signal",
    path: "/admin/remote-access",
    requires: "player",
  },
  { key: "plugins", hub: "plugins", icon: "hero-puzzle-piece", path: "/admin/plugins" },
];

/** The translated label of `hub`. */
export function hubLabel(hub: AdminHub): string {
  switch (hub) {
    case "configuration":
      return t("Configuration");
    case "administration":
      return t("Administration");
    case "system":
      return t("System");
    case "plugins":
      return t("Plugins");
  }
}

/** The translated label of a page. */
export function pageLabel(key: AdminPageKey): string {
  switch (key) {
    case "quality":
      return t("Quality");
    case "custom_formats":
      return t("Custom Formats");
    case "clients":
      return t("Clients");
    case "indexers":
      return t("Indexers");
    case "library_paths":
      return t("Library");
    case "path_mappings":
      return t("Path Mappings");
    case "subtitle_providers":
      return t("Subtitle Providers");
    case "media_servers":
      return t("Media Servers");
    case "storage_backends":
      return t("Storage");
    case "requests":
      return t("Requests");
    case "jobs":
      return t("Background Jobs");
    case "release_blacklist":
      return t("Release Blacklist");
    case "duplicates":
      return t("Duplicates");
    case "trash":
      return t("Trash");
    case "smart_space":
      return t("Smart Space");
    case "status":
      return t("Status");
    case "dashboard":
      return t("Dashboard");
    case "settings":
      return t("Settings");
    case "users":
      return t("Users");
    case "api_keys":
      return t("API Keys");
    case "remote_access":
      return t("Remote Access");
    case "plugins":
      return t("Plugins");
  }
}

/** The translated one-line description of a page. */
export function pageDescription(key: AdminPageKey): string {
  switch (key) {
    case "quality":
      return t("Profiles that decide which releases get grabbed and upgraded");
    case "custom_formats":
      return t("Rules that score releases");
    case "clients":
      return t("Torrent, Usenet and debrid download clients");
    case "indexers":
      return t("Where searches look for releases");
    case "library_paths":
      return t("Library folders for movies and TV");
    case "path_mappings":
      return t("Translate download client paths to paths this server sees");
    case "subtitle_providers":
      return t("Where subtitles are searched and downloaded");
    case "media_servers":
      return t("Plex and Jellyfin refresh and watched-status sync");
    case "storage_backends":
      return t("S3-compatible buckets that libraries can live in");
    case "requests":
      return t("Approve or reject media requests from guests");
    case "jobs":
      return t("Scheduled jobs and execution history");
    case "release_blacklist":
      return t("Releases blocked from future searches");
    case "duplicates":
      return t("Items with more than one file to review");
    case "trash":
      return t("Deleted files waiting to be purged");
    case "smart_space":
      return t("Watched shows that will move to the trash, and the ones you keep");
    case "status":
      return t("Server, database and service health");
    case "dashboard":
      return t("Playback activity and active sessions");
    case "settings":
      return t("Runtime server settings");
    case "users":
      return t("Accounts, roles and sign-in");
    case "api_keys":
      return t("Keys for the library API and automation");
    case "remote_access":
      return t("Reach this server from the player outside your network");
    case "plugins":
      return t("Add features to Mydia. Each plugin can only do what you approve.");
  }
}

/** The switches page visibility depends on. */
export type AdminNavGates = { playerEnabled: boolean };

/** The page registered under `key`. Throws for an unknown key. */
export function adminPage(key: AdminPageKey): AdminNavPage {
  const page = ADMIN_PAGES.find((p) => p.key === key);
  if (!page) {
    throw new Error(`unknown admin page ${key}`);
  }
  return page;
}

/** Whether a page's feature gate is on. */
export function pageVisible(page: AdminNavPage, gates: AdminNavGates): boolean {
  return page.requires !== "player" || gates.playerEnabled;
}

/** The pages in `hub` whose feature gate is on, in sidebar order. */
export function visiblePages(hub: AdminHub, gates: AdminNavGates): AdminNavPage[] {
  return ADMIN_PAGES.filter((p) => p.hub === hub && pageVisible(p, gates));
}

/**
 * Where the sidebar link for `hub` goes: the hub's first visible page. Every
 * hub has an ungated page, so there always is one.
 */
export function hubLandingPath(hub: AdminHub, gates: AdminNavGates): string {
  const [first] = visiblePages(hub, gates);
  if (!first) {
    throw new Error(`admin hub ${hub} has no visible page`);
  }
  return first.path;
}

/** The page whose path is exactly `path`, or undefined. */
export function pageForPath(path: string | null | undefined): AdminNavPage | undefined {
  return path ? ADMIN_PAGES.find((p) => p.path === path) : undefined;
}
