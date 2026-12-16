import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { collectionsQuery } from "../collections/api";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { Icon } from "../system/icons";
import {
  type ImportList,
  type Preset,
  StatusFailure,
  createImportListFromPreset,
  deleteImportList,
  importListPresetsQuery,
  importListsKey,
  importListsQualityProfilesQuery,
  importListsQuery,
  addAllPendingImportListItems,
  syncAllImportLists,
  syncImportList,
  toggleImportList,
} from "./api";
import { ImportListFormModal } from "./ImportListFormModal";
import { ImportListItemsModal, addAllPendingMessage } from "./ImportListItemsModal";
import {
  formatLastSynced,
  itemCountBadge,
  mediaTypeLabel,
  syncIntervalLabel,
  typeLabel,
} from "./labels";

type Collection = components["schemas"]["CollectionBody"];

function syncEventPayload(
  payload: unknown,
): { ok: boolean; newItems: number; totalItems: number; error: string } | null {
  if (!payload || typeof payload !== "object") return null;
  if (!("ok" in payload) || typeof payload.ok !== "boolean") return null;
  const newItems = "new_items" in payload && typeof payload.new_items === "number" ? payload.new_items : 0;
  const totalItems = "total_items" in payload && typeof payload.total_items === "number" ? payload.total_items : 0;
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
  const [deleting, setDeleting] = useState<ImportList | null>(null);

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
    if (!event) return;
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
      setDeleting(null);
      void refresh();
    },
    onError: () => {
      setFlash({ kind: "error", text: t("Failed to delete list") });
      setDeleting(null);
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

  const header = (
    <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
      <div>
        <div className="flex items-center gap-3">
          <h1 id="admin-page-title" className="text-3xl font-bold">
            {t("Import Lists")}
          </h1>
          {lists.data && <span className="badge badge-neutral">{lists.data.length}</span>}
        </div>
        <p className="mt-1 text-base-content/70">{t("Lists that add media automatically")}</p>
      </div>
      {!disabled && (
        <div className="flex flex-wrap gap-2">
          <button
            id="sync-all-import-lists"
            type="button"
            className="btn btn-sm btn-ghost gap-1"
            disabled={syncAll.isPending}
            onClick={() => syncAll.mutate()}
          >
            <Icon name="arrow-path" className="h-4 w-4" /> {t("Sync All")}
          </button>
          <button
            id="new-import-list"
            type="button"
            className="btn btn-sm btn-primary gap-1"
            onClick={() => setForm({ list: null })}
          >
            <Icon name="plus-circle" className="h-4 w-4" /> {t("New TMDB List")}
          </button>
        </div>
      )}
    </div>
  );

  if (disabled) {
    return (
      <div className="space-y-4 py-4 sm:p-6">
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
    ((collections.data ?? []) as Collection[]).map((collection) => [collection.id, collection.name]),
  );

  return (
    <div className="space-y-6 py-4 sm:p-6">
      {header}
      <FlashBanner flash={flash} />

      {lists.isError && !disabled && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {lists.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}

      {lists.isSuccess && (
        <>
          <section id="import-lists-quick-add" aria-labelledby="import-lists-quick-add-title">
            <h2 id="import-lists-quick-add-title" className="mb-3 flex items-center gap-2 text-lg font-semibold">
              <Icon name="sparkles" className="h-5 w-5" /> {t("Quick Add")}
            </h2>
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
                    className="btn btn-outline btn-sm gap-1.5 rounded-full border-base-300 font-normal hover:border-primary hover:bg-primary/5 hover:text-base-content"
                    onClick={() => setPendingPreset(preset)}
                  >
                    <Icon
                      name={preset.media_type === "movie" ? "film" : "play-circle"}
                      className="h-3.5 w-3.5 text-base-content/60"
                    />
                    {preset.name}
                    <Icon name="plus-circle" className="h-3 w-3 text-primary" />
                  </button>
                ))}
              </div>
            )}
          </section>

          <section id="import-lists-section" aria-labelledby="import-lists-section-title">
            <h2 id="import-lists-section-title" className="mb-3 flex items-center gap-2 text-lg font-semibold">
              <Icon name="inbox" className="h-5 w-5" /> {t("Active Lists")}
            </h2>
            {listRows.length === 0 ? (
              <p className="rounded-box bg-base-200 p-4 text-sm text-base-content/60">
                {t("No import lists configured. Enable a preset above or create a custom list.")}
              </p>
            ) : (
              <div id="import-lists" className="space-y-3">
                {listRows.map((list) => {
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
                    <div
                      key={list.id}
                      id={`import-list-${list.id}`}
                      className={`rounded-box bg-base-100 p-4 shadow-sm ${list.enabled ? "" : "opacity-60"}`}
                    >
                      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                        <div className="min-w-0">
                          <h3 className="flex items-center gap-2 font-semibold">
                            <Icon
                              name={list.media_type === "movie" ? "film" : "play-circle"}
                              className="h-4 w-4 opacity-60"
                            />
                            {list.name}
                          </h3>
                          <p className="text-sm text-base-content/70">{descriptor}</p>
                          {list.sync_error && (
                            <p className="mt-1 flex items-start gap-1 text-error">
                              <Icon name="exclamation-circle" className="mt-0.5 h-4 w-4 shrink-0" />
                              <span>{list.sync_error}</span>
                            </p>
                          )}
                        </div>
                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            id={`sync-import-list-${list.id}`}
                            type="button"
                            className="btn btn-ghost btn-sm"
                            title={t("Sync")}
                            aria-label={`${t("Sync")} ${list.name}`}
                            disabled={syncingId === list.id || sync.isPending}
                            onClick={() => sync.mutate(list)}
                          >
                            {syncingId === list.id ? (
                              <span className="loading loading-spinner loading-xs" />
                            ) : (
                              <Icon name="arrow-path" className="h-4 w-4" />
                            )}
                          </button>
                          <button
                            id={`view-import-list-items-${list.id}`}
                            type="button"
                            className="btn btn-ghost btn-sm"
                            title={t("Items")}
                            aria-label={`${t("Items")} ${list.name}`}
                            onClick={() => setItemsList(list)}
                          >
                            <Icon name="squares-2x2" className="h-4 w-4" />
                          </button>
                          <button
                            id={`edit-import-list-${list.id}`}
                            type="button"
                            className="btn btn-ghost btn-sm"
                            title={t("Edit")}
                            aria-label={`${t("Edit")} ${list.name}`}
                            onClick={() => setForm({ list })}
                          >
                            <Icon name="pencil-square" className="h-4 w-4" />
                          </button>
                          <button
                            id={`delete-import-list-${list.id}`}
                            type="button"
                            className="btn btn-ghost btn-sm text-error"
                            title={t("Delete")}
                            aria-label={`${t("Delete")} ${list.name}`}
                            onClick={() => setDeleting(list)}
                          >
                            <Icon name="trash" className="h-4 w-4" />
                          </button>
                        </div>
                      </div>

                      <div className="mt-3 flex flex-wrap items-center gap-2">
                        <input
                          id={`toggle-import-list-${list.id}`}
                          type="checkbox"
                          className="toggle toggle-success toggle-sm shrink-0"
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
                          <span className="badge badge-info badge-outline badge-sm gap-1">
                            <Icon name="sparkles" className="h-3 w-3" /> {t("Auto-add")}
                          </span>
                        )}
                        {list.target_collection_id && collectionName && (
                          <span
                            className="badge badge-accent badge-outline badge-sm gap-1"
                            title={t("Add to: %{name}", { name: collectionName })}
                          >
                            <Icon name="folder" className="h-3 w-3" /> {collectionName}
                          </span>
                        )}
                        <span className="badge badge-ghost badge-sm">
                          {itemCountBadge(t, list.item_counts, list.auto_add)}
                        </span>
                        {pending > 0 && !list.auto_add && (
                          <button
                            id={`add-pending-import-list-${list.id}`}
                            type="button"
                            className="badge badge-warning badge-sm cursor-pointer gap-1 hover:brightness-110"
                            title={t.nt(
                              "Add %{count} pending item to library",
                              "Add %{count} pending items to library",
                              pending,
                            )}
                            disabled={addPending.isPending}
                            onClick={() => addPending.mutate(list.id)}
                          >
                            <Icon name="plus-circle" className="h-3 w-3" />{" "}
                            {t("%{count} pending", { count: pending })}
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </>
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
        <Modal
          id="preset-confirm-modal"
          title={t("Enable %{name}?", { name: pendingPreset.name })}
          subtitle={t("How would you like to handle new items from this list?")}
          onClose={() => setPendingPreset(null)}
        >
          <div className="space-y-3">
            <button
              id="confirm-preset-auto-add"
              type="button"
              className="w-full rounded-box bg-base-200 p-4 text-left transition-colors hover:bg-base-300"
              disabled={enablePreset.isPending}
              onClick={() => enablePreset.mutate({ preset: pendingPreset, autoAdd: true })}
            >
              <div className="flex items-start gap-3">
                <Icon name="sparkles" className="mt-0.5 h-6 w-6 shrink-0 text-warning" />
                <div>
                  <h4 className="font-semibold">{t("Yes, auto-add new items")}</h4>
                  <p className="mt-1 text-sm text-base-content/60">
                    {t("New items will be automatically added to your library when synced.")}{" "}
                    {t("Good if you trust this list's selections.")}
                  </p>
                </div>
              </div>
            </button>

            <button
              id="confirm-preset-review"
              type="button"
              className="w-full rounded-box bg-base-200 p-4 text-left transition-colors hover:bg-base-300"
              disabled={enablePreset.isPending}
              onClick={() => enablePreset.mutate({ preset: pendingPreset, autoAdd: false })}
            >
              <div className="flex items-start gap-3">
                <Icon name="eye" className="mt-0.5 h-6 w-6 shrink-0 text-primary" />
                <div>
                  <h4 className="font-semibold">{t("No, I'll review first")}</h4>
                  <p className="mt-1 text-sm text-base-content/60">
                    {t('Items will be marked as "pending" and you can add them manually.')}{" "}
                    {t("Best for discovering new content at your own pace.")}
                  </p>
                </div>
              </div>
            </button>
          </div>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setPendingPreset(null)}>
              {t("Cancel")}
            </button>
          </div>
        </Modal>
      )}

      {itemsList && (
        <ImportListItemsModal
          list={itemsList}
          onClose={() => setItemsList(null)}
          onFlash={setFlash}
          onSync={(list) => sync.mutate(list)}
        />
      )}

      {deleting && (
        <Modal
          id="delete-import-list"
          title={t("Are you sure you want to delete this import list?")}
          onClose={() => setDeleting(null)}
        >
          <p className="font-semibold">{deleting.name}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(deleting)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
