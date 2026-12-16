import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type IndexerCardigannDefinition,
  type IndexerListItem,
  addDefinition,
  definitionsQuery,
  disableDefinition,
  enableDefinition,
  indexersKeys,
  indexersQuery,
  refreshIndexers,
  removeDefinition,
  resetIndexerFailures,
  setDefinitionFlaresolverr,
  syncDefinitions,
  testDefinition,
  testIndexer,
  trackersQuery,
  deleteIndexer,
} from "./api";
import { IndexerModal } from "./IndexerModal";
import {
  type Translate,
  errorText,
  healthStatusBadgeClass,
  healthStatusLabel,
  healthVersion,
  indexerTypeBadgeClass,
  indexerTypeLabel,
  libraryTypeBadgeClass,
  libraryTypeLabel,
  needsLibraryConfig,
} from "./presentation";
import { DefinitionConfigModal, LibraryBrowserModal } from "./CardigannLibrary";
import { TrackerTermsSection } from "./TrackerTerms";
import { ConfirmDialog } from "./ui";

function isRuntimeIndexer(id: string) {
  return id.startsWith("runtime::");
}

function libraryTestFlash(t: Translate, result: { success: boolean; status: string; message: string; response_time_ms?: number | null; error?: string | null }) {
  if (result.success && result.status === "degraded") {
    return {
      kind: "error" as const,
      text: t("%{message} (%{ms}ms)", { message: result.message, ms: result.response_time_ms ?? 0 }),
    };
  }
  if (result.success) {
    return {
      kind: "info" as const,
      text: t("%{message} (%{ms}ms)", { message: result.message, ms: result.response_time_ms ?? 0 }),
    };
  }
  return {
    kind: "error" as const,
    text: t("%{message}: %{error}", {
      message: result.message,
      error: result.error ?? t("Unknown error"),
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
  const [configDefinition, setConfigDefinition] = useState<IndexerCardigannDefinition | null>(null);
  const [deletingLibrary, setDeletingLibrary] = useState<IndexerCardigannDefinition | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Indexers")} · Mydia`;
  }, [t]);

  const indexers = useQuery(indexersQuery());
  const definitions = useQuery(definitionsQuery(false));
  const trackers = useQuery(trackersQuery());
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
            error: health?.error ?? t("Unknown error"),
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

  const resetFailures = useMutation({
    mutationFn: (id: string) => resetIndexerFailures(id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Failure counter reset successfully") });
      void refreshList();
    },
    onError: (err) =>
      setFlash({ kind: "error", text: errorText(err, t("An error occurred")) }),
  });

  const refreshAll = useMutation({
    mutationFn: () => refreshIndexers(),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Health check refresh initiated") });
      void refreshList();
    },
    onError: (err) =>
      setFlash({ kind: "error", text: errorText(err, t("An error occurred")) }),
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

  const indexerRows = indexers.data ?? [];
  const noIndexers =
    indexers.data !== undefined &&
    definitions.data !== undefined &&
    indexerRows.length === 0 &&
    libraryDefinitions.length === 0;

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {t("Indexers")}
        </h1>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            className="btn btn-outline btn-sm"
            disabled={refreshAll.isPending}
            onClick={() => refreshAll.mutate()}
          >
            <Icon name="arrow-path" className="h-4 w-4" />
            {t("Refresh")}
          </button>
          <button
            type="button"
            className="btn btn-outline btn-sm"
            onClick={() => setBrowserOpen(true)}
          >
            <Icon name="folder" className="h-4 w-4" />
            {t("Browse Indexer Library")}
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => setIndexerModal({ id: null })}
          >
            <Icon name="plus-circle" className="h-4 w-4" />
            {t("Add Indexer")}
          </button>
        </div>
      </div>

      <FlashBanner flash={flash} />

      {indexers.isPending && (
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {indexers.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {definitions.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {noIndexers && (
        <div role="alert" className="alert alert-info">
          <Icon name="information-circle" className="h-5 w-5" />
          <span>
            {t(
              "No indexers configured yet. Add a Prowlarr/Jackett connection or browse the indexer library to get started.",
            )}
          </span>
        </div>
      )}

      {indexerRows.length > 0 && (
        <section
          id="indexer-connections-section"
          aria-labelledby="indexer-connections-title"
          className="space-y-3"
        >
          <h2 id="indexer-connections-title" className="flex items-center gap-2 text-lg font-semibold">
            <Icon name="server" className="h-5 w-5 opacity-60" />
            {t("Indexer Connections")}
            <span className="badge badge-sm badge-ghost">{indexerRows.length}</span>
          </h2>
          <ul id="indexer-connections" className="divide-y divide-base-300 rounded-box bg-base-200">
            {indexerRows.map((item) => {
              const runtime = isRuntimeIndexer(item.id);
              const version = healthVersion(item.health);
              const failureLabel = t.nt(
                "%{count} consecutive failure",
                "%{count} consecutive failures",
                item.consecutive_failures,
              );
              return (
                <li
                  key={item.id}
                  id={`indexer-${item.id}`}
                  className="flex flex-wrap items-start justify-between gap-3 p-4"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold">{item.name}</span>
                      {runtime && (
                        <span
                          className="badge badge-sm badge-outline"
                          title={t("Configured via environment variables (read-only)")}
                        >
                          ENV
                        </span>
                      )}
                      <span
                        className={`badge badge-sm badge-outline ${indexerTypeBadgeClass(item.type)}`}
                      >
                        {indexerTypeLabel(t, item.type)}
                      </span>
                      <span
                        className={`badge badge-sm badge-outline ${
                          item.enabled ? "badge-success" : "badge-ghost"
                        }`}
                      >
                        {item.enabled ? t("Enabled") : t("Disabled")}
                      </span>
                      <span
                        className={`badge badge-sm badge-outline ${healthStatusBadgeClass(item.health.status)}`}
                        title={
                          version
                            ? t("Version: %{version}", { version })
                            : (item.health.error ?? undefined)
                        }
                      >
                        {healthStatusLabel(t, item.health.status)}
                      </span>
                      {item.consecutive_failures > 0 && (
                        <span
                          className="badge badge-sm badge-warning"
                          title={failureLabel}
                        >
                          <Icon name="exclamation-triangle" className="h-3 w-3" />
                          {failureLabel}
                        </span>
                      )}
                    </div>
                    {item.base_url && (
                      <div className="mt-1 font-mono text-sm text-base-content/70">
                        {item.base_url}
                      </div>
                    )}
                    {item.health.status === "unhealthy" && item.health.error && (
                      <p className="mt-1 text-sm text-error">{item.health.error}</p>
                    )}
                    <p className="mt-1 text-xs text-base-content/50">
                      {t("Priority: %{priority}", { priority: item.priority })}
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      disabled={testConnection.isPending}
                      onClick={() => testConnection.mutate(item.id)}
                    >
                      {t("Test Connection")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      disabled={resetFailures.isPending}
                      onClick={() => resetFailures.mutate(item.id)}
                    >
                      {t("Reset failures")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      disabled={runtime}
                      title={runtime ? t("Cannot edit runtime-configured indexers") : undefined}
                      onClick={() => setIndexerModal({ id: item.id })}
                    >
                      {t("Edit")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm text-error"
                      disabled={runtime}
                      title={runtime ? t("Cannot delete runtime-configured indexers") : undefined}
                      onClick={() => setDeletingIndexer(item)}
                    >
                      {t("Delete")}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {libraryDefinitions.length > 0 && (
        <section
          id="library-indexers-section"
          aria-labelledby="library-indexers-title"
          className="space-y-3"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 id="library-indexers-title" className="flex items-center gap-2 text-lg font-semibold">
              <Icon name="folder" className="h-5 w-5 opacity-60" />
              {t("Library Indexers")}
              <span className="badge badge-sm badge-ghost">{libraryDefinitions.length}</span>
            </h2>
            <button
              id="add-more-library-indexers"
              type="button"
              className="btn btn-ghost btn-xs text-primary"
              title={t("Browse and add more indexers from the library")}
              onClick={() => setBrowserOpen(true)}
            >
              <Icon name="plus-circle" className="h-3 w-3" />
              {t("Add More")}
            </button>
          </div>
          <ul id="library-indexers" className="divide-y divide-base-300 rounded-box bg-base-200">
            {libraryDefinitions.map((definition) => (
              <li
                key={definition.id}
                id={`library-indexer-${definition.id}`}
                className={`flex flex-wrap items-start justify-between gap-3 p-4 ${
                  definition.enabled ? "" : "opacity-60"
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold">{definition.name}</span>
                    <span
                      className={`badge badge-sm badge-outline ${libraryTypeBadgeClass(definition.type)}`}
                    >
                      {libraryTypeLabel(t, definition.type)}
                    </span>
                    {definition.language && (
                      <span className="badge badge-sm badge-ghost">{definition.language}</span>
                    )}
                    {!definition.enabled && (
                      <span className="badge badge-sm badge-ghost">{t("Disabled")}</span>
                    )}
                    {definition.health_status !== "unknown" && (
                      <span
                        className={`badge badge-sm badge-outline ${healthStatusBadgeClass(definition.health_status)}`}
                      >
                        {healthStatusLabel(t, definition.health_status)}
                      </span>
                    )}
                    {needsLibraryConfig(definition) && (
                      <span
                        role="img"
                        title={t("This indexer requires configuration")}
                        aria-label={t("This indexer requires configuration")}
                        className="inline-flex"
                      >
                        <Icon name="exclamation-triangle" className="h-4 w-4 text-warning" />
                      </span>
                    )}
                  </div>
                  {definition.description && (
                    <p className="mt-1 text-sm text-base-content/70">{definition.description}</p>
                  )}
                  <div className="mt-2 flex flex-wrap items-center gap-3">
                    <label className="flex items-center gap-2">
                      <span className="text-xs text-base-content/60">{t("Enabled")}</span>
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
                    </label>
                    <label
                      className="flex items-center gap-1.5"
                      title={
                        definition.flaresolverr_required
                          ? t("Cloudflare bypass (recommended for this indexer)")
                          : t("Enable Cloudflare bypass via FlareSolverr")
                      }
                    >
                      <span className="text-xs text-base-content/60">CF</span>
                      <input
                        type="checkbox"
                        className={`toggle toggle-xs ${
                          definition.flaresolverr_required ? "toggle-warning" : "toggle-info"
                        }`}
                        checked={definition.flaresolverr_enabled}
                        aria-label={
                          definition.flaresolverr_enabled
                            ? t("Disable Cloudflare bypass for %{name}", { name: definition.name })
                            : t("Enable Cloudflare bypass for %{name}", { name: definition.name })
                        }
                        onChange={() => toggleFlaresolverr.mutate(definition)}
                      />
                    </label>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() => setConfigDefinition(definition)}
                  >
                    {t("Configure")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() => testLibrary.mutate(definition.id)}
                  >
                    {t.pt("verb", "Test")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm text-error"
                    onClick={() => setDeletingLibrary(definition)}
                  >
                    {t("Remove")}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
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
    </div>
  );
}
