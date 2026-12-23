import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../api/client";
import { posterUrl } from "../../app/media";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { Modal } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";
import { Icon } from "./icons";
import {
  type Group,
  importKey,
  matchInput,
  mediaTypeLabel,
  resultTitle,
  type SearchResult,
  searchMediaType,
} from "./importModel";
import { useDebouncedValue } from "./useDebouncedValue";

export function ImportMatchModal({
  libraryPathId,
  libraryType,
  group,
  onClose,
  onResult,
  onRefresh,
}: {
  libraryPathId: string;
  libraryType: string;
  group: Group;
  onClose: () => void;
  onResult: (flash: Flash) => void;
  onRefresh: () => void;
}) {
  const t = useT();
  const mediaType = searchMediaType(libraryType, group.media_type);
  const [query, setQuery] = useState(group.suggested_title || group.display_title || "");
  const debounced = useDebouncedValue(query, 300);
  const [busy, setBusy] = useState(false);

  const trimmed = debounced.trim();
  const search = useQuery({
    queryKey: [...importKey, "match-search", mediaType, trimmed],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/metadata/discover", {
        params: { query: { type: mediaType, q: trimmed, page: "1" } },
      });
      if (!response.ok || !data) {
        throw new Error("search failed", { cause: error });
      }
      return data;
    },
    enabled: trimmed !== "",
    retry: false,
  });

  const searching =
    query.trim() !== "" &&
    (search.isFetching || query !== debounced || (trimmed !== "" && search.isPending));
  const failed = search.isError;
  const results = trimmed === "" ? [] : (search.data?.results ?? []);

  async function choose(result: SearchResult) {
    if (busy) {
      return;
    }
    setBusy(true);
    const { data, error, response } = await api.POST(
      "/api/v1/library/import/groups/{anchor_key}/match",
      {
        params: {
          path: { anchor_key: group.anchor_key },
          query: { library_path_id: libraryPathId },
        },
        body: matchInput(result),
      },
    );
    setBusy(false);
    if (response.ok && data) {
      onClose();
      onResult({ kind: "info", text: t("Updated the match for this group.") });
      onRefresh();
      return;
    }
    if (response.status === 404) {
      onClose();
      onResult({ kind: "error", text: t("That group is no longer available.") });
      onRefresh();
      return;
    }
    onResult({
      kind: "error",
      text: serverText(errorMessage(error) ?? "") || t("An error occurred"),
    });
  }

  return (
    <Modal id="match-search-modal" title={t("Change match")} onClose={onClose}>
      <form id="match-search-form" className="mt-3" onSubmit={(e) => e.preventDefault()}>
        <div className="relative">
          <Icon
            name="magnifying-glass"
            className="absolute left-3.5 top-1/2 h-4 w-4 -translate-y-1/2 opacity-50"
          />
          <input
            type="text"
            name="q"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("Search by title…")}
            className="input input-bordered w-full pl-10"
            // biome-ignore lint/a11y/noAutofocus: mirrors Elixir markup (UI parity)
            autoFocus
          />
        </div>
      </form>

      <div id="match-results" className="mt-4 flex max-h-96 flex-col gap-1.5 overflow-y-auto">
        {searching ? (
          <div className="flex justify-center py-8">
            <span className="loading loading-spinner loading-md text-primary" />
          </div>
        ) : (
          <div>
            {failed && (
              <div role="alert" className="alert alert-error mb-2 py-2 text-xs">
                <Icon name="exclamation-triangle" className="h-4 w-4 shrink-0" />
                <span>{t("Search failed. Try again.")}</span>
              </div>
            )}
            {!failed && results.length === 0 && (
              <div className="py-10 text-center text-sm text-base-content/60">
                <Icon name="film" className="mx-auto mb-2 h-8 w-8 opacity-30" />
                <p>{t("No results found.")}</p>
              </div>
            )}
            {results.map((result) => {
              const title = resultTitle(result);
              return (
                <button
                  key={`${result.provider_id}-${result.provider}`}
                  type="button"
                  id={`match-result-${result.provider_id}-${result.provider}`}
                  disabled={busy}
                  onClick={() => void choose(result)}
                  className="flex w-full items-center gap-3.5 rounded-xl border border-transparent p-2.5 text-left transition-colors hover:border-base-300 hover:bg-base-200"
                >
                  {result.poster_path ? (
                    <img
                      src={posterUrl(result.poster_path, "w92")}
                      alt=""
                      className="h-16 w-12 shrink-0 rounded-lg object-cover shadow-sm"
                    />
                  ) : (
                    <div className="flex h-16 w-12 shrink-0 items-center justify-center rounded-lg bg-base-300">
                      <Icon name="film" className="h-6 w-6 opacity-30" />
                    </div>
                  )}
                  <div className="min-w-0 flex-1">
                    <p className="flex items-center gap-1.5 truncate text-sm font-semibold">
                      <span className="truncate">{title}</span>
                    </p>
                    <p className="mt-1 flex items-center gap-1.5 text-xs text-base-content/60">
                      {result.year && <span className="font-mono">{result.year}</span>}
                      <span className="badge badge-ghost badge-xs font-medium">
                        {mediaTypeLabel(t, result.media_type)}
                      </span>
                    </p>
                  </div>
                  <Icon name="chevron-right" className="h-4 w-4 shrink-0 opacity-40" />
                </button>
              );
            })}
          </div>
        )}
      </div>

      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
      </div>
    </Modal>
  );
}
