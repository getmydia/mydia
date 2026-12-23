import { useEffect, useRef, useState } from "react";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { errorText } from "../../accounts/adminUi";
import {
  type BlockingDownload,
  type ExistingFilesSummary,
  type ManualIndexerProgress,
  type ManualSearchRequest,
  type ManualSearchResult,
  manualSearch,
  retestPausedIndexers,
} from "../api";
import { retestFlash } from "../presentation";
import type { Cardigann } from "./IndexerSearchStatus";

type IndexerSearchState = {
  status: "idle" | "searching" | "done" | "error";
  query: string;
  results: ManualSearchResult[];
  existingFiles: ExistingFilesSummary | null;
  blockingDownloads: BlockingDownload[];
  indexers: Record<string, ManualIndexerProgress>;
  cardigann: Cardigann | null;
  profile: boolean;
  /** Whether the client a torrent grab would use can choose files. */
  fileChoice: boolean;
  error: string | null;
};

const IDLE: IndexerSearchState = {
  status: "idle",
  query: "",
  results: [],
  existingFiles: null,
  blockingDownloads: [],
  indexers: {},
  cardigann: null,
  profile: true,
  fileChoice: false,
  error: null,
};

/**
 * A search of the indexers whose results and states arrive as each indexer
 * answers. `start` replaces the running search; `retry` searches one indexer
 * again, keeping what the others found.
 */
export function useIndexerSearch() {
  const t = useT();
  const [state, setState] = useState(IDLE);
  const current = useRef<{ request: ManualSearchRequest; controller: AbortController } | null>(
    null,
  );
  // The last search or retry to have started. Retries run after it, one at a
  // time, since each sends the results listed so far to be ranked with its own.
  const last = useRef<Promise<void>>(Promise.resolve());
  const listed = useRef<ManualSearchResult[]>([]);

  useEffect(() => () => current.current?.controller.abort(), []);

  const showResults = (results: ManualSearchResult[]) => {
    listed.current = results;
    setState((previous) => ({ ...previous, results }));
  };

  const updateIndexer = (id: string, change: Partial<ManualIndexerProgress>) =>
    setState((previous) => {
      const entry = previous.indexers[id];
      return entry
        ? { ...previous, indexers: { ...previous.indexers, [id]: { ...entry, ...change } } }
        : previous;
    });

  const runSearch = async (request: ManualSearchRequest, signal: AbortSignal) => {
    try {
      const response = await manualSearch(
        request,
        (event) => {
          if (signal.aborted) {
            return;
          }
          if (event.type === "start") {
            setState((previous) => ({
              ...previous,
              query: event.query,
              indexers: Object.fromEntries(event.indexers.map((row) => [row.indexer_id, row])),
              cardigann: event.cardigann ?? null,
              profile: event.profile,
              fileChoice: event.file_choice,
              existingFiles: event.existing_files ?? null,
              blockingDownloads: event.blocking_downloads,
            }));
          } else if (event.type === "indexer_result") {
            updateIndexer(event.indexer.indexer_id, event.indexer);
            showResults(event.indexer.results);
          }
        },
        signal,
      );
      if (signal.aborted) {
        return;
      }
      showResults(response.results);
      setState((previous) => ({
        ...previous,
        status: "done",
        query: response.query,
        existingFiles: response.existing_files ?? null,
        // The server listed these before it searched; a grab may have completed since.
        blockingDownloads: [
          ...response.blocking_downloads,
          ...previous.blockingDownloads.filter(
            (own) => !response.blocking_downloads.some((other) => other.id === own.id),
          ),
        ],
      }));
    } catch (error) {
      if (!signal.aborted) {
        setState((previous) => ({
          ...previous,
          status: "error",
          error: errorText(error, t("Search failed unexpectedly")),
        }));
      }
    }
  };

  /** `handle_retry_indexer/3`: searches one indexer again, keeping what the others found. */
  const retryIndexer = async (
    request: ManualSearchRequest,
    id: string,
    retestPaused: boolean,
    signal: AbortSignal,
  ) => {
    if (signal.aborted) {
      return;
    }
    const failed = (error: string) =>
      updateIndexer(id, { status: "error", error, result_count: 0, duration_ms: 0 });
    try {
      if (retestPaused) {
        try {
          const { kind, text } = retestFlash(t, await retestPausedIndexers(id));
          flash(kind, text);
        } catch (error) {
          flash("error", t("Retest failed: %{reason}", { reason: errorText(error, "") }));
        }
      }
      let settled = false;
      const response = await manualSearch(
        { ...request, indexer_ids: [id], known_results: listed.current.map((row) => row.result) },
        (event) => {
          if (event.type === "indexer_result" && !signal.aborted) {
            settled = true;
            updateIndexer(id, event.indexer);
          }
        },
        signal,
      );
      if (signal.aborted) {
        return;
      }
      if (settled) {
        showResults(response.results);
      } else {
        failed(t("Retry failed unexpectedly"));
      }
    } catch (error) {
      if (!signal.aborted) {
        failed(
          t("Retry failed: %{reason}", {
            reason: errorText(error, t("Search failed unexpectedly")),
          }),
        );
      }
    }
  };

  const start = (request: ManualSearchRequest) => {
    current.current?.controller.abort();
    const controller = new AbortController();
    current.current = { request, controller };
    listed.current = [];
    setState({ ...IDLE, status: "searching" });
    // StrictMode mounts twice in development; the first mount's search never leaves.
    last.current = Promise.resolve().then(() =>
      controller.signal.aborted ? undefined : runSearch(request, controller.signal),
    );
  };

  const retry = (id: string, retestPaused: boolean) => {
    const search = current.current;
    if (!search) {
      return;
    }
    updateIndexer(id, { status: "pending", error: null, paused: [] });
    last.current = last.current.then(() =>
      retryIndexer(search.request, id, retestPaused, search.controller.signal),
    );
  };

  /** Adds a download this dialog started to those that block another grab. */
  const addBlocking = (download: BlockingDownload) =>
    setState((previous) => ({
      ...previous,
      blockingDownloads: [
        ...previous.blockingDownloads.filter((other) => other.id !== download.id),
        download,
      ],
    }));

  return { state, start, retry, addBlocking };
}
