/**
 * The admin page markup the accounts and settings pages share, as Elixir's
 * `AdminComponents`, `AdminListComponents` and `AdminModalComponents` render
 * it: the Heroicon mask, the hub header and tab strip, the list and its rows,
 * the icon-only row actions, the ENV badge and the modal shell. Pages own their
 * data and events; these own the markup and class strings.
 */
import { useRouter } from "@tanstack/react-router";
import {
  type AnchorHTMLAttributes,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type InputHTMLAttributes,
  type MouseEvent,
  type ReactNode,
  type SelectHTMLAttributes,
  useEffect,
} from "react";
import type { AdminPageKey as AnyPageKey } from "../../app/adminNav";
import { useHubPages } from "../../app/player";
import { useT } from "../../i18n";
import { HEROICONS } from "./heroIcons.generated";

const SIZING = /(^|\s)(max-)?[a-z0-9]*:?(w|h|size)-/;

/**
 * Elixir's `<.icon name="hero-..." class="...">`: a `<span>` masked by the
 * Heroicon SVG and filled with `currentColor`, as the heroicons Tailwind plugin
 * draws it. `name` takes the `hero-` prefix or not. The plugin's default size
 * (24px; 20px for `-mini`, 16px for `-micro`) applies only when `className`
 * sets no width, height or size.
 */
export function HeroIcon({ name, className }: { name: string; className?: string }) {
  const key = name.startsWith("hero-") ? name.slice(5) : name;
  const icon = HEROICONS[key];
  if (!icon) {
    return null;
  }
  const [size, svg] = icon;
  const mask = `url("data:image/svg+xml;utf8,${encodeURIComponent(svg)}")`;
  const style: CSSProperties = {
    WebkitMask: mask,
    mask,
    maskRepeat: "no-repeat",
    WebkitMaskRepeat: "no-repeat",
    backgroundColor: "currentColor",
    verticalAlign: "middle",
  };
  // An inline display would beat a responsive class such as `hidden 2xl:inline-block`.
  if (!/\bhidden\b/.test(className ?? "")) {
    style.display = "inline-block";
  }
  if (!className || !SIZING.test(className)) {
    style.width = `${size * 0.25}rem`;
    style.height = `${size * 0.25}rem`;
  }
  return <span className={[`hero-${key}`, className].filter(Boolean).join(" ")} style={style} />;
}

/** A client-side link to any path, registered as a route or not; modified clicks keep the browser's behaviour. */
export function AppLink({
  to,
  children,
  ...rest
}: { to: string; children: ReactNode } & Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href">) {
  const router = useRouter();
  const onClick = (e: MouseEvent<HTMLAnchorElement>) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    e.preventDefault();
    void router.navigate({ href: to });
  };
  return (
    <a href={to} onClick={onClick} {...rest}>
      {children}
    </a>
  );
}

type Hub = "configuration" | "administration" | "system";
type NavPage = { key: AnyPageKey; hub: Hub; icon: string; path: string };

/** `MydiaWeb.AdminNav.pages/0`. */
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

export type AdminPageKey = "library_paths" | "settings" | "users" | "api_keys";

/**
 * `AdminComponents.admin_page/1`: the hub as the `<h1>`, optional header
 * actions, the hub's pages as lifted tabs (a switcher tab below `xl`) and a
 * bordered panel holding the page's description and body.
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
  const hub =
    navPage.hub === "configuration"
      ? t("Configuration")
      : navPage.hub === "administration"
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
    remote_access: t("Player Access"),
  };
  const descriptions: Record<string, string> = {
    library_paths: t("Library folders for movies and TV"),
    settings: t("Runtime server settings"),
    users: t("Accounts, roles and sign-in"),
    api_keys: t("Keys for the library API and automation"),
  };
  const navLabel = t("%{hub} pages", { hub });
  const hasCount = count !== null && count !== undefined;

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

      <nav
        id="admin-page-tabs"
        aria-label={navLabel}
        className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
      >
        {tabs.map((tab) => (
          <AppLink
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.path}
            aria-current={tab.key === page ? "page" : undefined}
            className={["tab gap-1.5 whitespace-nowrap", tab.key === page && "tab-active"]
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

      {/* Below xl the current page is one lifted tab that opens the hub's pages. */}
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
            {tabs.map((tab) => (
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
          {descriptions[page]}
        </p>
        {children}
      </div>
    </>
  );
}

/** `AdminListComponents.admin_section/1`: a titled subsection with an optional count badge and header actions. */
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
          {count !== null && count !== undefined && (
            <span className="badge badge-ghost">{count}</span>
          )}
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

export type ConfigSource = "environment_variable" | "database" | "yaml" | "default";

/** `config_source_badge/1`: the ENV / DB / YAML / Default badge beside a configurable value. */
export function ConfigSourceBadge({
  source,
  size = "sm",
}: {
  source: ConfigSource;
  size?: "sm" | "xs";
}) {
  const t = useT();
  const tone =
    source === "environment_variable"
      ? "badge-info"
      : source === "database"
        ? "badge-primary"
        : source === "yaml"
          ? "badge-secondary"
          : "badge-ghost";
  const label =
    source === "environment_variable"
      ? "ENV"
      : source === "database"
        ? "DB"
        : source === "yaml"
          ? "YAML"
          : t("Default");
  return (
    <span className={`badge ${size === "xs" ? "badge-xs" : "badge-sm"} ${tone}`}>{label}</span>
  );
}

/** `AdminListComponents.admin_list/1`: the list container, or the info alert when empty. */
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

/** `AdminListComponents.admin_row/1`: name and descriptor, then badges, then actions. */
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
          {descriptor && <div className="text-xs opacity-60 mt-1 truncate">{descriptor}</div>}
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

/** `row_actions/1`: the row's action strip, a join of `RowAction` buttons. */
export function RowActions({ id, children }: { id?: string; children: ReactNode }) {
  return (
    <div id={id} className="join ml-auto sm:ml-2">
      {children}
    </div>
  );
}

/** `row_action/1`: an icon-only action. */
export function RowAction({
  icon,
  title,
  destructive,
  disabled,
  disabledReason,
  loading,
  ...rest
}: {
  icon: string;
  title: string;
  destructive?: boolean;
  disabled?: boolean;
  disabledReason?: string;
  loading?: boolean;
} & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "title" | "disabled">) {
  const button = (
    <button
      type="button"
      className={[
        "btn btn-sm btn-ghost join-item disabled:text-base-content/40",
        destructive && !(disabled || loading) && "text-error",
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      aria-label={title}
      disabled={disabled || loading}
      {...rest}
    >
      {loading && <span className="loading loading-spinner loading-xs" />}
      {!loading && <HeroIcon name={icon} className="w-4 h-4" />}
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
      <HeroIcon name="lock-closed" className="w-3 h-3" /> ENV
    </span>
  );
}

/** Forms render a plain `modal-action` row; inside an `AdminModal` it stays on screen. */
const STICKY_ACTIONS =
  "[&_.modal-action]:sticky [&_.modal-action]:bottom-0 [&_.modal-action]:mt-6 [&_.modal-action]:border-t [&_.modal-action]:border-base-300 [&_.modal-action]:bg-base-100 [&_.modal-action]:pt-4";

/**
 * `AdminModalComponents.admin_modal/1`: icon tile header, the body, a bordered
 * action row and a dimmed backdrop that closes it.
 */
export function AdminModal({
  id,
  icon,
  title,
  subtitle,
  tone = "primary",
  size = "md",
  headerAside,
  onClose,
  actions,
  children,
}: {
  id: string;
  icon: string;
  title: string;
  subtitle?: string;
  tone?: "primary" | "error";
  /** `lg` for browsers and catalogues. */
  size?: "md" | "lg";
  /** Right side of the header, e.g. an Enabled toggle. */
  headerAside?: ReactNode;
  /** Without it the modal can only be closed by its own buttons (no close button). */
  onClose?: () => void;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  useEffect(() => {
    if (!onClose) {
      return;
    }
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div
      id={id}
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={`${id}-title`}
    >
      <div
        className={`modal-box flex flex-col overflow-hidden max-sm:w-full max-sm:max-w-none max-sm:h-full max-sm:max-h-none max-sm:rounded-none [&_.label]:whitespace-normal ${STICKY_ACTIONS} ${size === "lg" ? "max-w-4xl" : "max-w-2xl"}`}
      >
        <div className="flex items-center justify-between gap-3 mb-5 shrink-0">
          <div className="flex items-center gap-3 min-w-0">
            <div
              className={`w-10 h-10 rounded-xl flex items-center justify-center shrink-0 ${tone === "error" ? "bg-error/20" : "bg-primary/20"}`}
            >
              <HeroIcon
                name={icon}
                className={`w-5 h-5 ${tone === "error" ? "text-error" : "text-primary"}`}
              />
            </div>
            <div className="min-w-0">
              <h3 id={`${id}-title`} className="font-bold text-lg">
                {title}
              </h3>
              {subtitle && <p className="text-sm text-base-content/60">{subtitle}</p>}
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {headerAside}
            {onClose && (
              <button
                id={`${id}-close`}
                type="button"
                className="btn btn-sm btn-circle btn-ghost"
                aria-label={t("Close")}
                onClick={onClose}
              >
                <HeroIcon name="x-mark" className="w-5 h-5" />
              </button>
            )}
          </div>
        </div>
        <div id={`${id}-body`} className="flex-1 min-h-0 overflow-y-auto px-1 -mx-1">
          {children}
        </div>
        {actions && <AdminModalActions>{actions}</AdminModalActions>}
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

/** `admin_modal_actions/1`: the bordered, sticky button row at the bottom of an `AdminModal`. */
export function AdminModalActions({ children }: { children: ReactNode }) {
  return (
    <div className="modal-action mt-6 pt-4 border-t border-base-300 sticky bottom-0 bg-base-100">
      {children}
    </div>
  );
}

const LABEL = "label mb-1 text-sm font-medium text-base-content/80 whitespace-normal";
const INPUT = "w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
const SELECT = "w-full select bg-base-200/50 transition-colors duration-150 focus:bg-base-100";

/** CoreComponents `.input/1` for text-like types: a `fieldset` holding a label that wraps the input. */
export function Field({
  label,
  error,
  hint,
  containerClass = "fieldset mb-2",
  className,
  ...rest
}: {
  label?: string;
  error?: string | null;
  hint?: string;
  containerClass?: string;
  className?: string;
} & Omit<InputHTMLAttributes<HTMLInputElement>, "className">) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL}>{label}</span>}
        <input
          className={[className ?? INPUT, error && "input-error"].filter(Boolean).join(" ")}
          {...rest}
        />
      </label>
      {hint && !error && <p className="mt-1.5 text-xs text-base-content/50">{hint}</p>}
      {error && <FieldError>{error}</FieldError>}
    </div>
  );
}

/** CoreComponents `.input/1` with `type="select"`. */
export function SelectField({
  label,
  error,
  prompt,
  containerClass = "fieldset mb-2",
  className,
  options,
  children,
  ...rest
}: {
  label?: string;
  error?: string | null;
  prompt?: string;
  containerClass?: string;
  className?: string;
  options?: readonly (readonly [string, string])[];
} & Omit<SelectHTMLAttributes<HTMLSelectElement>, "className">) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL}>{label}</span>}
        <select
          className={[className ?? SELECT, error && "select-error"].filter(Boolean).join(" ")}
          {...rest}
        >
          {prompt !== undefined && <option value="">{prompt}</option>}
          {options?.map(([text, value]) => (
            <option key={value} value={value}>
              {text}
            </option>
          ))}
          {children}
        </select>
      </label>
      {error && <FieldError>{error}</FieldError>}
    </div>
  );
}

/** CoreComponents' form error line. */
export function FieldError({ children }: { children: ReactNode }) {
  return (
    <p className="mt-1.5 flex gap-2 items-center text-sm text-error">
      <HeroIcon name="exclamation-circle" className="size-5" />
      {children}
    </p>
  );
}

const STACKED_CELL = [
  "max-sm:flex max-sm:items-start max-sm:justify-between max-sm:gap-3",
  "max-sm:px-0 max-sm:py-1 max-sm:text-right",
  "max-sm:before:content-[attr(data-label)] max-sm:before:shrink-0",
  "max-sm:before:text-left max-sm:before:text-base-content/60",
  "max-sm:first:block max-sm:first:text-left max-sm:first:before:hidden",
].join(" ");

/**
 * `admin_table/1`: the table variant of `AdminList`. Below `sm` a row is a card
 * whose cells are label/value pairs drawn from `data-label`; the first cell is
 * the card's title with no label.
 */
export function AdminTable<Row>({
  id,
  rows,
  rowId,
  columns,
  action,
  empty,
}: {
  id: string;
  rows: readonly Row[];
  rowId?: (row: Row) => string;
  columns: readonly { label: string; className?: string; cell: (row: Row) => ReactNode }[];
  action?: (row: Row) => ReactNode;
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
          {rows.map((row, i) => (
            <tr
              key={rowId?.(row) ?? i}
              id={rowId?.(row)}
              className="max-sm:block max-sm:px-3 max-sm:py-2"
            >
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

/** `MydiaWeb.SegmentedControl`: a join of buttons, one `aria-pressed`. */
export function Segmented({
  id,
  label,
  value,
  options,
  onChange,
}: {
  id: string;
  label: string;
  value: string;
  options: { value: string; label: string; icon?: string }[];
  onChange: (value: string) => void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div
      id={id}
      className="join join-vertical w-full sm:join-horizontal sm:w-auto"
      role="group"
      aria-label={label}
    >
      {options.map((o) => {
        const selected = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            className={`btn join-item gap-1.5 ${selected ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300"}`}
            aria-pressed={selected}
            onClick={() => onChange(o.value)}
          >
            {o.icon && <HeroIcon name={o.icon} className="w-4 h-4" />}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/** `radius_picker/1`: each preset's `--radius-box` drawn as a corner glyph. */
