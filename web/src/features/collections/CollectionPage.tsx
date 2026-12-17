import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useParams, useSearch } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { FlashBanner } from "../accounts/adminUi";
import { type Collection, type ItemCard, StatusFailure, checkStatus, collectionQuery, collectionsKey, refreshAll } from "./api";
import { CollectionDialog, Dialog } from "./CollectionDialog";
import { TypeBadge } from "./CollectionsPage";
import { flashNext, useFlash } from "./flash";
import { HeroIcon } from "./heroIcons";
import { serverMessage } from "./labels";

/** `@items_per_page`. */
const PAGE = 50;

function itemHref(item: { id: string; type: string }) {
  return item.type === "movie" ? `/movies/${item.id}` : item.type === "tv_show" ? `/tv/${item.id}` : `/media/${item.id}`;
}

/** `/collections/:id` (Elixir `CollectionLive.Show`). */
// SIMPLIFIED(page:/collections/:id): no Play All button; Elixir starts the
// collection in the queue player. A full port needs the player queue URL.
export function CollectionPage() {
  const t = useT();
  const { id } = useParams({ strict: false }) as { id: string };
  const search = useSearch({ strict: false }) as { edit?: boolean };
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useFlash();
  const [editing, setEditing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [adding, setAdding] = useState(false);

  const query = useQuery(collectionQuery(id));
  const collection = query.data;

  // An unknown or hidden collection: back to the list with Elixir's flash.
  useEffect(() => {
    if (query.isSuccess && collection === null) {
      flashNext({ kind: "error", text: t("Collection not found") });
      void navigate({ to: "/collections", replace: true });
    }
  }, [query.isSuccess, collection, navigate, t]);

  useEffect(() => {
    if (collection) document.title = `${collection.name} · Mydia`;
  }, [collection]);

  // `?edit=true` opens the edit dialog for an owner (the cards' pencil).
  const owned = collection?.owned ?? false;
  useEffect(() => {
    if (!search.edit || !collection) return;
    if (owned && !collection.is_system) setEditing(true);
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
      checkStatus(response, error);
      return { ...data!, offset: pageParam };
    },
    getNextPageParam: (last) => (last.items.length === PAGE ? last.offset + PAGE : undefined),
    enabled: !!collection,
  });
  const rows = useMemo(() => {
    const seen = new Set<string>();
    return (items.data?.pages ?? []).flatMap((p) => p.items).filter((i) => !seen.has(i.id) && !!seen.add(i.id));
  }, [items.data]);
  const total = items.data?.pages[0]?.total ?? collection?.item_count ?? 0;

  const bottomRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined" || !bottomRef.current) return;
    const o = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting) && items.hasNextPage && !items.isFetchingNextPage) void items.fetchNextPage();
    });
    o.observe(bottomRef.current);
    return () => o.disconnect();
  }, [items]);

  const refresh = () => refreshAll(queryClient);
  const editable = !!collection && collection.type === "manual" && owned;
  const canPin = !!collection && collection.type === "smart" && !collection.is_system && owned;
  // Reordering rewrites every position, so it waits for the whole list.
  const canReorder = editable && !items.hasNextPage && rows.length > 1;

  const removeItem = useMutation({
    mutationFn: async (itemId: string) => {
      const { error, response } = await api.DELETE("/api/v1/collections/{id}/items/{media_item_id}", {
        params: { path: { id, media_item_id: itemId } },
      });
      checkStatus(response, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Item removed from collection") });
      refresh();
    },
    onError: (e) =>
      setFlash({
        kind: "error",
        text:
          e instanceof StatusFailure && e.status === 403
            ? t("You don't have permission to edit this collection")
            : e instanceof StatusFailure && e.status === 422
              ? t("Cannot remove items from smart collections")
              : t("Item not found in collection"),
      }),
  });

  const reorder = useMutation({
    mutationFn: async (ids: string[]) => {
      const { error, response } = await api.PUT("/api/v1/collections/{id}/items/order", {
        params: { path: { id } },
        body: { media_item_ids: ids },
      });
      checkStatus(response, error);
    },
    onSettled: () => void queryClient.invalidateQueries({ queryKey: [...collectionsKey, "items", id] }),
    onError: () => setFlash({ kind: "error", text: t("Failed to update collection") }),
  });
  const move = (index: number, by: -1 | 1) => {
    const ids = rows.map((r) => r.id);
    const [moved] = ids.splice(index, 1);
    ids.splice(index + by, 0, moved!);
    // Show the new order at once; the server's order replaces it after.
    queryClient.setQueryData([...collectionsKey, "items", id], (old: typeof items.data) =>
      old ? { ...old, pages: [{ ...old.pages[0]!, items: ids.map((i) => rows.find((r) => r.id === i)!) }] } : old,
    );
    reorder.mutate(ids);
  };

  const pin = useMutation({
    mutationFn: async (pinned: boolean) => {
      const { data, error, response } = pinned
        ? await api.DELETE("/api/v1/collections/{id}/pin", { params: { path: { id } } })
        : await api.POST("/api/v1/collections/{id}/pin", { params: { path: { id } }, body: {} });
      checkStatus(response, error);
      return data!;
    },
    onSuccess: (updated: Collection) => {
      refresh();
      if (updated.pinned) {
        flashNext({ kind: "info", text: t("Pinned to sidebar") });
        void navigate({ to: "/sections/$id", params: { id: updated.id } });
      } else {
        setFlash({ kind: "info", text: t("Removed from sidebar") });
      }
    },
    onError: (e) => {
      const status = e instanceof StatusFailure ? e.status : 0;
      setFlash({
        kind: "error",
        text:
          status === 403
            ? collection?.is_system
              ? t("System collections cannot be pinned to the sidebar")
              : t("You don't have permission to pin this collection")
            : status === 422 && e instanceof StatusFailure && e.message === "only smart collections can be pinned"
              ? t("Only smart collections can be pinned to the sidebar")
              : serverMessage(t, e instanceof StatusFailure ? e.message : undefined, t("Failed to update collection")),
      });
    },
  });

  const destroy = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/collections/{id}", { params: { path: { id } } });
      checkStatus(response, error);
    },
    onSuccess: () => {
      flashNext({ kind: "info", text: t("Collection deleted") });
      refresh();
      void navigate({ to: "/collections" });
    },
    onError: () => {
      setDeleting(false);
      setFlash({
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
  return (
    <div className="container mx-auto">
      <div className="mb-6 flex flex-col justify-between gap-4 md:flex-row md:items-center">
        <div className="flex items-center gap-4">
          <Link to="/collections" className="btn btn-ghost btn-sm btn-circle shrink-0" aria-label={t("Collections")}>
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
            {collection.description && <p className="text-base-content/60">{collection.description}</p>}
          </div>
        </div>
        <div className="flex items-center gap-2 max-sm:flex-wrap">
          <span id="collection-item-count" className="text-base-content/60">
            {t.nt("%{count} item", "%{count} items", total)}
          </span>
          {editable && (
            <button type="button" className="btn btn-primary btn-sm gap-1" onClick={() => setAdding(true)}>
              <HeroIcon name="plus" className="h-4 w-4" /> {t("Add Items")}
            </button>
          )}
          {smart && (
            <button type="button" className="btn btn-ghost btn-sm gap-1" onClick={() => setEditing(true)}>
              <HeroIcon name="funnel" className="h-4 w-4" /> {t("Edit Rules")}
            </button>
          )}
          {canPin &&
            (collection.pinned ? (
              <button id="unpin-collection" type="button" className="btn btn-ghost btn-sm gap-1" disabled={pin.isPending} onClick={() => pin.mutate(true)}>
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
            <div id="collection-actions-dropdown" className="dropdown dropdown-end z-20 ml-auto shrink-0">
              <div id="collection-actions-trigger" tabIndex={0} role="button" className="btn btn-ghost btn-sm gap-1" aria-label={t("Actions")}>
                <HeroIcon name="ellipsis-vertical" className="h-5 w-5" />
              </div>
              <ul tabIndex={0} className="dropdown-content menu w-52 rounded-box border border-base-300 bg-base-100 p-2 shadow-lg">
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

      {flash && (
        <div className="mb-4">
          <FlashBanner flash={flash} />
        </div>
      )}

      {rows.length > 0 && (
        <ul
          id="collection-items"
          aria-label={t("Media items")}
          className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 md:gap-4 lg:grid-cols-5 xl:grid-cols-6"
        >
          {rows.map((item, index) => (
            <li key={item.id} className="group relative h-full">
              {editable && (
                <button
                  type="button"
                  className="btn btn-circle btn-error btn-xs absolute top-2 right-2 z-10 opacity-0 transition-opacity group-hover:opacity-100 focus:opacity-100"
                  title={t("Remove from collection")}
                  aria-label={t("Remove from collection")}
                  onClick={() => removeItem.mutate(item.id)}
                >
                  <HeroIcon name="x-mark" className="h-3 w-3" />
                </button>
              )}
              {canReorder && (
                <div className="absolute top-2 left-2 z-10 flex gap-1 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
                  <button
                    type="button"
                    className="btn btn-circle btn-xs"
                    aria-label={t("Move up")}
                    disabled={index === 0 || reorder.isPending}
                    onClick={() => move(index, -1)}
                  >
                    <HeroIcon name="chevron-left" className="h-3 w-3" />
                  </button>
                  <button
                    type="button"
                    className="btn btn-circle btn-xs"
                    aria-label={t("Move down")}
                    disabled={index === rows.length - 1 || reorder.isPending}
                    onClick={() => move(index, 1)}
                  >
                    <HeroIcon name="chevron-right" className="h-3 w-3" />
                  </button>
                </div>
              )}
              <ItemCardLink item={item} />
            </li>
          ))}
        </ul>
      )}

      <div ref={bottomRef} className="flex justify-center py-8">
        {items.hasNextPage && <span className="loading loading-spinner loading-md text-primary" />}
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
            <button type="button" className="btn btn-secondary gap-2" onClick={() => setEditing(true)}>
              <HeroIcon name="funnel" className="h-5 w-5" /> {t("Edit Rules")}
            </button>
          )}
        </div>
      )}

      {editing && (
        <CollectionDialog
          collection={collection}
          onClose={() => setEditing(false)}
          onFlash={setFlash}
          onSaved={() => setEditing(false)}
        />
      )}

      {deleting && (
        <Dialog
          id="delete-collection-modal"
          onClose={() => setDeleting(false)}
          title={<h3 className="text-lg font-bold">{t("Delete Collection?")}</h3>}
          actions={
            <>
              <button type="button" className="btn btn-ghost" onClick={() => setDeleting(false)}>
                {t("Cancel")}
              </button>
              <button type="button" className="btn btn-error" disabled={destroy.isPending} onClick={() => destroy.mutate()}>
                <HeroIcon name="trash" className="h-4 w-4" /> {t("Delete Collection")}
              </button>
            </>
          }
        >
          <p className="text-base-content/70">
            {t("Are you sure you want to delete %{name}? This action cannot be undone.", { name: collection.name })}
          </p>
          <p className="mt-2 text-sm text-base-content/50">{t("The media items in this collection will not be deleted.")}</p>
        </Dialog>
      )}

      {adding && <AddItemsDialog collectionId={id} onClose={() => setAdding(false)} onFlash={setFlash} />}
    </div>
  );
}

function ItemCardLink({ item }: { item: ItemCard }) {
  return (
    <Link to={itemHref(item)} className="block h-full" aria-label={item.title}>
      <div className="card h-full bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl">
        <figure className="aspect-[2/3] overflow-hidden rounded-t-box bg-base-300">
          <img src={posterUrl(item.poster_path, "w342")} alt={item.title} loading="lazy" className="h-full w-full object-cover" />
        </figure>
        <div className="card-body gap-1 p-3">
          <h3 className="line-clamp-2 text-sm font-semibold">{item.title}</h3>
          <span className="text-xs text-base-content/70">{item.year}</span>
        </div>
      </div>
    </Link>
  );
}

type Result = { id: string; title: string; year: number | null; type: "movie" | "tv_show"; poster: string | null };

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
    queryFn: async () => {
      const ids = new Set<string>();
      let offset = 0;
      for (;;) {
        const { data, error, response } = await api.GET("/api/v1/collections/{id}/items", {
          params: { path: { id: collectionId }, query: { offset, limit: 500 } },
        });
        checkStatus(response, error);
        const page = data!;
        for (const item of page.items) ids.add(item.id);
        offset += page.items.length;
        if (page.items.length === 0 || offset >= page.total) break;
      }
      return ids;
    },
  });
  const results = useQuery({
    queryKey: ["library", "add-items-search", q],
    enabled: q.length >= 2,
    queryFn: async (): Promise<Result[]> => {
      const kinds = ["movie", "tv_show"] as const;
      const pages = await Promise.all(
        kinds.map((type) => api.GET("/api/v1/library/items", { params: { query: { type, q, limit: 20 } } })),
      );
      const out: Result[] = [];
      pages.forEach(({ data }, i) =>
        (data?.rows ?? []).forEach((r) =>
          out.push({ id: r.id, title: r.title, year: r.year ?? null, type: kinds[i]!, poster: r.poster_path ?? null }),
        ),
      );
      return out.sort((a, b) => a.title.localeCompare(b.title)).slice(0, 20);
    },
  });

  const toggle = useMutation({
    mutationFn: async (item: Result) => {
      const inside = members.data?.has(item.id) ?? false;
      if (inside) {
        const { error, response } = await api.DELETE("/api/v1/collections/{id}/items/{media_item_id}", {
          params: { path: { id: collectionId, media_item_id: item.id } },
        });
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
      onFlash({ kind: "info", text: added ? t("Item added to collection") : t("Item removed from collection") });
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
      title={<h3 className="text-lg font-bold">{t("Add Items to Collection")}</h3>}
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
                      toggle.mutate(item, { onSuccess: () => void queryClient.invalidateQueries({ queryKey: [...collectionsKey, "members", collectionId] }) })
                    }
                  >
                    <div className="h-18 w-12 shrink-0 overflow-hidden rounded bg-base-300">
                      <img src={posterUrl(item.poster, "w185")} alt="" className="h-full w-full object-cover" loading="lazy" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <h4 className="truncate font-medium">{item.title}</h4>
                      <div className="flex items-center gap-2 text-sm text-base-content/60">
                        <span>{item.year}</span>
                        <span className="badge badge-xs">{item.type === "movie" ? t("Movie") : t("TV Show")}</span>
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
