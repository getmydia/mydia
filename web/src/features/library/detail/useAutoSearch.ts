import { useEffect, useState } from "react";
import type { components } from "../../../api/schema";
import { useEventPayload } from "../../../app/events";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import type { Detail, Episode, T } from "./model";

type Finished = components["schemas"]["ItemSearchFinished"];
type Started = { media_item_id?: string | null; title?: string | null };

/** What an automatic search was started for. */
export type SearchTarget =
  { kind: "item" } | { kind: "season"; season: number } | { kind: "episode"; episode: Episode };

/** A search that has not reported back by then is no longer waited for. */
const TIMEOUT_MS = 120_000;

/** `Messages.search_completion_message/1`. */
function itemResult(t: T, r: Finished): string {
  if (r.downloads_started > 0) {
    return t(
      "Search complete: %{indexers} indexer(s) searched, %{results} result(s) found, %{picked_up} download(s) started",
      { indexers: r.indexers_searched, results: r.results_found, picked_up: r.downloads_started },
    );
  }
  if (r.results_found > 0) {
    return t(
      "Search complete: %{indexers} indexer(s) searched, %{results} result(s) found, but none matched quality criteria",
      { indexers: r.indexers_searched, results: r.results_found },
    );
  }
  return t.nt(
    "Search complete: %{count} indexer searched, no results found",
    "Search complete: %{count} indexers searched, no results found",
    r.indexers_searched,
  );
}

const isFor = (target: SearchTarget, r: Finished): boolean => {
  switch (target.kind) {
    case "item":
      return r.season_number == null && r.episode_id == null;
    case "season":
      return r.season_number === target.season;
    case "episode":
      return r.episode_id === target.episode.id;
  }
};

/**
 * The automatic search the page waits for. It runs as a job; how it ended, and each download it
 * starts, come back as events.
 */
export function useAutoSearch(item: Detail) {
  const t = useT();
  const [target, setTarget] = useState<SearchTarget | null>(null);

  useEffect(() => {
    if (!target) {
      return;
    }
    const timer = window.setTimeout(() => {
      setTarget(null);
      flash("error", t("Search timed out - no response from search job"));
    }, TIMEOUT_MS);
    return () => window.clearTimeout(timer);
  }, [target, t]);

  useEventPayload("download.started", (payload) => {
    const started = payload as Started;
    if (target && started.media_item_id === item.id) {
      flash("info", t("Download started: %{title}", { title: started.title ?? "" }));
    }
  });
  useEventPayload("indexers.item_search_finished", (payload) => {
    const result = payload as Finished;
    if (result.media_item_id !== item.id || !target || !isFor(target, result)) {
      return;
    }
    setTarget(null);
    if (result.error) {
      flash("error", t("Search failed: %{reason}", { reason: result.error }));
    } else if (target.kind === "item") {
      flash("info", itemResult(t, result));
    } else if (result.downloads_started === 0) {
      flash(
        "info",
        target.kind === "season"
          ? t("Search completed but no suitable releases found for season %{season}", {
              season: target.season,
            })
          : t("Search completed but no suitable releases found for S%{season}E%{episode}", {
              season: target.episode.season_number,
              episode: target.episode.episode_number,
            }),
      );
    }
  });

  return {
    begin: setTarget,
    searchingItem: target?.kind === "item",
    searchingSeason: target?.kind === "season" ? target.season : null,
    searchingEpisode: target?.kind === "episode" ? target.episode.id : null,
  };
}
