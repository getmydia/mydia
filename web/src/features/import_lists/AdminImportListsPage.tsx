import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner } from "../accounts/adminUi";
import { collectionsQuery } from "../collections/api";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { Hero } from "../small_admin/Hero";
import {
  AdminHeader,
  AdminList,
  AdminModal,
  AdminRow,
  AdminSection,
  RowAction,
  RowActions,
} from "../small_admin/kit";
import {
  addAllPendingImportListItems,
  createImportListFromPreset,
  deleteImportList,
  type ImportList,
  importListPresetsQuery,
  importListsKey,
  importListsQualityProfilesQuery,
  importListsQuery,
  type Preset,
  StatusFailure,
  syncAllImportLists,
  syncImportList,
  toggleImportList,
} from "./api";
import { ImportListFormModal } from "./ImportListFormModal";
import { addAllPendingMessage, ImportListItemsModal } from "./ImportListItemsModal";
import {
  formatLastSynced,
  itemCountBadge,
  mediaTypeLabel,
  syncIntervalLabel,
  typeLabel,
} from "./labels";

type Collection = components["schemas"]["CollectionBody"];

function mediaTypeIcon(mediaType: string) {
  return mediaType === "movie" ? "film" : mediaType === "tv_show" ? "tv" : "queue-list";
}

function syncEventPayload(
  payload: unknown,
): { ok: boolean; newItems: number; totalItems: number; error: string } | null {
  if (!payload || typeof payload !== "object") {
    return null;
  }
  if (!("ok" in payload) || typeof payload.ok !== "boolean") {
    return null;
  }
  const newItems =
    "new_items" in payload && typeof payload.new_items === "number" ? payload.new_items : 0;
  const totalItems =
    "total_items" in payload && typeof payload.total_items === "number" ? payload.total_items : 0;
  const error = "error" in payload && typeof payload.error === "string" ? payload.error : "";
  return { ok: payload.ok, newItems, totalItems, error };
}

export function AdminImportListsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [syncingId, setSyncingId] = useState<string | null>(null);
  const [form, setForm] = useState<{ list: ImportList | null } | null>(null);
  const [pendingPreset, setPendingPreset] = useState<Preset | null>(null);
  const [itemsList, setItemsList] = useState<ImportList | null>(null);

  useEffect(() => {
    document.title = `${t("Import Lists")} · Mydia`;
  }, [t]);

  const lists = useQuery(importListsQuery);
  const presets = useQuery(importListPresetsQuery);
  const qualityProfiles = useQuery(importListsQualityProfilesQuery);
  const libraryPaths = useQuery({ ...libraryPathsQuery, retry: false });
  const collections = useQuery(collectionsQuery({ type: "manual", visibility: null, q: "" }));

  const refresh = () => queryClient.invalidateQueries({ queryKey: importListsKey });

  useEventPayload("import_lists.sync_completed", (payload) => {
    const event = syncEventPayload(payload);
    if (!event) {
      return;
    }
    setSyncingId(null);
    if (event.ok) {
      setFlash({
        kind: "info",
        text: t("Sync completed: %{new} new, %{total} total items", {
          new: event.newItems,
          total: event.totalItems,
        }),
      });
    } else {
      setFlash({ kind: "error", text: t("Sync failed: %{reason}", { reason: event.error }) });
    }
  });

  const toggle = useMutation({
    mutationFn: (list: ImportList) => toggleImportList(list.id),
    onSuccess: (updated, list) => {
      setFlash({
        kind: "info",
        text: updated.enabled
          ? t("%{name} enabled", { name: list.name })
          : t("%{name} disabled", { name: list.name }),
      });
      void refresh();
    },
    onError: () => setFlash({ kind: "error", text: t("Failed to toggle list") }),
  });

  const sync = useMutation({
    mutationFn: (list: ImportList) => syncImportList(list.id),
    onSuccess: (_, list) => {
      setSyncingId(list.id);
      setFlash({ kind: "info", text: t("Sync started for %{name}", { name: list.name }) });
    },
    onError: (e) => {
      const reason = e instanceof ApiFailure && e.message ? e.message : t("Unknown error");
      setFlash({ kind: "error", text: t("Failed to start sync: %{reason}", { reason }) });
    },
  });

  const syncAll = useMutation({
    mutationFn: syncAllImportLists,
    onSuccess: (count) => {
      setFlash({
        kind: "info",
        text: t.nt("Sync started for %{count} list", "Sync started for %{count} lists", count),
      });
    },
    onError: (e) => {
      const message = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: message });
    },
  });

  const addPending = useMutation({
    mutationFn: addAllPendingImportListItems,
    onSuccess: (stats) => {
      setFlash(addAllPendingMessage(t, stats));
      void refresh();
    },
    onError: (e) => {
      const message = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: message });
    },
  });

  const remove = useMutation({
    mutationFn: (list: ImportList) => deleteImportList(list.id),
    onSuccess: (_, list) => {
      setFlash({ kind: "info", text: t("%{name} deleted", { name: list.name }) });
      void refresh();
    },
    onError: () => {
      setFlash({ kind: "error", text: t("Failed to delete list") });
      void refresh();
    },
  });

  const enablePreset = useMutation({
    mutationFn: ({ preset, autoAdd }: { preset: Preset; autoAdd: boolean }) =>
      createImportListFromPreset(preset.id, autoAdd),
    onSuccess: (created, { autoAdd }) => {
      setPendingPreset(null);
      setFlash({
        kind: "info",
        text: autoAdd
          ? t("%{name} enabled with auto-add and syncing", { name: created.name })
          : t("%{name} enabled and syncing (you'll review items before adding)", {
              name: created.name,
            }),
      });
      void refresh();
    },
    onError: (e) => {
      setPendingPreset(null);
      if (e instanceof StatusFailure && e.status === 404) {
        setFlash({ kind: "error", text: t("Preset not found") });
        return;
      }
      const reason = e instanceof ApiFailure && e.message ? e.message : t("Unknown error");
      setFlash({ kind: "error", text: t("Failed to enable: %{reason}", { reason }) });
    },
  });

  const disabled = lists.error instanceof StatusFailure && lists.error.status === 403;
  const listRows = lists.data ?? [];

  const headerActions = disabled ? undefined : (
    <>
      <button
        id="sync-all-import-lists"
        type="button"
        className="btn btn-sm btn-ghost"
        disabled={syncAll.isPending}
        onClick={() => syncAll.mutate()}
      >
        <Hero name="arrow-path" className="w-4 h-4" /> {t("Sync All")}
      </button>
      <button
        id="new-import-list"
        type="button"
        className="btn btn-sm btn-primary"
        onClick={() => setForm({ list: null })}
      >
        <Hero name="plus" className="w-4 h-4" /> {t("New TMDB List")}
      </button>
    </>
  );
  const header = (
    <AdminHeader
      title={t("Import Lists")}
      description={t("Lists that add media automatically")}
      count={lists.data ? lists.data.length : undefined}
      actions={headerActions}
    />
  );

  if (disabled) {
    return (
      <div className="py-4 sm:p-6">
        {header}
        <div role="alert" className="alert alert-error">
          <span>{t("Import Lists is currently disabled")}</span>
        </div>
      </div>
    );
  }

  const configuredPresets = new Set(listRows.map((list) => `${list.type}:${list.media_type}`));
  const availablePresets = (presets.data ?? []).filter(
    (preset) => !preset.configured && !configuredPresets.has(`${preset.type}:${preset.media_type}`),
  );
  const collectionNames = new Map<string, string>(
    ((collections.data ?? []) as Collection[]).map((collection) => [
      collection.id,
      collection.name,
    ]),
  );

  return (
    <div className="py-4 sm:p-6">
      {header}
      <FlashBanner flash={flash} />

      {lists.isError && !disabled && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
      {lists.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}

      {lists.isSuccess && (
        <div className="space-y-6 mt-6">
          <AdminSection id="import-lists-quick-add" title={t("Quick Add")} icon="bolt">
            {availablePresets.length === 0 ? (
              <p className="text-sm text-base-content/60">{t("All presets enabled")}</p>
            ) : (
              <div className="flex flex-wrap gap-2">
                {availablePresets.map((preset) => (
                  <button
                    key={preset.id}
                    id={`enable-preset-${preset.id}`}
                    type="button"
                    title={preset.description}
                    className="btn btn-sm btn-outline rounded-full gap-1.5 border-base-300 font-normal hover:border-primary hover:bg-primary/5 hover:text-base-content"
                    onClick={() => setPendingPreset(preset)}
                  >
                    <Hero
                      name={mediaTypeIcon(preset.media_type)}
                      className="w-3.5 h-3.5 text-base-content/60"
                    />
                    {preset.name}
                    <Hero name="plus" className="w-3 h-3 text-primary" />
                  </button>
                ))}
              </div>
            )}
          </AdminSection>

          <AdminSection id="import-lists-section" title={t("Active Lists")} icon="list-bullet">
            <AdminList
              id="import-lists"
              items={listRows}
              empty={t(
                "No import lists configured. Enable a preset above or create a custom list.",
              )}
              row={(list) => {
                const collectionName = list.target_collection_id
                  ? collectionNames.get(list.target_collection_id)
                  : undefined;
                const descriptor = [
                  typeLabel(t, list.type),
                  mediaTypeLabel(t, list.media_type),
                  syncIntervalLabel(t, list.sync_interval),
                  t("Synced %{time}", { time: formatLastSynced(t, list.last_synced_at) }),
                ].join(" · ");
                const pending = list.item_counts.pending;
                return (
                  <AdminRow
                    key={list.id}
                    id={`import-list-${list.id}`}
                    className={!list.enabled && "opacity-60"}
                    title={
                      <>
                        <Hero
                          name={mediaTypeIcon(list.media_type)}
                          className="w-4 h-4 opacity-60"
                        />
                        {list.name}
                      </>
                    }
                    descriptor={descriptor}
                    details={
                      list.sync_error ? (
                        <p className="text-error flex items-start gap-1">
                          <Hero name="exclamation-circle" className="w-4 h-4 shrink-0 mt-0.5" />
                          <span>{list.sync_error}</span>
                        </p>
                      ) : undefined
                    }
                    badges={
                      <>
                        <input
                          id={`toggle-import-list-${list.id}`}
                          type="checkbox"
                          className="toggle toggle-sm toggle-success shrink-0"
                          checked={list.enabled}
                          title={list.enabled ? t("Disable") : t("Enable")}
                          aria-label={
                            list.enabled
                              ? t("Disable %{name}", { name: list.name })
                              : t("Enable %{name}", { name: list.name })
                          }
                          onChange={() => toggle.mutate(list)}
                        />
                        {list.auto_add && (
                          <span className="badge badge-info badge-sm badge-outline gap-1">
                            <Hero name="bolt" className="w-3 h-3" /> {t("Auto-add")}
                          </span>
                        )}
                        {list.target_collection_id && collectionName && (
                          <span
                            className="badge badge-accent badge-sm badge-outline gap-1"
                            title={t("Add to: %{name}", { name: collectionName })}
                          >
                            <Hero name="folder" className="w-3 h-3" /> {collectionName}
                          </span>
                        )}
                        <span className="badge badge-ghost badge-sm">
                          {itemCountBadge(t, list.item_counts, list.auto_add)}
                        </span>
                        {pending > 0 && !list.auto_add && (
                          <button
                            id={`add-pending-import-list-${list.id}`}
                            type="button"
                            className="badge badge-warning badge-sm gap-1 hover:brightness-110 cursor-pointer"
                            title={t.nt(
                              "Add %{count} pending item to library",
                              "Add %{count} pending items to library",
                              pending,
                            )}
                            disabled={addPending.isPending}
                            onClick={() => addPending.mutate(list.id)}
                          >
                            <Hero name="plus" className="w-3 h-3" />{" "}
                            {t("%{count} pending", { count: pending })}
                          </button>
                        )}
                      </>
                    }
                    actions={
                      <RowActions>
                        <RowAction
                          id={`sync-import-list-${list.id}`}
                          icon="arrow-path"
                          title={t("Sync")}
                          loading={syncingId === list.id}
                          onClick={() => sync.mutate(list)}
                        />
                        <RowAction
                          id={`view-import-list-items-${list.id}`}
                          icon="list-bullet"
                          title={t("Items")}
                          onClick={() => setItemsList(list)}
                        />
                        <RowAction
                          id={`edit-import-list-${list.id}`}
                          icon="pencil"
                          title={t("Edit")}
                          onClick={() => setForm({ list })}
                        />
                        <RowAction
                          id={`delete-import-list-${list.id}`}
                          icon="trash"
                          title={t("Delete")}
                          destructive
                          onClick={() => {
                            if (
                              window.confirm(t("Are you sure you want to delete this import list?"))
                            ) {
                              remove.mutate(list);
                            }
                          }}
                        />
                      </RowActions>
                    }
                  />
                );
              }}
            />
          </AdminSection>
        </div>
      )}

      {form && (
        <ImportListFormModal
          existing={form.list}
          qualityProfiles={qualityProfiles.data ?? []}
          libraryPaths={libraryPaths.data ?? []}
          collections={(collections.data ?? []) as Collection[]}
          onClose={() => setForm(null)}
          onSaved={(mode) => {
            setForm(null);
            setFlash({
              kind: "info",
              text: mode === "created" ? t("Import list created") : t("Import list updated"),
            });
            void refresh();
          }}
        />
      )}

      {pendingPreset && (
        <AdminModal
          id="preset-confirm-modal"
          icon="question-mark-circle"
          title={t("Enable %{name}?", { name: pendingPreset.name })}
          subtitle={t("How would you like to handle new items from this list?")}
          onClose={() => setPendingPreset(null)}
          actions={
            <button type="button" className="btn btn-ghost" onClick={() => setPendingPreset(null)}>
              {t("Cancel")}
            </button>
          }
        >
          <div className="space-y-3">
            <button
              id="confirm-preset-auto-add"
              type="button"
              className="w-full text-left bg-base-200 hover:bg-base-300 rounded-box p-4 transition-colors"
              disabled={enablePreset.isPending}
              onClick={() => enablePreset.mutate({ preset: pendingPreset, autoAdd: true })}
            >
              <div className="flex items-start gap-3">
                <Hero name="bolt" className="w-6 h-6 text-warning shrink-0 mt-0.5" />
                <div>
                  <h4 className="font-semibold">{t("Yes, auto-add new items")}</h4>
                  <p className="text-sm text-base-content/60 mt-1">
                    {t("New items will be automatically added to your library when synced.")}{" "}
                    {t("Good if you trust this list's selections.")}
                  </p>
                </div>
              </div>
            </button>

            <button
              id="confirm-preset-review"
              type="button"
              className="w-full text-left bg-base-200 hover:bg-base-300 rounded-box p-4 transition-colors"
              disabled={enablePreset.isPending}
              onClick={() => enablePreset.mutate({ preset: pendingPreset, autoAdd: false })}
            >
              <div className="flex items-start gap-3">
                <Hero name="eye" className="w-6 h-6 text-primary shrink-0 mt-0.5" />
                <div>
                  <h4 className="font-semibold">{t("No, I'll review first")}</h4>
                  <p className="text-sm text-base-content/60 mt-1">
                    {t('Items will be marked as "pending" and you can add them manually.')}{" "}
                    {t("Best for discovering new content at your own pace.")}
                  </p>
                </div>
              </div>
            </button>
          </div>
        </AdminModal>
      )}

      {itemsList && (
        <ImportListItemsModal
          list={itemsList}
          onClose={() => setItemsList(null)}
          onFlash={setFlash}
          onSync={(list) => sync.mutate(list)}
        />
      )}
    </div>
  );
}
