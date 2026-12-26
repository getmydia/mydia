import { type UseQueryResult, useQuery } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { User } from "../../app/auth";
import { AppLink } from "../../components/AppLink";
import { HeroIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";
import { clientsQuery, indexersQuery, trackersQuery } from "../library/homeQueries";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { usePreferenceSave } from "./usePreferenceSave";

const accountsQuery = {
  queryKey: ["onboarding", "accounts"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/accounts/users");
    if (error || !data) {
      throw new Error("could not load the users", { cause: error });
    }
    return data.length;
  },
};

/** `null`: it could not be read. */
type Done = boolean | null;

type ChecklistItem = { id: string; label: string; to: string; done: Done };

/** Whether Home shows the checklist, which other Home cards wait for. */
export function useSetupChecklist(user: User): {
  state: "loading" | "showing" | "hidden";
  items: ChecklistItem[];
} {
  const t = useT();
  const { onboarding, setup_checklist_dismissed: dismissed } = user.preferences;
  const enabled = user.role === "admin" && onboarding === "done" && dismissed !== true;
  const libraries = useQuery({ ...libraryPathsQuery, retry: false, enabled });
  const clients = useQuery({ ...clientsQuery, enabled });
  const indexers = useQuery({ ...indexersQuery, enabled });
  const trackers = useQuery({ ...trackersQuery, enabled });
  const accounts = useQuery({ ...accountsQuery, retry: false, enabled });

  if (!enabled) {
    return { state: "hidden", items: [] };
  }
  if ([libraries, clients, indexers, trackers, accounts].some((q) => q.isPending)) {
    return { state: "loading", items: [] };
  }

  const read = <T,>(query: UseQueryResult<T>, done: (data: T) => boolean): Done =>
    query.data === undefined ? null : done(query.data);
  const indexer = read(indexers, (list) => list.some((i) => i.enabled));
  const tracker = read(trackers, (health) => (health?.enabled ?? 0) > 0);

  const items: ChecklistItem[] = [
    {
      id: "setup-library",
      label: t("Add a library"),
      to: "/admin/library-paths",
      done: read(libraries, (list) => list.length > 0),
    },
    {
      id: "setup-client",
      label: t("Connect a download client"),
      to: "/admin/clients",
      done: read(clients, (list) => list.some((c) => c.enabled)),
    },
    {
      id: "setup-indexer",
      label: t("Add an indexer"),
      to: "/admin/indexers",
      // Either source is enough; unknown only when neither says yes and one is unread.
      done: indexer || tracker || (indexer === null || tracker === null ? null : false),
    },
    {
      id: "setup-user",
      label: t("Add someone"),
      to: "/admin/users",
      done: read(accounts, (count) => count > 1),
    },
  ];
  return { state: items.every((i) => i.done) ? "hidden" : "showing", items };
}

/** Home's list of what an admin still has to set up, from the state the admin pages show. */
export function SetupChecklist({ user }: { user: User }) {
  const t = useT();
  const save = usePreferenceSave();
  const { state, items } = useSetupChecklist(user);
  if (state !== "showing") {
    return null;
  }

  return (
    <div id="setup-checklist" className="card mb-6 bg-base-100 shadow-sm md:mb-8">
      <div className="card-body gap-3">
        <div className="flex items-start justify-between gap-4">
          <div>
            <h2 className="font-semibold">{t("Finish setting up")}</h2>
            <p className="text-sm text-base-content/60">
              {t("%{done} of %{total} done", {
                done: items.filter((i) => i.done).length,
                total: items.length,
              })}
            </p>
          </div>
          <button
            type="button"
            className="btn btn-ghost btn-sm btn-square"
            aria-label={t("Dismiss")}
            onClick={() => save.mutate({ setup_checklist_dismissed: true })}
          >
            <HeroIcon name="hero-x-mark" className="h-4 w-4" />
          </button>
        </div>
        <ul className="grid gap-2 sm:grid-cols-2 xl:grid-cols-4">
          {items.map(({ id, label, to, done }) => (
            <li key={id} id={id} data-done={done === true}>
              <AppLink
                to={to}
                className="flex h-full items-center gap-3 rounded-box border border-base-300 p-3 transition-colors hover:border-primary/40"
              >
                <HeroIcon
                  name={done ? "hero-check-circle-solid" : "hero-chevron-right"}
                  className={`h-5 w-5 shrink-0 ${done ? "text-success" : "text-base-content/40"}`}
                />
                <span className="min-w-0">
                  <span
                    className={`block text-sm font-medium ${done ? "text-base-content/60" : ""}`}
                  >
                    {label}
                    {done && <span className="sr-only"> ({t("Done")})</span>}
                  </span>
                  {done === null && (
                    <span className="block text-xs text-warning">{t("Could not check")}</span>
                  )}
                </span>
              </AppLink>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
