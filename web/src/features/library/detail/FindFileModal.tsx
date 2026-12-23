import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { useEventPayload } from "../../../app/events";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { formatFileSize } from "../PosterCard";
import { useDebouncedValue } from "../useDebouncedValue";
import type { Detail, Episode, T } from "./model";
import { answer, errorCode, useRefreshLibrary } from "./request";

type Suggestion = components["schemas"]["LibraryFileSuggestion"];
type Run = { id: string; status: string; error?: string | null };

/** A large scan reports far more often than the list needs to be read again. */
const REFRESH_MS = 1000;

const two = (n: number) => String(n).padStart(2, "0");
const code = (season: number, episode: number) => `S${two(season)}E${two(episode)}`;

function reasonLabels(t: T, { reasons }: Suggestion): string[] {
  const labels: string[] = [];
  if (reasons.same_title) {
    labels.push(t("Parked from this title"));
  }
  if (reasons.title_similarity != null) {
    labels.push(t("Title %{percent}%", { percent: Math.round(reasons.title_similarity * 100) }));
  }
  if (reasons.year != null) {
    labels.push(String(reasons.year));
  }
  if (reasons.episode) {
    labels.push(code(reasons.episode.season_number, reasons.episode.episode_number));
  }
  return labels;
}

function attachError(t: T, error: unknown): string {
  switch (errorCode(error)) {
    case "taken":
      return t("That file was just taken by another item");
    case "wrong_kind":
      return t("That file is not the right kind for this item");
    case "file_missing":
      return t("That file is no longer on disk");
    case "queued":
      return t("That file is already being imported or deleted");
    case "library_missing":
      return t("That file's library is gone");
    case "not_found":
      return t("That episode is not on this page");
    default:
      return t("Could not attach that file");
  }
}

/** The scans this dialog started, by run id, and the files they turn up. */
function useScans(onProgress: () => void) {
  const t = useT();
  const [scanning, setScanning] = useState<Map<string, string>>(new Map());
  // A short scan can end before the request that started it is answered.
  const ended = useRef(new Set<string>());
  const pending = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (pending.current !== null) {
        window.clearTimeout(pending.current);
      }
    },
    [],
  );
  const refreshSoon = () => {
    pending.current ??= window.setTimeout(() => {
      pending.current = null;
      onProgress();
    }, REFRESH_MS);
  };
  useEventPayload("library.import_run_updated", (payload) => {
    const run = (payload as { run?: Run } | null)?.run;
    if (!run) {
      return;
    }
    const active = run.status === "running" || run.status === "stopping";
    if (!active) {
      ended.current.add(run.id);
    }
    if (!scanning.has(run.id)) {
      return;
    }
    if (!active) {
      setScanning((runs) => new Map([...runs].filter(([id]) => id !== run.id)));
      if (run.status === "failed") {
        flash("error", t("Scan failed: %{error}", { error: run.error ?? "" }));
      }
    }
    refreshSoon();
  });
  const track = (scans: { run_id: string; library: string }[]) => {
    const running = scans.filter((s) => !ended.current.has(s.run_id));
    setScanning(
      (runs) => new Map([...runs, ...running.map((s) => [s.run_id, s.library] as const)]),
    );
    refreshSoon();
  };
  return { libraries: [...new Set(scanning.values())], track };
}

/**
 * `FindFileComponents.find_file_modal/1`: the files of the libraries that no item owns, ranked
 * as files for a movie or an episode that has none.
 */
export function FindFileModal({
  item,
  episode,
  onClose,
}: {
  item: Detail;
  episode?: Episode;
  onClose: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const refreshLibrary = useRefreshLibrary();
  const [query, setQuery] = useState("");
  const q = useDebouncedValue(query);
  const path = { id: item.id };
  const key = [...libraryKey, "file-suggestions", item.id, episode?.id ?? null];
  const reload = () => void queryClient.invalidateQueries({ queryKey: key });

  const suggestions = useQuery({
    queryKey: [...key, q],
    placeholderData: keepPreviousData,
    queryFn: async () =>
      (
        await answer(
          api.GET("/api/v1/library/items/{id}/file-suggestions", {
            params: { path, query: { episode_id: episode?.id, q: q || undefined } },
          }),
        )
      ).files,
  });
  const { libraries, track } = useScans(reload);
  const scan = useMutation({
    mutationFn: () =>
      answer(
        api.POST("/api/v1/library/items/{id}/file-suggestions/scan", {
          params: { path },
          body: { episode_id: episode?.id },
        }),
      ),
    onSuccess: ({ scans }) => track(scans),
    onError: () => flash("error", t("An error occurred")),
  });
  const attach = useMutation({
    mutationFn: (candidate: string) =>
      answer(
        api.POST("/api/v1/library/items/{id}/file-suggestions/attach", {
          params: { path },
          body: { candidate_id: candidate, episode_id: episode?.id },
        }),
      ),
    onSuccess: ({ name }) => {
      flash("info", t("Attached %{file}", { file: name }));
      refreshLibrary();
      onClose();
    },
    onError: (error) => {
      flash("error", attachError(t, error));
      reload();
    },
  });

  const title = episode ? code(episode.season_number, episode.episode_number) : item.title;
  const files = suggestions.data ?? [];
  return (
    <div
      id="find-file-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="find-file-title"
    >
      <div className="modal-box max-w-3xl">
        <h3 id="find-file-title" className="mb-1 text-lg font-bold">
          {t("Find a file for %{title}", { title })}
        </h3>
        <p className="mb-4 text-sm text-base-content/60">
          {t("Files in your libraries that no item owns yet, best matches first.")}
        </p>

        <div className="mb-4 flex gap-2">
          <form id="find-file-search" className="flex-1" onSubmit={(e) => e.preventDefault()}>
            <label className="input input-bordered flex w-full items-center gap-2">
              <HeroIcon name="magnifying-glass" className="h-4 w-4 opacity-60" />
              <input
                type="text"
                name="query"
                value={query}
                placeholder={t("Search by path")}
                aria-label={t("Search by path")}
                className="grow"
                onChange={(e) => setQuery(e.target.value)}
              />
            </label>
          </form>
          <button
            id="find-file-scan"
            type="button"
            className="btn btn-outline"
            disabled={scan.isPending}
            onClick={() => scan.mutate()}
          >
            <HeroIcon name="arrow-path" className="h-4 w-4" /> {t("Scan for new files")}
          </button>
        </div>

        {libraries.length > 0 && (
          <div id="find-file-scanning" role="status" className="alert alert-info mb-4 py-2">
            <span className="loading loading-spinner loading-sm" />
            <span className="text-sm">
              {t("Scanning %{libraries}...", { libraries: libraries.join(", ") })}
            </span>
          </div>
        )}

        {suggestions.isPending ? (
          <div className="flex justify-center py-10">
            <span className="loading loading-spinner loading-lg" role="status" />
          </div>
        ) : suggestions.isError ? (
          <div role="alert" className="alert alert-error">
            {t("An error occurred")}
          </div>
        ) : files.length === 0 ? (
          <div id="find-file-empty" className="py-10 text-center text-base-content/60">
            <HeroIcon
              name="document-magnifying-glass"
              className="mx-auto mb-2 h-10 w-10 opacity-40"
            />
            <p className="text-sm">
              {t("No likely files found. Try a search, or scan for new files.")}
            </p>
          </div>
        ) : (
          <ul className="max-h-[60vh] divide-y divide-base-300 overflow-y-auto">
            {files.map((file) => (
              <li
                key={file.candidate_id}
                id={`find-file-candidate-${file.candidate_id}`}
                className="flex items-center gap-3 rounded px-2 py-3 transition-colors hover:bg-base-200/50"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate font-mono text-sm" title={file.name}>
                    {file.name}
                  </div>
                  <div className="truncate text-xs text-base-content/60" title={file.folder}>
                    {file.folder} · {formatFileSize(file.size)}
                  </div>
                  <div className="mt-1 flex flex-wrap gap-1">
                    {reasonLabels(t, file).map((label) => (
                      <span key={label} className="badge badge-ghost badge-sm">
                        {label}
                      </span>
                    ))}
                  </div>
                </div>
                <button
                  id={`find-file-attach-${file.candidate_id}`}
                  type="button"
                  className="btn btn-primary btn-sm"
                  disabled={attach.isPending}
                  onClick={() => attach.mutate(file.candidate_id)}
                >
                  {t("Attach")}
                </button>
              </li>
            ))}
          </ul>
        )}

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
