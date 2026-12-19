/**
 * The admin page chrome and list components the plugin pages share, as Elixir's
 * `AdminComponents.admin_page/1` and `AdminListComponents` render them. Pages
 * own their data and events; these own the markup and class strings.
 */
import { useRouter } from "@tanstack/react-router";
import type { AnchorHTMLAttributes, ButtonHTMLAttributes, MouseEvent, ReactNode } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "./HeroIcon";

/** A client-side link to any path; modified clicks keep the browser's behaviour. */
export function AppLink({
  to,
  onClick,
  ...rest
}: { to: string } & Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href">) {
  const router = useRouter();
  const click = (e: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(e);
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    e.preventDefault();
    void router.navigate({ href: to });
  };
  return <a href={to} onClick={click} {...rest} />;
}

type SystemPage =
  "status" | "dashboard" | "settings" | "users" | "api_keys" | "remote_access" | "plugins";

// `MydiaWeb.AdminNav` entries of the System hub, in sidebar order.
// SIMPLIFIED(page:/admin/plugins): Elixir hides Dashboard and Remote Access when `Mydia.Player.enabled?()` is off; the SPA has no flag for it yet, so both always show (as the sidebar's Dashboard link does).
const SYSTEM_PAGES: { key: SystemPage; icon: string; path: string }[] = [
  { key: "status", icon: "server", path: "/admin/status" },
  { key: "dashboard", icon: "chart-bar", path: "/admin/dashboard" },
  { key: "settings", icon: "cog-6-tooth", path: "/admin/settings" },
  { key: "users", icon: "users", path: "/admin/users" },
  { key: "api_keys", icon: "key", path: "/admin/api-keys" },
  { key: "remote_access", icon: "signal", path: "/admin/remote-access" },
  { key: "plugins", icon: "puzzle-piece", path: "/admin/plugins" },
];

/**
 * `admin_page/1` for `AdminNav` page `plugins`: the System hub as the `<h1>`,
 * optional header actions, the hub's pages as lifted tabs from `xl` (a lifted
 * switcher tab below it) and a bordered panel holding the description and body.
 */
export function AdminPage({
  count,
  actions,
  children,
}: {
  /** Item count shown beside the current page's tab. */
  count?: number | null;
  /** Header buttons, right-aligned from the md breakpoint up. */
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const labels: Record<SystemPage, string> = {
    status: t("Status"),
    dashboard: t("Dashboard"),
    settings: t("Settings"),
    users: t("Users"),
    api_keys: t("API Keys"),
    remote_access: t("Remote Access"),
    plugins: t("Plugins"),
  };
  const hub = t("System");
  const pagesLabel = t("%{hub} pages", { hub });
  const page: SystemPage = "plugins";
  const current = SYSTEM_PAGES.find((p) => p.key === page) as (typeof SYSTEM_PAGES)[number];
  const hasCount = count !== undefined && count !== null;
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
        {SYSTEM_PAGES.map((tab) => (
          <AppLink
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.path}
            aria-current={tab.key === page ? "page" : undefined}
            className={["tab gap-1.5 whitespace-nowrap", tab.key === page ? "tab-active" : ""]
              .filter(Boolean)
              .join(" ")}
          >
            <HeroIcon name={tab.icon} className="size-4 hidden 2xl:inline-block" />
            {labels[tab.key]}
            {hasCount && tab.key === page && (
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
            <HeroIcon name={current.icon} className="size-4" />
            {labels[page]}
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
            {SYSTEM_PAGES.map((tab) => (
              <li key={tab.key}>
                <AppLink
                  id={`admin-switcher-${tab.key}`}
                  to={tab.path}
                  aria-current={tab.key === page ? "page" : undefined}
                  className={tab.key === page ? "menu-active" : undefined}
                >
                  <HeroIcon name={tab.icon} className="w-4 h-4 opacity-60" />
                  {labels[tab.key]}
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
          {t("Sandboxed extensions and their capabilities")}
        </p>
        {children}
      </div>
    </>
  );
}

/** `admin_section/1`: a real subsection of an admin page. */
export function AdminSection({
  id,
  title,
  icon,
  count,
  children,
}: {
  id?: string;
  title: string;
  icon: string;
  count?: number | null;
  children: ReactNode;
}) {
  return (
    <section id={id} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2
          id={id ? `${id}-title` : undefined}
          className="text-lg font-semibold flex items-center gap-2"
        >
          <HeroIcon name={icon} className="w-5 h-5 opacity-60" />
          {title}
          {count ? <span className="badge badge-ghost">{count}</span> : null}
        </h2>
      </div>
      {children}
    </section>
  );
}

/** `admin_list/1`: the list container, or the info alert when there is nothing to list. */
export function AdminList({
  id,
  empty,
  isEmpty,
  children,
}: {
  id: string;
  empty: ReactNode;
  isEmpty: boolean;
  children: ReactNode;
}) {
  if (isEmpty) {
    return (
      <div id={`${id}-empty`} className="alert alert-info">
        <HeroIcon name="information-circle" className="w-5 h-5" />
        <span>{empty}</span>
      </div>
    );
  }
  return (
    <div
      id={id}
      className="bg-base-200 rounded-box border border-base-300 divide-y divide-base-300"
    >
      {children}
    </div>
  );
}

/** `admin_row/1`: name and details, then badges, then actions. */
export function AdminRow({
  id,
  className,
  title,
  details,
  badges,
  actions,
}: {
  id: string;
  className?: string;
  title: ReactNode;
  details?: ReactNode;
  badges?: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <div id={id} className={["p-3 sm:p-4", className].filter(Boolean).join(" ")}>
      <div className="flex flex-col sm:flex-row sm:items-center gap-3">
        <div className="flex-1 min-w-0">
          <div className="font-semibold flex items-center gap-2 flex-wrap [overflow-wrap:anywhere]">
            {title}
          </div>
          {details && <div className="mt-2 space-y-1 text-sm">{details}</div>}
        </div>
        {(badges || actions) && (
          <div className="flex flex-wrap items-center gap-2">
            {badges}
            {actions}
          </div>
        )}
      </div>
    </div>
  );
}

/** `row_actions/1`: a join of icon-only buttons, right-aligned on mobile. */
export function RowActions({ children }: { children: ReactNode }) {
  return <div className="join ml-auto sm:ml-2">{children}</div>;
}

type RowActionProps = {
  icon: string;
  title: string;
  disabledReason?: string | null;
  destructive?: boolean;
} & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "title">;

/** `row_action/1`: an icon-only action; a disabled one with a reason sits in a tooltip. */
export function RowAction({
  icon,
  title,
  disabled,
  disabledReason,
  destructive,
  className,
  ...rest
}: RowActionProps) {
  const button = (
    <button
      type="button"
      className={[
        "btn btn-sm btn-ghost join-item disabled:text-base-content/40",
        destructive && !disabled ? "text-error" : "",
        className,
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      aria-label={title}
      disabled={disabled}
      {...rest}
    >
      <HeroIcon name={icon} className="w-4 h-4" />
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

export type TableColumn<T> = { label: string; className?: string; cell: (row: T) => ReactNode };

// Below sm a table row is a card: each cell is a label/value pair drawn from data-label.
const STACKED_CELL = [
  "max-sm:flex max-sm:items-start max-sm:justify-between max-sm:gap-3",
  "max-sm:px-0 max-sm:py-1 max-sm:text-right",
  "max-sm:before:content-[attr(data-label)] max-sm:before:shrink-0",
  "max-sm:before:text-left max-sm:before:text-base-content/60",
  "max-sm:first:block max-sm:first:text-left max-sm:first:before:hidden",
].join(" ");

/** `admin_table/1`: the table variant of the list, with the same empty state and icon-only actions. */
export function AdminTable<T>({
  id,
  rows,
  rowId,
  columns,
  action,
  empty,
}: {
  id: string;
  rows: T[];
  rowId: (row: T) => string;
  columns: TableColumn<T>[];
  action?: (row: T) => ReactNode;
  empty: ReactNode;
}) {
  const t = useT();
  if (rows.length === 0) {
    return (
      <div id={`${id}-empty`} className="alert alert-info">
        <HeroIcon name="information-circle" className="w-5 h-5" />
        <span>{empty}</span>
      </div>
    );
  }
  return (
    <div id={id} className="sm:overflow-x-auto rounded-box border border-base-300 bg-base-100">
      <table className="table table-zebra max-sm:block">
        <thead className="max-sm:hidden">
          <tr>
            {columns.map((col) => (
              <th key={col.label} className={col.className}>
                {col.label}
              </th>
            ))}
            {action && (
              <th>
                <span className="sr-only">{t("Actions")}</span>
              </th>
            )}
          </tr>
        </thead>
        <tbody className="max-sm:block">
          {rows.map((row) => (
            <tr key={rowId(row)} id={rowId(row)} className="max-sm:block max-sm:px-3 max-sm:py-2">
              {columns.map((col) => (
                <td
                  key={col.label}
                  data-label={col.label}
                  className={[STACKED_CELL, col.className].filter(Boolean).join(" ")}
                >
                  <div className="min-w-0 break-words">{col.cell(row)}</div>
                </td>
              ))}
              {action && (
                <td className="text-right max-sm:flex max-sm:justify-end max-sm:px-0 max-sm:py-1">
                  <RowActions>{action(row)}</RowActions>
                </td>
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
