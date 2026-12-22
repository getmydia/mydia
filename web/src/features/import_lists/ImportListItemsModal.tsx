import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type AddPendingStats,
  addAllPendingImportListItems,
  addImportListItem,
  type ImportList,
  type ImportListItem,
  type ItemFilter,
  ignoreImportListItem,
  importListItemsCountQuery,
  importListItemsQuery,
  importListsKey,
  resetImportListItem,
} from "./api";
import {
  filterLabel,
  groupItemsByStatus,
  statusBadgeClass,
  statusExplanation,
  statusLabel,
  type Translate,
} from "./labels";

const FILTERS: ItemFilter[] = ["to_add", "in_library", "all"];

export function addAllPendingMessage(t: Translate, stats: AddPendingStats): Flash {
  if (stats.added > 0 && stats.failed > 0) {
    return {
      kind: "info",
      text: t.nt(
        "Added %{count} item to library, %{failed} failed",
        "Added %{count} items to library, %{failed} failed",
        stats.added,
        { failed: stats.failed },
      ),
    };
  }
  if (stats.added > 0) {
    return {
      kind: "info",
      text: t.nt("Added %{count} item to library", "Added %{count} items to library", stats.added),
    };
  }
  if (stats.failed > 0) {
    return {
      kind: "error",
      text: t.nt("Failed to add %{count} item", "Failed to add %{count} items", stats.failed),
    };
  }
  return { kind: "info", text: t("Nothing left to add") };
}

export function ImportListItemsModal({
  list,
  onClose,
  onSync,
  onFlash,
}: {
  list: ImportList;
  onClose: () => void;
  onSync: (list: ImportList) => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [filter, setFilter] = useState<ItemFilter>("to_add");

  const items = useQuery(importListItemsQuery(list.id, filter));
  const total = useQuery(importListItemsCountQuery(list.id));

  const refresh = () => queryClient.invalidateQueries({ queryKey: importListsKey });

  const addItem = useMutation({
    mutationFn: (item: ImportListItem) => addImportListItem(list.id, item.id),
    onSuccess: (updated, item) => {
      onFlash({
        kind: "info",
        text: t("%{title} added to library", { title: updated.title || item.title }),
      });
      void refresh();
    },
    onError: (e) => {
      const message = e instanceof ApiFailure && e.message ? e.message : "";
      onFlash({
        kind: "error",
        text: message
          ? t("Failed to add: %{reason}", { reason: message })
          : t("Failed to add item to library"),
      });
      void refresh();
    },
  });

  const resetItem = useMutation({
    mutationFn: (item: ImportListItem) => resetImportListItem(list.id, item.id),
    onSuccess: () => void refresh(),
    onError: () => onFlash({ kind: "error", text: t("Failed to reset item") }),
  });

  const ignoreItem = useMutation({
    mutationFn: (item: ImportListItem) => ignoreImportListItem(list.id, item.id),
    onSuccess: () => void refresh(),
    onError: () => onFlash({ kind: "error", text: t("An error occurred") }),
  });

  const addAll = useMutation({
    mutationFn: () => addAllPendingImportListItems(list.id),
    onSuccess: (stats) => {
      onFlash(addAllPendingMessage(t, stats));
      void refresh();
    },
    onError: (e) => {
      const message = e instanceof ApiFailure && e.message ? e.message : "";
      onFlash({ kind: "error", text: message || t("An error occurred") });
    },
  });

  const rows = items.data ?? [];
  const sorted = groupItemsByStatus(rows);
  const hasPending = rows.some((item) => item.effective_status === "pending");
  const mediaType = list.media_type;

  return (
    <Modal
      id="import-list-items-modal"
      icon={mediaType === "movie" ? "hero-film" : "hero-tv"}
      size="lg"
      title={t("%{name} - Items", { name: list.name })}
      onClose={onClose}
    >
      <div className="mb-4 flex flex-wrap gap-2 text-xs">
        <div className="flex items-center gap-1">
          <span className="badge badge-warning badge-xs" />
          <span className="text-base-content/60">{t("Pending = Waiting to add")}</span>
        </div>
        <div className="flex items-center gap-1">
          <span className="badge badge-success badge-xs" />
          <span className="text-base-content/60">{t("In library = Already in your library")}</span>
        </div>
        <div className="flex items-center gap-1">
          <span className="badge badge-error badge-xs" />
          <span className="text-base-content/60">{t("Failed = Error occurred")}</span>
        </div>
      </div>

      <div className="mb-4 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
        <div
          id="import-list-items-filter"
          role="tablist"
          aria-label={t("Filter items by status")}
          className="join"
        >
          {FILTERS.map((option) => (
            <button
              key={option}
              type="button"
              role="tab"
              aria-selected={filter === option}
              className={`btn btn-sm join-item ${filter === option ? "btn-primary" : "btn-ghost"}`}
              onClick={() => setFilter(option)}
            >
              {filterLabel(t, option)}
            </button>
          ))}
        </div>

        {hasPending && (
          <button
            id="add-all-pending-import-list-items"
            type="button"
            className="btn btn-primary btn-sm gap-1"
            disabled={addAll.isPending}
            onClick={() => addAll.mutate()}
          >
            <Icon name="plus-circle" className="h-4 w-4" /> {t("Add All Pending to Library")}
          </button>
        )}
      </div>

      {items.isError && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {items.isSuccess && rows.length > 0 && (
        <div
          id="import-list-items"
          className="grid max-h-[50vh] grid-cols-2 gap-3 overflow-y-auto sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5"
        >
          {sorted.map((item) => {
            const status = item.effective_status;
            const src =
              item.poster_url ?? (item.poster_path ? posterUrl(item.poster_path, "w185") : null);
            return (
              <div
                key={item.id}
                id={`import-list-item-${item.id}`}
                className="overflow-hidden rounded-box bg-base-200"
              >
                <div className="relative">
                  {src ? (
                    <img
                      src={src}
                      alt={item.title}
                      loading="lazy"
                      className="aspect-[2/3] w-full object-cover"
                    />
                  ) : (
                    <div className="flex aspect-[2/3] w-full items-center justify-center bg-base-300">
                      <Icon
                        name={mediaType === "movie" ? "film" : "play-circle"}
                        className="h-12 w-12 text-base-content/30"
                      />
                    </div>
                  )}
                  <div className="absolute right-1 top-1">
                    <span
                      className={`badge badge-sm ${statusBadgeClass(status)}`}
                      title={statusExplanation(t, status)}
                    >
                      {statusLabel(t, status)}
                    </span>
                  </div>
                </div>
                <div className="p-2">
                  <h4 className="line-clamp-2 text-xs font-medium" title={item.title}>
                    {item.title}
                  </h4>
                  <p className="text-xs text-base-content/60">{item.year ?? t("Unknown year")}</p>
                  {status === "failed" && item.skip_reason && (
                    <p className="truncate text-xs text-error" title={item.skip_reason}>
                      {item.skip_reason}
                    </p>
                  )}
                  <div className="mt-1 flex gap-1">
                    {status === "pending" && (
                      <button
                        type="button"
                        className="btn btn-primary btn-xs flex-1 gap-1"
                        disabled={addItem.isPending}
                        onClick={() => addItem.mutate(item)}
                      >
                        <Icon name="plus-circle" className="h-3 w-3" />{" "}
                        {t.pt("add to library", "Add")}
                      </button>
                    )}
                    {status === "failed" && (
                      <button
                        type="button"
                        className="btn btn-ghost btn-xs flex-1"
                        disabled={resetItem.isPending}
                        onClick={() => resetItem.mutate(item)}
                      >
                        {t("Reset")}
                      </button>
                    )}
                    {(status === "pending" || status === "failed") && (
                      <button
                        type="button"
                        className="btn btn-ghost btn-xs flex-1"
                        disabled={ignoreItem.isPending}
                        onClick={() => ignoreItem.mutate(item)}
                      >
                        {t("Ignore")}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {items.isSuccess && rows.length === 0 && filter === "to_add" && (total.data ?? 0) > 0 && (
        <div id="import-list-items-all-owned" className="alert alert-success">
          <Icon name="check-circle" className="h-5 w-5" />
          <span>{t("Everything on this list is already in your library.")}</span>
        </div>
      )}

      {items.isSuccess && rows.length === 0 && !(filter === "to_add" && (total.data ?? 0) > 0) && (
        <div id="import-list-items-empty" className="alert">
          <Icon name="information-circle" className="h-5 w-5" />
          <span>
            {filter !== "all"
              ? t("No items found. Try a different filter or Sync the list to fetch items.")
              : t("No items found. Sync the list to fetch items.")}
          </span>
        </div>
      )}

      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
        <button type="button" className="btn btn-primary gap-1" onClick={() => onSync(list)}>
          <Icon name="arrow-path" className="h-4 w-4" /> {t("Sync Now")}
        </button>
      </div>
    </Modal>
  );
}
