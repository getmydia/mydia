import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { episodeCode } from "../library/dateNames";
import { useDebouncedValue } from "../library/useDebouncedValue";
import { type DownloadView, rematchDownload, StatusFailure } from "./api";
import type { Translate } from "./format";

type Row = components["schemas"]["LibraryRow"];
type Episode = components["schemas"]["LibraryEpisode"];
type MediaType = "movie" | "tv_show";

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
      return t("Re-match failed.");
  }
}

function sortEpisodes(episodes: Episode[]): Episode[] {
  return [...episodes].sort(
    (a, b) => a.season_number - b.season_number || a.episode_number - b.episode_number,
  );
}

/**
 * The post-import re-match dialog (`DownloadsLive.MatchDialog` +
 * `Components.match_modal/1` in `:postimport` mode): pick a movie, or a show
 * and then the single episode its one imported file maps to.
 */
export function RematchDialog({
  download,
  onClose,
  onFlash,
  onRefresh,
}: {
  download: DownloadView;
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

  const search = useQuery({
    queryKey: ["downloads", "rematch-search", type, trimmed],
    enabled: trimmed.length >= 2,
    retry: false,
    queryFn: async (): Promise<Row[]> => {
      const { data, error, response } = await api.GET("/api/v1/library/items", {
        params: { query: { type, q: trimmed, limit: RESULT_LIMIT } },
      });
      if (error || !response.ok || !data) {
        throw new Error("could not search the library", { cause: error });
      }
      return data.rows;
    },
  });

  async function submit(mediaItemId: string, episodeId: string | null) {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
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
      onClose();
      if (e instanceof StatusFailure && e.status === 404) {
        onFlash("info", t("That download no longer exists."));
      } else {
        onFlash("error", friendlyRematchError(t, e instanceof StatusFailure ? e.message : null));
      }
      onRefresh();
    } finally {
      setBusy(false);
    }
  }

  async function pick(item: Row) {
    if (busy) {
      return;
    }
    setError(null);
    if (type === "movie") {
      await submit(item.id, null);
      return;
    }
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
      setError(t("Re-match failed."));
    } finally {
      setBusy(false);
    }
  }

  const rows = trimmed.length >= 2 ? (search.data ?? []) : [];

  return (
    <Modal id="match-modal" title={t("Re-match download")} onClose={onClose}>
      {selected ? (
        <>
          <p className="text-sm text-base-content/80">
            {t("Choose the episode for %{title}:", { title: selected.title })}
          </p>
          <p className="mt-1 text-xs text-base-content/50">
            {t("This download imported one file, so it maps to a single episode.")}
          </p>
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
                    {type === "tv_show" ? t("TV") : t("Movie")}
                  </span>
                </button>
              </div>
            ))}
          </div>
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
