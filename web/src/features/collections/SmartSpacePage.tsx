import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useSearch } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { getLocale, useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import { formatFileSize } from "../system/StatusPage";
import { AdministrationPage } from "./AdminHubChrome";
import { checkedData, checkStatus, collectionsKey } from "./api";
import { HeroIcon } from "./heroIcons";

type Cleanup = components["schemas"]["CleanupBody"];
type Keep = components["schemas"]["KeepBody"];

const smartSpaceKey = [...collectionsKey, "smart-space"] as const;

const pad = (n: number | null | undefined) => String(n ?? "").padStart(2, "0");
/** `episode_code/2`: `S01E02`, or `S01` without a number. */
export const episodeCode = (
  season: number | null | undefined,
  number: number | null | undefined,
) =>
  number === null || number === undefined ? `S${pad(season)}` : `S${pad(season)}E${pad(number)}`;

function formatDateTime(iso: string): string {
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
    }).format(new Date(iso));
  } catch {
    return new Date(iso).toLocaleString();
  }
}

/** `/admin/smart-space` (Elixir `AdminSmartSpaceLive.Index`). */
export function SmartSpacePage() {
  const t = useT();
  const queryClient = useQueryClient();
  const search = useSearch({ strict: false }) as { tab?: string };
  const tab = search.tab === "kept" ? "kept" : "upcoming";
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Administration - Smart Space")} · Mydia`;
  }, [t]);

  const overview = useQuery({
    queryKey: [...smartSpaceKey],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/collections/smart-space");
      return checkedData(response, data, error);
    },
  });
  const refresh = () => void queryClient.invalidateQueries({ queryKey: smartSpaceKey });

  const keep = useMutation({
    mutationFn: async (c: Cleanup) => {
      const { error, response } = await api.POST("/api/v1/collections/smart-space/keeps", {
        body: {
          media_item_id: c.media_item_id,
          unit: c.unit,
          season_number: c.unit === "season" ? c.season_number : null,
          episode_id: c.unit === "episode" ? (c.episode_id ?? c.episode_ids[0] ?? null) : null,
        },
      });
      checkStatus(response, error);
    },
    onSuccess: refresh,
    onError: () => setFlash({ kind: "error", text: t("Could not keep that.") }),
  });
  const unkeep = useMutation({
    mutationFn: async (id: string) => {
      await api.DELETE("/api/v1/collections/smart-space/keeps/{id}", { params: { path: { id } } });
    },
    onSettled: refresh,
  });

  const data = overview.data;
  const upcoming = data?.upcoming ?? [];
  const keeps = data?.keeps ?? [];
  const now = Date.now();

  const unitLabel = (c: Cleanup) =>
    c.unit === "season"
      ? t("Season %{number}", { number: c.season_number })
      : episodeCode(c.season_number, c.episode_number);
  const dueLabel = (eligibleAt: string) => {
    const seconds = (new Date(eligibleAt).getTime() - now) / 1000;
    if (seconds <= 0) {
      return t("next run");
    }
    const days = Math.max(Math.ceil(seconds / 86_400), 1);
    return t.nt("in %{count} day", "in %{count} days", days);
  };
  const keepLabel = (k: Keep) =>
    k.episode_id
      ? episodeCode(k.episode_season, k.episode_number)
      : k.season_number !== null && k.season_number !== undefined
        ? t("Season %{number}", { number: k.season_number })
        : t("Whole show");

  return (
    <AdministrationPage
      page="smart_space"
      description={t("Watched shows that will move to the trash, and the ones you keep")}
    >
      <FlashBanner flash={flash} />

      <div
        id="smart-space-summary"
        className="stats stats-vertical mb-6 bg-base-200 sm:stats-horizontal"
      >
        <div className="stat">
          <div className="stat-title">{t("Due in the next 30 days")}</div>
          <div className="stat-value text-2xl">{formatFileSize(data?.bytes_due ?? 0)}</div>
        </div>
        <div className="stat">
          <div className="stat-title">{t("Last run")}</div>
          <div className="stat-value text-2xl">
            {data?.last_run_at ? formatDateTime(data.last_run_at) : t("never")}
          </div>
        </div>
      </div>

      <div role="tablist" className="tabs tabs-border mb-4">
        <Link
          id="smart-space-tab-upcoming"
          role="tab"
          to="/admin/smart-space"
          search={{}}
          aria-selected={tab === "upcoming"}
          className={`tab ${tab === "upcoming" ? "tab-active" : ""}`}
        >
          {t("Upcoming")}
          <span className="badge badge-sm ml-2">{upcoming.length}</span>
        </Link>
        <Link
          id="smart-space-tab-kept"
          role="tab"
          to="/admin/smart-space"
          search={{ tab: "kept" }}
          aria-selected={tab === "kept"}
          className={`tab ${tab === "kept" ? "tab-active" : ""}`}
        >
          {t("Kept")}
          <span className="badge badge-sm ml-2">{keeps.length}</span>
        </Link>
      </div>

      {data && tab === "upcoming" && (
        <div>
          {upcoming.length === 0 ? (
            <div id="smart-space-empty" className="alert alert-soft">
              <HeroIcon name="sparkles" className="h-5 w-5" />
              <div>
                {data.enabled ? (
                  t("Nothing is due in the next 30 days.")
                ) : (
                  <>
                    {t("Smart Space is off.")}{" "}
                    <Link id="smart-space-settings-link" to="/admin/settings" className="link">
                      {t("Turn it on in Settings")}
                    </Link>
                  </>
                )}
              </div>
            </div>
          ) : (
            <div className="sm:overflow-x-auto">
              <table className="table">
                <thead>
                  <tr>
                    <th>{t("Show")}</th>
                    <th>{t("Unit")}</th>
                    <th>{t("Size")}</th>
                    <th>{t("Due")}</th>
                    <th />
                  </tr>
                </thead>
                <tbody id="smart-space-upcoming">
                  {upcoming.map((c) => {
                    const id = `${c.media_item_id}-${c.season_number}-${c.episode_ids[0] ?? ""}`;
                    return (
                      <tr key={id} id={id}>
                        <td className="font-medium">{c.title}</td>
                        <td>{unitLabel(c)}</td>
                        <td>{formatFileSize(c.bytes)}</td>
                        <td>{dueLabel(c.eligible_at)}</td>
                        <td className="text-right">
                          <button
                            id={`keep-${id}`}
                            type="button"
                            className="btn btn-sm btn-ghost"
                            disabled={keep.isPending}
                            onClick={() => keep.mutate(c)}
                          >
                            <HeroIcon name="bookmark" className="h-4 w-4" /> {t("Keep")}
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {data && tab === "kept" && (
        <div>
          {keeps.length === 0 ? (
            <div id="smart-space-keeps-empty" className="alert alert-soft">
              {t("Nothing is kept. Keep a season from the Upcoming tab to exempt it.")}
            </div>
          ) : (
            <div className="sm:overflow-x-auto">
              <table className="table">
                <thead>
                  <tr>
                    <th>{t("Show")}</th>
                    <th>{t("Kept")}</th>
                    <th />
                  </tr>
                </thead>
                <tbody id="smart-space-keeps">
                  {keeps.map((k) => (
                    <tr key={k.id} id={`smart-space-keep-${k.id}`}>
                      <td className="font-medium">{k.title}</td>
                      <td>{keepLabel(k)}</td>
                      <td className="text-right">
                        <button
                          id={`unkeep-${k.id}`}
                          type="button"
                          className="btn btn-sm btn-ghost"
                          disabled={unkeep.isPending}
                          onClick={() => unkeep.mutate(k.id)}
                        >
                          <HeroIcon name="x-mark" className="h-4 w-4" /> {t("Remove")}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}
    </AdministrationPage>
  );
}
