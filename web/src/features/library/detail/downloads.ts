import { useQuery } from "@tanstack/react-query";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { libraryKey } from "../ListingPage";
import type { Detail, Episode } from "./model";
import { answer } from "./request";

export type ItemDownload = components["schemas"]["ItemDownload"];

const ACTIVE = ["downloading", "checking", "paused", "queued"];
/** While one is in the client its progress moves without an event. */
const POLL_MS = 3000;

/** The item's downloads with their state in the client (`load_downloads_with_status/1`). */
export const itemDownloadsQuery = (id: string) => ({
  queryKey: [...libraryKey, "item-downloads", id],
  queryFn: async () =>
    (await answer(api.GET("/api/v1/downloads/items/{id}", { params: { path: { id } } }))).downloads,
  refetchInterval: (query: { state: { data?: ItemDownload[] } }) =>
    query.state.data?.some((d) => ACTIVE.includes(d.status) || d.status === "grabbing")
      ? POLL_MS
      : (false as const),
});

export type SummaryItem = {
  download: ItemDownload;
  kind: "episode" | "season_pack" | "other";
  season?: number;
  episode?: number;
};

/** What is still downloading for an item (`DownloadSummary`). */
export type DownloadSummary = {
  items: SummaryItem[];
  /** 0 to 100, over all of them. */
  progress: number;
  /** The state they share, when it is not plain downloading. */
  state: string | null;
  eta: number | null;
  /** The download behind each episode; its own before a season pack's. */
  byEpisode: Map<string, ItemDownload>;
};

function summaryItem(download: ItemDownload, episodes: Episode[]): SummaryItem {
  if (download.episode_id) {
    const episode = episodes.find((e) => e.id === download.episode_id);
    return {
      download,
      kind: "episode",
      season: episode?.season_number,
      episode: episode?.episode_number,
    };
  }
  return download.season_pack == null
    ? { download, kind: "other" }
    : { download, kind: "season_pack", season: download.season_pack };
}

function compareItems(a: SummaryItem, b: SummaryItem): number {
  if ((a.kind === "other") !== (b.kind === "other")) {
    return a.kind === "other" ? 1 : -1;
  }
  if (a.kind === "other") {
    const [x, y] = [a.download.title, b.download.title];
    return x < y ? -1 : x > y ? 1 : 0;
  }
  // A season's pack comes before its single episodes.
  const number = (i: SummaryItem) => (i.kind === "season_pack" ? -1 : (i.episode ?? 0));
  return (a.season ?? 0) - (b.season ?? 0) || number(a) - number(b);
}

/** A pack names the episodes it was taken for; without them it holds the aired ones. */
function packCovers(pack: ItemDownload, episode: Episode, today: string): boolean {
  if (episode.season_number !== pack.season_pack) {
    return false;
  }
  return pack.episode_ids.length > 0
    ? pack.episode_ids.includes(episode.id)
    : Boolean(episode.air_date && episode.air_date <= today);
}

function overallProgress(active: ItemDownload[]): number {
  const sizes = active.map((d) => d.size);
  const total = sizes.reduce((n, size) => n + size, 0);
  // Weighted by size when every download has one, else a plain mean.
  const progress = sizes.every((size) => size > 0)
    ? active.reduce((n, d) => n + d.progress * d.size, 0) / total
    : active.reduce((n, d) => n + d.progress, 0) / active.length;
  return Math.min(100, Math.max(0, progress));
}

/** `DownloadSummary.build/2`; `null` when nothing is active. */
export function summarize(
  downloads: ItemDownload[],
  episodes: Episode[],
  now = new Date(),
): DownloadSummary | null {
  const active = downloads.filter((d) => ACTIVE.includes(d.status));
  if (active.length === 0) {
    return null;
  }
  const today = now.toISOString().slice(0, 10);
  const items = active.map((d) => summaryItem(d, episodes)).sort(compareItems);
  const byEpisode = new Map<string, ItemDownload>();
  for (const { download } of items.filter((i) => i.kind === "season_pack")) {
    for (const episode of episodes.filter((e) => packCovers(download, e, today))) {
      byEpisode.set(episode.id, download);
    }
  }
  for (const { download } of items) {
    if (download.episode_id) {
      byEpisode.set(download.episode_id, download);
    }
  }
  const states = new Set(active.map((d) => d.status));
  const [state] = states;
  const etas = active.map((d) => d.eta ?? 0);
  return {
    items,
    progress: overallProgress(active),
    state: states.size === 1 && state && state !== "downloading" ? state : null,
    // The slowest one decides when all are done.
    eta: etas.every((eta) => eta > 0) ? Math.max(...etas) : null,
    byEpisode,
  };
}

/** `Helpers.get_grab_status/1`: a grab on its way to the client, else one that failed. */
export function grabStatus(downloads: ItemDownload[]): ItemDownload | null {
  return (
    downloads.find((d) => d.status === "grabbing") ??
    downloads.find((d) => d.status === "failed" && !d.in_client) ??
    null
  );
}

export function useItemDownloads(item: Detail) {
  const downloads = useQuery(itemDownloadsQuery(item.id)).data ?? [];
  return {
    downloads,
    summary: summarize(
      downloads,
      item.seasons.flatMap((s) => s.episodes),
    ),
  };
}
