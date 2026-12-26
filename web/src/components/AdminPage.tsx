import type { ReactNode } from "react";
import {
  type AdminPageKey,
  adminPage,
  hubLabel,
  pageDescription,
  pageLabel,
  visiblePages,
} from "../app/adminNav";
import { useShellFlags } from "../app/navData";
import { useT } from "../i18n";
import { AppLink, cx } from "./AppLink";
import { HeroIcon } from "./HeroIcon";

/**
 * The chrome every admin hub page renders (Elixir
 * `AdminComponents.admin_page/1`): the hub as the `<h1>`, optional header
 * actions, the hub's pages as lifted tabs from `xl` (a lifted switcher tab
 * below it), and a bordered panel holding the page's description and body.
 *
 * ```tsx
 * <AdminPage page="trash" count={items.length} actions={<button className="btn btn-sm">…</button>}>
 *   …page body…
 * </AdminPage>
 * ```
 *
 * `page` is a `MydiaWeb.AdminNav` key; `count` (shown beside the active tab
 * and in the switcher) renders only when given, 0 included.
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
  const flags = useShellFlags();
  const navPage = adminPage(page);
  const hub = hubLabel(navPage.hub);
  const tabs = visiblePages(navPage.hub, { playerEnabled: flags.player_enabled });
  // A hub that is one page needs no way to switch pages.
  const single = tabs.length === 1;
  const hasCount = count !== undefined && count !== null;

  return (
    <>
      {/* relative z-[25] lifts header action menus over the tab strip (z-10)
          and the switcher (z-20), under the sticky mobile header (z-30). */}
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

      {!single && (
        <>
          <nav
            id="admin-page-tabs"
            aria-label={t("%{hub} pages", { hub })}
            className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
          >
            {tabs.map((tab) => (
              <AppLink
                key={tab.key}
                id={`admin-tab-${tab.key}`}
                to={tab.path}
                aria-current={tab.key === page ? "page" : undefined}
                className={cx("tab gap-1.5 whitespace-nowrap", tab.key === page && "tab-active")}
              >
                <HeroIcon name={tab.icon} className="size-4 hidden 2xl:inline-block" />{" "}
                {pageLabel(tab.key)}{" "}
                {hasCount && tab.key === page && (
                  <span id="admin-page-count" className="badge badge-sm tabular-nums">
                    {count}
                  </span>
                )}
              </AppLink>
            ))}
          </nav>

          {/* Below xl the current page is one lifted tab that opens the hub's pages. */}
          <nav
            id="admin-page-switcher"
            aria-label={t("%{hub} pages", { hub })}
            className="flex xl:hidden"
          >
            <div className="dropdown z-20 -mb-px">
              {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
              <div
                id="admin-page-switcher-trigger"
                tabIndex={0}
                role="button"
                className="flex items-center gap-2 h-10 px-4 font-medium cursor-pointer bg-base-100 border border-base-300 border-b-0 rounded-t-box focus-visible:outline-2 focus-visible:outline-primary"
              >
                <HeroIcon name={navPage.icon} className="size-4" /> {pageLabel(page)}{" "}
                {hasCount && (
                  <span id="admin-switcher-count" className="badge badge-sm tabular-nums">
                    {count}
                  </span>
                )}{" "}
                <HeroIcon name="hero-chevron-down" className="size-4 opacity-60" />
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
                      className={cx(tab.key === page && "menu-active")}
                    >
                      <HeroIcon name={tab.icon} className="w-4 h-4 opacity-60" />{" "}
                      {pageLabel(tab.key)}
                    </AppLink>
                  </li>
                ))}
              </ul>
            </div>
          </nav>
        </>
      )}

      <div
        id="admin-page-body"
        className={cx(
          "bg-base-100 border border-base-300 rounded-box p-3 sm:p-4 xl:p-6 space-y-4",
          !single && "rounded-tl-none",
        )}
      >
        <p id="admin-page-description" className="text-base-content/70">
          {pageDescription(page)}
        </p>
        {children}
      </div>
    </>
  );
}

/**
 * A standalone admin page header (Elixir `AdminComponents.admin_header/1`):
 * title, description, count and actions, for an admin page outside the hubs
 * (Import Lists). Hub pages use `AdminPage`, whose title is the hub.
 */
export function AdminHeader({
  title,
  description,
  eyebrow,
  count,
  actions,
}: {
  title: string;
  description?: string;
  eyebrow?: string;
  count?: number | null;
  actions?: ReactNode;
}) {
  return (
    <div
      id="admin-page-header"
      className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6"
    >
      <div>
        {eyebrow && (
          <p id="admin-page-hub" className="text-xs uppercase tracking-wide text-base-content/60">
            {eyebrow}
          </p>
        )}
        <h1 id="admin-page-title" className="text-3xl font-bold flex items-center gap-3">
          {title} {/* Elixir's `:if={@count}`: 0 shows, nil hides. */}
          {count !== undefined && count !== null && (
            <span id="admin-page-count" className="badge badge-neutral">
              {count}
            </span>
          )}
        </h1>
        {description && (
          <p id="admin-page-description" className="text-base-content/70 mt-1">
            {description}
          </p>
        )}
      </div>
      {actions && (
        <div id="admin-page-actions" className="flex flex-wrap items-center gap-2">
          {actions}
        </div>
      )}
    </div>
  );
}

/** The ENV / DB / YAML / Default badge beside a configurable value (`config_source_badge/1`). */
export function ConfigSourceBadge({
  source,
  size = "sm",
}: {
  source: "env" | "database" | "yaml" | "default" | string;
  size?: "sm" | "xs";
}) {
  const t = useT();
  const cls =
    source === "env"
      ? "badge-info"
      : source === "database"
        ? "badge-primary"
        : source === "yaml"
          ? "badge-secondary"
          : "badge-ghost";
  const label =
    source === "env"
      ? "ENV"
      : source === "database"
        ? "DB"
        : source === "yaml"
          ? "YAML"
          : t("Default");
  return <span className={cx("badge", size === "xs" ? "badge-xs" : "badge-sm", cls)}>{label}</span>;
}
