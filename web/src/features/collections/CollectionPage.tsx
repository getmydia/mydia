import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useParams, useSearch } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import { posterUrl } from "../../app/media";
import { useShellFlags } from "../../app/navData";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { DetailLink } from "../library/PosterCard";
import {
  SelectionBar,
  SelectionCheckbox,
  StartSelectionButton,
  selectOnClick,
} from "../library/selection";
import { useSelection } from "../library/useSelection";
import {
  type Collection,
  checkedData,
  checkStatus,
  collectionQuery,
  collectionsKey,
  type ItemCard,
  playAllUrl,
  refreshAll,
  StatusFailure,
} from "./api";
import { CollectionDialog, Dialog } from "./CollectionDialog";
import { TypeBadge } from "./CollectionsPage";
import { HeroIcon } from "./heroIcons";
import { serverMessage } from "./labels";
import { PosterFigure } from "./PosterFigure";

/** `@items_per_page`. */
const PAGE = 50;

function itemHref(item: { id: string; type: string }) {
  return item.type === "movie"
    ? `/movies/${item.id}`
    : item.type === "tv_show"
      ? `/tv/${item.id}`
      : `/media/${item.id}`;
}

/** `/collections/:id` (Elixir `CollectionLive.Show`). */
export function CollectionPage() {
  const t = useT();
  const { player_enabled } = useShellFlags();
  const { id } = useParams({ strict: false }) as { id: string };
  const search = useSearch({ strict: false }) as { edit?: boolean };
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [editing, setEditing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState(false);

  const query = useQuery(collectionQuery(id));
  const collection = query.data;

  // An unknown or hidden collection: back to the list with Elixir's flash.
  useEffect(() => {
    if (query.isSuccess && collection === null) {
      showFlash({ kind: "error", text: t("Collection not found") });
      void navigate({ to: "/collections", replace: true });
    }
  }, [query.isSuccess, collection, navigate, t]);

  useEffect(() => {
    if (collection) {
      document.title = `${collection.name} · Mydia`;
    }
  }, [collection]);

  // `?edit=true` opens the edit dialog for an owner (the cards' pencil).
  const owned = collection?.owned ?? false;
  useEffect(() => {
    if (!search.edit || !collection) {
      return;
    }
    if (owned && !collection.is_system) {
      setEditing(true);
    }
    // Once: saving must not reopen it.
    void navigate({ to: "/collections/$id", params: { id }, search: {}, replace: true });
  }, [search.edit, collection, owned, navigate, id]);

  const items = useInfiniteQuery({
    queryKey: [...collectionsKey, "items", id],
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      const { data, error, response } = await api.GET("/api/v1/collections/{id}/items", {
        params: { path: { id }, query: { offset: pageParam, limit: PAGE } },
      });
      return { ...checkedData(response, data, error), offset: pageParam };
    },
    getNextPageParam: (last) => (last.items.length === PAGE ? last.offset + PAGE : undefined),
    enabled: !!collection,
  });
  const rows = useMemo(() => {
    const seen = new Set<string>();
    return (items.data?.pages ?? [])
      .flatMap((p) => p.items)
      .filter((i) => !seen.has(i.id) && !!seen.add(i.id));
  }, [items.data]);
  const total = items.data?.pages[0]?.total ?? collection?.item_count ?? 0;
  const rowIds = useMemo(() => rows.map((item) => item.id), [rows]);
  const {
    selecting,
    setSelecting,
    selected,
    select,
    toggle,
    startWith,
    clear,
    end,
    track,
    deselect,
  } = useSelection(rowIds);
  // Another collection has its own items.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only opening another collection ends the selection
  useEffect(() => end(), [id]);
  // Ending the selection closes the confirmation, so the next one does not reopen it.
  useEffect(() => {
    if (!selecting) {
      setRemoving(false);
    }
  }, [selecting]);

  const bottomRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined" || !bottomRef.current) {
      return;
    }
    const o = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting) && items.hasNextPage && !items.isFetchingNextPage) {
        void items.fetchNextPage();
      }
    });
    o.observe(bottomRef.current);
    return () => o.disconnect();
  }, [items]);

  const refresh = () => refreshAll(queryClient);
  const editable = !!collection && collection.type === "manual" && owned;
  const canPin = !!collection && collection.type === "smart" && !collection.is_system && owned;
  const removeItem = useMutation({
    mutationFn: async (itemId: string) => {
      const { error, response } = await api.DELETE(
        "/api/v1/collections/{id}/items/{media_item_id}",
        {
          params: { path: { id, media_item_id: itemId } },
        },
      );
      checkStatus(response, error);
    },
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Item removed from collection") });
      refresh();
    },
    onError: (e) =>
      showFlash({
        kind: "error",
        text:
          e instanceof StatusFailure && e.status === 403
            ? t("You don't have permission to edit this collection")
            : e instanceof StatusFailure && e.status === 422
              ? t("Cannot remove items from smart collections")
              : t("Item not found in collection"),
      }),
  });

  const selectAll = useMutation({
    mutationFn: () => fetchMemberIds(id),
    onMutate: track,
    onSuccess: (ids, _, isCurrent) => {
      if (isCurrent()) {
        select(ids);
      }
    },
    onError: () => showFlash({ kind: "error", text: t("Something went wrong") }),
  });
  const removeSelected = useMutation({
    mutationFn: async (ids: string[]) => {
      const { data, error, response } = await api.POST("/api/v1/collections/{id}/items/remove", {
        params: { path: { id } },
        body: { media_item_ids: ids },
      });
      return checkedData(response, data, error).removed;
    },
    onMutate: track,
    onSuccess: (count, ids, isCurrent) => {
      showFlash({
        kind: "info",
        text: t.nt(
          "%{count} item removed from collection",
          "%{count} items removed from collection",
          count,
        ),
      });
      setRemoving(false);
      if (isCurrent()) {
        end();
      } else {
        deselect(ids);
      }
      refresh();
    },
    onError: (e) => {
      setRemoving(false);
      showFlash({
        kind: "error",
        text:
          e instanceof StatusFailure && e.status === 403
            ? t("You don't have permission to edit this collection")
            : t("Failed to remove items"),
      });
    },
  });

  const pin = useMutation({
    mutationFn: async (pinned: boolean) => {
      const { data, error, response } = pinned
        ? await api.DELETE("/api/v1/collections/{id}/pin", { params: { path: { id } } })
        : await api.POST("/api/v1/collections/{id}/pin", { params: { path: { id } }, body: {} });
      return checkedData(response, data, error);
    },
    onSuccess: (updated: Collection) => {
      refresh();
      if (updated.pinned) {
        showFlash({ kind: "info", text: t("Pinned to sidebar") });
        void navigate({ to: "/sections/$id", params: { id: updated.id } });
      } else {
        showFlash({ kind: "info", text: t("Removed from sidebar") });
      }
    },
    onError: (e) => {
      const status = e instanceof StatusFailure ? e.status : 0;
      showFlash({
        kind: "error",
        text:
          status === 403
            ? collection?.is_system
              ? t("System collections cannot be pinned to the sidebar")
              : t("You don't have permission to pin this collection")
            : status === 422 &&
                e instanceof StatusFailure &&
                e.message === "only smart collections can be pinned"
              ? t("Only smart collections can be pinned to the sidebar")
              : serverMessage(
                  t,
                  e instanceof StatusFailure ? e.message : undefined,
                  t("Failed to update collection"),
                ),
      });
    },
  });

  const destroy = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/collections/{id}", {
        params: { path: { id } },
      });
      checkStatus(response, error);
    },
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Collection deleted") });
      refresh();
      void navigate({ to: "/collections" });
    },
    onError: () => {
      setDeleting(false);
      showFlash({
        kind: "error",
        text: collection?.is_system
          ? t("System collections cannot be deleted")
          : t("You don't have permission to delete this collection"),
      });
    },
  });

  if (!collection) {
    return query.isPending ? <div className="skeleton h-10 w-64" /> : null;
  }

  const smart = collection.type === "smart";
  const playAll = async () => {
    try {
      const url = await playAllUrl(id);
      if (url) {
        window.location.assign(url);
      } else {
        showFlash({ kind: "error", text: t("No playable items in this collection") });
      }
    } catch {
      showFlash({ kind: "error", text: t("No playable items in this collection") });
    }
  };
  return (
    <div className="container mx-auto px-4 py-6">
      <div className="mb-6 flex flex-col justify-between gap-4 md:flex-row md:items-center">
        <div className="flex items-center gap-4">
          <Link to="/collections" className="btn btn-ghost btn-sm btn-circle shrink-0">
            <HeroIcon name="arrow-left" className="h-5 w-5" />
          </Link>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h1 className="min-w-0 text-2xl font-bold wrap-anywhere">{collection.name}</h1>
              {collection.is_system && (
                <span className="badge badge-ghost gap-1">
                  <HeroIcon name="star" className="h-3 w-3" /> {t("System")}
                </span>
              )}
              <TypeBadge type={collection.type} />
            </div>
            {collection.description && (
              <p className="text-base-content/60">{collection.description}</p>
            )}
          </div>
        </div>
        <div className="flex items-center gap-2 max-sm:flex-wrap">
          <span id="collection-item-count" className="text-base-content/60">
            {t.nt("%{count} item", "%{count} items", total)}
          </span>
          {player_enabled && total > 0 && (
            <button
              type="button"
              className="btn btn-secondary btn-sm gap-1"
              onClick={() => void playAll()}
            >
              <HeroIcon name="play" className="h-4 w-4" /> {t("Play All")}
            </button>
          )}
          {editable && total > 0 && (
            <button
              type="button"
              className={`btn btn-ghost btn-sm gap-1 ${selecting ? "btn-active" : ""}`}
              title={selecting ? t("Exit selection mode") : t("Enter selection mode")}
              onClick={() => (selecting ? end() : setSelecting(true))}
            >
              <HeroIcon name="check-circle" className="h-4 w-4" />
              {selecting ? t.pt("selection", "Selecting") : t.pt("selection", "Select")}
            </button>
          )}
          {editable && (
            <button
              type="button"
              className="btn btn-primary btn-sm gap-1"
              onClick={() => setAdding(true)}
            >
              <HeroIcon name="plus" className="h-4 w-4" /> {t("Add Items")}
            </button>
          )}
          {smart && (
            <button
              type="button"
              className="btn btn-ghost btn-sm gap-1"
              onClick={() => setEditing(true)}
            >
              <HeroIcon name="funnel" className="h-4 w-4" /> {t("Edit Rules")}
            </button>
          )}
          {canPin &&
            (collection.pinned ? (
              <button
                id="unpin-collection"
                type="button"
                className="btn btn-ghost btn-sm gap-1"
                disabled={pin.isPending}
                onClick={() => pin.mutate(true)}
              >
                <HeroIcon name="bookmark-slash" className="h-4 w-4" /> {t("Unpin from sidebar")}
              </button>
            ) : (
              <button
                id="pin-collection"
                type="button"
                className="btn btn-outline btn-primary btn-sm gap-1"
                disabled={pin.isPending}
                onClick={() => pin.mutate(false)}
              >
                <HeroIcon name="bookmark" className="h-4 w-4" /> {t("Pin to sidebar")}
              </button>
            ))}
          {!collection.is_system && owned && (
            <div
              id="collection-actions-dropdown"
              className="dropdown dropdown-end z-20 ml-auto shrink-0"
            >
              {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
              <div
                id="collection-actions-trigger"
                tabIndex={0}
                role="button"
                className="btn btn-ghost btn-sm gap-1"
              >
                <HeroIcon name="ellipsis-vertical" className="h-5 w-5" />
              </div>
              <ul
                // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
                tabIndex={0}
                className="dropdown-content menu w-52 rounded-box border border-base-300 bg-base-100 p-2 shadow-lg"
              >
                <li>
                  <button type="button" onClick={() => setEditing(true)}>
                    <HeroIcon name="pencil" className="h-4 w-4" /> {t("Edit Collection")}
                  </button>
                </li>
                <li>
                  <button type="button" className="text-error" onClick={() => setDeleting(true)}>
                    <HeroIcon name="trash" className="h-4 w-4" /> {t("Delete Collection")}
                  </button>
                </li>
              </ul>
            </div>
          )}
        </div>
      </div>

      <div
        id="collection-items"
        className={`grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 md:gap-4 lg:grid-cols-5 xl:grid-cols-6 ${selecting ? "select-none" : ""}`}
      >
        {rows.map((item) => (
          // biome-ignore lint/a11y/noStaticElementInteractions: the card's checkbox is the accessible control
          // biome-ignore lint/a11y/useKeyWithClickEvents: the card's checkbox is the accessible control
          <div
            key={item.id}
            className={`group relative h-full rounded-box ${selecting ? "cursor-pointer" : ""} ${selected.has(item.id) ? "ring-2 ring-primary" : ""}`}
            onClick={selectOnClick(selecting, () => toggle(item.id))}
          >
            {selecting ? (
              <SelectionCheckbox
                title={item.title}
                variant="card"
                checked={selected.has(item.id)}
                onChange={() => toggle(item.id)}
                className="absolute top-2 left-2 z-10"
              />
            ) : (
              editable && (
                <StartSelectionButton
                  title={item.title}
                  className="absolute top-2 left-2 z-10"
                  onClick={() => startWith(item.id)}
                />
              )
            )}
            {editable && !selecting && (
              <button
                type="button"
                className="btn btn-circle btn-error btn-xs absolute top-2 right-2 z-10 opacity-0 transition-opacity group-hover:opacity-100 focus:opacity-100"
                title={t("Remove from collection")}
                onClick={() => removeItem.mutate(item.id)}
              >
                <HeroIcon name="x-mark" className="h-3 w-3" />
              </button>
            )}
            <ItemCardLink item={item} onActivate={selecting ? () => toggle(item.id) : undefined} />
          </div>
        ))}
      </div>

      <div ref={bottomRef}>
        {items.hasNextPage && total > 0 && (
          <div className="flex justify-center py-8">
            <span className="loading loading-spinner loading-md text-primary" />
          </div>
        )}
      </div>

      {items.isSuccess && total === 0 && rows.length === 0 && (
        <div className="flex flex-col items-center justify-center py-16">
          <HeroIcon name="film" className="mb-4 h-16 w-16 text-base-content/30" />
          <h3 className="mb-2 text-xl font-semibold text-base-content/70">{t("No items yet")}</h3>
          <p className="mb-4 max-w-md text-center text-base-content/50">
            {smart
              ? t("No items match your smart rules. Try adjusting the conditions.")
              : t("Start building your collection by adding movies and TV shows.")}
          </p>
          {editable && (
            <button type="button" className="btn btn-primary gap-2" onClick={() => setAdding(true)}>
              <HeroIcon name="plus" className="h-5 w-5" /> {t("Add Items")}
            </button>
          )}
          {smart && (
            <button
              type="button"
              className="btn btn-secondary gap-2"
              onClick={() => setEditing(true)}
            >
              <HeroIcon name="funnel" className="h-5 w-5" /> {t("Edit Rules")}
            </button>
          )}
        </div>
      )}

      {selecting && (
        <SelectionBar
          count={selected.size}
          total={total}
          selectingAll={selectAll.isPending}
          onSelectAll={() => selectAll.mutate()}
          onClear={clear}
          onDone={end}
        >
          <button
            id="remove-selected-items"
            type="button"
            className="btn btn-ghost btn-sm gap-1 whitespace-nowrap text-error"
            disabled={selected.size === 0 || removeSelected.isPending}
            onClick={() => setRemoving(true)}
          >
            <HeroIcon name="x-mark" className="h-4 w-4" /> {t("Remove from collection")}
          </button>
        </SelectionBar>
      )}

      {/* Ending the selection closes the dialog: it never removes what it did not show. */}
      {removing && selecting && (
        <Dialog
          id="remove-items-modal"
          onClose={() => setRemoving(false)}
          title={t.nt(
            "Remove %{count} item from this collection?",
            "Remove %{count} items from this collection?",
            selected.size,
          )}
          actions={
            <>
              <button type="button" className="btn btn-ghost" onClick={() => setRemoving(false)}>
                {t("Cancel")}
              </button>
              <button
                type="button"
                className="btn btn-error"
                disabled={removeSelected.isPending}
                onClick={() => removeSelected.mutate([...selected])}
              >
                {t("Remove")}
              </button>
            </>
          }
        >
          <p className="text-base-content/70">
            {t("They stay in your library, with their files.")}
          </p>
        </Dialog>
      )}

      {editing && (
        <CollectionDialog
          collection={collection}
          onClose={() => setEditing(false)}
          onFlash={showFlash}
          onSaved={() => setEditing(false)}
        />
      )}

      {deleting && (
        <Dialog
          id="delete-collection-modal"
          onClose={() => setDeleting(false)}
          title={t("Delete Collection?")}
          actions={
            <>
              <button type="button" className="btn btn-ghost" onClick={() => setDeleting(false)}>
                {t("Cancel")}
              </button>
              <button
                type="button"
                className="btn btn-error"
                disabled={destroy.isPending}
                onClick={() => destroy.mutate()}
              >
                <HeroIcon name="trash" className="h-4 w-4" /> {t("Delete Collection")}
              </button>
            </>
          }
        >
          <p className="text-base-content/70">
            {t("Are you sure you want to delete %{name}? This action cannot be undone.", {
              name: collection.name,
            })}
          </p>
          <p className="mt-2 text-sm text-base-content/50">
            {t("The media items in this collection will not be deleted.")}
          </p>
        </Dialog>
      )}

      {adding && (
        <AddItemsDialog collectionId={id} onClose={() => setAdding(false)} onFlash={showFlash} />
      )}
    </div>
  );
}

/** Every item of a collection, read page by page. */
async function fetchMemberIds(collectionId: string): Promise<Set<string>> {
  const ids = new Set<string>();
  let offset = 0;
  for (;;) {
    const { data, error, response } = await api.GET("/api/v1/collections/{id}/items", {
      params: { path: { id: collectionId }, query: { offset, limit: 500 } },
    });
    const page = checkedData(response, data, error);
    for (const item of page.items) {
      ids.add(item.id);
    }
    offset += page.items.length;
    if (page.items.length === 0 || offset >= page.total) {
      return ids;
    }
  }
}

function ItemCardLink({ item, onActivate }: { item: ItemCard; onActivate?: () => void }) {
  return (
    <DetailLink href={itemHref(item)} className="block h-full" onActivate={onActivate}>
      <div className="card h-full bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl">
        <PosterFigure
          src={item.poster_path ? posterUrl(item.poster_path, "w342") : null}
          alt={item.title}
          className="rounded-t-box"
        />
        <div className="card-body p-3">
          <h3 className="line-clamp-2 min-h-[2lh] text-sm font-semibold" title={item.title}>
            {item.title}
          </h3>
          <div className="mt-auto flex flex-col gap-2">
            <span className="text-xs text-base-content/70">{item.year}</span>
          </div>
        </div>
      </div>
    </DetailLink>
  );
}

type Result = {
  id: string;
  title: string;
  year: number | null;
  type: "movie" | "tv_show";
  poster: string | null;
};

/** `add_items_modal/1`: search the library and toggle items in or out. */
function AddItemsDialog({
  collectionId,
  onClose,
  onFlash,
}: {
  collectionId: string;
  onClose: () => void;
  onFlash: (f: { kind: "info" | "error"; text: string }) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [search, setSearch] = useState("");
  const [q, setQ] = useState("");
  useEffect(() => {
    const timer = setTimeout(() => setQ(search), 300);
    return () => clearTimeout(timer);
  }, [search]);

  // What is in the collection now, so each result shows Add or Added.
  const members = useQuery({
    queryKey: [...collectionsKey, "members", collectionId],
    queryFn: () => fetchMemberIds(collectionId),
  });
  const results = useQuery({
    queryKey: ["library", "add-items-search", q],
    enabled: q.length >= 2,
    queryFn: async (): Promise<Result[]> => {
      const kinds = ["movie", "tv_show"] as const;
      const pages = await Promise.all(
        kinds.map((type) =>
          api.GET("/api/v1/library/items", {
            params: { query: { type, q, limit: 20, include_claimed: true } },
          }),
        ),
      );
      const out: Result[] = [];
      kinds.forEach((type, i) => {
        for (const r of pages[i]?.data?.rows ?? []) {
          out.push({
            id: r.id,
            title: r.title,
            year: r.year ?? null,
            type,
            poster: r.poster_path ?? null,
          });
        }
      });
      return out.sort((a, b) => a.title.localeCompare(b.title)).slice(0, 20);
    },
  });

  const toggle = useMutation({
    mutationFn: async (item: Result) => {
      const inside = members.data?.has(item.id) ?? false;
      if (inside) {
        const { error, response } = await api.DELETE(
          "/api/v1/collections/{id}/items/{media_item_id}",
          {
            params: { path: { id: collectionId, media_item_id: item.id } },
          },
        );
        checkStatus(response, error);
      } else {
        const { error, response } = await api.POST("/api/v1/collections/{id}/items", {
          params: { path: { id: collectionId } },
          body: { media_item_ids: [item.id] },
        });
        checkStatus(response, error);
      }
      return !inside;
    },
    onSuccess: (added) => {
      onFlash({
        kind: "info",
        text: added ? t("Item added to collection") : t("Item removed from collection"),
      });
      refreshAll(queryClient);
    },
    onError: (e, item) => {
      const inside = members.data?.has(item.id) ?? false;
      const status = e instanceof StatusFailure ? e.status : 0;
      onFlash({
        kind: "error",
        text:
          status === 403
            ? t("You don't have permission to edit this collection")
            : inside
              ? t("Failed to remove item")
              : status === 422
                ? t("Cannot add items to smart collections")
                : t("Failed to add item"),
      });
    },
  });

  const list = results.data ?? [];
  return (
    <Dialog
      id="add-items-modal"
      onClose={onClose}
      title={t("Add Items to Collection")}
      actions={
        <button type="button" className="btn" onClick={onClose}>
          {t("Done")}
        </button>
      }
    >
      <label className="input input-lg input-bordered mb-6 flex w-full items-center gap-3 bg-base-200/50">
        <HeroIcon name="magnifying-glass" className="h-5 w-5 shrink-0 text-base-content/50" />
        <input
          type="text"
          autoFocus
          className="min-w-0 grow border-none bg-transparent text-lg focus:outline-none"
          placeholder={t("Search movies or TV shows...")}
          aria-label={t("Search movies or TV shows...")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
      </label>
      <div className="-mx-2 min-h-[200px]">
        {search.length < 2 ? (
          <div className="flex flex-col items-center justify-center py-16 text-base-content/50">
            <HeroIcon name="magnifying-glass" className="mb-4 h-16 w-16 opacity-30" />
            <p className="font-medium">{t("Search your library")}</p>
            <p className="text-sm">{t("Type at least 2 characters to search")}</p>
          </div>
        ) : results.isSuccess && list.length === 0 ? (
          <div className="flex flex-col items-center justify-center py-16 text-base-content/50">
            <HeroIcon name="face-frown" className="mb-4 h-16 w-16 opacity-30" />
            <p className="font-medium">{t("No results found")}</p>
            <p className="text-sm">{t("Try a different search term")}</p>
          </div>
        ) : (
          <ul className="divide-y divide-base-200" aria-label={t("Search your library")}>
            {list.map((item) => {
              const inside = members.data?.has(item.id) ?? false;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    aria-pressed={inside}
                    disabled={toggle.isPending || !members.data}
                    className={`flex w-full items-center gap-3 p-2 text-left transition-colors hover:bg-base-200 ${inside ? "bg-success/10" : ""}`}
                    onClick={() =>
                      toggle.mutate(item, {
                        onSuccess: () =>
                          void queryClient.invalidateQueries({
                            queryKey: [...collectionsKey, "members", collectionId],
                          }),
                      })
                    }
                  >
                    <div className="h-18 w-12 shrink-0 overflow-hidden rounded bg-base-300">
                      <img
                        src={posterUrl(item.poster, "w185")}
                        alt=""
                        className="h-full w-full object-cover"
                        loading="lazy"
                      />
                    </div>
                    <div className="min-w-0 flex-1">
                      <h4 className="truncate font-medium">{item.title}</h4>
                      <div className="flex items-center gap-2 text-sm text-base-content/60">
                        <span>{item.year}</span>
                        <span className="badge badge-xs">
                          {item.type === "movie" ? t("Movie") : t("TV Show")}
                        </span>
                      </div>
                    </div>
                    <div className="shrink-0">
                      {inside ? (
                        <span className="btn btn-sm btn-success btn-outline gap-1">
                          <HeroIcon name="check" className="h-4 w-4" />
                          <span className="hidden sm:inline">{t("Added")}</span>
                        </span>
                      ) : (
                        <span className="btn btn-sm btn-ghost gap-1">
                          <HeroIcon name="plus" className="h-4 w-4" />
                          <span className="hidden sm:inline">{t("Add")}</span>
                        </span>
                      )}
                    </div>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </Dialog>
  );
}
