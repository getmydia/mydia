import { useQuery, useQueryClient } from "@tanstack/react-query";
import { meQuery, type User } from "../../app/auth";
import { AppLink } from "../../components/AppLink";
import { HeroIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";
import { useSetupChecklist } from "../onboarding/SetupChecklist";
import { usePreferenceSave } from "../onboarding/usePreferenceSave";
import { installedPluginsQuery, type PluginConfig } from "./api";
import { asStringList, type SuggestedPlugin } from "./presentation";

const dismissedBy = (user: User) => asStringList(user.preferences.dismissed_plugin_suggestions);

/** Whether to suggest `slug`; never when the installed plugins cannot be read. */
function useSuggested(
  user: User,
  slug: SuggestedPlugin,
  wanted: (plugin: PluginConfig | undefined) => boolean,
): boolean {
  const enabled = user.role === "admin" && !dismissedBy(user).includes(slug);
  const plugins = useQuery({ ...installedPluginsQuery, enabled, retry: false });
  return (
    enabled && plugins.isSuccess && wanted(plugins.data.find((plugin) => plugin.slug === slug))
  );
}

function DismissSuggestion({ user, slug }: { user: User; slug: SuggestedPlugin }) {
  const t = useT();
  const queryClient = useQueryClient();
  const save = usePreferenceSave();
  const dismiss = async () => {
    // The whole list is saved, so start from what another tab may have dismissed since.
    const current =
      (await queryClient.fetchQuery({ ...meQuery, staleTime: 0 }).catch(() => null)) ?? user;
    save.mutate({ dismissed_plugin_suggestions: [...new Set([...dismissedBy(current), slug])] });
  };
  return (
    <button
      type="button"
      className="btn btn-ghost btn-sm btn-square"
      aria-label={t("Dismiss")}
      onClick={() => void dismiss()}
    >
      <HeroIcon name="hero-x-mark" className="h-4 w-4" />
    </button>
  );
}

/** Home's card for the Assistant, once onboarding and the setup checklist are out of the way. */
export function AssistantCard({ user }: { user: User }) {
  const t = useT();
  const checklist = useSetupChecklist(user);
  const suggested = useSuggested(user, "assistant", (plugin) => !plugin);
  if (user.preferences.onboarding !== "done" || checklist.state !== "hidden" || !suggested) {
    return null;
  }
  return (
    <div id="suggest-assistant" className="card mb-6 bg-base-100 shadow-sm md:mb-8">
      <div className="card-body flex-col gap-4 sm:flex-row sm:items-center">
        <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-full bg-primary/10">
          <HeroIcon name="hero-sparkles" className="h-6 w-6 text-primary" />
        </div>
        <div className="min-w-0 flex-1">
          <h2 className="font-semibold">{t("Meet the Assistant")}</h2>
          <p className="text-sm text-base-content/60">
            {t("Chat with your library and get picks based on what you watch.")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <AppLink to="/admin/plugins?plugin=assistant" className="btn btn-primary btn-sm">
            {t("See the Assistant")}
          </AppLink>
          <DismissSuggestion user={user} slug="assistant" />
        </div>
      </div>
    </div>
  );
}

/** The requests page's line for Webhook Notifier, until it sends notifications. */
export function WebhookLine({ user }: { user: User }) {
  const t = useT();
  const suggested = useSuggested(
    user,
    "webhook-notifier",
    (plugin) => !plugin?.enabled || plugin.needs_setup,
  );
  if (!suggested) {
    return null;
  }
  return (
    <div
      id="suggest-webhook-notifier"
      className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-box bg-base-200 px-4 py-2 text-sm"
    >
      <HeroIcon name="hero-bell" className="h-5 w-5 shrink-0 text-primary" />
      <span className="flex-1 basis-48">{t("Get notified when someone requests a title")}</span>
      <AppLink to="/admin/plugins?plugin=webhook-notifier" className="link link-primary">
        {t("Set up notifications")}
      </AppLink>
      <DismissSuggestion user={user} slug="webhook-notifier" />
    </div>
  );
}
