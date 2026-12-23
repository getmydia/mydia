import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { type Msgid, msgid, useT } from "../../i18n";
import { HeroIcon } from "./heroicon";

/**
 * SIMPLIFIED(indexers-quality): Elixir renders every admin page through the
 * shared `MydiaWeb.AdminComponents.admin_page/1` and `AdminListComponents`
 * (`admin_section`, `admin_list`, `admin_row`, `row_action`). The shell batch
 * owns that chrome for every hub; until it lands, the Configuration hub's tabs
 * and these list primitives live here with Elixir's exact markup. A full port
 * replaces this file with the shared components.
 */

type HubKey =
  | "quality"
  | "custom_formats"
  | "clients"
  | "indexers"
  | "library_paths"
  | "path_mappings"
  | "subtitle_providers"
  | "media_servers"
  | "storage_backends";

const CONFIGURATION_TABS: { key: HubKey; icon: string; path: string; label: Msgid }[] = [
  { key: "quality", icon: "sparkles", path: "/admin/quality", label: msgid("Quality") },
  {
    key: "custom_formats",
    icon: "language",
    path: "/admin/custom-formats",
    label: msgid("Custom Formats"),
  },
  { key: "clients", icon: "arrow-down-tray", path: "/admin/clients", label: msgid("Clients") },
  { key: "indexers", icon: "magnifying-glass", path: "/admin/indexers", label: msgid("Indexers") },
  { key: "library_paths", icon: "folder", path: "/admin/library-paths", label: msgid("Library") },
  {
    key: "path_mappings",
    icon: "arrows-right-left",
    path: "/admin/path-mappings",
    label: msgid("Path Mappings"),
  },
  {
    key: "subtitle_providers",
    icon: "chat-bubble-bottom-center-text",
    path: "/admin/subtitle-providers",
    label: msgid("Subtitle Providers"),
  },
  {
    key: "media_servers",
    icon: "server-stack",
    path: "/admin/media-servers",
    label: msgid("Media Servers"),
  },
  {
    key: "storage_backends",
    icon: "circle-stack",
    path: "/admin/storage-backends",
    label: msgid("Storage"),
  },
];

const DESCRIPTIONS: Record<HubKey, Msgid> = {
  quality: msgid("Profiles that decide which releases get grabbed and upgraded"),
  custom_formats: msgid("Rules that score releases"),
  clients: msgid("Torrent, Usenet and debrid download clients"),
  indexers: msgid("Where searches look for releases"),
  library_paths: msgid("Library folders for movies and TV"),
  path_mappings: msgid("Translate download client paths to paths this server sees"),
  subtitle_providers: msgid("Where subtitles are searched and downloaded"),
  media_servers: msgid("Plex and Jellyfin refresh and watched-status sync"),
  storage_backends: msgid("S3-compatible buckets that libraries can live in"),
};

/** `admin_page/1` for the Configuration hub: header, tabs, switcher, bordered body. */
export function AdminPage({
  page,
  count,
  actions,
  children,
}: {
  page: HubKey;
  count?: number | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const current = CONFIGURATION_TABS.find((tab) => tab.key === page);
  if (!current) {
    throw new Error(`no Configuration tab for page ${page}`);
  }
  const hub = t("Configuration");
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
        {actions != null && (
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
        {CONFIGURATION_TABS.map((tab) => (
          <Link
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.path}
            aria-current={tab.key === page ? "page" : undefined}
            className={["tab gap-1.5 whitespace-nowrap", tab.key === page ? "tab-active" : ""]
              .join(" ")
              .trim()}
          >
            <HeroIcon name={`hero-${tab.icon}`} className="size-4 hidden 2xl:inline-block" />
            {t(tab.label)}
            {count != null && tab.key === page && (
              <span id="admin-page-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
          </Link>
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
            <HeroIcon name={`hero-${current.icon}`} className="size-4" />
            {t(current.label)}
            {count != null && (
              <span id="admin-switcher-count" className="badge badge-sm tabular-nums">
                {count}
              </span>
            )}
            <HeroIcon name="hero-chevron-down" className="size-4 opacity-60" />
          </div>
          <ul
            tabIndex={-1}
            className="dropdown-content menu w-64 mt-1 p-2 shadow-lg bg-base-200 border border-base-300 rounded-box"
          >
            {CONFIGURATION_TABS.map((tab) => (
              <li key={tab.key}>
                <Link
                  id={`admin-switcher-${tab.key}`}
                  to={tab.path}
                  aria-current={tab.key === page ? "page" : undefined}
                  className={tab.key === page ? "menu-active" : undefined}
                >
                  <HeroIcon name={`hero-${tab.icon}`} className="w-4 h-4 opacity-60" />
                  {t(tab.label)}
                </Link>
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
          {t(DESCRIPTIONS[page])}
        </p>
        {children}
      </div>
    </>
  );
}

/** `admin_section/1`: a titled subsection with a count badge and optional actions. */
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
        <h2 id={id && `${id}-title`} className="text-lg font-semibold flex items-center gap-2">
          <HeroIcon name={icon} className="w-5 h-5 opacity-60" />
          {title}
          {count != null ? <span className="badge badge-ghost">{count}</span> : null}
        </h2>
        {actions != null && (
          <div id={id && `${id}-actions`} className="flex flex-wrap items-center gap-2">
            {actions}
          </div>
        )}
      </div>
      {children}
    </section>
  );
}

/** `admin_list/1`: the list container, or the info alert when there is nothing to list. */
export function AdminList<T>({
  id,
  items,
  empty,
  row,
}: {
  id: string;
  items: readonly T[];
  empty: ReactNode;
  row: (item: T) => ReactNode;
}) {
  if (items.length === 0) {
    return (
      <div id={`${id}-empty`} role="alert" className="alert alert-info">
        <HeroIcon name="hero-information-circle" className="w-5 h-5" />
        <span>{empty}</span>
      </div>
    );
  }
  return (
    <div
      id={id}
      className="bg-base-200 rounded-box border border-base-300 divide-y divide-base-300"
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
      <div className="flex flex-col sm:flex-row sm:items-center gap-3">
        <div className="flex-1 min-w-0">
          <div className="font-semibold flex items-center gap-2 flex-wrap [overflow-wrap:anywhere]">
            {title}
          </div>
          {descriptor != null && (
            <div className="text-xs opacity-60 mt-1 truncate">{descriptor}</div>
          )}
          {details != null && <div className="mt-2 space-y-1 text-sm">{details}</div>}
        </div>
        {(badges != null || actions != null) && (
          <div className="flex flex-wrap items-center gap-2">
            {badges}
            {actions}
          </div>
        )}
      </div>
      {body != null && <div className="mt-3">{body}</div>}
    </div>
  );
}

/** `row_actions/1`: the row's action strip, a join of `RowAction`s. */
export function RowActions({ id, children }: { id?: string; children: ReactNode }) {
  return (
    <div id={id} className="join ml-auto sm:ml-2">
      {children}
    </div>
  );
}

/** `row_action/1`: an icon-only action; a disabled one with a reason sits in a tooltip. */
export function RowAction({
  id,
  icon,
  title,
  disabled = false,
  disabledReason,
  destructive = false,
  loading = false,
  onClick,
}: {
  id?: string;
  icon: string;
  title: string;
  disabled?: boolean;
  disabledReason?: string | null;
  destructive?: boolean;
  loading?: boolean;
  onClick?: () => void;
}) {
  const button = (
    <button
      type="button"
      id={id}
      className={[
        "btn btn-sm btn-ghost join-item disabled:text-base-content/40",
        destructive && !(disabled || loading) ? "text-error" : "",
      ]
        .join(" ")
        .trim()}
      title={title}
      aria-label={title}
      disabled={disabled || loading}
      onClick={onClick}
    >
      {loading ? (
        <span className="loading loading-spinner loading-xs" />
      ) : (
        <HeroIcon name={icon} className="w-4 h-4" />
      )}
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

/** `env_lock_badge/1`: marks a row that comes from env or YAML and cannot be edited here. */
export function EnvLockBadge({ tip }: { tip?: string }) {
  const t = useT();
  return (
    <span
      className="badge badge-primary badge-xs tooltip gap-1"
      data-tip={tip ?? t("Configured via environment variables (read-only)")}
    >
      <HeroIcon name="hero-lock-closed" className="w-3 h-3" /> ENV
    </span>
  );
}
