/**
 * `admin_page/1` and `MydiaWeb.AdminNav`: the chrome every admin hub page
 * renders. The hub is the `<h1>`, the hub's pages are lifted tabs (a switcher
 * below `xl`) and a bordered panel holds the page's description and body.
 */
import type { ReactNode } from "react";
import { useT } from "../../../i18n";
import { Hero, type HeroName } from "./Hero";
import { AppLink } from "./kit";

type Hub = "configuration" | "administration" | "system";

type PageKey =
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

const PAGES: { key: PageKey; hub: Hub; icon: HeroName; path: string }[] = [
  { key: "quality", hub: "configuration", icon: "sparkles", path: "/admin/quality" },
  { key: "custom_formats", hub: "configuration", icon: "language", path: "/admin/custom-formats" },
  { key: "clients", hub: "configuration", icon: "arrow-down-tray", path: "/admin/clients" },
  { key: "indexers", hub: "configuration", icon: "magnifying-glass", path: "/admin/indexers" },
  { key: "library_paths", hub: "configuration", icon: "folder", path: "/admin/library-paths" },
  {
    key: "path_mappings",
    hub: "configuration",
    icon: "arrows-right-left",
    path: "/admin/path-mappings",
  },
  {
    key: "subtitle_providers",
    hub: "configuration",
    icon: "chat-bubble-bottom-center-text",
    path: "/admin/subtitle-providers",
  },
  {
    key: "media_servers",
    hub: "configuration",
    icon: "server-stack",
    path: "/admin/media-servers",
  },
  {
    key: "storage_backends",
    hub: "configuration",
    icon: "circle-stack",
    path: "/admin/storage-backends",
  },
  { key: "requests", hub: "administration", icon: "inbox-stack", path: "/admin/requests" },
  { key: "jobs", hub: "administration", icon: "queue-list", path: "/admin/jobs" },
  {
    key: "release_blacklist",
    hub: "administration",
    icon: "no-symbol",
    path: "/admin/release-blacklist",
  },
  {
    key: "duplicates",
    hub: "administration",
    icon: "document-duplicate",
    path: "/admin/duplicates",
  },
  { key: "trash", hub: "administration", icon: "trash", path: "/admin/trash" },
  { key: "smart_space", hub: "administration", icon: "sparkles", path: "/admin/smart-space" },
  { key: "status", hub: "system", icon: "server", path: "/admin/status" },
  // SIMPLIFIED(page:/admin/dashboard): Elixir hides the Dashboard and Remote Access tabs when the player is off; the SPA bootstrap has no such flag.
  { key: "dashboard", hub: "system", icon: "chart-bar", path: "/admin/dashboard" },
  { key: "settings", hub: "system", icon: "cog-6-tooth", path: "/admin/settings" },
  { key: "users", hub: "system", icon: "users", path: "/admin/users" },
  { key: "api_keys", hub: "system", icon: "key", path: "/admin/api-keys" },
  { key: "remote_access", hub: "system", icon: "signal", path: "/admin/remote-access" },
  { key: "plugins", hub: "system", icon: "puzzle-piece", path: "/admin/plugins" },
];

type Translate = ReturnType<typeof useT>;

function hubLabel(t: Translate, hub: Hub): string {
  return {
    configuration: t("Configuration"),
    administration: t("Administration"),
    system: t("System"),
  }[hub];
}

function pageLabel(t: Translate, key: PageKey): string {
  return {
    quality: t("Quality"),
    custom_formats: t("Custom Formats"),
    clients: t("Clients"),
    indexers: t("Indexers"),
    library_paths: t("Library"),
    path_mappings: t("Path Mappings"),
    subtitle_providers: t("Subtitle Providers"),
    media_servers: t("Media Servers"),
    storage_backends: t("Storage"),
    requests: t("Requests"),
    jobs: t("Background Jobs"),
    release_blacklist: t("Release Blacklist"),
    duplicates: t("Duplicates"),
    trash: t("Trash"),
    smart_space: t("Smart Space"),
    status: t("Status"),
    dashboard: t("Dashboard"),
    settings: t("Settings"),
    users: t("Users"),
    api_keys: t("API Keys"),
    remote_access: t("Remote Access"),
    plugins: t("Plugins"),
  }[key];
}

function pageDescription(t: Translate, key: PageKey): string {
  return {
    quality: t("Profiles that decide which releases get grabbed and upgraded"),
    custom_formats: t("Rules that score releases"),
    clients: t("Torrent, Usenet and debrid download clients"),
    indexers: t("Where searches look for releases"),
    library_paths: t("Library folders for movies and TV"),
    path_mappings: t("Translate download client paths to paths this server sees"),
    subtitle_providers: t("Where subtitles are searched and downloaded"),
    media_servers: t("Plex and Jellyfin refresh and watched-status sync"),
    storage_backends: t("S3-compatible buckets that libraries can live in"),
    requests: t("Approve or reject media requests from guests"),
    jobs: t("Scheduled jobs and execution history"),
    release_blacklist: t("Releases blocked from future searches"),
    duplicates: t("Items with more than one file to review"),
    trash: t("Deleted files waiting to be purged"),
    smart_space: t("Watched shows that will move to the trash, and the ones you keep"),
    status: t("Server, database and service health"),
    dashboard: t("Playback activity and active sessions"),
    settings: t("Runtime server settings"),
    users: t("Accounts, roles and sign-in"),
    api_keys: t("Keys for the library API and automation"),
    remote_access: t("Reach this server from the player outside your network"),
    plugins: t("Sandboxed extensions and their capabilities"),
  }[key];
}

export type { PageKey };
export function AdminPage({
  page,
  count,
  actions,
  children,
}: {
  page: PageKey;
  /** Item count shown beside the current page's tab. */
  count?: number | null;
  /** Header buttons, right-aligned from the md breakpoint up. */
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const current = PAGES.find((p) => p.key === page) as (typeof PAGES)[number];
  const tabs = PAGES.filter((p) => p.hub === current.hub);
  const hub = hubLabel(t, current.hub);
  const pagesLabel = t("%{hub} pages", { hub });
  return (
    <>
      <div
        id="admin-page-header"
        className="relative z-[25] flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6"
      >
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {hub}
        </h1>
        {actions && (
          <div id="admin-page-actions" className="flex flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </div>

      <nav
        id="admin-page-tabs"
        aria-label={pagesLabel}
        className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
      >
        {tabs.map((tab) => (
          <AppLink
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.path}
            aria-current={tab.key === page ? "page" : undefined}
            className={["tab gap-1.5 whitespace-nowrap", tab.key === page ? "tab-active" : ""]
              .filter(Boolean)
              .join(" ")}
          >
            <Hero name={tab.icon} className="size-4 hidden 2xl:inline-block" />
            {pageLabel(t, tab.key)}
            {count != null && tab.key === page && (
              <span id="admin-page-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
          </AppLink>
        ))}
      </nav>

      <nav id="admin-page-switcher" aria-label={pagesLabel} className="flex xl:hidden">
        <div className="dropdown z-20 -mb-px">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div
            id="admin-page-switcher-trigger"
            tabIndex={0}
            role="button"
            className="flex items-center gap-2 h-10 px-4 font-medium cursor-pointer bg-base-100 border border-base-300 border-b-0 rounded-t-box focus-visible:outline-2 focus-visible:outline-primary"
          >
            <Hero name={current.icon} className="size-4" />
            {pageLabel(t, page)}
            {count != null && (
              <span id="admin-switcher-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
            <Hero name="chevron-down" className="size-4 opacity-60" />
          </div>
          <ul
            tabIndex={-1}
            className="dropdown-content menu w-64 mt-1 p-2 shadow-lg bg-base-200 border border-base-300 rounded-box"
          >
            {tabs.map((tab) => (
              <li key={tab.key}>
                <AppLink
                  id={`admin-switcher-${tab.key}`}
                  to={tab.path}
                  aria-current={tab.key === page ? "page" : undefined}
                  className={tab.key === page ? "menu-active" : undefined}
                >
                  <Hero name={tab.icon} className="w-4 h-4 opacity-60" />
                  {pageLabel(t, tab.key)}
                </AppLink>
              </li>
            ))}
          </ul>
        </div>
      </nav>

      <div
        id="admin-page-body"
        className="bg-base-100 border border-base-300 rounded-box rounded-tl-none p-3 sm:p-4 xl:p-6 space-y-4"
      >
        <p id="admin-page-description" className="text-base-content/70">
          {pageDescription(t, page)}
        </p>
        {children}
      </div>
    </>
  );
}
