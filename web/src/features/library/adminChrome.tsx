import type { ReactNode } from "react";
import { useT } from "../../i18n";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";
import { HeroIcon } from "./HeroIcon";
import { DetailLink } from "./PosterCard";

type Translate = ReturnType<typeof useT>;

/** `check` for a call whose body the caller needs: the body, else the `ApiFailure` `check` throws. */
export function checkData<T>(ok: boolean, data: T | undefined, error: unknown): T {
  if (!ok || data === undefined) {
    throw new ApiFailure(errorMessage(error), error);
  }
  return data;
}

export type AdminKey =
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

type Hub = "configuration" | "administration" | "system";

type Page = { key: AdminKey; hub: Hub; icon: string; path: string };

/** `MydiaWeb.AdminNav.pages/0`, in sidebar order. */
const PAGES: Page[] = [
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
  { key: "dashboard", hub: "system", icon: "hero-chart-bar", path: "/admin/dashboard" },
  { key: "settings", hub: "system", icon: "hero-cog-6-tooth", path: "/admin/settings" },
  { key: "users", hub: "system", icon: "hero-users", path: "/admin/users" },
  { key: "api_keys", hub: "system", icon: "hero-key", path: "/admin/api-keys" },
  { key: "remote_access", hub: "system", icon: "hero-signal", path: "/admin/remote-access" },
  { key: "plugins", hub: "system", icon: "hero-puzzle-piece", path: "/admin/plugins" },
];

function hubLabel(t: Translate, hub: Hub): string {
  return {
    configuration: t("Configuration"),
    administration: t("Administration"),
    system: t("System"),
  }[hub];
}

function pageLabel(t: Translate, key: AdminKey): string {
  const labels: Record<AdminKey, string> = {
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
  };
  return labels[key];
}

function pageDescription(t: Translate, key: AdminKey): string {
  const text: Record<AdminKey, string> = {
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
  };
  return text[key];
}

/**
 * `AdminComponents.admin_page/1`: the hub as the `<h1>`, header actions, the hub's pages as
 * lifted tabs (a switcher tab below `xl`) and a bordered panel holding the page description
 * and body.
 */
export function AdminPage({
  page,
  count,
  actions,
  children,
}: {
  page: AdminKey;
  count?: number | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const current = PAGES.find((p) => p.key === page) as Page;
  const tabs = PAGES.filter((p) => p.hub === current.hub);
  const hub = hubLabel(t, current.hub);
  const aria = t("%{hub} pages", { hub });
  return (
    <>
      <div
        id="admin-page-header"
        className="relative z-[25] mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between"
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
        aria-label={aria}
        className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
      >
        {tabs.map((tab) => (
          <DetailLink
            key={tab.key}
            href={tab.path}
            className={`tab gap-1.5 whitespace-nowrap ${tab.key === page ? "tab-active" : ""}`}
            current={tab.key === page}
            id={`admin-tab-${tab.key}`}
          >
            <HeroIcon name={tab.icon} className="hidden size-4 2xl:inline-block" />
            {pageLabel(t, tab.key)}
            {count != null && tab.key === page && (
              <span id="admin-page-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
          </DetailLink>
        ))}
      </nav>

      <nav id="admin-page-switcher" aria-label={aria} className="flex xl:hidden">
        <div className="dropdown z-20 -mb-px">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div
            id="admin-page-switcher-trigger"
            tabIndex={0}
            role="button"
            className="flex h-10 cursor-pointer items-center gap-2 rounded-t-box border border-b-0 border-base-300 bg-base-100 px-4 font-medium focus-visible:outline-2 focus-visible:outline-primary"
          >
            <HeroIcon name={current.icon} className="size-4" />
            {pageLabel(t, page)}
            {count != null && (
              <span id="admin-switcher-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
            <HeroIcon name="hero-chevron-down" className="size-4 opacity-60" />
          </div>
          <ul
            tabIndex={-1}
            className="dropdown-content menu mt-1 w-64 rounded-box border border-base-300 bg-base-200 p-2 shadow-lg"
          >
            {tabs.map((tab) => (
              <li key={tab.key}>
                <DetailLink
                  href={tab.path}
                  className={tab.key === page ? "menu-active" : undefined}
                  current={tab.key === page}
                  id={`admin-switcher-${tab.key}`}
                >
                  <HeroIcon name={tab.icon} className="h-4 w-4 opacity-60" />
                  {pageLabel(t, tab.key)}
                </DetailLink>
              </li>
            ))}
          </ul>
        </div>
      </nav>

      <div
        id="admin-page-body"
        className="space-y-4 rounded-box rounded-tl-none border border-base-300 bg-base-100 p-3 sm:p-4 xl:p-6"
      >
        <p id="admin-page-description" className="text-base-content/70">
          {pageDescription(t, page)}
        </p>
        {children}
      </div>
    </>
  );
}

/** `AdminListComponents.admin_list/1`: the list container, or the info alert when empty. */
export function AdminList<T>({
  id,
  items,
  empty,
  row,
}: {
  id: string;
  items: T[];
  empty: ReactNode;
  row: (item: T) => ReactNode;
}) {
  if (items.length === 0) {
    return (
      <div id={`${id}-empty`} className="alert alert-info">
        <HeroIcon name="hero-information-circle" className="h-5 w-5" />
        <span>{empty}</span>
      </div>
    );
  }
  return (
    <div
      id={id}
      className="divide-y divide-base-300 rounded-box border border-base-300 bg-base-200"
    >
      {items.map(row)}
    </div>
  );
}

/** `admin_row/1`: name and descriptor, then badges, then actions. */
export function AdminRow({
  id,
  className,
  title,
  descriptor,
  details,
  badges,
  actions,
  body,
}: {
  id: string;
  className?: string;
  title: ReactNode;
  descriptor?: ReactNode;
  details?: ReactNode;
  badges?: ReactNode;
  actions?: ReactNode;
  body?: ReactNode;
}) {
  return (
    <div id={id} className={["p-3 sm:p-4", className].filter(Boolean).join(" ")}>
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2 font-semibold [overflow-wrap:anywhere]">
            {title}
          </div>
          {descriptor && <div className="mt-1 truncate text-xs opacity-60">{descriptor}</div>}
          {details && <div className="mt-2 space-y-1 text-sm">{details}</div>}
        </div>
        {(badges || actions) && (
          <div className="flex flex-wrap items-center gap-2">
            {badges}
            {actions}
          </div>
        )}
      </div>
      {body && <div className="mt-3">{body}</div>}
    </div>
  );
}

/** `row_actions/1`. */
export function RowActions({ id, children }: { id?: string; children: ReactNode }) {
  return (
    <div id={id} className="join ml-auto sm:ml-2">
      {children}
    </div>
  );
}

/** `row_action/1`: an icon-only action. */
export function RowAction({
  id,
  icon,
  title,
  disabled,
  disabledReason,
  destructive,
  loading,
  onClick,
  labelledBy,
}: {
  id?: string;
  icon: string;
  title: string;
  disabled?: boolean;
  disabledReason?: string;
  destructive?: boolean;
  loading?: boolean;
  onClick?: () => void;
  labelledBy?: string;
}) {
  const button = (
    <button
      type="button"
      id={id}
      className={[
        "btn btn-sm btn-ghost join-item disabled:text-base-content/40",
        destructive && !(disabled || loading) ? "text-error" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      aria-label={labelledBy ? undefined : title}
      aria-labelledby={labelledBy}
      disabled={disabled || loading}
      onClick={onClick}
    >
      {loading && <span className="loading loading-spinner loading-xs" />}
      {!loading && <HeroIcon name={icon} className="h-4 w-4" />}
    </button>
  );
  if (disabled && disabledReason) {
    return (
      <div
        className="tooltip tooltip-left before:max-w-[12rem] sm:before:max-w-[20rem]"
        data-tip={disabledReason}
      >
        {button}
      </div>
    );
  }
  return button;
}

/** `SegmentedControl.segmented_control/1` (text options). */
export function SegmentedControl({
  id,
  label,
  value,
  options,
  onChange,
  size = "sm",
}: {
  id: string;
  label: string;
  value: string;
  options: { value: string; label: string; id?: string; icon?: string; title?: string }[];
  onChange: (value: string) => void;
  size?: "sm" | "md";
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div id={id} role="group" aria-label={label} className="join">
      {options.map((o) => {
        const selected = o.value === value;
        return (
          <button
            key={o.value}
            id={o.id}
            type="button"
            title={o.title}
            className={[
              "btn join-item gap-1.5",
              size === "sm" ? "btn-sm" : "",
              selected ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300",
            ]
              .filter(Boolean)
              .join(" ")}
            aria-pressed={selected}
            onClick={() => onChange(o.value)}
          >
            {o.icon && <HeroIcon name={o.icon} className="h-4 w-4" />}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/** `admin_section/1`: a real subsection of an admin page. */
export function AdminSection({
  id,
  title,
  icon,
  count,
  actions,
  children,
}: {
  id?: string;
  title: string;
  icon: string;
  count?: number | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section id={id} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={id && `${id}-title`} className="flex items-center gap-2 text-lg font-semibold">
          <HeroIcon name={icon} className="h-5 w-5 opacity-60" />
          {title}
          {!!count && <span className="badge badge-ghost">{count}</span>}
        </h2>
        {actions && (
          <div id={id && `${id}-actions`} className="flex flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </div>
      {children}
    </section>
  );
}
