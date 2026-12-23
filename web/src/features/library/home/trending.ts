import { useQuery } from "@tanstack/react-query";
import { api } from "../../../api/client";
import type { Item } from "../../metadata/DiscoverParts";
import type { DiscoverMediaType } from "../../metadata/libraryApi";
import { discoverKey } from "../../metadata/titles";
import type { WidgetKey } from "../homeLayout";

const SLIDE_LIMIT = 5;

/** The trending list the hero and the trending rail of `type` share. */
export function trendingQuery(type: DiscoverMediaType) {
  return {
    queryKey: [...discoverKey, "home", type],
    queryFn: async (): Promise<Item[]> => {
      const { data, error } = await api.GET("/api/v1/metadata/discover", {
        params: { query: { type, category: "trending", page: "1" } },
      });
      if (error || !data) {
        throw new Error("could not load trending", { cause: error });
      }
      return data.results;
    },
    // A failed lookup is retried with backoff, as a slow relay is; the rail shows its skeleton meanwhile.
    retry: 3,
    // The hero and the rail mount one after the other; one lookup serves both.
    staleTime: 60_000,
  };
}

/** `Hero.slides/1`: the first titles that carry a backdrop, in trending order. */
export const slidesOf = (items: Item[] | undefined): Item[] =>
  (items ?? []).filter((item) => item.backdrop_path).slice(0, SLIDE_LIMIT);

/** Provider ids of the titles the hero shows, so the rails skip them (`Hero.rail_items/2`). */
export function useHeroIds(widgets: WidgetKey[], type: DiscoverMediaType): Set<string> {
  const shown = widgets.includes("hero");
  const { data } = useQuery({ ...trendingQuery(type), enabled: shown });
  return new Set(shown ? slidesOf(data).map((item) => item.provider_id) : []);
}
