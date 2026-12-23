import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { registerEventInvalidations } from "../../../app/events";
import { useT } from "../../../i18n";
import { type Item, TitleCard } from "../../metadata/DiscoverParts";
import { itemKey } from "../../metadata/libraryApi";
import type { Titles } from "../../metadata/titles";
import { HeroIcon } from "../HeroIcon";
import { PosterRail, RAIL_CARD_FLUID } from "../Rails";

type ShelfItem = components["schemas"]["PluginShelfItem"];
type Rated = components["schemas"]["PluginShelfItemSnapshot"];

const shelvesKey = ["plugins", "shelves", "home"] as const;

registerEventInvalidations("plugins.shelf_updated", [shelvesKey]);

const shelvesQuery = {
  queryKey: shelvesKey,
  retry: false,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/plugins/shelves", {
      params: { query: { placement: "home" } },
    });
    if (error || !data) {
      throw new Error("could not load the shelves", { cause: error });
    }
    return data;
  },
};

/** `ShelfRail.card/2`: a shelf title in the shape every other rail uses. */
const cardOf = (item: ShelfItem): Item => ({
  provider: item.provider as Item["provider"],
  provider_id: String(item.provider_id),
  media_type: item.media_type as Item["media_type"],
  title: item.title,
  year: item.year,
  poster_path: item.poster_path,
  genre_ids: [],
  origin_country: [],
  library_item_id: item.library_item_id,
  library_monitored: item.library_monitored,
  ignored: false,
});

/** `ShelfFeedback.record_add/3`: adding or requesting a title that sits on a shelf is a good pick. */
export function useShelfFeedback(): (item: Item) => void {
  const queryClient = useQueryClient();
  const record = useMutation({
    mutationFn: async (id: string) => {
      await api.POST("/api/v1/plugins/shelves/items/{id}/added", { params: { path: { id } } });
    },
    onSettled: () => void queryClient.invalidateQueries({ queryKey: shelvesKey }),
  });
  return (taken) => {
    const shelves = queryClient.getQueryData<components["schemas"]["PluginShelf"][]>(shelvesKey);
    const card = shelves
      ?.flatMap((shelf) => shelf.items)
      .find((item) => itemKey(cardOf(item)) === itemKey(taken));
    if (card) {
      record.mutate(card.id);
    }
  };
}

type Rating = "up" | "down";

/** The thumbs on the popup of a title opened from a shelf, until it is added from there. */
function ShelfDetailActions({ id, onRate }: { id: string; onRate: (rating: Rating) => void }) {
  const t = useT();
  // The rail behind the popup has loaded them.
  const { data = [] } = useQuery({ ...shelvesQuery, refetchOnMount: false });
  const item = data.flatMap((shelf) => shelf.items).find((shown) => shown.id === id);
  if (!item || item.added) {
    return null;
  }
  return (
    <>
      <button
        id="detail-shelf-up"
        type="button"
        className="btn btn-sm bg-base-100/60 hover:bg-base-100 hover:text-success"
        onClick={() => onRate("up")}
      >
        <HeroIcon name="hero-hand-thumb-up" className="h-4 w-4" /> {t("Seen it, liked it")}
      </button>
      <button
        id="detail-shelf-down"
        type="button"
        className="btn btn-sm bg-base-100/60 hover:bg-base-100 hover:text-error"
        onClick={() => onRate("down")}
      >
        <HeroIcon name="hero-hand-thumb-down" className="h-4 w-4" /> {t("Not for me")}
      </button>
    </>
  );
}

/** `ShelfComponents.shelf_rail/1` per plugin shelf, with thumbs and an undo. */
export function Shelves({ titles }: { titles: Titles }) {
  const t = useT();
  const queryClient = useQueryClient();
  const { data = [] } = useQuery(shelvesQuery);
  const [last, setLast] = useState<{ item: Rated; message: string } | null>(null);
  const reload = () => queryClient.invalidateQueries({ queryKey: shelvesKey });
  const rate = useMutation({
    mutationFn: async ({ id, rating }: { id: string; rating: Rating }) => {
      const { data: item } = await api.POST("/api/v1/plugins/shelves/items/{id}/rate", {
        params: { path: { id } },
        body: { rating },
      });
      return item;
    },
    onSuccess: (item, { rating }) => {
      if (item) {
        const { title } = item;
        setLast({
          item,
          message:
            rating === "up"
              ? t("Noted. %{title} won't be suggested again.", { title })
              : t("%{title} won't be suggested again.", { title }),
        });
      }
    },
    onSettled: reload,
  });
  const undo = useMutation({
    mutationFn: async (item: Rated) => {
      await api.POST("/api/v1/plugins/shelves/items/{id}/undo-rating", {
        params: { path: { id: item.id } },
        body: item,
      });
    },
    onMutate: () => setLast(null),
    onSettled: reload,
  });
  return (
    <>
      {last && (
        <div id="shelf-undo-bar" role="status" className="alert mb-3 w-fit">
          <span>{last.message}</span>
          <button
            id="shelf-undo"
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => undo.mutate(last.item)}
          >
            {t("Undo")}
          </button>
        </div>
      )}
      {data
        .filter((shelf) => shelf.items.length > 0)
        .map((shelf) => {
          const id = `shelf-${shelf.slug}-${shelf.key}`;
          return (
            <div key={id} id={id} className="mb-6 md:mb-8">
              <div className="mb-3 flex items-center gap-2">
                <HeroIcon name="hero-sparkles" className="h-5 w-5 shrink-0 text-primary" />
                <h2 className="truncate text-lg font-semibold md:text-xl">{shelf.title}</h2>
              </div>
              <PosterRail id={`${id}-items`} className="items-start">
                {shelf.items.map((item) => (
                  <div
                    key={item.id}
                    id={`${id}-item-${item.id}`}
                    className={`flex-shrink-0 snap-start ${RAIL_CARD_FLUID}`}
                  >
                    <TitleCard
                      item={titles.decorate(cardOf(item))}
                      actions={titles.actions}
                      onSelect={(selected) =>
                        titles.openTitle(selected, (close) => (
                          <ShelfDetailActions
                            id={item.id}
                            onRate={(rating) =>
                              rate.mutate(
                                { id: item.id, rating },
                                { onSuccess: (rated) => rated && close() },
                              )
                            }
                          />
                        ))
                      }
                      posterSize="w342"
                      scope={id}
                    />
                    {/* Three lines are always kept, so the thumbs line up whatever the reason's length. */}
                    <p className="mt-2 line-clamp-3 h-[3.0938rem] overflow-hidden text-xs leading-snug text-base-content/70">
                      {item.reason}
                    </p>
                    {item.added ? (
                      <p
                        id={`shelf-noted-${item.id}`}
                        className="mt-1 flex h-6 items-center justify-center gap-1 text-xs text-success"
                      >
                        <HeroIcon name="hero-hand-thumb-up-mini" className="h-4 w-4" />{" "}
                        {t("Good pick, noted")}
                      </p>
                    ) : (
                      <div className="join mt-1 w-full">
                        <button
                          type="button"
                          id={`shelf-up-${item.id}`}
                          title={t("Seen it, liked it")}
                          aria-label={t("Seen it, liked it")}
                          className="btn btn-ghost btn-xs join-item flex-1 text-base-content/60 transition-colors hover:text-success"
                          onClick={() => rate.mutate({ id: item.id, rating: "up" })}
                        >
                          <HeroIcon name="hero-hand-thumb-up" className="h-4 w-4" /> {t("Seen it")}
                        </button>
                        <button
                          type="button"
                          id={`shelf-down-${item.id}`}
                          title={t("Not for me")}
                          aria-label={t("Not for me")}
                          className="btn btn-ghost btn-xs join-item flex-1 text-base-content/60 transition-colors hover:text-error"
                          onClick={() => rate.mutate({ id: item.id, rating: "down" })}
                        >
                          <HeroIcon name="hero-hand-thumb-down" className="h-4 w-4" />
                        </button>
                      </div>
                    )}
                  </div>
                ))}
              </PosterRail>
            </div>
          );
        })}
    </>
  );
}
