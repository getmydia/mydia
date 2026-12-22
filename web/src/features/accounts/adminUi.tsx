import { type ReactNode, useEffect } from "react";
import { formatDisplay, type TimeDisplay } from "../../app/timeDisplay";
import { getLocale } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { AdminModal } from "./kit";
import { errorMessage } from "./messages";

/** A server error body's message; anything else (a network error) is not shown raw. */
export class ApiFailure extends Error {
  constructor(message: string | undefined, cause: unknown) {
    super(message ?? "", { cause });
  }
}

/** Throws an `ApiFailure` carrying the server's message unless `ok`. */
export function check(ok: boolean, error: unknown): asserts ok {
  if (!ok) {
    throw new ApiFailure(errorMessage(error), error);
  }
}

/** The server's message for a failed call, translated when it is a known one, else `fallback`. */
export function errorText(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? serverText(e.message) : fallback;
}

/**
 * The text for a failed call: a server sentence that is one of `known` (mapped
 * to its translation), else `fallback`.
 */
export function failureText(e: unknown, known: Record<string, string>, fallback: string): string {
  const message = e instanceof ApiFailure ? e.message : "";
  return known[message] ?? fallback;
}

export type Flash = { kind: "info" | "error"; text: string };

export function FlashBanner({ flash }: { flash: Flash | null }) {
  if (!flash) {
    return null;
  }
  return (
    <div
      role={flash.kind === "error" ? "alert" : "status"}
      className={`alert ${flash.kind === "error" ? "alert-error" : "alert-success"}`}
    >
      <span>{flash.text}</span>
    </div>
  );
}

/** A dialog; with an `icon` it is Elixir's `admin_modal/1` ([`AdminModal`]). */
export function Modal({
  id,
  title,
  subtitle,
  icon,
  tone,
  size,
  headerAside,
  onClose,
  children,
}: {
  id: string;
  title: string;
  subtitle?: string;
  icon?: string;
  tone?: "primary" | "error";
  size?: "md" | "lg";
  headerAside?: ReactNode;
  /** Without it the modal can only be closed by its own buttons. */
  onClose?: () => void;
  children: ReactNode;
}) {
  useEffect(() => {
    if (!onClose || icon) {
      return;
    }
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose, icon]);
  if (icon) {
    return (
      <AdminModal {...{ id, title, subtitle, icon, tone, size, headerAside, onClose }}>
        <div className="[&_.modal-action]:sticky [&_.modal-action]:bottom-0 [&_.modal-action]:z-10 [&_.modal-action]:mt-6 [&_.modal-action]:border-t [&_.modal-action]:border-base-300 [&_.modal-action]:bg-base-100 [&_.modal-action]:pt-4">
          {children}
        </div>
      </AdminModal>
    );
  }
  return (
    <div
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={`${id}-title`}
    >
      <div className="modal-box">
        <h3 id={`${id}-title`} className="text-lg font-bold">
          {title}
        </h3>
        {subtitle && <p className="mb-4 text-sm text-base-content/70">{subtitle}</p>}
        <div className={subtitle ? "" : "mt-4"}>{children}</div>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

/** `format(value, :date, display)`; null without a date. */
export function formatDate(iso: string | null | undefined, display: TimeDisplay): string | null {
  return iso ? formatDisplay(iso, "date", display) : null;
}

/** `format(value, :datetime, display)`: a date and time in the user's zone and clock preference. */
export function formatDateTime(
  iso: string | null | undefined,
  prefs: Record<string, unknown>,
): string | null {
  if (!iso) {
    return null;
  }
  const date = new Date(iso);
  const clock = typeof prefs.clock_format === "string" ? prefs.clock_format : "auto";
  const zone = typeof prefs.time_zone === "string" ? prefs.time_zone : "";
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
      ...(clock === "12" || clock === "24" ? { hour12: clock === "12" } : {}),
      ...(zone ? { timeZone: zone } : {}),
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}
