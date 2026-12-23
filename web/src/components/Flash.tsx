import { useCallback, useEffect, useRef, useSyncExternalStore } from "react";
import { useT } from "../i18n";
import { HeroIcon } from "./HeroIcon";

/**
 * Flash toasts (Elixir `FlashComponents.flash/1` in `Layouts.flash_group/1`).
 * Call `flash("info" | "error", message)` from anywhere; the shell's
 * `FlashGroup` shows one toast per kind, newest message winning as Phoenix's
 * flash map does. A toast clears itself after 5 s (errors 10 s) or on click.
 */
export type FlashKind = "info" | "error";

type Entry = { kind: FlashKind; message: string; title?: string; seq: number };

let entries: Entry[] = [];
let seq = 0;
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) {
    l();
  }
};

export function flash(kind: FlashKind, message: string, title?: string) {
  entries = [...entries.filter((e) => e.kind !== kind), { kind, message, title, seq: ++seq }];
  emit();
}

/** What a page or a mutation reports once it is done. */
export type Flash = { kind: FlashKind; text: string };

/**
 * Shows `message` as the only toast: the outcome of a retry replaces what the
 * attempt before it said, whatever their kinds.
 */
export function showFlash(message: Flash) {
  entries = [];
  flash(message.kind, message.text);
}

/** `showFlash` for a component that also takes its message back: null removes its own toast, never another's. */
export function useFlash(): (message: Flash | null) => void {
  const own = useRef(0);
  return useCallback((message) => {
    if (message) {
      showFlash(message);
      own.current = seq;
    } else {
      entries = entries.filter((e) => e.seq !== own.current);
      emit();
    }
  }, []);
}

/** Takes every toast down. */
export function clearFlashes() {
  entries = [];
  emit();
}

export function clearFlash(kind: FlashKind) {
  entries = entries.filter((e) => e.kind !== kind);
  emit();
}

function useEntries(): Entry[] {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => entries,
  );
}

const DISMISS_AFTER: Record<FlashKind, number> = { info: 5_000, error: 10_000 };

function Toast({ entry }: { entry: Entry }) {
  const t = useT();
  // biome-ignore lint/correctness/useExhaustiveDependencies: a repeated flash (new seq) restarts the dismiss timer
  useEffect(() => {
    const timer = setTimeout(() => clearFlash(entry.kind), DISMISS_AFTER[entry.kind]);
    return () => clearTimeout(timer);
  }, [entry.kind, entry.seq]);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity)
    <div
      id={`flash-${entry.kind}`}
      role="alert"
      className="pointer-events-auto"
      onClick={() => clearFlash(entry.kind)}
    >
      <div
        className={[
          "alert w-80 sm:w-96 max-w-80 sm:max-w-96 text-wrap",
          entry.kind === "info" ? "alert-info" : "alert-error",
        ].join(" ")}
      >
        <HeroIcon
          name={entry.kind === "info" ? "hero-information-circle" : "hero-exclamation-circle"}
          className="size-5 shrink-0"
        />
        <div>
          {entry.title && <p className="font-semibold">{entry.title}</p>}
          <p>{entry.message}</p>
        </div>
        <div className="flex-1" />
        <button type="button" className="group self-start cursor-pointer" aria-label={t("close")}>
          <HeroIcon name="hero-x-mark" className="size-5 opacity-40 group-hover:opacity-70" />
        </button>
      </div>
    </div>
  );
}

/**
 * The single flash container. `z-[1000]` clears daisyUI's `.modal` (999) so a
 * toast raised from a dialog stays clickable; `pointer-events-none` keeps the
 * empty container from eating clicks on the header beneath it.
 */
export function FlashGroup({ id = "flash-group" }: { id?: string }) {
  const all = useEntries();
  const info = all.find((e) => e.kind === "info");
  const error = all.find((e) => e.kind === "error");
  return (
    <div
      id={id}
      aria-live="polite"
      className="toast toast-top toast-end z-[1000] pointer-events-none"
    >
      {info && <Toast key={info.seq} entry={info} />}
      {error && <Toast key={error.seq} entry={error} />}
    </div>
  );
}
