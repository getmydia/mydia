import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { type ComponentType, useEffect, useState } from "react";
import { type User, useMe } from "../../app/auth";
import { useLiveEvents } from "../../app/events";
import { shellFlagsQuery } from "../../app/navData";
import { Wordmark } from "../../components/Wordmark";
import { useT } from "../../i18n";
import { guideQuery } from "../quality/guide";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { HomeStep } from "./HomeStep";
import { LibraryStep } from "./LibraryStep";
import { LookStep } from "./LookStep";
import { PlayerStep } from "./PlayerStep";
import { QualityStep } from "./QualityStep";
import type { StepNav, StepProps } from "./StepFrame";
import { savePrefs } from "./savePrefs";
import { leaveForSession } from "./session";
import { openStep, type StepId, stepsFor } from "./steps";

const STEPS: Record<StepId, ComponentType<StepProps>> = {
  look: LookStep,
  library: LibraryStep,
  quality: QualityStep,
  home: HomeStep,
  player: PlayerStep,
};

/**
 * This person's steps, once what they depend on has answered. Decided once:
 * adding a library, or answering the quality guide,
 * would otherwise remove the step that is doing it.
 */
function useSteps(user: User | null | undefined): StepId[] | null {
  const admin = user?.role === "admin";
  const flags = useQuery({ ...shellFlagsQuery, retry: false });
  const libraries = useQuery({ ...libraryPathsQuery, retry: false, enabled: admin });
  const quality = useQuery({ ...guideQuery, retry: false, enabled: admin });
  const [steps, setSteps] = useState<StepId[] | null>(null);
  const answered = !flags.isPending && (!admin || !(libraries.isPending || quality.isPending));
  useEffect(() => {
    if (user && answered) {
      setSteps(
        (current) =>
          current ??
          stepsFor({
            role: user.role,
            libraryCount: libraries.data?.length ?? null,
            qualityAnswered: quality.data ? quality.data.answers !== null : null,
            playerEnabled: flags.data?.player_enabled ?? null,
          }),
      );
    }
  }, [user, answered, libraries.data, quality.data, flags.data]);
  return steps;
}

/** Onboarding: one step at a time, full screen, with the step in the address. */
export function WelcomePage() {
  const t = useT();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const me = useMe();
  const user = me.data;
  const steps = useSteps(user);
  const { step: wanted } = useSearch({ strict: false }) as { step?: string };
  // The live-update stream belongs to `Shell`, which this page is outside of;
  // without it a paired device would go unnoticed.
  useLiveEvents();

  // The session ended meanwhile.
  const signedOut = me.isSuccess && user === null;
  useEffect(() => {
    if (signedOut) {
      void navigate({ to: "/auth/login", search: { next: "/welcome" } });
    }
  }, [signedOut, navigate]);

  if (!user || !steps) {
    return (
      <div className="flex min-h-dvh items-center justify-center bg-base-200">
        <span className="loading loading-spinner loading-lg text-primary/50" />
      </div>
    );
  }

  const step = openStep(steps, wanted);
  const index = steps.indexOf(step);
  const goTo = (to: StepId | undefined) => to && void navigate({ href: `/welcome?step=${to}` });
  const finish: StepNav["finish"] = async (to = "/") => {
    leaveForSession(queryClient, user.id);
    try {
      await savePrefs(queryClient, { onboarding: "done" });
    } catch {
      // They reach Home all the same; the flow returns with the next page load.
    }
    if (to === "/player") {
      window.location.assign(to); // the Flutter app, not a route of this one
    } else {
      await navigate({ to });
    }
  };
  const nav: StepNav = {
    index,
    total: steps.length,
    back: index > 0 ? () => goTo(steps[index - 1]) : undefined,
    next: () => (index < steps.length - 1 ? goTo(steps[index + 1]) : void finish()),
    finish,
    savePrefs: (delta) => savePrefs(queryClient, delta),
  };
  const Step = STEPS[step];
  const progress = t("Step %{n} of %{total}", { n: index + 1, total: steps.length });

  return (
    <div className="min-h-dvh bg-base-200 px-4 py-6 sm:py-10">
      <div className="mx-auto w-full max-w-[800px]">
        <header className="mb-6">
          <div className="flex items-center justify-between gap-4">
            <Wordmark className="h-10 w-auto" />
            <span className="sr-only">Mydia</span>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => void finish()}>
              {t("Skip setup")}
            </button>
          </div>
          <div className="mt-4 flex items-center gap-3">
            <progress
              className="progress progress-primary h-1.5 flex-1"
              value={index + 1}
              max={steps.length}
              aria-label={progress}
            />
            <span className="shrink-0 text-xs text-base-content/60">{progress}</span>
          </div>
        </header>
        <main>
          <Step key={step} nav={nav} user={user} />
        </main>
      </div>
    </div>
  );
}
