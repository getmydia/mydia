import { useRouter } from "@tanstack/react-router";
import type { MouseEvent, ReactNode } from "react";
import type { AdminPageKey as AnyPageKey } from "../../app/adminNav";
import { useHubPages } from "../../app/player";
import { useT } from "../../i18n";
import { HeroIcon } from "./heroIcons";

/** `MydiaWeb.AdminNav`: every admin page with its hub, icon and path. */
type Hub = "configuration" | "administration" | "system";

type NavPage = { key: AnyPageKey; hub: Hub; icon: string; path: string };

const PAGES: readonly NavPage[] = [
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
  { key: "dashboard", hub: "system", icon: "chart-bar", path: "/admin/dashboard" },
  { key: "settings", hub: "system", icon: "cog-6-tooth", path: "/admin/settings" },
  { key: "users", hub: "system", icon: "users", path: "/admin/users" },
  { key: "api_keys", hub: "system", icon: "key", path: "/admin/api-keys" },
  { key: "remote_access", hub: "system", icon: "signal", path: "/admin/remote-access" },
];

export type AdminPageKey = "clients" | "path_mappings" | "release_blacklist";

/** A client-side link to any admin path, registered as a route or not. */
export function AdminLink({
  to,
  className,
  id,
  current,
  children,
}: {
  to: string;
  className?: string;
  id?: string;
  current: boolean;
  children: ReactNode;
}) {
  const router = useRouter();
  const onClick = (e: MouseEvent<HTMLAnchorElement>) => {
    if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    e.preventDefault();
    void router.navigate({ href: to });
  };
  return (
    <a
      id={id}
      href={to}
      onClick={onClick}
      className={className}
      aria-current={current ? "page" : undefined}
    >
      {children}
    </a>
  );
}

/**
 * `MydiaWeb.AdminComponents.admin_page/1`: the hub as the `<h1>`, optional
 * header actions, the hub's pages as lifted tabs (a switcher below `xl`) and a
 * bordered panel holding the page description and body.
 */
export function AdminPage({
  page,
  count,
  actions,
  children,
}: {
  page: AdminPageKey;
  count?: number | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const navPage = PAGES.find((p) => p.key === page) as NavPage;
  const tabs = useHubPages(PAGES, navPage.hub);

  const hubLabel = (hub: Hub) =>
    hub === "configuration"
      ? t("Configuration")
      : hub === "administration"
        ? t("Administration")
        : t("System");

  const labels: Record<string, string> = {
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
  };

  const descriptions: Record<string, string> = {
    clients: t("Torrent, Usenet and debrid download clients"),
    path_mappings: t("Translate download client paths to paths this server sees"),
    release_blacklist: t("Releases blocked from future searches"),
  };

  const navLabel = t("%{hub} pages", { hub: hubLabel(navPage.hub) });
  const hasCount = count !== null && count !== undefined;

  return (
    <>
      <div
        id="admin-page-header"
        className="relative z-[25] flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6"
      >
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {hubLabel(navPage.hub)}
        </h1>
        {actions && (
          <div id="admin-page-actions" className="flex flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </div>

      <nav
        id="admin-page-tabs"
        aria-label={navLabel}
        className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
      >
        {tabs.map((tab) => (
          <AdminLink
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.path}
            current={tab.key === navPage.key}
            className={["tab gap-1.5 whitespace-nowrap", tab.key === navPage.key && "tab-active"]
              .filter(Boolean)
              .join(" ")}
          >
            <HeroIcon name={tab.icon} className="size-4 hidden 2xl:inline-block" />
            {labels[tab.key]}
            {hasCount && tab.key === navPage.key && (
              <span id="admin-page-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
          </AdminLink>
        ))}
      </nav>

      <nav id="admin-page-switcher" aria-label={navLabel} className="flex xl:hidden">
        <div className="dropdown z-20 -mb-px">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div
            id="admin-page-switcher-trigger"
            tabIndex={0}
            role="button"
            className="flex items-center gap-2 h-10 px-4 font-medium cursor-pointer bg-base-100 border border-base-300 border-b-0 rounded-t-box focus-visible:outline-2 focus-visible:outline-primary"
          >
            <HeroIcon name={navPage.icon} className="size-4" />
            {labels[navPage.key]}
            {hasCount && (
              <span id="admin-switcher-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
            <HeroIcon name="chevron-down" className="size-4 opacity-60" />
          </div>
          <ul
            tabIndex={-1}
            className="dropdown-content menu w-64 mt-1 p-2 shadow-lg bg-base-200 border border-base-300 rounded-box"
          >
            {tabs.map((tab) => (
              <li key={tab.key}>
                <AdminLink
                  id={`admin-switcher-${tab.key}`}
                  to={tab.path}
                  current={tab.key === navPage.key}
                  className={tab.key === navPage.key ? "menu-active" : undefined}
                >
                  <HeroIcon name={tab.icon} className="w-4 h-4 opacity-60" />
                  {labels[tab.key]}
                </AdminLink>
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
          {descriptions[navPage.key]}
        </p>
        {children}
      </div>
    </>
  );
}
