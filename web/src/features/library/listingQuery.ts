import { api } from "../../api/client";
import type { components } from "../../api/schema";
import type { ListingKind, ListingParams } from "./listingParams";

export type ApiPage = components["schemas"]["ListingPage"];
export type Filters = Omit<ListingParams, "shown">;

const API_TYPE = { movies: "movie", tv: "tv_show" } as const;
export const BASE_PATH = { movies: "/movies", tv: "/tv" } as const;

/** Rows of the movies or TV listing, or of a section's when `sectionId` is given. */
export async function fetchSlice(
  kind: ListingKind,
  f: Filters,
  offset: number,
  limit: number,
  sectionId?: string,
): Promise<ApiPage> {
  if (sectionId) {
    const { data, error } = await api.GET("/api/v1/collections/sections/{id}/items", {
      params: {
        path: { id: sectionId },
        query: {
          q: f.q || undefined,
          progress: f.progress ?? undefined,
          monitored: f.monitored ?? undefined,
          quality: f.quality ?? undefined,
          sort: f.sort,
          offset,
          limit,
        },
      },
    });
    if (error || !data) {
      throw new Error("could not load the section", { cause: error });
    }
    return data;
  }
  const { data, error } = await api.GET("/api/v1/library/items", {
    params: {
      query: {
        type: API_TYPE[kind],
        q: f.q || undefined,
        library: f.library ?? undefined,
        progress: f.progress ?? undefined,
        monitored: f.monitored ?? undefined,
        quality: f.quality ?? undefined,
        sort: f.sort,
        offset,
        limit,
      },
    },
  });
  if (error || !data) {
    throw new Error("could not load the library", { cause: error });
  }
  return data;
}
