import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText, type Flash, FlashBanner } from "../accounts/adminUi";
import {
  CooldownBadge,
  FlareSolverrModal,
  FlareSolverrRow,
  StatsStrip,
  StatsWindowToggle,
} from "./AdminParts";
import {
  AdminList,
  AdminPage,
  AdminRow,
  AdminSection,
  EnvLockBadge,
  RowAction,
  RowActions,
} from "./adminChrome";
import {
  addDefinition,
  cardigannEngineQuery,
  definitionsQuery,
  deleteIndexer,
  disableDefinition,
  enableDefinition,
  flaresolverrQuery,
  type IndexerCardigannDefinition,
  type IndexerListItem,
  indexersKeys,
  indexersQuery,
  removeDefinition,
  retestPausedIndexers,
  type StatsWindow,
  searchStatsQuery,
  setDefinitionFlaresolverr,
  syncDefinitions,
  testDefinition,
  testIndexer,
  trackersQuery,
  useCardigannEngineEvents,
} from "./api";
import { DefinitionConfigModal, LibraryBrowserModal } from "./CardigannLibrary";
import { useDefinitionLogin } from "./DefinitionLogin";
import { EngineSection } from "./EngineSection";
import { HeroIcon } from "./heroicon";
import { IndexerModal } from "./IndexerModal";
import {
  healthStatusBadgeClass,
  healthStatusLabel,
  healthVersion,
  libraryTypeBadgeClass,
  libraryTypeLabel,
  needsLibraryConfig,
  pausedIndexers,
  pausedSummary,
  retestFlash,
  shownEngine,
  type Translate,
} from "./presentation";
import { TrackerTermsSection } from "./TrackerTerms";
import { ConfirmDialog } from "./ui";
import { VerifiedBadge } from "./VerifiedBadge";

/** `format_indexer_type/1`: product names (prowlarr, jackett) capitalised. */
function indexerKindLabel(type: string) {
  return type.charAt(0).toUpperCase() + type.slice(1);
}

function isRuntimeIndexer(id: string) {
  return id.startsWith("runtime::");
}

function libraryTestFlash(
  t: Translate,
  result: {
    success: boolean;
    status: string;
    message: string;
    response_time_ms?: number | null;
    error?: string | null;
  },
) {
  if (result.success && result.status === "degraded") {
    return {
      kind: "error" as const,
      text: t("%{message} (%{ms}ms)", {
        message: result.message,
        ms: result.response_time_ms ?? 0,
      }),
    };
  }
  if (result.success) {
    return {
      kind: "info" as const,
      text: t("%{message} (%{ms}ms)", {
        message: result.message,
        ms: result.response_time_ms ?? 0,
      }),
    };
  }
  return {
    kind: "error" as const,
    text: t("%{message}: %{error}", {
      message: result.message,
      error: result.error ? serverText(result.error) : t("Unknown error"),
    }),
  };
}

export function AdminIndexersPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [indexerModal, setIndexerModal] = useState<{ id: string | null } | null>(null);
  const [deletingIndexer, setDeletingIndexer] = useState<IndexerListItem | null>(null);
  const [browserOpen, setBrowserOpen] = useState(false);
  const [flaresolverrOpen, setFlaresolverrOpen] = useState(false);
  const [configDefinition, setConfigDefinition] = useState<IndexerCardigannDefinition | null>(null);
  const [deletingLibrary, setDeletingLibrary] = useState<IndexerCardigannDefinition | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Indexers")} · Mydia`;
  }, [t]);

  const indexers = useQuery(indexersQuery());
  const definitions = useQuery(definitionsQuery());
  const trackers = useQuery(trackersQuery());
  const flaresolverr = useQuery(flaresolverrQuery());
  const engine = useQuery(cardigannEngineQuery());
  useCardigannEngineEvents();
  const [statsWindow, setStatsWindow] = useState<StatsWindow>("day");
  const stats = useQuery(searchStatsQuery(statsWindow));
  const libraryDefinitions = (definitions.data ?? []).filter((definition) => definition.in_library);

  const refreshList = () => queryClient.invalidateQueries({ queryKey: indexersKeys.list() });
  const refreshDefinitions = () =>
    queryClient.invalidateQueries({ queryKey: ["indexers", "definitions"] });

  const testConnection = useMutation({
    mutationFn: (id: string) => testIndexer(id),
    onSuccess: (health) => {
      if (health?.status === "healthy") {
        const version = healthVersion(health) ?? t("unknown");
        setFlash({
          kind: "info",
          text: t("Indexer connection successful! Version: %{version}", { version }),
        });
      } else {
        setFlash({
          kind: "error",
          text: t("Indexer connection failed: %{error}", {
            error: health?.error ? serverText(health.error) : t("Unknown error"),
          }),
        });
      }
    },
    onError: (err) =>
      setFlash({
        kind: "error",
        text: t("Indexer connection failed: %{error}", {
          error: errorText(err, t("Unknown error")),
        }),
      }),
    onSettled: () => {
      void refreshList();
    },
  });

  const [retesting, setRetesting] = useState<readonly string[]>([]);
  const retestPaused = useMutation({
    mutationFn: (id: string) => retestPausedIndexers(id),
    onMutate: (id) => setRetesting((ids) => [...ids, id]),
    onSuccess: (result) => setFlash(retestFlash(t, result)),
    onError: (err) =>
      setFlash({
        kind: "error",
        text: t("Retest failed: %{reason}", { reason: errorText(err, t("Unknown error")) }),
      }),
    onSettled: (_data, _error, id) => {
      setRetesting((ids) => ids.filter((other) => other !== id));
      void refreshList();
    },
  });

  const removeIndexer = useMutation({
    mutationFn: (id: string) => deleteIndexer(id),
    onSuccess: () => {
      setDeletingIndexer(null);
      setFlash({ kind: "info", text: t("Indexer deleted successfully") });
      void refreshList();
    },
    onError: (err) => {
      setDeletingIndexer(null);
      setFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const toggleDefinition = useMutation({
    mutationFn: (definition: IndexerCardigannDefinition) =>
      definition.enabled ? disableDefinition(definition.id) : enableDefinition(definition.id),
    onSuccess: (updated) => {
      setFlash({
        kind: "info",
        text: updated.enabled
          ? t("%{name} enabled", { name: updated.name })
          : t("%{name} disabled", { name: updated.name }),
      });
      void refreshDefinitions();
    },
    onError: (err) => setFlash({ kind: "error", text: errorText(err, t("An error occurred")) }),
  });

  const removeLibrary = useMutation({
    mutationFn: (id: string) => removeDefinition(id),
    onSuccess: (updated) => {
      setDeletingLibrary(null);
      setFlash({ kind: "info", text: t("%{name} removed", { name: updated.name }) });
      void refreshDefinitions();
    },
    onError: (err) => {
      setDeletingLibrary(null);
      setFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const testLibrary = useMutation({
    mutationFn: (id: string) => testDefinition(id),
    onSuccess: (result) => {
      setFlash(libraryTestFlash(t, result));
      void refreshDefinitions();
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: t("Failed to test connection: %{reason}", {
          reason: errorText(err, t("Unknown error")),
        }),
      });
    },
  });

  const toggleFlaresolverr = useMutation({
    mutationFn: (definition: IndexerCardigannDefinition) =>
      setDefinitionFlaresolverr(definition.id, { enabled: !definition.flaresolverr_enabled }),
    onSuccess: (updated) => {
      setFlash({
        kind: "info",
        text: updated.flaresolverr_enabled
          ? t("FlareSolverr enabled for %{name}", { name: updated.name })
          : t("FlareSolverr disabled for %{name}", { name: updated.name }),
      });
      void refreshDefinitions();
    },
    onError: (err) => setFlash({ kind: "error", text: errorText(err, t("An error occurred")) }),
  });

  const toggleBrowserDefinition = useMutation({
    mutationFn: (definition: IndexerCardigannDefinition) =>
      definition.in_library ? removeDefinition(definition.id) : addDefinition(definition.id),
    onSuccess: () => {
      void refreshDefinitions();
    },
    onError: (err) => setFlash({ kind: "error", text: errorText(err, t("An error occurred")) }),
  });

  const sync = useMutation({
    mutationFn: () => syncDefinitions(),
    onSuccess: (stats) => {
      setFlash({
        kind: "info",
        text: t("Sync completed: %{created} created, %{updated} updated, %{failed} failed", {
          created: stats.created,
          updated: stats.updated,
          failed: stats.failed,
        }),
      });
      void refreshDefinitions();
    },
    onError: (err) =>
      setFlash({
        kind: "error",
        text: t("Sync failed: %{reason}", {
          reason: errorText(err, t("Unknown error")),
        }),
      }),
  });

  const login = useDefinitionLogin({
    onFlash: setFlash,
    onLoggedIn: () => void refreshDefinitions(),
  });

  const indexerRows = indexers.data ?? [];
  const loaded =
    indexers.data !== undefined && definitions.data !== undefined && engine.data !== undefined;
  const noIndexers =
    indexers.data !== undefined &&
    definitions.data !== undefined &&
    indexerRows.length === 0 &&
    libraryDefinitions.length === 0;

  const fs = flaresolverr.data;
  const flaresolverrAvailable = Boolean(fs?.configured && fs.status !== "disabled");
  const engineStatus = engine.data;
  // While they are disabled, the engine is only worth a mention if it matters:
  // for the indexers there are, or for a choice or a file someone left. Once
  // shown it stays, or undoing the choice would take the section away.
  const engineMatters =
    engineStatus !== undefined &&
    (engineStatus.enabled ||
      libraryDefinitions.length > 0 ||
      engineStatus.desired === "prowlarr" ||
      engineStatus.cache_bytes != null);
  const [engineShown, setEngineShown] = useState(false);
  if (engineMatters && !engineShown) {
    setEngineShown(true);
  }
  const libraryVisible = libraryDefinitions.length > 0 || Boolean(engineStatus?.enabled);
  const statsFor = (id: string) => stats.data?.[id] ?? [];
  const closeDropdown = () => {
    const active = document.activeElement;
    if (active instanceof HTMLElement) {
      active.blur();
    }
  };

  return (
    <AdminPage
      page="indexers"
      count={loaded ? indexerRows.length + libraryDefinitions.length : null}
      actions={
        <div className="dropdown dropdown-end">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div tabIndex={0} role="button" className="btn btn-sm btn-primary">
            <HeroIcon name="hero-plus" className="w-4 h-4" /> {t("Add Indexer")}
            <HeroIcon name="hero-chevron-down" className="w-3 h-3" />
          </div>
          <ul
            // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
            tabIndex={0}
            className="dropdown-content z-[1] menu p-2 shadow bg-base-200 rounded-box w-64"
          >
            <li>
              <button
                type="button"
                className="flex items-start gap-3"
                onClick={() => {
                  closeDropdown();
                  setIndexerModal({ id: null });
                }}
              >
                <HeroIcon name="hero-server" className="w-5 h-5 mt-0.5 opacity-60" />
                <div className="text-left">
                  <div className="font-medium">{t("Connect to Prowlarr/Jackett")}</div>
                  <div className="text-xs text-base-content/60">
                    {t("Use an existing indexer aggregator")}
                  </div>
                </div>
              </button>
            </li>
            {engineStatus?.enabled && (
              <li>
                <button
                  type="button"
                  className="flex items-start gap-3"
                  onClick={() => {
                    closeDropdown();
                    setBrowserOpen(true);
                  }}
                >
                  <HeroIcon name="hero-book-open" className="w-5 h-5 mt-0.5 opacity-60" />
                  <div className="text-left">
                    <div className="font-medium">{t("Browse Indexer Library")}</div>
                    <div className="text-xs text-base-content/60">
                      {t.nt(
                        "%{count} indexer available",
                        "%{count} indexers available",
                        definitions.data?.length ?? 0,
                      )}
                    </div>
                  </div>
                </button>
              </li>
            )}
          </ul>
        </div>
      }
    >
      <FlashBanner flash={flash} />

      {(indexers.isError || definitions.isError) && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {fs && (
        <FlareSolverrRow
          flaresolverr={fs}
          loading={flaresolverr.isFetching}
          onTest={() => void flaresolverr.refetch()}
          onEdit={() => setFlaresolverrOpen(true)}
        />
      )}

      {noIndexers ? (
        <div role="alert" className="alert alert-info">
          <HeroIcon name="hero-information-circle" className="w-5 h-5" />
          <span>
            {t(
              "No indexers configured yet. Add a Prowlarr/Jackett connection or browse the indexer library to get started.",
            )}
          </span>
        </div>
      ) : (
        loaded && (
          <>
            <div className="flex justify-end">
              <StatsWindowToggle window={statsWindow} onChange={setStatsWindow} />
            </div>
            {indexerRows.length > 0 && (
              <AdminSection
                id="indexer-connections-section"
                title={t("Indexer Connections")}
                icon="hero-server"
                count={indexerRows.length}
              >
                <AdminList
                  id="indexer-connections"
                  items={indexerRows}
                  empty={t("No indexer connections.")}
                  row={(item) => {
                    const runtime = isRuntimeIndexer(item.id);
                    const version = healthVersion(item.health);
                    const paused = pausedIndexers(item.health);
                    const status =
                      item.health.status === "healthy" || item.health.status === "unhealthy"
                        ? item.health.status
                        : "unknown";
                    return (
                      <AdminRow
                        key={item.id}
                        id={`indexer-${item.id}`}
                        title={
                          <>
                            {item.name}
                            {runtime && <EnvLockBadge />}
                          </>
                        }
                        descriptor={<span className="font-mono">{item.base_url}</span>}
                        details={
                          paused.length > 0 ? (
                            <div
                              id={`indexer-paused-${item.id}`}
                              className="flex flex-wrap items-center gap-2 text-warning"
                            >
                              <HeroIcon name="hero-pause-circle" className="w-4 h-4 shrink-0" />
                              <span>{pausedSummary(t, paused)}</span>
                              <button
                                type="button"
                                id={`indexer-retest-paused-${item.id}`}
                                className="btn btn-ghost btn-xs"
                                disabled={retesting.includes(item.id)}
                                onClick={() => retestPaused.mutate(item.id)}
                              >
                                {retesting.includes(item.id) && (
                                  <span className="loading loading-spinner loading-xs" />
                                )}
                                {t("Retest")}
                              </button>
                            </div>
                          ) : undefined
                        }
                        badges={
                          <>
                            <span className="badge badge-sm badge-outline">
                              {indexerKindLabel(item.type)}
                            </span>
                            <span
                              className={`badge badge-sm badge-outline ${item.enabled ? "badge-success" : "badge-ghost"}`}
                            >
                              {item.enabled ? t("Enabled") : t("Disabled")}
                            </span>
                            <span
                              className={`badge badge-sm badge-outline ${healthStatusBadgeClass(status)}`}
                            >
                              <HeroIcon
                                name={
                                  status === "healthy"
                                    ? "hero-check-circle"
                                    : status === "unhealthy"
                                      ? "hero-x-circle"
                                      : "hero-question-mark-circle"
                                }
                                className="w-3 h-3 mr-1"
                              />
                              {healthStatusLabel(t, status)}
                            </span>
                            <CooldownBadge indexerId={item.id} until={item.cooldown_until} />
                            {status === "unhealthy" && item.health.error && (
                              <div
                                className="tooltip tooltip-left"
                                data-tip={serverText(item.health.error)}
                              >
                                <HeroIcon
                                  name="hero-information-circle"
                                  className="w-4 h-4 text-error"
                                />
                              </div>
                            )}
                            {status === "healthy" && version && (
                              <div
                                className="tooltip tooltip-left"
                                data-tip={t("Version: %{version}", { version })}
                              >
                                <HeroIcon
                                  name="hero-information-circle"
                                  className="w-4 h-4 text-success"
                                />
                              </div>
                            )}
                          </>
                        }
                        actions={
                          <RowActions>
                            <RowAction
                              id={`test-indexer-${item.id}`}
                              icon="hero-signal"
                              title={t("Test Connection")}
                              loading={
                                testConnection.isPending && testConnection.variables === item.id
                              }
                              onClick={() => testConnection.mutate(item.id)}
                            />
                            <RowAction
                              id={`edit-indexer-${item.id}`}
                              icon="hero-pencil"
                              title={runtime ? t("Convert to database-managed") : t("Edit")}
                              onClick={() => setIndexerModal({ id: item.id })}
                            />
                            <RowAction
                              id={`delete-indexer-${item.id}`}
                              icon="hero-trash"
                              title={t("Delete")}
                              destructive
                              disabled={runtime}
                              disabledReason={
                                runtime ? t("Cannot delete runtime-configured indexers") : null
                              }
                              onClick={() => setDeletingIndexer(item)}
                            />
                          </RowActions>
                        }
                        body={<StatsStrip indexerId={item.id} summaries={statsFor(item.id)} />}
                      />
                    );
                  }}
                />
              </AdminSection>
            )}
          </>
        )
      )}

      {loaded && engineShown && (
        <AdminSection
          id="library-indexers-section"
          title={t("Library Indexers")}
          icon="hero-book-open"
          count={libraryDefinitions.length}
        >
          {engineStatus && (
            <EngineSection
              status={engineStatus}
              definitions={libraryDefinitions}
              onFlash={setFlash}
            />
          )}
          {libraryVisible && (
            <>
              <div className="flex justify-end">
                <button
                  id="add-more-library-indexers"
                  type="button"
                  className="btn btn-xs btn-ghost text-primary"
                  title={t("Browse and add more indexers from the library")}
                  onClick={() => setBrowserOpen(true)}
                >
                  <HeroIcon name="hero-plus" className="w-3 h-3" /> {t("Add More")}
                </button>
              </div>
              <AdminList
                id="library-indexers"
                items={libraryDefinitions}
                empty={t("No library indexers.")}
                row={(definition) => (
                  <AdminRow
                    key={definition.id}
                    id={`library-indexer-${definition.id}`}
                    className={definition.enabled ? "relative" : "relative opacity-60"}
                    title={
                      <>
                        {definition.name}
                        <span
                          className={`badge badge-xs ${libraryTypeBadgeClass(definition.type)}`}
                        >
                          {libraryTypeLabel(t, definition.type)}
                        </span>
                        {definition.language && (
                          <span className="badge badge-xs badge-ghost">{definition.language}</span>
                        )}
                        {engineStatus && (
                          <VerifiedBadge
                            definition={definition}
                            engine={shownEngine(engineStatus)}
                            verifiedOn={engineStatus.verified_on ?? null}
                          />
                        )}
                      </>
                    }
                    descriptor={definition.description || undefined}
                    badges={
                      <>
                        {!definition.enabled && (
                          <span className="badge badge-sm badge-ghost">{t("Disabled")}</span>
                        )}
                        {definition.health_status && definition.health_status !== "unknown" && (
                          <span
                            className={`badge badge-sm badge-outline ${healthStatusBadgeClass(definition.health_status)}`}
                          >
                            {healthStatusLabel(t, definition.health_status)}
                          </span>
                        )}
                        {needsLibraryConfig(definition) && (
                          <div
                            className="tooltip"
                            data-tip={t("This indexer requires configuration")}
                          >
                            <HeroIcon
                              name="hero-exclamation-triangle"
                              className="w-4 h-4 text-warning"
                            />
                          </div>
                        )}
                        <div
                          className="tooltip"
                          data-tip={definition.enabled ? t("Disable") : t("Enable")}
                        >
                          <input
                            type="checkbox"
                            className="toggle toggle-success toggle-sm"
                            checked={definition.enabled}
                            aria-label={
                              definition.enabled
                                ? t("Disable %{name}", { name: definition.name })
                                : t("Enable %{name}", { name: definition.name })
                            }
                            onChange={() => toggleDefinition.mutate(definition)}
                          />
                        </div>
                        {flaresolverrAvailable && (
                          <div
                            className="tooltip tooltip-left"
                            data-tip={
                              definition.flaresolverr_required
                                ? t("Cloudflare bypass (recommended for this indexer)")
                                : t("Enable Cloudflare bypass via FlareSolverr")
                            }
                          >
                            <label className="flex items-center gap-1.5 cursor-pointer">
                              <HeroIcon
                                name="hero-shield-check"
                                className={`w-4 h-4 ${definition.flaresolverr_enabled ? "text-warning" : "text-base-content/30"}`}
                              />
                              <span className="text-xs text-base-content/60 hidden sm:inline">
                                CF
                              </span>
                              <input
                                type="checkbox"
                                className={`toggle toggle-xs ${definition.flaresolverr_required ? "toggle-warning" : "toggle-info"}`}
                                checked={definition.flaresolverr_enabled}
                                aria-label={
                                  definition.flaresolverr_enabled
                                    ? t("Disable Cloudflare bypass for %{name}", {
                                        name: definition.name,
                                      })
                                    : t("Enable Cloudflare bypass for %{name}", {
                                        name: definition.name,
                                      })
                                }
                                onChange={() => toggleFlaresolverr.mutate(definition)}
                              />
                            </label>
                          </div>
                        )}
                      </>
                    }
                    actions={
                      <RowActions>
                        {definition.health_status === "needs_login" && (
                          <RowAction
                            id={`indexer-login-${definition.id}`}
                            icon="hero-key"
                            title={t("Log in")}
                            disabled={login.busyId === definition.id}
                            onClick={() => login.begin(definition)}
                          />
                        )}
                        <RowAction
                          id={`configure-library-indexer-${definition.id}`}
                          icon="hero-cog-6-tooth"
                          title={t("Configure")}
                          onClick={() => setConfigDefinition(definition)}
                        />
                        <RowAction
                          id={`test-library-indexer-${definition.id}`}
                          icon="hero-signal"
                          title={t.pt("verb", "Test")}
                          onClick={() => testLibrary.mutate(definition.id)}
                        />
                        <RowAction
                          id={`remove-library-indexer-${definition.id}`}
                          icon="hero-trash"
                          title={t("Remove")}
                          destructive
                          onClick={() => setDeletingLibrary(definition)}
                        />
                      </RowActions>
                    }
                    body={
                      <StatsStrip indexerId={definition.id} summaries={statsFor(definition.id)} />
                    }
                  />
                )}
              />
            </>
          )}
        </AdminSection>
      )}

      <TrackerTermsSection
        rows={trackers.data}
        loading={trackers.isPending}
        error={trackers.error}
        onFlash={setFlash}
      />

      {indexerModal && (
        <IndexerModal
          indexerId={indexerModal.id}
          onClose={() => setIndexerModal(null)}
          onSaved={() => {
            setIndexerModal(null);
            setFlash({ kind: "info", text: t("Indexer saved successfully") });
            void refreshList();
          }}
        />
      )}
      {flaresolverrOpen && (
        <FlareSolverrModal
          onClose={() => setFlaresolverrOpen(false)}
          onSaved={(text) => {
            setFlaresolverrOpen(false);
            setFlash({ kind: "info", text });
          }}
        />
      )}
      {deletingIndexer && (
        <ConfirmDialog
          id="indexer-delete"
          title={t("Are you sure you want to delete this indexer?")}
          confirmLabel={t("Delete")}
          pending={removeIndexer.isPending}
          onClose={() => setDeletingIndexer(null)}
          onConfirm={() => removeIndexer.mutate(deletingIndexer.id)}
        />
      )}
      {browserOpen && (
        <LibraryBrowserModal
          definitions={definitions.data}
          engine={engineStatus}
          loading={definitions.isPending}
          error={definitions.error}
          syncing={sync.isPending}
          onSync={() => sync.mutate()}
          onToggle={(definition) => toggleBrowserDefinition.mutate(definition)}
          onConfigure={(definition) => setConfigDefinition(definition)}
          onClose={() => setBrowserOpen(false)}
        />
      )}
      {configDefinition && (
        <DefinitionConfigModal
          definition={configDefinition}
          onClose={() => setConfigDefinition(null)}
          onSaved={(updated) => {
            setConfigDefinition(null);
            setFlash({
              kind: "info",
              text: t("Configuration saved for %{name}", { name: updated.name }),
            });
          }}
        />
      )}
      {login.dialog}
      {deletingLibrary && (
        <ConfirmDialog
          id="library-indexer-remove"
          title={t("Remove %{name}? Its settings are kept if you add it again.", {
            name: deletingLibrary.name,
          })}
          confirmLabel={t("Remove")}
          pending={removeLibrary.isPending}
          onClose={() => setDeletingLibrary(null)}
          onConfirm={() => removeLibrary.mutate(deletingLibrary.id)}
        />
      )}
    </AdminPage>
  );
}
