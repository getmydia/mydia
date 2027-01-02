import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import type { User } from "../../app/auth";
import { useT } from "../../i18n";
import type { Prefs } from "./savePrefs";

export type StepNav = {
  /** Zero-based position among `total` steps. */
  index: number;
  total: number;
  /** Absent on the first step. */
  back?: () => void;
  /** Goes to the next step; on the last one, finishes. */
  next: () => void;
  /** Marks onboarding done and leaves. */
  finish: (to?: "/" | "/player") => Promise<void>;
  /** Rejects when the server does not take it. */
  savePrefs: (delta: Prefs) => Promise<void>;
};

export type StepProps = { nav: StepNav; user: User };

/** One step's card: its question, its content, and Back, Skip and Continue. The quality guide uses it too. */
export function StepFrame({
  nav,
  title,
  intro,
  onContinue,
  continueLabel,
  skippable = true,
  busy: saving = false,
  children,
}: {
  nav: StepNav;
  title: string;
  intro?: string;
  /** Saves the step. `false` stays without a message; a rejection stays with one. */
  onContinue?: () => Promise<boolean>;
  /** Instead of Continue, or Finish on the last step. */
  continueLabel?: string;
  skippable?: boolean;
  /** Something is being saved that leaving the step could overtake. */
  busy?: boolean;
  children: ReactNode;
}) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const last = nav.index === nav.total - 1;

  // Each step is a new page to a screen reader: start reading at its title.
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);

  // A save can outlast the step: once the person has gone elsewhere, it must not move them.
  const open = useRef(false);
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setFailed(false);
    try {
      if ((await onContinue?.()) !== false && open.current) {
        nav.next();
      }
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={submit} className="card bg-base-100 shadow-xl" noValidate>
      <div className="card-body gap-6 p-5 sm:p-8">
        <div>
          <h1 ref={heading} tabIndex={-1} className="text-2xl font-bold outline-none sm:text-3xl">
            {title}
          </h1>
          {intro && <p className="mt-2 text-base-content/70">{intro}</p>}
        </div>

        {children}

        {failed && (
          <div role="alert" className="alert alert-error">
            <span>{t("Could not save. Please try again.")}</span>
          </div>
        )}

        <div className="flex items-center gap-2">
          {nav.back && (
            <button type="button" className="btn btn-ghost" disabled={saving} onClick={nav.back}>
              {t("Back")}
            </button>
          )}
          <div className="ml-auto flex items-center gap-2">
            {!last && skippable && (
              <button type="button" className="btn btn-ghost" disabled={saving} onClick={nav.next}>
                {t("Skip")}
              </button>
            )}
            <button type="submit" className="btn btn-primary" disabled={busy || saving}>
              {continueLabel ?? (last ? t("Finish") : t("Continue"))}
            </button>
          </div>
        </div>
      </div>
    </form>
  );
}
