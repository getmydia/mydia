import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { episodeCode } from "../library/dateNames";
import { useDebouncedValue } from "../library/useDebouncedValue";
import { refOf, titleOf } from "../metadata/DiscoverParts";
import { addMedia } from "../metadata/libraryApi";
import {
  type DownloadView,
  type LibraryMatch,
  matchDownload,
  rematchDownload,
  StatusFailure,
  searchLibraryQuery,
} from "./api";
import { busyText, type Translate } from "./format";

type Provider = components["schemas"]["DiscoverItem"];
type Episode = components["schemas"]["LibraryEpisode"];
type MediaType = "movie" | "tv_show";
/** `inflight` corrects a download before its import, `postimport` moves the one file it imported. */
export type MatchMode = "inflight" | "postimport";

const RESULT_LIMIT = 10;

/**
 * `DownloadsLive.MatchDialog.seed_query/2`: the title the release name starts
 * with, falling back to the raw title when it has no recognisable title zone.
 */
export function seedRematchQuery(title: string): string {
  const raw = title.trim();
  if (raw === "") {
    return raw;
  }
  const base = raw
    .replace(/\.[a-z0-9]{2,4}$/i, "")
    .replace(/[[(][^\])]*[\])]/g, " ")
    .replace(/[._]+/g, " ");
  const tokens = base.split(/\s+/).filter(Boolean);
  const stop = tokens.findIndex((token) =>
    /^(s\d{1,2}(e\d{1,2})?|\d{4}|2160p|1080p|720p|576p|480p|4k|bluray|blu-ray|webrip|web-dl|web|hdtv|dvdrip|dvd|x264|x265|h\.?264|h\.?265|hevc|av1|aac|ac3|eac3|dts|truehd|remux|proper|repack|internal|hdr|dv|10bit|8bit)$/i.test(
      token,
    ),
  );
  const picked = stop === -1 ? tokens : tokens.slice(0, Math.max(stop, 1));
  const titleText = picked.join(" ").trim();
  return titleText || raw;
}

/** `DownloadsLive.MatchDialog.seed_type/2`: episode marker, then the download's item type. */
export function seedRematchType(download: Pick<DownloadView, "title" | "media_type">): MediaType {
  const title = download.title ?? "";
  if (/\bS\d{1,2}E\d{1,2}\b|\b\d{1,2}x\d{1,2}\b|\bSeason\s+\d+\b/i.test(title)) {
    return "tv_show";
  }
  if (download.media_type === "tv_show") {
    return "tv_show";
  }
  if (download.media_type === "movie") {
    return "movie";
  }
  return "movie";
}

/** `DownloadsLive.Messages.friendly_rematch_error/1`. */
export function friendlyRematchError(t: Translate, code: string | null | undefined): string {
  switch (code) {
    case "not_imported":
      return t("This download hasn't imported yet.");
    case "not_single_target":
    case "multiple_files":
      return t("This download has multiple files; per-file re-match isn't supported yet.");
    case "no_imported_file":
      return t("Couldn't find the imported file for this download.");
    case "no_library_path":
      return t("No matching library is configured for that title's type.");
    case "library_type_mismatch":
      return t("That title's type doesn't match an available library.");
    default:
      return busyText(t, code) ?? t("Re-match failed.");
  }
}

function sortEpisodes(episodes: Episode[]): Episode[] {
  return [...episodes].sort(
    (a, b) => a.season_number - b.season_number || a.episode_number - b.episode_number,
  );
}

/**
 * The match dialog (`DownloadsLive.MatchDialog` + `Components.match_modal/1`): pick a title from the
 * library or add a new one. Before the import a show is enough, because the import finds each file's
 * episode by its name; after it the download is one file, so a show asks for its episode.
 */
export function RematchDialog({
  download,
  mode,
  onClose,
  onFlash,
  onRefresh,
}: {
  download: DownloadView;
  mode: MatchMode;
  onClose: () => void;
  onFlash: (kind: "info" | "error", text: string) => void;
  onRefresh: () => void;
}) {
  const t = useT();
  const [query, setQuery] = useState(() => seedRematchQuery(download.title));
  const [type, setType] = useState<MediaType>(() => seedRematchType(download));
  const debounced = useDebouncedValue(query, 300);
  const trimmed = debounced.trim();
  const [selected, setSelected] = useState<{
    id: string;
    title: string;
    episodes: Episode[];
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new query or type clears the selection and error
  useEffect(() => {
    setSelected(null);
    setError(null);
  }, [trimmed, type]);

  const search = useQuery(searchLibraryQuery(trimmed));
  const provider = useQuery({
    queryKey: ["downloads", "match-provider-search", type, trimmed],
    enabled: trimmed.length >= 2,
    retry: false,
    queryFn: async (): Promise<Provider[]> => {
      const { data, error, response } = await api.GET("/api/v1/metadata/discover", {
        params: { query: { type, q: trimmed, page: "1" } },
      });
      if (!response.ok || !data) {
        throw new Error("could not search the metadata service", { cause: error });
      }
      return data.results.filter((item) => !item.library_item_id).slice(0, RESULT_LIMIT);
    },
  });

  async function submit(mediaItemId: string, episodeId: string | null) {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (mode === "inflight") {
        await matchDownload(download.id, mediaItemId, episodeId);
        onClose();
        onFlash("info", t("Match updated — the import will use the corrected match."));
        onRefresh();
        return;
      }
      const response = await rematchDownload(download.id, {
        media_item_id: mediaItemId,
        episode_id: episodeId,
      });
      onClose();
      onFlash(
        "info",
        response.data.status === "unchanged"
          ? t("Already matched to that title.")
          : t("Re-match queued — the file will be moved and relinked."),
      );
      onRefresh();
    } catch (e) {
      const code = e instanceof StatusFailure ? e.message : null;
      onClose();
      if (e instanceof StatusFailure && e.status === 404) {
        onFlash("info", t("That download no longer exists."));
      } else if (mode === "inflight") {
        onFlash("error", busyText(t, code) ?? t("Failed to update the match."));
      } else {
        onFlash("error", friendlyRematchError(t, code));
      }
      onRefresh();
    } finally {
      setBusy(false);
    }
  }

  async function pick(item: Pick<LibraryMatch, "id" | "title" | "type">) {
    if (item.type === "movie" || mode === "inflight") {
      await submit(item.id, null);
    } else {
      await showEpisodes(item);
    }
  }

  async function add(item: Provider) {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    const result = await addMedia(item, { monitored: true, seasonMonitoring: "all" });
    setBusy(false);
    if (result.kind === "error") {
      setError(
        result.code === "metadata"
          ? t("Couldn't fetch metadata for that title.")
          : t("Couldn't add that title to your library."),
      );
    } else if (result.media) {
      await pick({ id: result.media.id, title: result.media.title, type });
    } else {
      // The title is there but its row did not come back: search again to pick it from the library.
      await search.refetch();
    }
  }

  async function showEpisodes(item: Pick<LibraryMatch, "id" | "title">) {
    if (busy) {
      return;
    }
    setError(null);
    setBusy(true);
    try {
      const { data, error, response } = await api.GET("/api/v1/library/items/{id}", {
        params: { path: { id: item.id } },
      });
      if (error || !response.ok || !data) {
        throw new Error("could not load episodes", { cause: error });
      }
      const episodes = sortEpisodes(data.seasons.flatMap((season) => season.episodes));
      setSelected({ id: item.id, title: item.title, episodes });
    } catch {
      setError(mode === "inflight" ? t("Failed to update the match.") : t("Re-match failed."));
    } finally {
      setBusy(false);
    }
  }

  const rows = trimmed.length >= 2 ? (search.data ?? []) : [];
  const external = trimmed.length >= 2 ? (provider.data ?? []) : [];

  return (
    <Modal
      id="match-modal"
      title={mode === "inflight" ? t("Change match") : t("Re-match download")}
      onClose={onClose}
    >
      {selected ? (
        <>
          <p className="text-sm text-base-content/80">
            {t("Choose the episode for %{title}:", { title: selected.title })}
          </p>
          {mode === "postimport" && (
            <p className="mt-1 text-xs text-base-content/50">
              {t("This download imported one file, so it maps to a single episode.")}
            </p>
          )}
          {selected.episodes.length === 0 && (
            <div className="mt-2 text-sm text-base-content/50">
              {t("No episodes found for this show.")}
            </div>
          )}
          {error && (
            <p id="match-dialog-error" role="alert" className="alert alert-error mt-3 text-sm">
              {error}
            </p>
          )}
          <div className="mt-2 flex max-h-64 flex-col gap-1 overflow-y-auto">
            {selected.episodes.map((episode) => (
              <button
                key={episode.id}
                id={`match-dialog-episode-${episode.id}`}
                type="button"
                className="btn btn-ghost btn-sm justify-start"
                disabled={busy}
                onClick={() => void submit(selected.id, episode.id)}
              >
                <span>{episodeCode(episode)}</span>{" "}
                {episode.title && <span className="text-base-content/60">- {episode.title}</span>}
              </button>
            ))}
          </div>
        </>
      ) : (
        <>
          <div className="filter mb-3">
            <input
              id="match-dialog-type-tv"
              className="btn btn-sm"
              type="checkbox"
              name="match_type"
              aria-label={t("TV")}
              checked={type === "tv_show"}
              onChange={() => setType("tv_show")}
            />
            <input
              id="match-dialog-type-movie"
              className="btn btn-sm"
              type="checkbox"
              name="match_type"
              aria-label={t("Movie")}
              checked={type === "movie"}
              onChange={() => setType("movie")}
            />
          </div>

          <form id="match-modal-search-form" onSubmit={(event) => event.preventDefault()}>
            <input
              id="match-dialog-query"
              type="text"
              name="q"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              className="input input-bordered w-full"
              autoComplete="off"
              // biome-ignore lint/a11y/noAutofocus: mirrors Elixir markup (UI parity)
              autoFocus
              placeholder={t("Search your library or add a new title...")}
              aria-label={t("Search your library or add a new title...")}
            />
          </form>

          {provider.isError && trimmed.length >= 2 && (
            <p id="match-dialog-warning" className="mt-2 text-xs text-warning">
              {t("Couldn't reach the metadata service. Showing library results only.")}
            </p>
          )}

          {error && (
            <p id="match-dialog-error" role="alert" className="alert alert-error mt-3 text-sm">
              {error}
            </p>
          )}

          <div
            id="match-dialog-results"
            className="mt-2 flex max-h-64 flex-col gap-1 overflow-y-auto"
          >
            {search.isFetching && <span className="loading loading-spinner loading-sm mx-auto" />}
            {rows.map((item) => (
              <div key={item.id} className="flex items-center gap-1">
                <button
                  id={`match-dialog-result-${item.id}`}
                  type="button"
                  className="btn btn-ghost btn-sm grow justify-start"
                  disabled={busy}
                  onClick={() => void pick(item)}
                >
                  <span className="font-medium">{item.title}</span>
                  {item.year && <span className="text-base-content/60">({item.year})</span>}
                  <span className="badge badge-outline badge-xs">
                    {item.type === "tv_show" ? t("TV") : t("Movie")}
                  </span>
                </button>
                {item.type === "tv_show" && mode === "inflight" && (
                  <button
                    id={`match-dialog-pick-episode-${item.id}`}
                    type="button"
                    className="btn btn-xs btn-ghost"
                    title={t("Match a single episode instead of the whole show")}
                    disabled={busy}
                    onClick={() => void showEpisodes(item)}
                  >
                    {t("Pick episode")}
                  </button>
                )}
              </div>
            ))}
          </div>

          {external.length > 0 && (
            <>
              <div className="divider my-1 text-xs">{t("Not in your library")}</div>
              <div className="flex max-h-64 flex-col gap-1 overflow-y-auto">
                {external.map((item) => (
                  <button
                    key={refOf(item)}
                    id={`match-dialog-add-${item.provider_id}`}
                    type="button"
                    className="btn btn-sm btn-ghost justify-start"
                    disabled={busy}
                    onClick={() => void add(item)}
                  >
                    <span className="font-medium">{titleOf(item)}</span>
                    {item.year && <span className="text-base-content/60">({item.year})</span>}
                    <span className="badge badge-xs badge-outline">{t("Add to library")}</span>
                  </button>
                ))}
              </div>
            </>
          )}
        </>
      )}

      <div className="modal-action">
        <button type="button" className="btn btn-ghost" id="match-dialog-cancel" onClick={onClose}>
          {t("Cancel")}
        </button>
      </div>
    </Modal>
  );
}
