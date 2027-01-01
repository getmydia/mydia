import {
  type QueryClient,
  type UseMutationOptions,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useId, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { canEditMedia, useMe } from "../../app/auth";
import { backdropUrl } from "../../app/media";
import { NotFound } from "../../app/NotFound";
import { useTimeZone } from "../../app/timeDisplay";
import { showFlash, flash as toastFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ManualSearchModal, type ManualSearchTarget } from "../indexers/ManualSearchModal";
import { useTitles } from "../metadata/titles";
import { nextUpQuery } from "../streaming/queries";
import { episodeSearchMessage, itemSearchMessage, seasonSearchMessage } from "./autoSearch";
import { todayIn } from "./calendarRange";
import {
  type DeleteMode,
  FileDeleteModal,
  heldSeasonEpisodeIds,
  ItemDeleteModal,
  itemDeletedFlash,
  NO_REMOVAL,
  SeasonDeleteModal,
  type SeasonFilePlan,
  seasonFilePlan,
} from "./deleteUi";
import { DownloadBanner } from "./detail/DownloadBanner";
import { EpisodesFetching } from "./detail/EpisodesFetching";
import { FileMenuProvider } from "./detail/fileMenu";
import { HeroColumn } from "./detail/HeroColumn";
import { HistorySection, historyQuery } from "./detail/HistoryRail";
import { ItemDataProvider, useItemData } from "./detail/itemData";
import { MediaFilesSection } from "./detail/MediaFiles";
import { MoveDialog } from "./detail/MoveDialog";
import { bestFile, playerUrl } from "./detail/model";
import { Overview } from "./detail/Overview";
import { FranchiseSection, Recommendations } from "./detail/RelatedTitles";
import { RenameModal } from "./detail/RenameModal";
import { SeasonOrderControls } from "./detail/SeasonOrder";
import { SegmentRow, SegmentsUnavailable, useSegments } from "./detail/Segments";
import { useAutoSearch } from "./detail/useAutoSearch";
import { useItemActions } from "./detail/useItemActions";
import { FixMatchModal } from "./FixMatchModal";
import { HeroIcon } from "./HeroIcon";
import { Icon } from "./icons";
import { libraryKey } from "./ListingPage";
import { CategoryBadge, categoryLabel, formatFileSize, ShowStatusBadge } from "./PosterCard";
import { EpisodeMonitoringMenu, formatDate, presetLabel, SeasonList } from "./SeasonList";
import { SmartSpaceOverrideModal, smartSpaceMenuLabel, useShowSmartSpace } from "./SmartSpaceCard";
import { SHOW_STATUS } from "./showStatus";
import { usePageTitle } from "./usePageTitle";

type Detail = components["schemas"]["LibraryMediaDetail"];
type Preset = components["schemas"]["LibraryMonitoringPreset"];
type MediaFile = components["schemas"]["LibraryMediaFile"];

const detailKey = (id: string) => [...libraryKey, "item", id] as const;

const detailQuery = (id: string) => ({
  queryKey: detailKey(id),
  queryFn: async (): Promise<Detail | null> => {
    const { data, error, response } = await api.GET("/api/v1/library/items/{id}", {
      params: { path: { id } },
    });
    if (response.status === 404) {
      return null;
    }
    if (error || !data) {
      throw new Error("could not load the media item", { cause: error });
    }
    return data;
  },
});

/** `Helpers.get_runtime/1`: `2h 15m`, `2h`, `45m`. */
export function formatRuntime(minutes: number | null | undefined): string | null {
  if (!minutes || minutes <= 0) {
    return null;
  }
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h > 0 && m > 0) {
    return `${h}h ${m}m`;
  }
  return h > 0 ? `${h}h` : `${m}m`;
}

/** `Helpers.external_links/1`. */
export function externalLinks(item: Detail): { key: string; label: string; url: string }[] {
  const tv = item.type === "tv_show";
  const links = [
    {
      key: "tmdb",
      label: "TMDB",
      url: item.tmdb_id && `https://www.themoviedb.org/${tv ? "tv" : "movie"}/${item.tmdb_id}`,
    },
    {
      key: "tvdb",
      label: "TVDB",
      url: tv && item.tvdb_id && `https://thetvdb.com/?tab=series&id=${item.tvdb_id}`,
    },
    {
      key: "imdb",
      label: "IMDb",
      url: item.imdb_id && `https://www.imdb.com/title/${item.imdb_id}/`,
    },
  ];
  return links.filter((l): l is { key: string; label: string; url: string } => Boolean(l.url));
}

const MOVIE_CATEGORIES = ["movie", "anime_movie", "cartoon_movie"];
const SERIES_CATEGORIES = ["tv_show", "anime_series", "cartoon_series"];

function categoryOption(t: ReturnType<typeof useT>, c: string): string {
  return (
    {
      movie: t("Movie"),
      anime_movie: t("Anime Movie"),
      cartoon_movie: t("Cartoon Movie"),
      tv_show: t("TV Show"),
      anime_series: t("Anime Series"),
      cartoon_series: t("Cartoon Series"),
    }[c] ?? categoryLabel(t, c)
  );
}

function CategoryModal({
  item,
  busy,
  onSave,
  onReset,
  onClose,
}: {
  item: Detail;
  busy: boolean;
  onSave: (category: string, lock: boolean) => void;
  onReset: () => void;
  onClose: () => void;
}) {
  const t = useT();
  const title = useId();
  const select = useId();
  const [value, setValue] = useState(item.category ?? "");
  const [lock, setLock] = useState(item.category_override);
  const lockId = useId();
  const options = item.type === "movie" ? MOVIE_CATEGORIES : SERIES_CATEGORIES;
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-labelledby={title}>
      <div className="modal-box">
        <h3 id={title} className="mb-4 text-lg font-bold">
          {t("Change Category")}
        </h3>
        <div className="mb-4 rounded-box bg-base-200 p-3">
          <div className="flex items-center gap-2 text-sm">
            <span className="text-base-content/70">{t("Current category:")}</span>
            {item.category ? (
              <CategoryBadge category={item.category} size="sm" />
            ) : (
              <span>{t("Not set")}</span>
            )}
          </div>
          {item.category_override && (
            <div className="mt-2 text-xs text-warning">
              {t("Category was manually set and won't change on metadata refresh")}
            </div>
          )}
        </div>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (value) {
              onSave(value, lock);
            }
          }}
        >
          <label htmlFor={select} className="label font-medium">
            {t("Select Category")}
          </label>
          <select
            id={select}
            className="select mb-4 w-full"
            value={value}
            onChange={(e) => setValue(e.target.value)}
          >
            <option value="">{t("Select a category")}</option>
            {options.map((c) => (
              <option key={c} value={c}>
                {categoryOption(t, c)}
              </option>
            ))}
          </select>
          <label htmlFor={lockId} className="mb-4 flex cursor-pointer items-start gap-4">
            <input
              id={lockId}
              type="checkbox"
              className="checkbox checkbox-primary"
              checked={lock}
              onChange={(e) => setLock(e.target.checked)}
            />
            <div>
              <span className="label-text font-medium">{t("Lock category")}</span>
              <p className="label-text-alt mt-1 text-base-content/70">
                {t("Prevent auto-classification from changing this category")}
              </p>
            </div>
          </label>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            {item.category_override && (
              <button
                type="button"
                className="btn btn-warning btn-outline"
                disabled={busy}
                onClick={onReset}
              >
                <Icon name="arrow-path" className="h-4 w-4" /> {t("Reset to Auto")}
              </button>
            )}
            <button type="submit" className="btn btn-primary" disabled={busy || !value}>
              {t("Save Category")}
            </button>
          </div>
        </form>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

/** Every edit makes the detail and the listings stale. */
function refresh(queryClient: QueryClient) {
  return queryClient.invalidateQueries({ queryKey: [...libraryKey] });
}

function useEdits(id: string) {
  const queryClient = useQueryClient();
  const t = useT();
  const path = { id };
  // One mutation per action; each failure names itself with Elixir's flash,
  // and each success shows Elixir's confirmation.
  const options = <V, R = unknown>(
    fn: (v: V) => Promise<{ data?: R; error?: unknown; response: Response }>,
    failureText: string,
    notice?: (data: R | undefined, v: V) => string,
    invalidate = true,
  ): UseMutationOptions<R | undefined, Error, V> => ({
    mutationFn: async (v: V) => {
      const { data, error, response } = await fn(v);
      if (error || !response.ok) {
        throw new Error("edit failed", { cause: error });
      }
      return data;
    },
    onSuccess: (data, v) => {
      if (notice) {
        toastFlash("info", notice(data, v));
      }
    },
    onError: () => toastFlash("error", failureText),
    onSettled: () => {
      // Queueing a search does not change what the detail response holds.
      if (invalidate) {
        void refresh(queryClient);
      }
    },
  });
  const category = useMutation(
    options(
      (body: { category: string; category_override: boolean }) =>
        api.PATCH("/api/v1/library/items/{id}", { params: { path }, body }),
      t("Failed to update category"),
      () => t("Category updated successfully"),
    ),
  );
  const monitoring = useMutation(
    options(
      (monitored: boolean) =>
        api.PATCH("/api/v1/library/items/{id}", { params: { path }, body: { monitored } }),
      t("Failed to update monitoring"),
      (_data, monitored) => (monitored ? t("Monitoring enabled") : t("Monitoring disabled")),
    ),
  );
  const newSeasons = useMutation(
    options(
      (monitor_new_seasons: "all" | "none") =>
        api.PATCH("/api/v1/library/items/{id}", {
          params: { path },
          body: { monitor_new_seasons },
        }),
      t("Failed to update monitoring"),
      (_data, mode) =>
        mode === "all"
          ? t("New seasons will be monitored")
          : t("New seasons will not be monitored"),
    ),
  );
  const reset = useMutation(
    options(
      (_: undefined) => api.POST("/api/v1/library/items/{id}/category/reset", { params: { path } }),
      t("Failed to reset category"),
      (data) => {
        const updated = data as Detail | undefined;
        const label = updated?.category ? categoryOption(t, updated.category) : t("Unknown");
        return t("Category reset to auto-detected: %{category}", { category: label });
      },
    ),
  );
  const episode = useMutation(
    options(
      (v: { id: string; monitored: boolean }) =>
        api.PATCH("/api/v1/library/episodes/{id}", {
          params: { path: { id: v.id } },
          body: { monitored: v.monitored },
        }),
      t("Failed to update monitoring"),
      (_, v) => (v.monitored ? t("Episode monitoring enabled") : t("Episode monitoring disabled")),
    ),
  );
  const season = useMutation(
    options(
      (v: { season: number; monitored: boolean }) =>
        api.POST("/api/v1/library/items/{id}/seasons/{season}/monitoring", {
          params: { path: { id, season: v.season } },
          body: { monitored: v.monitored },
        }),
      t("Failed to update season monitoring"),
      (data, v) => {
        const count = (data as { updated?: number } | undefined)?.updated ?? 0;
        return v.monitored
          ? t.nt(
              "Monitoring enabled for %{count} episode in Season %{season}",
              "Monitoring enabled for %{count} episodes in Season %{season}",
              count,
              { season: v.season },
            )
          : t.nt(
              "Monitoring disabled for %{count} episode in Season %{season}",
              "Monitoring disabled for %{count} episodes in Season %{season}",
              count,
              { season: v.season },
            );
      },
    ),
  );
  const preset = useMutation(
    options(
      (p: Preset) =>
        api.POST("/api/v1/library/items/{id}/episode-monitoring", {
          params: { path },
          body: { preset: p },
        }),
      t("Failed to apply episode monitoring"),
      (data, p) => {
        const count = (data as { updated?: number } | undefined)?.updated ?? 0;
        return t.nt(
          "Applied '%{preset}' monitoring to %{count} episode",
          "Applied '%{preset}' monitoring to %{count} episodes",
          count,
          { preset: presetLabel(t, p) },
        );
      },
    ),
  );
  const seasonSubtitles = useMutation(
    options(
      (season: number) =>
        api.POST("/api/v1/subtitles/seasons/{season_number}/fetch", {
          params: { path: { season_number: season } },
          body: { media_item_id: id },
        }),
      t("An error occurred"),
      (_data, season) => t("Fetching subtitles for season %{number}...", { number: season }),
    ),
  );
  const autoItem = useMutation(
    options(
      (_v: { type: string; title: string }) =>
        api.POST("/api/v1/library/items/{id}/search", { params: { path } }),
      t("Could not queue the search"),
      (data, v) => itemSearchMessage(t, v.type, v.title, data?.conflict === true),
      false,
    ),
  );
  const autoSeason = useMutation(
    options(
      (season: number) =>
        api.POST("/api/v1/library/items/{id}/seasons/{season}/search", {
          params: { path: { id, season } },
        }),
      t("Could not queue the search"),
      (data, season) => seasonSearchMessage(t, season, data?.conflict === true),
      false,
    ),
  );
  const autoEpisode = useMutation(
    options(
      (v: { id: string; season: number; episode: number }) =>
        api.POST("/api/v1/library/episodes/{id}/search", { params: { path: { id: v.id } } }),
      t("Could not queue the search"),
      (data, v) => episodeSearchMessage(t, v.season, v.episode, data?.conflict === true),
      false,
    ),
  );
  return {
    category,
    monitoring,
    newSeasons,
    reset,
    episode,
    season,
    preset,
    seasonSubtitles,
    autoItem,
    autoSeason,
    autoEpisode,
  };
}

function apiErrorMessage(error: unknown): string | undefined {
  const inner = (error as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "message" in inner) {
    const message = String((inner as { message?: unknown }).message ?? "");
    return message || undefined;
  }
  return undefined;
}

function fileDeleteSuccessMessage(t: ReturnType<typeof useT>, mode: DeleteMode): string {
  if (mode === "permanent") {
    return t("Media file deleted, including the file on disk");
  }
  if (mode === "library_only") {
    return t("Media file removed from library, file kept on disk");
  }
  return t("Moved to trash. Restore it from Configuration > Trash until it's purged.");
}

function seasonDeleteSuccessMessage(
  t: ReturnType<typeof useT>,
  mode: DeleteMode,
  count: number,
): string {
  if (mode === "permanent") {
    return t.nt(
      "Deleted %{count} file, including from disk",
      "Deleted %{count} files, including from disk",
      count,
    );
  }
  if (mode === "library_only") {
    return t.nt(
      "Removed %{count} file from the library, kept on disk",
      "Removed %{count} files from the library, kept on disk",
      count,
    );
  }
  return t.nt("Moved %{count} file to trash", "Moved %{count} files to trash", count);
}

/** Delete controls on the media detail page (`MediaLive.Show`'s item, file and season deletes). */
function useDeletes(item: Detail) {
  const t = useT();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [itemDeleteOpen, setItemDeleteOpen] = useState(false);
  const [itemDeleteFiles, setItemDeleteFiles] = useState(true);
  const [fileToDelete, setFileToDelete] = useState<MediaFile | null>(null);
  const [seasonPlan, setSeasonPlan] = useState<SeasonFilePlan | null>(null);

  const removeItem = useMutation({
    mutationFn: async (deleteFiles: boolean) => {
      const { data, error, response } = await api.DELETE("/api/v1/library/items/{id}", {
        params: { path: { id: item.id }, query: { delete_files: deleteFiles } },
      });
      if (error || !response.ok) {
        throw new Error("delete failed", { cause: error });
      }
      return data ?? NO_REMOVAL;
    },
    onSuccess: (removal, deleteFiles) => {
      setItemDeleteOpen(false);
      showFlash(itemDeletedFlash(t, item.title, deleteFiles, removal));
      void refresh(queryClient);
      void navigate({ to: item.type === "tv_show" ? "/tv" : "/movies" });
    },
    onError: () => {
      setItemDeleteOpen(false);
      toastFlash("error", t("Failed to delete %{title}", { title: item.title }));
    },
  });

  const deleteFile = useMutation({
    mutationFn: async ({ file, mode }: { file: MediaFile; mode: DeleteMode }) => {
      try {
        const { data, error, response } = await api.DELETE("/api/v1/library/files/{id}", {
          params: { path: { id: file.id }, query: { mode } },
        });
        if (error || !response.ok) {
          let message = apiErrorMessage(error);
          if (!message) {
            try {
              const body = (await response.clone().json()) as {
                error?: { message?: string };
              } | null;
              message = body?.error?.message ?? undefined;
            } catch {
              // A response without a JSON error body falls back to the generic flash.
            }
          }
          return { ok: false, message };
        }
        return { ok: true, fileDeleteFailed: data?.file_delete_failed ?? false };
      } catch {
        return { ok: false };
      }
    },
    onSuccess: (result, { mode }) => {
      setFileToDelete(null);
      if (result.ok && result.fileDeleteFailed) {
        // `{:ok, _, :file_delete_failed}`: the row went, the file on disk stayed.
        toastFlash(
          "error",
          t(
            "Removed the file record, but the file on disk could not be deleted. Check the file permissions and remove it manually if needed.",
          ),
        );
      } else if (result.ok) {
        toastFlash("info", fileDeleteSuccessMessage(t, mode));
      } else {
        toastFlash(
          "error",
          result.message ? serverText(result.message) : t("Failed to delete media file"),
        );
      }
      void refresh(queryClient);
    },
    onError: () => {
      setFileToDelete(null);
      toastFlash("error", t("Failed to delete media file"));
    },
  });

  const deleteSeason = useMutation({
    mutationFn: async ({
      plan,
      mode,
      unmonitor,
    }: {
      plan: SeasonFilePlan;
      mode: DeleteMode;
      unmonitor: boolean;
    }) => {
      const failed = new Set<string>();
      await Promise.all(
        plan.files.map(async (file) => {
          try {
            const { error, response } = await api.DELETE("/api/v1/library/files/{id}", {
              params: { path: { id: file.id }, query: { mode } },
            });
            if (error || !response.ok) {
              failed.add(file.id);
            }
          } catch {
            failed.add(file.id);
          }
        }),
      );
      if (unmonitor) {
        const held = heldSeasonEpisodeIds(plan, failed);
        await Promise.all(
          plan.episodeIds
            .filter((id) => !held.has(id))
            .map(async (id) => {
              try {
                await api.PATCH("/api/v1/library/episodes/{id}", {
                  params: { path: { id } },
                  body: { monitored: false },
                });
              } catch {
                // The file deletes are what the dialog promised; a failed unmonitor is retried from the list.
              }
            }),
        );
      }
      return { okCount: plan.files.length - failed.size, failedCount: failed.size, mode };
    },
    onSuccess: ({ okCount, failedCount, mode }) => {
      toastFlash("info", seasonDeleteSuccessMessage(t, mode, okCount));
      if (failedCount > 0) {
        toastFlash(
          "error",
          t.nt(
            "%{count} file could not be removed",
            "%{count} files could not be removed",
            failedCount,
          ),
        );
      }
      void refresh(queryClient);
    },
    onError: () => toastFlash("error", t("Failed to delete media file")),
  });

  const openSeasonDelete = (seasonNumber: number) => {
    const plan = seasonFilePlan(item.seasons, seasonNumber);
    // `show_season_delete_confirm`: a season with no files at all opens nothing.
    if (plan.files.length === 0 && plan.blockedCount === 0) {
      return;
    }
    setSeasonPlan(plan);
  };

  return {
    itemDeleteOpen,
    setItemDeleteOpen,
    itemDeleteFiles,
    setItemDeleteFiles,
    removeItem,
    fileToDelete,
    setFileToDelete,
    deleteFile,
    seasonPlan,
    setSeasonPlan,
    deleteSeason,
    openSeasonDelete,
  };
}

type NextState = components["schemas"]["NextUpKind"];

/** `Helpers.next_episode_button_text/1`. */
function nextLabel(t: ReturnType<typeof useT>, state: NextState): string {
  return {
    continue: t("Continue Watching"),
    next: t("Play Next Episode"),
    start: t("Start Watching"),
  }[state];
}

/** The episode to play next (`load_next_episode/2`): one server read for the whole show. */
function useNextEpisode(item: Detail) {
  const next = useQuery({ ...nextUpQuery(item.id), enabled: item.type === "tv_show" }).data;
  if (item.type !== "tv_show" || !next) {
    return null;
  }
  const episode = item.seasons.flatMap((s) => s.episodes).find((e) => e.id === next.episode_id);
  return episode ? { episode, state: next.state } : null;
}

function Detail({ item }: { item: Detail }) {
  const t = useT();
  usePageTitle(item.title);
  const me = useMe().data;
  const today = todayIn(useTimeZone());
  const canEdit = canEditMedia(me?.role);
  const edits = useEdits(item.id);
  const deletes = useDeletes(item);
  const { downloads, summary } = useItemData();
  const search = useAutoSearch(item);
  const smartSpace = useShowSmartSpace(item.id, item.type === "tv_show");
  const [smartSpaceOpen, setSmartSpaceOpen] = useState(false);
  const [categoryOpen, setCategoryOpen] = useState(false);
  const [fixMatchOpen, setFixMatchOpen] = useState(false);
  const [renameOpen, setRenameOpen] = useState(false);
  const [moveOpen, setMoveOpen] = useState(false);
  const actions = useItemActions(item, () => setFixMatchOpen(true));
  const titles = useTitles({
    inherit: {
      mediaType: item.type,
      config: {
        monitored: item.monitored,
        qualityProfileId: item.quality_profile_id,
        searchNow: false,
      },
    },
  });
  const [searchTarget, setSearchTarget] = useState<ManualSearchTarget | null>(null);
  const openManualSearch = (target: ManualSearchTarget) => setSearchTarget(target);

  const backdrop = backdropUrl(item.backdrop_path);
  const original =
    item.original_title && item.original_title !== item.title ? item.original_title : null;
  const release = item.type === "tv_show" ? item.first_air_date : item.release_date;
  const runtime = formatRuntime(item.runtime);
  const links = externalLinks(item);
  const showStatus = item.type === "tv_show" && item.status ? SHOW_STATUS[item.status] : undefined;
  const episodes = item.seasons.flatMap((s) => s.episodes);
  const availableEpisodes = episodes.filter((e) => e.files.length > 0).length;
  const totalSize = item.seasons.reduce((n, s) => n + s.size, 0);
  const hasFiles = item.files.length > 0 || availableEpisodes > 0;
  const segments = useSegments(item.id, item.type === "tv_show");
  const next = useNextEpisode(item);
  const history = useQuery(historyQuery(item.id));
  // The column is kept while the events load, so the page does not jump.
  const showHistory = history.isPending || (history.data?.length ?? 0) > 0;
  const nextFile = next && bestFile(next.episode.files);
  const provider =
    item.type === "tv_show" && item.metadata_source_pinned
      ? { tmdb: "TMDB", tvdb: "TVDB" }[item.metadata_source ?? ""]
      : undefined;

  return (
    <div className="relative mb-4">
      {backdrop && (
        <div
          id="page-backdrop"
          className="pointer-events-none fixed inset-0 overflow-hidden lg:left-64"
          aria-hidden="true"
        >
          <img src={backdrop} alt="" className="h-full w-full object-cover opacity-30" />
          <div className="absolute inset-0 bg-gradient-to-b from-transparent from-0% via-base-200/85 via-35% to-base-200 to-60%" />
        </div>
      )}
      <div className="@container relative pt-5 pb-8 sm:pt-4 md:pt-10 lg:pt-8">
        <div
          id="page-grid"
          className={`grid grid-cols-1 gap-4 md:grid-cols-[16rem_minmax(0,1fr)] md:gap-6 lg:grid-cols-[20rem_minmax(0,1fr)] @7xl:-mb-20 @7xl:h-[calc(100dvh-4rem)] @7xl:grid-rows-[minmax(0,1fr)] ${
            showHistory
              ? "@7xl:grid-cols-[20rem_minmax(0,1fr)_20rem]"
              : "@7xl:grid-cols-[20rem_minmax(0,1fr)]"
          }`}
        >
          <HeroColumn
            item={item}
            canEdit={canEdit}
            play={
              next && nextFile
                ? {
                    href: playerUrl("episode", next.episode.id, nextFile.id, next.episode.title),
                    label: nextLabel(t, next.state),
                  }
                : null
            }
            autoSearching={edits.autoItem.isPending || search.searchingItem}
            onAutoSearch={() =>
              edits.autoItem.mutate(
                { type: item.type, title: item.title },
                { onSuccess: () => search.begin({ kind: "item" }) },
              )
            }
            onManualSearch={() =>
              openManualSearch(
                item.type === "movie"
                  ? { kind: "movie", mediaItemId: item.id, title: item.title, year: item.year }
                  : { kind: "show", mediaItemId: item.id, title: item.title },
              )
            }
            monitoringBusy={edits.monitoring.isPending}
            onToggleMonitored={() => edits.monitoring.mutate(!item.monitored)}
            onChangeCategory={() => setCategoryOpen(true)}
          />

          <div
            id="main-column"
            className="min-w-0 @7xl:overflow-x-hidden @7xl:overflow-y-auto @7xl:overscroll-contain @7xl:px-3 @7xl:pb-8 @7xl:[scrollbar-gutter:stable]"
          >
            <div className="mb-4 md:mb-6">
              <div className="mb-2 flex items-start justify-between gap-2 md:gap-4">
                <div className="min-w-0">
                  <h1 className="text-2xl font-bold sm:text-3xl md:text-4xl">{item.title}</h1>
                  {provider && (
                    <div
                      id="metadata-source-pinned-badge"
                      className="tooltip tooltip-bottom mt-1"
                      data-tip={t(
                        "Refresh keeps this show on this provider. Use Fix match to move it.",
                      )}
                    >
                      <span className="badge badge-outline badge-sm gap-1">
                        <HeroIcon name="lock-closed" className="h-3 w-3" />
                        {t("%{provider} (pinned)", { provider })}
                      </span>
                    </div>
                  )}
                </div>
                {canEdit && (
                  <div className="flex flex-shrink-0 flex-wrap items-center justify-end gap-0.5">
                    <TitleAction
                      id="refresh-metadata-button"
                      icon="arrow-path"
                      label={t("Refresh metadata")}
                      busy={actions.running?.action === "refresh"}
                      disabled={actions.running !== null}
                      onClick={actions.refresh}
                    />
                    <div className="tooltip tooltip-bottom" data-tip={t("Fix match")}>
                      <button
                        type="button"
                        id="fix-match-button"
                        className="btn btn-ghost btn-sm btn-square 2xl:btn-md"
                        aria-label={t("Fix match: this is the wrong title")}
                        onClick={() => setFixMatchOpen(true)}
                      >
                        <HeroIcon name="magnifying-glass" className="h-4 w-4 2xl:h-5 2xl:w-5" />
                      </button>
                    </div>
                    {hasFiles && (
                      <>
                        <TitleAction
                          id="rescan-files-button"
                          icon="folder-arrow-down"
                          label={t("Re-scan files")}
                          busy={
                            actions.running?.action === "rescan" && actions.running.season === null
                          }
                          disabled={actions.running !== null}
                          onClick={() => actions.rescan()}
                        />
                        <TitleAction
                          id="rename-files-button"
                          icon="document-text"
                          label={t("Rename files")}
                          onClick={() => setRenameOpen(true)}
                        />
                        <TitleAction
                          id="move-library-button"
                          icon="arrows-right-left"
                          label={t("Move to library")}
                          onClick={() => setMoveOpen(true)}
                        />
                      </>
                    )}
                    <div className="tooltip tooltip-left" data-tip={t("Delete")}>
                      <button
                        type="button"
                        id="delete-media-button"
                        className="btn btn-ghost btn-sm btn-square text-base-content/50 hover:text-error 2xl:btn-md"
                        aria-label={t("Delete")}
                        onClick={() => {
                          deletes.setItemDeleteFiles(true);
                          deletes.setItemDeleteOpen(true);
                        }}
                      >
                        <HeroIcon name="trash" className="h-4 w-4 2xl:h-5 2xl:w-5" />
                      </button>
                    </div>
                  </div>
                )}
              </div>
              {original && (
                <p className="mb-2 text-base text-base-content/70 md:text-lg">{original}</p>
              )}
              <div className="flex flex-wrap items-center gap-2 text-sm text-base-content/70 md:gap-3 md:text-base">
                {(release || item.year) && (
                  <span id="media-release-date" className="font-semibold">
                    {release ? formatDate(release, t) : item.year}
                  </span>
                )}
                {item.content_rating && (
                  <span id="media-content-rating" className="badge badge-outline badge-sm">
                    {item.content_rating}
                  </span>
                )}
                {item.vote_average != null && (
                  <span className="flex items-center gap-1">
                    <Icon name="star" solid className="h-4 w-4 text-warning" />
                    {item.vote_average.toFixed(1)}/10
                  </span>
                )}
                {runtime && <span>{runtime}</span>}
                {showStatus && <ShowStatusBadge status={showStatus} />}
                {canEdit ? (
                  <button
                    type="button"
                    className="inline-flex cursor-pointer items-center max-sm:min-h-6 [&>.badge]:transition-shadow hover:[&>.badge]:ring-2 hover:[&>.badge]:ring-primary"
                    title={t("Click to change category")}
                    aria-label={t("Click to change category")}
                    onClick={() => setCategoryOpen(true)}
                  >
                    <CategoryBadgeOrFallback item={item} />
                  </button>
                ) : (
                  <CategoryBadgeOrFallback item={item} />
                )}
              </div>
              {item.genres.length > 0 && (
                <div className="mt-3 flex flex-wrap gap-2">
                  {item.genres.map((g) => (
                    <span key={g} className="badge badge-outline">
                      {g}
                    </span>
                  ))}
                </div>
              )}
              {links.length > 0 && (
                <div id="media-external-links" className="mt-3 flex flex-wrap items-center gap-2">
                  {links.map((l) => (
                    <a
                      key={l.key}
                      id={`media-link-${l.key}`}
                      href={l.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="btn btn-ghost btn-xs gap-1"
                    >
                      {l.label} <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3" />
                    </a>
                  ))}
                </div>
              )}
            </div>

            <DownloadBanner item={item} downloads={downloads} summary={summary} canEdit={canEdit} />

            <Overview item={item} onOpenPerson={titles.openPerson} />

            {item.type === "tv_show" && <Recommendations item={item} titles={titles} />}

            {item.type === "tv_show" && episodes.length === 0 && <EpisodesFetching id={item.id} />}

            {item.type === "tv_show" && episodes.length > 0 && (
              <section
                id="seasons-episodes-section"
                className="card mb-4 bg-base-200 shadow-lg md:mb-6"
              >
                <div className="card-body p-4 pb-0">
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <h2 className="card-title text-lg">{t("Seasons & Episodes")}</h2>
                    <div className="flex flex-wrap items-center gap-2 text-sm sm:gap-4">
                      <span className="text-base-content/60">
                        {t.nt("%{count} season", "%{count} seasons", item.seasons.length)}
                      </span>
                      <span className="text-base-content/60">•</span>
                      <span className="text-success">
                        {t.nt("%{count} available", "%{count} available", availableEpisodes)}
                      </span>
                      <span className="text-base-content/60">/</span>
                      <span>{t.nt("%{count} total", "%{count} total", episodes.length)}</span>
                      <span className="text-base-content/60">•</span>
                      <span id="show-total-size" className="font-mono text-base-content/70">
                        {formatFileSize(totalSize)}
                      </span>
                      {canEdit && (
                        <label
                          className="flex cursor-pointer items-center gap-1.5 text-base-content/70"
                          title={t(
                            "Whether a season added later arrives monitored. Episodes added to a season you already have follow that season instead.",
                          )}
                        >
                          <input
                            type="checkbox"
                            id="monitor-new-seasons-toggle"
                            className="checkbox checkbox-xs"
                            checked={
                              item.monitor_new_seasons === "all" ||
                              item.monitor_new_seasons === "future"
                            }
                            onChange={(e) =>
                              edits.newSeasons.mutate(e.target.checked ? "all" : "none")
                            }
                          />
                          <span>{t("New seasons")}</span>
                        </label>
                      )}
                      {/* Elixir renders the menu for every role; a readonly user
                        sees the current preset and the disabled Smart Space
                        line, without the preset actions. */}
                      <EpisodeMonitoringMenu
                        episodes={episodes}
                        newSeasons={item.monitor_new_seasons}
                        today={today}
                        canEdit={canEdit}
                        onApply={(p) => edits.preset.mutate(p)}
                        smartSpace={
                          smartSpace.data
                            ? {
                                label: smartSpaceMenuLabel(t, smartSpace.data),
                                disabled: !canEdit,
                                onOpen: () => setSmartSpaceOpen(true),
                              }
                            : undefined
                        }
                      />
                    </div>
                  </div>
                </div>
                <div className="card-body p-4 pt-0 pb-0">
                  {segments?.enabled && !segments.available && <SegmentsUnavailable />}
                  <SeasonOrderControls item={item} canEdit={canEdit} />
                </div>
                <SeasonList
                  segments={
                    segments?.enabled && segments.available
                      ? (season) => (
                          <SegmentRow
                            itemId={item.id}
                            season={season}
                            status={segments.seasons.find((s) => s.season_number === season)}
                            canEdit={canEdit}
                          />
                        )
                      : undefined
                  }
                  onRescanSeason={canEdit ? (season) => actions.rescan(season) : undefined}
                  rescanningSeason={actions.running?.season}
                  seasons={item.seasons}
                  defaultSeason={next?.episode.season_number}
                  canEdit={canEdit}
                  onToggleEpisode={(e) =>
                    edits.episode.mutate({ id: e.id, monitored: !e.monitored })
                  }
                  onToggleSeason={(season, monitored) => edits.season.mutate({ season, monitored })}
                  onFetchSubtitles={
                    canEdit ? (season) => edits.seasonSubtitles.mutate(season) : undefined
                  }
                  fetchingSeason={
                    edits.seasonSubtitles.isPending
                      ? (edits.seasonSubtitles.variables ?? null)
                      : null
                  }
                  onDeleteSeasonFiles={canEdit ? deletes.openSeasonDelete : undefined}
                  onDeleteFile={canEdit ? deletes.setFileToDelete : undefined}
                  onAutoSearchSeason={
                    canEdit
                      ? (season) =>
                          edits.autoSeason.mutate(season, {
                            onSuccess: () => search.begin({ kind: "season", season }),
                          })
                      : undefined
                  }
                  autoSearchingSeason={
                    canEdit && edits.autoSeason.isPending
                      ? (edits.autoSeason.variables ?? null)
                      : search.searchingSeason
                  }
                  onAutoSearchEpisode={
                    canEdit
                      ? (episode) =>
                          edits.autoEpisode.mutate(
                            {
                              id: episode.id,
                              season: episode.season_number,
                              episode: episode.episode_number,
                            },
                            { onSuccess: () => search.begin({ kind: "episode", episode }) },
                          )
                      : undefined
                  }
                  autoSearchingEpisode={
                    canEdit && edits.autoEpisode.isPending
                      ? (edits.autoEpisode.variables?.id ?? null)
                      : search.searchingEpisode
                  }
                  onManualSearchSeason={(season) =>
                    openManualSearch({
                      kind: "season",
                      mediaItemId: item.id,
                      title: item.title,
                      seasonNumber: season,
                    })
                  }
                  onManualSearchEpisode={(episode) =>
                    openManualSearch({
                      kind: "episode",
                      mediaItemId: item.id,
                      episodeId: episode.id,
                      title: item.title,
                      seasonNumber: episode.season_number,
                      episodeNumber: episode.episode_number,
                      episodeTitle: episode.title,
                    })
                  }
                  smartSpace={
                    smartSpace.data
                      ? {
                          data: smartSpace.data,
                          canKeep: canEdit,
                          busy: smartSpace.busy,
                          onKeepSeason: smartSpace.onKeepSeason,
                          onKeepEpisode: smartSpace.onKeepEpisode,
                        }
                      : undefined
                  }
                />
              </section>
            )}

            <MediaFilesSection
              item={item}
              canEdit={canEdit}
              onDeleteFile={canEdit ? deletes.setFileToDelete : undefined}
            />

            <FranchiseSection item={item} titles={titles} />
            {item.type === "movie" && <Recommendations item={item} titles={titles} />}
          </div>

          {showHistory && (
            <aside
              id="history-rail"
              className="md:col-span-2 @7xl:col-span-1 @7xl:col-start-3 @7xl:row-start-1 @7xl:overflow-y-auto @7xl:overscroll-contain @7xl:px-2 @7xl:pb-8 @7xl:[scrollbar-gutter:stable]"
            >
              {history.data && <HistorySection events={history.data} />}
            </aside>
          )}
        </div>
      </div>
      {titles.dialogs}
      {categoryOpen && (
        <CategoryModal
          item={item}
          busy={edits.category.isPending || edits.reset.isPending}
          onClose={() => setCategoryOpen(false)}
          onSave={(category, lock) =>
            edits.category.mutate(
              { category, category_override: lock },
              { onSuccess: () => setCategoryOpen(false) },
            )
          }
          onReset={() => edits.reset.mutate(undefined, { onSuccess: () => setCategoryOpen(false) })}
        />
      )}
      {renameOpen && <RenameModal itemId={item.id} onClose={() => setRenameOpen(false)} />}
      {moveOpen && <MoveDialog ids={[item.id]} onClose={() => setMoveOpen(false)} />}
      {fixMatchOpen && <FixMatchModal item={item} onClose={() => setFixMatchOpen(false)} />}
      {smartSpaceOpen && (
        <SmartSpaceOverrideModal
          overrideRule={smartSpace.data?.override}
          busy={smartSpace.overrideMutation.isPending}
          onClose={() => setSmartSpaceOpen(false)}
          onSave={(draft) =>
            smartSpace.overrideMutation.mutate(draft, {
              onSuccess: () => setSmartSpaceOpen(false),
            })
          }
        />
      )}
      {searchTarget && (
        <ManualSearchModal
          key={`${searchTarget.kind}-${searchTarget.mediaItemId}-${"episodeId" in searchTarget ? searchTarget.episodeId : ""}-${"seasonNumber" in searchTarget ? searchTarget.seasonNumber : ""}`}
          target={searchTarget}
          canGrab={canEdit}
          onClose={() => setSearchTarget(null)}
        />
      )}
      {deletes.itemDeleteOpen && (
        <ItemDeleteModal
          itemId={item.id}
          title={item.title}
          deleteFiles={deletes.itemDeleteFiles}
          busy={deletes.removeItem.isPending}
          onToggle={deletes.setItemDeleteFiles}
          onClose={() => {
            deletes.setItemDeleteOpen(false);
            deletes.setItemDeleteFiles(true);
          }}
          onConfirm={() => deletes.removeItem.mutate(deletes.itemDeleteFiles)}
        />
      )}
      {deletes.fileToDelete && (
        <FileDeleteModal
          file={deletes.fileToDelete}
          busy={deletes.deleteFile.isPending}
          onClose={() => deletes.setFileToDelete(null)}
          onConfirm={(mode) => {
            const file = deletes.fileToDelete;
            deletes.setFileToDelete(null);
            if (file) {
              deletes.deleteFile.mutate({ file, mode });
            }
          }}
        />
      )}
      {deletes.seasonPlan && (
        <SeasonDeleteModal
          plan={deletes.seasonPlan}
          busy={deletes.deleteSeason.isPending}
          onClose={() => deletes.setSeasonPlan(null)}
          onConfirm={({ mode, unmonitor }) => {
            const plan = deletes.seasonPlan;
            deletes.setSeasonPlan(null);
            if (plan) {
              deletes.deleteSeason.mutate({ plan, mode, unmonitor });
            }
          }}
        />
      )}
    </div>
  );
}

/** One of the icon buttons beside the title. */
function TitleAction({
  id,
  icon,
  label,
  busy = false,
  disabled = false,
  onClick,
}: {
  id: string;
  icon: string;
  label: string;
  busy?: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <div className="tooltip tooltip-bottom" data-tip={label}>
      <button
        type="button"
        id={id}
        className="btn btn-ghost btn-sm btn-square 2xl:btn-md"
        aria-label={label}
        disabled={disabled}
        onClick={onClick}
      >
        {busy ? (
          <span className="loading loading-spinner loading-xs" />
        ) : (
          <HeroIcon name={icon} className="h-4 w-4 2xl:h-5 2xl:w-5" />
        )}
      </button>
    </div>
  );
}

function CategoryBadgeOrFallback({ item }: { item: Detail }) {
  const t = useT();
  return item.category ? (
    <CategoryBadge category={item.category} size="sm" override={item.category_override} />
  ) : (
    <span className="badge badge-ghost">{item.type === "movie" ? t("Movie") : t("TV Show")}</span>
  );
}

/** `/media/:id`, `/movies/:id` and `/tv/:id`: the same page; the type is not checked, as in Elixir. */
export function DetailPage() {
  const { id } = useParams({ strict: false }) as { id: string };
  const t = useT();
  const role = useMe().data?.role;
  const { data, isPending, isError } = useQuery(detailQuery(id));
  if (isPending) {
    return <span className="loading loading-spinner loading-lg" role="status" />;
  }
  if (isError) {
    return (
      <div role="alert" className="alert alert-error">
        {t("An error occurred")}
      </div>
    );
  }
  if (!data) {
    return <NotFound />;
  }
  return (
    <ItemDataProvider item={data} canEdit={canEditMedia(role)}>
      <FileMenuProvider>
        <Detail item={data} />
      </FileMenuProvider>
    </ItemDataProvider>
  );
}
