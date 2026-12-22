import { useMutation, useQuery } from "@tanstack/react-query";
import { useId } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import type { Detail } from "./model";
import { answer, useRefreshLibrary } from "./request";

type T = ReturnType<typeof useT>;
type Order = components["schemas"]["SeasonOrder"];
type Change = components["schemas"]["SeasonOrderChange"];

function orderLabel(t: T, order: Order): string {
  return {
    official: t("Aired order"),
    dvd: t("DVD order"),
    absolute: t("Absolute order"),
  }[order];
}

/** `Formatters.format_season_ordering_counts/1`: `four seasons of 51, 51, 52 and 16`. */
function countsText(t: T, counts: number[]): string {
  const last = counts.at(-1);
  if (counts.length <= 1) {
    return t("one season of %{counts}", { counts: last ?? 0 });
  }
  const joined = t("%{init} and %{last}", {
    init: counts.slice(0, -1).join(", "),
    last: last ?? 0,
  });
  switch (counts.length) {
    case 2:
      return t("two seasons of %{counts}", { counts: joined });
    case 3:
      return t("three seasons of %{counts}", { counts: joined });
    case 4:
      return t("four seasons of %{counts}", { counts: joined });
    case 5:
      return t("five seasons of %{counts}", { counts: joined });
    case 6:
      return t("six seasons of %{counts}", { counts: joined });
    default:
      return t("%{count} seasons of %{counts}", { count: counts.length, counts: joined });
  }
}

function report(t: T, order: Order, change: Change) {
  const ordering = orderLabel(t, order);
  if (change.result === "confirmed") {
    flash("info", t("Keeping %{ordering}.", { ordering }));
    return;
  }
  if (change.result === "remapped") {
    flash(
      "info",
      t.nt(
        "Switched to %{ordering} — %{count} episode remapped.",
        "Switched to %{ordering} — %{count} episodes remapped.",
        change.episodes,
        { ordering },
      ),
    );
    return;
  }
  flash(
    "error",
    {
      incomplete_ordering: t(
        "TVDB's %{ordering} is missing %{missing} of this show's episodes, so nothing was changed.",
        { ordering, missing: change.missing ?? 0 },
      ),
      missing_provider_ids: t(
        "Some of this show's episodes are missing their provider id. Refresh this show's metadata, then try again.",
      ),
      conflicting_mapping: t(
        "That ordering would place two episodes on the same season and episode number, so nothing was changed.",
      ),
      no_alternative_ordering: t("TVDB does not list %{ordering} for this show.", { ordering }),
      missing_tvdb_id: t("This show has no TVDB id to look up orderings from."),
    }[change.reason],
  );
}

/** `SeasonOrderComponents.season_order_controls/1`: only where another ordering can be picked. */
export function SeasonOrderControls({ item, canEdit }: { item: Detail; canEdit: boolean }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const select = useId();
  const path = { id: item.id };
  const enabled = canEdit && item.type === "tv_show" && item.metadata_source === "tvdb";
  const info = useQuery({
    queryKey: [...libraryKey, "season-order", item.id],
    enabled,
    queryFn: () =>
      answer(api.GET("/api/v1/metadata/items/{id}/season-order", { params: { path } })),
  }).data;
  const change = useMutation({
    mutationFn: (order: Order) =>
      answer(
        api.PUT("/api/v1/metadata/items/{id}/season-order", { params: { path }, body: { order } }),
      ),
    onSuccess: (result, order) => report(t, order, result),
    onError: () => flash("error", t("Could not fetch that ordering from TVDB. Try again later.")),
    onSettled: refresh,
  });
  const switchable = (info?.available.length ?? 0) > 1;
  if (!enabled || !info || !(switchable || info.suggestion)) {
    return null;
  }
  const longest = Math.max(0, ...item.seasons.map((s) => s.episodes.length));
  return (
    <div className="mb-4 space-y-3">
      {info.suggestion && (
        <div id="season-order-suggestion" className="alert alert-info items-start">
          <HeroIcon name="information-circle" className="mt-0.5 h-5 w-5 shrink-0" />
          <div className="flex-1">
            <p className="text-sm">
              {t(
                "One season here has %{count} episodes. TVDB also splits this show into %{ordering} as a DVD ordering.",
                { count: longest, ordering: countsText(t, info.suggestion) },
              )}
            </p>
            <div className="mt-2 flex gap-2">
              <button
                type="button"
                id="season-order-accept"
                className="btn btn-neutral btn-sm"
                disabled={change.isPending}
                onClick={() => change.mutate("dvd")}
              >
                {t("Use DVD ordering")}
              </button>
              <button
                type="button"
                id="season-order-dismiss"
                className="btn btn-ghost btn-sm"
                disabled={change.isPending}
                onClick={() => change.mutate("official")}
              >
                {t("Keep aired order")}
              </button>
            </div>
          </div>
        </div>
      )}
      {switchable && (
        <div id="season-order-form" className="flex items-center gap-2">
          <label htmlFor={select} className="text-xs text-base-content/60">
            {t("Episode ordering")}
          </label>
          <select
            id={select}
            className="select select-xs w-auto"
            value={info.current}
            disabled={change.isPending}
            onChange={(e) => change.mutate(e.target.value as Order)}
          >
            {info.available.map((order) => (
              <option key={order} value={order}>
                {orderLabel(t, order)}
              </option>
            ))}
          </select>
        </div>
      )}
    </div>
  );
}
