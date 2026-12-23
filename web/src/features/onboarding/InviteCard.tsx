import type { User } from "../../app/auth";
import { AppLink } from "../../components/AppLink";
import { HeroIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";
import { usePreferenceSave } from "./usePreferenceSave";

/** An account from before onboarding existed has no `onboarding` preference at all. */
export const showsInvite = (user: User) => user.preferences.onboarding === undefined;

/** Home's invitation to the flow for accounts that predate it. */
export function InviteCard({ user }: { user: User }) {
  const t = useT();
  const save = usePreferenceSave();
  if (!showsInvite(user)) {
    return null;
  }
  return (
    <div id="onboarding-invite" className="card mb-6 bg-base-100 shadow-sm md:mb-8">
      <div className="card-body flex-col gap-4 sm:flex-row sm:items-center">
        <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-full bg-primary/10">
          <HeroIcon name="hero-sparkles" className="h-6 w-6 text-primary" />
        </div>
        <div className="min-w-0 flex-1">
          <h2 className="font-semibold">{t("Take a quick tour")}</h2>
          <p className="text-sm text-base-content/60">
            {t("Choose a theme, make Home yours and connect a player. It takes a minute.")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <AppLink to="/welcome" className="btn btn-primary btn-sm">
            {t("Take the tour")}
          </AppLink>
          <button
            type="button"
            className="btn btn-ghost btn-sm btn-square"
            aria-label={t("Dismiss")}
            onClick={() => save.mutate({ onboarding: "done" })}
          >
            <HeroIcon name="hero-x-mark" className="h-4 w-4" />
          </button>
        </div>
      </div>
    </div>
  );
}
