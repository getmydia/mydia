import { type ReactNode, useEffect } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "./heroIcons";

/** `MydiaWeb.AdminListComponents.admin_list/1`: the list container, or the info alert when empty. */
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
      {items.map((item) => row(item))}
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

/** `row_actions/1`: a join of `RowAction` buttons, right-aligned on mobile. */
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
        destructive && !(disabled || loading) && "text-error",
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      aria-label={title}
      disabled={disabled || loading}
      onClick={onClick}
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

/** `env_lock_badge/1`: marks a row that comes from the environment and cannot be edited here. */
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

/** `MydiaWeb.AdminModalComponents.admin_modal_actions/1`. */
export function AdminModalActions({ children }: { children: ReactNode }) {
  return (
    <div className="modal-action mt-6 pt-4 border-t border-base-300 sticky bottom-0 bg-base-100">
      {children}
    </div>
  );
}

/** `admin_modal/1`: icon tile header, the body, a bordered action row and a dimmed backdrop that closes it. */
export function AdminModal({
  id,
  icon,
  title,
  subtitle,
  onClose,
  tone = "primary",
  size = "md",
  headerAside,
  actions,
  children,
}: {
  id: string;
  icon: string;
  title: string;
  subtitle?: string;
  /** Without it the modal can only be closed by its own buttons. */
  onClose?: () => void;
  tone?: "primary" | "error";
  size?: "md" | "lg";
  headerAside?: ReactNode;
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
        className={[
          "modal-box flex flex-col overflow-hidden",
          "max-sm:w-full max-sm:max-w-none max-sm:h-full max-sm:max-h-none max-sm:rounded-none",
          "[&_.label]:whitespace-normal",
          size === "lg" ? "max-w-4xl" : "max-w-2xl",
        ].join(" ")}
      >
        <div className="flex items-center justify-between gap-3 mb-5 shrink-0">
          <div className="flex items-center gap-3 min-w-0">
            <div
              className={[
                "w-10 h-10 rounded-xl flex items-center justify-center shrink-0",
                tone === "error" ? "bg-error/20" : "bg-primary/20",
              ].join(" ")}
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

/** One column of `admin_table/1`. */
export type TableCol<T> = {
  label: string;
  className?: string;
  render: (row: T) => ReactNode;
};

const STACKED_CELL = [
  "max-sm:flex max-sm:items-start max-sm:justify-between max-sm:gap-3",
  "max-sm:px-0 max-sm:py-1 max-sm:text-right",
  "max-sm:before:content-[attr(data-label)] max-sm:before:shrink-0",
  "max-sm:before:text-left max-sm:before:text-base-content/60",
  "max-sm:first:block max-sm:first:text-left max-sm:first:before:hidden",
].join(" ");

/** `admin_table/1`: the table variant of `AdminList`; below `sm` each row is a card. */
export function AdminTable<T>({
  id,
  rows,
  rowId,
  cols,
  action,
  empty,
}: {
  id: string;
  rows: readonly T[];
  rowId?: (row: T) => string;
  cols: readonly TableCol<T>[];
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
            {cols.map((col) => (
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
          {rows.map((row, index) => (
            <tr
              key={rowId ? rowId(row) : index}
              id={rowId?.(row)}
              className="max-sm:block max-sm:px-3 max-sm:py-2"
            >
              {cols.map((col) => (
                <td
                  key={col.label}
                  data-label={col.label}
                  className={[STACKED_CELL, col.className].filter(Boolean).join(" ")}
                >
                  <div className="min-w-0 break-words">{col.render(row)}</div>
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
