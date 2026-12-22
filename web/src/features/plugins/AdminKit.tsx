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
