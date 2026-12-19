/**
 * The admin page body components every small admin page shares, as Elixir's
 * `AdminListComponents`, `AdminModalComponents` and `AdminComponents` render
 * them: the standalone header, sections, the list and its rows, the icon-only
 * row actions, the ENV badge and the modal shell. Pages own their data and
 * events; these own the markup and class strings.
 */
import { useRouter } from "@tanstack/react-router";
import {
  type AnchorHTMLAttributes,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type MouseEvent,
  type ReactNode,
  type SelectHTMLAttributes,
  type TextareaHTMLAttributes,
  useEffect,
} from "react";
import { useT } from "../../i18n";
import { Hero, type HeroName } from "./Hero";

/** A client-side link to any path, registered as a route or not; modified clicks keep the browser's behaviour. */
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

/** `admin_header/1`: a standalone page header (Import Lists). */
export function AdminHeader({
  title,
  description,
  count,
  actions,
}: {
  title: string;
  description?: string;
  count?: number | null;
  actions?: ReactNode;
}) {
  return (
    <div
      id="admin-page-header"
      className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6"
    >
      <div>
        <h1 id="admin-page-title" className="text-3xl font-bold flex items-center gap-3">
          {title}
          {count != null && (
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
  icon: HeroName;
  count?: number | null;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section id={id} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={id && `${id}-title`} className="text-lg font-semibold flex items-center gap-2">
          <Hero name={icon} className="w-5 h-5 opacity-60" />
          {title}
          {count != null && <span className="badge badge-ghost">{count}</span>}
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

/** `admin_list/1`: the list container, or the info alert when there is nothing to list. */
export function AdminList<T>({
  id,
  items,
  row,
  empty,
}: {
  id: string;
  items: readonly T[];
  row: (item: T) => ReactNode;
  empty: ReactNode;
}) {
  if (items.length === 0) {
    return (
      <div id={`${id}-empty`} className="alert alert-info">
        <Hero name="information-circle" className="w-5 h-5" />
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
  className?: string | false | null;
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

type RowActionProps = {
  icon: HeroName;
  /** Tooltip and accessible name. */
  title: string;
  disabled?: boolean;
  /** Tooltip explaining why it is disabled. */
  disabledReason?: string | false | null;
  destructive?: boolean;
  /** A spinner in place of the icon, disabled. */
  loading?: boolean;
} & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "title" | "disabled" | "className" | "type">;

/** `row_action/1`: an icon-only action; a disabled one with a reason sits in a tooltip wrapper. */
export function RowAction({
  icon,
  title,
  disabled,
  disabledReason,
  destructive,
  loading,
  ...rest
}: RowActionProps) {
  const off = Boolean(disabled || loading);
  const button = (
    <button
      type="button"
      className={[
        "btn btn-sm btn-ghost join-item disabled:text-base-content/40",
        destructive && !off ? "text-error" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      aria-label={title}
      disabled={off}
      {...rest}
    >
      {loading ? (
        <span className="loading loading-spinner loading-xs" />
      ) : (
        <Hero name={icon} className="w-4 h-4" />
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

/** A link styled as a `RowAction` (the request row's "View in Library"). */
export function RowActionLink({ to, icon, title }: { to: string; icon: HeroName; title: string }) {
  return (
    <AppLink to={to} className="btn btn-sm btn-ghost join-item" title={title} aria-label={title}>
      <Hero name={icon} className="w-4 h-4" />
    </AppLink>
  );
}

/** `env_read_only_reason/0`. */
export function useEnvReadOnlyReason(): string {
  return useT()("Configured via environment variables (read-only)");
}

/** `env_lock_badge/1`: marks a row that comes from env or YAML and cannot be edited here. */
export function EnvLockBadge({ tip }: { tip?: string }) {
  const reason = useEnvReadOnlyReason();
  return (
    <span className="badge badge-primary badge-xs tooltip gap-1" data-tip={tip ?? reason}>
      <Hero name="lock-closed" className="w-3 h-3" /> ENV
    </span>
  );
}

/** `config_source_badge/1`: the ENV / DB / YAML / Default badge beside a configurable value. */
export function ConfigSourceBadge({
  source,
  size = "sm",
}: {
  source: "env" | "database" | "yaml" | "default";
  size?: "sm" | "xs";
}) {
  const t = useT();
  const tone = {
    env: "badge-info",
    database: "badge-primary",
    yaml: "badge-secondary",
    default: "badge-ghost",
  }[source];
  const label = { env: "ENV", database: "DB", yaml: "YAML", default: t("Default") }[source];
  return (
    <span className={`badge ${size === "xs" ? "badge-xs" : "badge-sm"} ${tone}`}>{label}</span>
  );
}

/** `admin_modal/1`: the one modal shell every admin page uses. */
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
  icon: HeroName;
  title: string;
  subtitle?: string;
  /** Without it the modal has no close button and a stray click does not dismiss it. */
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
  const tile = tone === "error" ? "bg-error/20" : "bg-primary/20";
  const iconTone = tone === "error" ? "text-error" : "text-primary";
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
              className={`w-10 h-10 rounded-xl flex items-center justify-center shrink-0 ${tile}`}
            >
              <Hero name={icon} className={`w-5 h-5 ${iconTone}`} />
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
                <Hero name="x-mark" className="w-5 h-5" />
              </button>
            )}
          </div>
        </div>
        <div id={`${id}-body`} className="flex-1 min-h-0 overflow-y-auto px-1 -mx-1">
          {children}
        </div>
        {actions && <AdminModalActions>{actions}</AdminModalActions>}
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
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

/** `segmented_control/1`: a join of toggle buttons. */
export function SegmentedControl<V extends string>({
  id,
  value,
  label,
  options,
  onChange,
}: {
  id?: string;
  value: V;
  label: string;
  options: readonly { value: V; label: string }[];
  onChange: (value: V) => void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div className="join" id={id} role="group" aria-label={label}>
      {options.map((option) => {
        const selected = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            className={[
              "btn join-item btn-sm gap-1.5",
              selected ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300",
            ].join(" ")}
            aria-pressed={selected}
            onClick={() => onChange(option.value)}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}

const INPUT_CLASS = "w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
const SELECT_CLASS =
  "w-full select bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
const TEXTAREA_CLASS =
  "w-full textarea bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
const LABEL_CLASS = "label mb-1 text-sm font-medium text-base-content/80 whitespace-normal";

function FieldErrors({ errors }: { errors?: readonly string[] }) {
  return (
    <>
      {errors?.map((msg) => (
        <p key={msg} className="mt-1.5 flex gap-2 items-center text-sm text-error">
          <Hero name="exclamation-circle" className="size-5" />
          {msg}
        </p>
      ))}
    </>
  );
}

type CommonField = {
  label?: string;
  errors?: readonly string[];
  hint?: string;
  containerClass?: string;
};

/** Core components' `input/1` for text, number, password, url and the like. */
export function FormInput({
  label,
  errors,
  hint,
  containerClass = "fieldset mb-2",
  className,
  ...rest
}: CommonField & InputHTMLAttributes<HTMLInputElement>) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL_CLASS}>{label}</span>}
        <input
          className={[className ?? INPUT_CLASS, errors?.length ? "input-error" : ""]
            .filter(Boolean)
            .join(" ")}
          {...rest}
        />
      </label>
      {hint && !errors?.length && <p className="mt-1.5 text-xs text-base-content/50">{hint}</p>}
      <FieldErrors errors={errors} />
    </div>
  );
}

/** Core components' `input/1` with `type="select"`. */
export function FormSelect({
  label,
  errors,
  hint,
  containerClass = "fieldset mb-2",
  className,
  children,
  ...rest
}: CommonField & SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL_CLASS}>{label}</span>}
        <select
          className={[className ?? SELECT_CLASS, errors?.length ? "select-error" : ""]
            .filter(Boolean)
            .join(" ")}
          {...rest}
        >
          {children}
        </select>
      </label>
      {hint && !errors?.length && <p className="mt-1.5 text-xs text-base-content/50">{hint}</p>}
      <FieldErrors errors={errors} />
    </div>
  );
}

/** Core components' `input/1` with `type="textarea"`. */
export function FormTextarea({
  label,
  errors,
  hint,
  containerClass = "fieldset mb-2",
  className,
  ...rest
}: CommonField & TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return (
    <div className={containerClass}>
      <label>
        {label && <span className={LABEL_CLASS}>{label}</span>}
        <textarea
          className={[className ?? TEXTAREA_CLASS, errors?.length ? "textarea-error" : ""]
            .filter(Boolean)
            .join(" ")}
          {...rest}
        />
      </label>
      {hint && !errors?.length && <p className="mt-1.5 text-xs text-base-content/50">{hint}</p>}
      <FieldErrors errors={errors} />
    </div>
  );
}

/** Core components' `modal/1`: the native-`<dialog>` modal the user-facing pages use. */
export function Dialog({
  id,
  title,
  onCancel,
  actions,
  children,
  boxClass,
}: {
  id: string;
  title?: ReactNode;
  onCancel?: () => void;
  actions?: ReactNode;
  children: ReactNode;
  boxClass?: string;
}) {
  const t = useT();
  useEffect(() => {
    if (!onCancel) {
      return;
    }
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onCancel();
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onCancel]);
  return (
    <dialog
      id={id}
      open
      aria-modal="true"
      aria-labelledby={title ? `${id}-title` : undefined}
      className="modal pt-[calc(0.75rem+env(safe-area-inset-top,0px))] pb-[calc(0.75rem+env(safe-area-inset-bottom,0px))] px-3 sm:px-4"
    >
      <div
        className={[
          "modal-box relative w-full flex flex-col overflow-hidden p-4 sm:p-6 max-h-[calc(100dvh-1.5rem-env(safe-area-inset-top,0px)-env(safe-area-inset-bottom,0px))] sm:max-h-[calc(100dvh-3rem)]",
          boxClass,
        ]
          .filter(Boolean)
          .join(" ")}
      >
        {title && (
          <h3 id={`${id}-title`} className="font-bold text-lg mb-3 pr-10 shrink-0">
            {title}
          </h3>
        )}
        <div className="py-2 flex-1 min-h-0 overflow-y-auto px-1 -mx-1">{children}</div>
        {actions && (
          <div className="modal-action mt-4 pt-3 border-t border-base-300 shrink-0">{actions}</div>
        )}
        {onCancel && (
          <button
            type="button"
            className="btn btn-sm btn-circle btn-ghost absolute right-2 top-2"
            aria-label={t("Close")}
            onClick={onCancel}
          >
            <Hero name="x-mark" className="w-5 h-5" />
          </button>
        )}
      </div>
      <div className="modal-backdrop">
        {onCancel && (
          <button type="button" onClick={onCancel}>
            {t("close")}
          </button>
        )}
      </div>
    </dialog>
  );
}
