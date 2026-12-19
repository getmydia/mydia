import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import {
  allCollectionsQuery,
  type Collection,
  checkStatus,
  refreshAll,
  StatusFailure,
} from "./api";
import { Dialog } from "./CollectionDialog";
import { HeroIcon } from "./heroIcons";

/**
 * The listing's "Add to Collection" batch action (`MediaLive.Index`'s
 * add-to-collection modal): the caller's own manual collections.
 */
export function AddToCollectionDialog({
  ids,
  onClose,
  onDone,
  onError,
}: {
  ids: string[];
  onClose: () => void;
  onDone: (flash: string) => void;
  onError: (flash: string) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const all = useQuery(allCollectionsQuery);
  const targets = (all.data ?? []).filter((c) => c.owned && c.type === "manual");

  const add = useMutation({
    mutationFn: async (c: Collection) => {
      const { data, error, response } = await api.POST("/api/v1/collections/{id}/items", {
        params: { path: { id: c.id } },
        body: { media_item_ids: ids },
      });
      checkStatus(response, error);
      return { count: data!.added, name: c.name };
    },
    onSuccess: ({ count, name }) => {
      refreshAll(queryClient);
      onDone(
        t.nt("Added %{count} item to %{name}", "Added %{count} items to %{name}", count, { name }),
      );
    },
    onError: (e) => {
      const status = e instanceof StatusFailure ? e.status : 0;
      onError(
        status === 404
          ? t("Collection not found")
          : status === 422
            ? t("Cannot add items to smart collections")
            : t("Failed to add to collection"),
      );
    },
  });

  return (
    <Dialog
      id="add-to-collection-modal"
      onClose={onClose}
      title={
        <div className="flex items-center gap-3">
          <div className="rounded-lg bg-primary/10 p-2">
            <HeroIcon name="folder-plus" className="h-5 w-5 text-primary" />
          </div>
          <div>
            <div className="text-lg font-bold">{t("Add to Collection")}</div>
            <div className="text-sm font-normal text-base-content/60">
              {t.nt("%{count} item selected", "%{count} items selected", ids.length)}
            </div>
          </div>
        </div>
      }
      actions={
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
      }
    >
      {all.isSuccess && targets.length === 0 ? (
        <div className="flex flex-col items-center justify-center py-10">
          <div className="mb-4 rounded-full bg-base-200 p-6">
            <HeroIcon name="folder-open" className="h-12 w-12 text-base-content/40" />
          </div>
          <h3 className="mb-2 text-lg font-semibold">{t("No collections yet")}</h3>
          <p className="mb-6 max-w-xs text-center text-base-content/60">
            {t("Create your first collection to organize your media")}
          </p>
          <Link to="/collections" className="btn btn-primary gap-2">
            <HeroIcon name="plus" className="h-4 w-4" /> {t("Create Collection")}
          </Link>
        </div>
      ) : (
        <ul className="space-y-3" aria-label={t("Collections")}>
          {targets.map((c) => (
            <li key={c.id}>
              <button
                type="button"
                disabled={add.isPending}
                onClick={() => add.mutate(c)}
                className="group flex w-full items-center gap-4 rounded-box border border-transparent bg-base-200/50 p-4 text-left transition-all duration-200 hover:border-primary/20 hover:bg-base-200"
              >
                <div
                  className={`flex h-12 w-12 shrink-0 items-center justify-center rounded-xl ${
                    c.is_system
                      ? "bg-warning/10 text-warning"
                      : "bg-primary/10 text-primary group-hover:bg-primary/20"
                  }`}
                >
                  <HeroIcon name={c.is_system ? "star" : "folder"} className="h-6 w-6" />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate font-medium">{c.name}</span>
                    {c.is_system && (
                      <span className="badge badge-warning badge-xs">{t("Favorites")}</span>
                    )}
                  </div>
                  <div className="text-sm text-base-content/50">
                    {t.nt("%{count} item", "%{count} items", c.item_count)}
                  </div>
                </div>
                <div className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100">
                  <HeroIcon name="plus-circle" className="h-6 w-6 text-primary" />
                </div>
              </button>
            </li>
          ))}
          <li>
            <Link
              to="/collections"
              className="flex w-full items-center gap-4 rounded-box border-2 border-dashed border-base-300 p-4 transition-all duration-200 hover:border-primary/40 hover:bg-primary/5"
            >
              <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-xl bg-base-200">
                <HeroIcon name="plus" className="h-6 w-6 text-base-content/40" />
              </div>
              <span className="font-medium text-base-content/70">{t("Create new collection")}</span>
            </Link>
          </li>
        </ul>
      )}
    </Dialog>
  );
}
