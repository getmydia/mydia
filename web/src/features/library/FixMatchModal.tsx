import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { FormEvent } from "react";
import { useId, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { posterUrl } from "../../app/media";
import { flash as toastFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { SegmentedControl } from "../collections/SegmentedControl";
import { Icon } from "./icons";
import { libraryKey } from "./ListingPage";

type FixMatchResult = components["schemas"]["FixMatchResult"];
type FixMatchState = components["schemas"]["FixMatchState"];

/** The detail fields Fix Match reads. */
export type FixMatchItem = {
  id: string;
  type: string;
  title: string;
  year?: number | null;
};

const fixMatchStateKey = (id: string) => [...libraryKey, "fix-match", id] as const;

function providerLabel(provider: string): string {
  return provider === "tvdb" ? "TVDB" : "TMDB";
}

function titleWithYear(title: string, year: number | null | undefined): string {
  return year ? `${title} (${year})` : title;
}

/** The `{"error": "..."}` message a failed request carries, when it has one. */
function errorText(error: unknown): string | null {
  if (typeof error === "string" && error !== "") {
    return serverText(error);
  }
  if (typeof error === "object" && error !== null && "error" in error) {
    const message = (error as { error?: unknown }).error;
    if (typeof message === "string" && message !== "") {
      return serverText(message);
    }
  }
  return null;
}

/**
 * `FixMatchModal.fix_match_modal/1`: search-then-confirm picker for
 * re-pointing a wrongly matched item at the title it really is. Searches the
 * provider in `provider` (the item's own by default; a TV show can toggle to
 * the other one) with the operator's query, since the stored title is the
 * wrong one.
 */
export function FixMatchModal({ item, onClose }: { item: FixMatchItem; onClose: () => void }) {
  const t = useT();
  const stateQuery = useQuery({
    queryKey: fixMatchStateKey(item.id),
    queryFn: async (): Promise<FixMatchState> => {
      const { data, error, response } = await api.GET("/api/v1/media/{id}/fix-match", {
        params: { path: { id: item.id } },
      });
      if (error || !response.ok || !data) {
        throw new Error(errorText(error) ?? t("Could not change the match"), { cause: error });
      }
      return data;
    },
  });

  if (stateQuery.isPending) {
    return (
      <div className="modal modal-open" role="dialog" aria-modal="true" aria-label={t("Fix match")}>
        <div className="modal-box flex justify-center">
          <span className="loading loading-spinner loading-lg" role="status" />
        </div>
      </div>
    );
  }
  if (stateQuery.isError || !stateQuery.data) {
    return (
      <div className="modal modal-open" role="dialog" aria-modal="true" aria-label={t("Fix match")}>
        <div className="modal-box max-w-xl">
          <div role="alert" className="alert alert-error mb-4">
            <span>{stateQuery.error?.message ?? t("Could not change the match")}</span>
          </div>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
          </div>
        </div>
        {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
        {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
        <div className="modal-backdrop" onClick={onClose} />
      </div>
    );
  }
  return <FixMatchDialog item={item} state={stateQuery.data} onClose={onClose} />;
}

function FixMatchDialog({
  item,
  state,
  onClose,
}: {
  item: FixMatchItem;
  state: FixMatchState;
  onClose: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const titleId = useId();
  const initialProvider = state.provider;
  const [step, setStep] = useState<"search" | "confirm">("search");
  const [provider, setProvider] = useState(state.provider);
  const providerRef = useRef(state.provider);
  const [query, setQuery] = useState(item.title);
  const [year, setYear] = useState(item.year ? String(item.year) : "");
  const [results, setResults] = useState<FixMatchResult[]>([]);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [picked, setPicked] = useState<FixMatchResult | null>(null);
  const [adopting, setAdopting] = useState(false);

  const currentId = provider === initialProvider ? state.current_provider_id : null;

  const runSearch = async (nextQuery: string, nextYear: string, nextProvider: string) => {
    const trimmed = nextQuery.trim();
    if (trimmed === "") {
      return;
    }
    setSearching(true);
    setSearchError(null);
    try {
      const { data, error, response } = await api.POST("/api/v1/media/{id}/fix-match/search", {
        params: { path: { id: item.id } },
        body: {
          query: trimmed,
          year: nextYear.trim() === "" ? null : nextYear.trim(),
          provider: nextProvider,
        },
      });
      // A result tagged with a provider the modal has since toggled away from
      // is dropped; the newer search is still in flight.
      if (providerRef.current !== nextProvider) {
        return;
      }
      if (error || !response.ok || !data) {
        setResults([]);
        setSearchError(errorText(error) ?? t("Search failed unexpectedly"));
        return;
      }
      setResults(data.results);
    } catch {
      if (providerRef.current === nextProvider) {
        setResults([]);
        setSearchError(t("Search failed unexpectedly"));
      }
    } finally {
      if (providerRef.current === nextProvider) {
        setSearching(false);
      }
    }
  };

  const switchProvider = (next: string) => {
    if (next === provider) {
      return;
    }
    providerRef.current = next;
    setProvider(next);
    setResults([]);
    setStep("search");
    setPicked(null);
    setSearchError(null);
    if (query.trim() !== "") {
      void runSearch(query, year, next);
    }
  };

  const pick = (result: FixMatchResult) => {
    const sameIdentity = currentId !== null && result.provider_id === currentId;
    if (!sameIdentity) {
      setStep("confirm");
      setPicked(result);
    }
  };

  const back = () => {
    setStep("search");
    setPicked(null);
  };

  const adopt = async () => {
    if (!picked || adopting) {
      return;
    }
    setAdopting(true);
    const { data, error, response } = await api.POST("/api/v1/media/{id}/fix-match/adopt", {
      params: { path: { id: item.id } },
      body: {
        provider_id: picked.provider_id,
        provider,
        candidate_provider: picked.provider,
      },
    });
    setAdopting(false);
    if (error || !response.ok || !data) {
      onClose();
      toastFlash("error", errorText(error) ?? t("Could not change the match"));
      return;
    }
    onClose();
    toastFlash("info", t("Match changed to %{title}", { title: data.title }));
    await queryClient.invalidateQueries({ queryKey: [...libraryKey] });
  };

  const submitSearch = (event: FormEvent) => {
    event.preventDefault();
    void runSearch(query, year, provider);
  };

  return (
    <div
      id="fix-match-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
    >
      <div className="modal-box max-w-xl">
        <h3 id={titleId} className="mb-1 text-lg font-bold">
          {t("Fix match")}
        </h3>

        {step === "search" ? (
          <>
            <p className="mb-4 text-sm opacity-75">
              {t("Search %{provider} for the title this really is.", {
                provider: providerLabel(provider),
              })}
            </p>
            {item.type === "tv_show" && (
              <div className="mb-3">
                <SegmentedControl
                  id="fix-match-provider-toggle"
                  value={provider}
                  onChange={switchProvider}
                  label={t("Metadata provider")}
                  segments={[
                    { value: "tvdb", label: "TVDB", id: "fix-match-provider-tvdb" },
                    { value: "tmdb", label: "TMDB", id: "fix-match-provider-tmdb" },
                  ]}
                />
              </div>
            )}
            <form id="fix-match-search-form" onSubmit={submitSearch} className="mb-4 flex gap-2">
              <div className="flex-1">
                <input
                  type="text"
                  placeholder={t("Title")}
                  aria-label={t("Title")}
                  className="input input-bordered w-full"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </div>
              <div className="w-24">
                <input
                  type="text"
                  inputMode="numeric"
                  placeholder={t("Year")}
                  aria-label={t("Year")}
                  className="input input-bordered w-full"
                  value={year}
                  onChange={(e) => setYear(e.target.value)}
                />
              </div>
              <button
                type="submit"
                id="fix-match-search-submit"
                className="btn btn-primary"
                disabled={searching}
                aria-label={t("Search")}
              >
                {searching ? (
                  <span className="loading loading-spinner loading-sm" />
                ) : (
                  <Icon name="magnifying-glass" className="h-4 w-4" />
                )}
              </button>
            </form>

            {searchError && (
              <div role="alert" className="alert alert-error mb-4">
                <Icon name="exclamation-triangle" className="h-5 w-5" />
                <span>{searchError}</span>
              </div>
            )}

            <div className="max-h-80 space-y-2 overflow-y-auto">
              {results.map((result) => {
                const isCurrent = currentId !== null && result.provider_id === currentId;
                return (
                  <button
                    key={result.provider_id}
                    id={`fix-match-candidate-${result.provider_id}`}
                    type="button"
                    disabled={isCurrent}
                    onClick={() => pick(result)}
                    className="btn btn-ghost h-auto w-full justify-start rounded-lg border-2 border-base-300 p-3 text-left normal-case transition-colors hover:border-primary hover:bg-primary/5"
                  >
                    {result.poster_path && (
                      <img
                        src={posterUrl(result.poster_path, "w92")}
                        className="w-10 rounded"
                        alt=""
                      />
                    )}
                    <div className="flex-1">
                      <div className="font-medium">
                        {result.title}
                        {result.year && (
                          <span className="font-normal opacity-60"> ({result.year})</span>
                        )}
                      </div>
                      <div className="mt-0.5 font-mono text-xs opacity-50">
                        {t("%{provider} ID %{id}", {
                          provider: providerLabel(provider),
                          id: result.provider_id,
                        })}
                      </div>
                    </div>
                    {isCurrent && <span className="badge badge-ghost">{t("Current match")}</span>}
                  </button>
                );
              })}
            </div>
          </>
        ) : (
          <>
            {picked && (
              <p className="mb-3">
                {t("Change %{from} to %{to}?", {
                  from: titleWithYear(item.title, item.year),
                  to: titleWithYear(picked.title ?? "", picked.year),
                })}
              </p>
            )}
            {item.type === "tv_show" ? (
              <div className="alert alert-warning text-sm">
                <Icon name="exclamation-triangle" className="h-5 w-5" />
                <span>
                  {t(
                    "Episodes are rebuilt from %{provider}. Files go back to Import to be matched to the new episodes. Per-episode watch history is reset.",
                    { provider: providerLabel(provider) },
                  )}
                </span>
              </div>
            ) : (
              <p className="text-sm opacity-75">{t("Files stay attached.")}</p>
            )}
          </>
        )}

        <div className="modal-action">
          {step === "confirm" && (
            <button type="button" className="btn btn-ghost" onClick={back}>
              {t("Back")}
            </button>
          )}
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          {step === "confirm" && (
            <button
              type="button"
              id="fix-match-confirm"
              className="btn btn-primary"
              disabled={adopting}
              onClick={() => {
                void adopt();
              }}
            >
              {adopting && <span className="loading loading-spinner loading-sm" />}
              {t("Confirm")}
            </button>
          )}
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
