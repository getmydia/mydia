import { type QueryClient, queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";

export type Collection = components["schemas"]["CollectionBody"];
export type ItemCard = components["schemas"]["ItemCard"];
export type RulesForm = components["schemas"]["RulesForm"];
export type RuleFields = components["schemas"]["RuleFields"];
export type Preview = components["schemas"]["Preview"];
export type PresetCard = components["schemas"]["PresetCard"];
export type SectionBody = components["schemas"]["SectionBody"];
export type SectionPreset = components["schemas"]["SectionPreset"];
export type SectionPage = components["schemas"]["SectionPage"];

/** Every collections query; any collection change makes all of them stale. */
export const collectionsKey = ["collections"] as const;
/** The sidebar's pinned sections. */
export const sectionsKey = [...collectionsKey, "sections"] as const;

// Item visibility (restrictions) changes the counts and posters every page shows.
registerEventInvalidations("accounts.restrictions_changed", [[...collectionsKey]]);
registerEventInvalidations("library.item_updated", [[...collectionsKey]]);

export type ListFilters = { type: string | null; visibility: string | null; q: string };

export const collectionsQuery = (f: ListFilters) =>
  queryOptions({
    queryKey: [...collectionsKey, "list", f],
    queryFn: async (): Promise<Collection[]> => {
      const { data, error, response } = await api.GET("/api/v1/collections", {
        params: {
          query: {
            type: f.type ?? undefined,
            visibility: f.visibility ?? undefined,
            q: f.q || undefined,
          },
        },
      });
      if (!response.ok || !data) {
        throw new ApiFailure(errorMessage(error), error);
      }
      return data;
    },
  });

/** Every collection the caller can see, unfiltered (names for the preset hint, targets for "Add to Collection"). */
export const allCollectionsQuery = collectionsQuery({ type: null, visibility: null, q: "" });

export const collectionQuery = (id: string) =>
  queryOptions({
    queryKey: [...collectionsKey, "one", id],
    queryFn: async (): Promise<Collection | null> => {
      const { data, error, response } = await api.GET("/api/v1/collections/{id}", {
        params: { path: { id } },
      });
      if (response.status === 404) {
        return null;
      }
      if (!response.ok || !data) {
        throw new ApiFailure(errorMessage(error), error);
      }
      return data;
    },
  });

export const ruleFieldsQuery = queryOptions({
  queryKey: [...collectionsKey, "rule-fields"],
  queryFn: async (): Promise<RuleFields> => {
    const { data, error, response } = await api.GET("/api/v1/collections/rules/fields");
    if (!response.ok || !data) {
      throw new ApiFailure(errorMessage(error), error);
    }
    return data;
  },
  staleTime: 60_000,
});

export const sectionsQuery = queryOptions({
  queryKey: [...sectionsKey],
  queryFn: async (): Promise<SectionBody[]> => {
    const { data, error, response } = await api.GET("/api/v1/collections/sections");
    if (!response.ok || !data) {
      throw new ApiFailure(errorMessage(error), error);
    }
    return data;
  },
  staleTime: 30_000,
});

export const sectionQuery = (id: string) =>
  queryOptions({
    queryKey: [...collectionsKey, "section", id],
    queryFn: async (): Promise<SectionPage | null> => {
      const { data, error, response } = await api.GET("/api/v1/collections/sections/{id}", {
        params: { path: { id } },
      });
      if (response.status === 404) {
        return null;
      }
      if (!response.ok || !data) {
        throw new ApiFailure(errorMessage(error), error);
      }
      return data;
    },
  });

/** Collections, sections, and the library listings exclusive sections shape. */
export function refreshAll(queryClient: QueryClient) {
  void queryClient.invalidateQueries({ queryKey: collectionsKey });
  void queryClient.invalidateQueries({ queryKey: ["library"] });
}

/** The server's message of a failed call (`ApiFailure`), if any. */
export function failureMessage(e: unknown): string | undefined {
  return e instanceof ApiFailure && e.message ? e.message : undefined;
}

/** `ApiFailure` carrying the HTTP status, so callers can tell 403 from 422. */
export class StatusFailure extends ApiFailure {
  constructor(
    readonly status: number,
    message: string | undefined,
    cause: unknown,
  ) {
    super(message, cause);
  }
}

/** Throws a `StatusFailure` with the server's message unless the response is a success. */
export function checkStatus(response: Response, error: unknown) {
  if (!response.ok) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
}

/** `checkStatus`, then the success body: a success without one fails the same way. */
export function checkedData<T>(response: Response, data: T | undefined, error: unknown): T {
  if (!response.ok || data === undefined) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
  return data;
}

export type PlayableItem = { type: string; id: string; file_id: string; title: string };

/**
 * `PlayerHelpers.flutter_queue_player_url/1`: the queue player's URL for
 * `items`, which ride in the hash as url-safe base64 JSON (keys in Elixir's
 * map order).
 */
export function queuePlayerUrl(items: PlayableItem[]): string {
  const json = JSON.stringify(
    items.map(({ file_id, id, title, type }) => ({ file_id, id, title, type })),
  );
  const bytes = new TextEncoder().encode(json);
  let binary = "";
  for (const b of bytes) {
    binary += String.fromCharCode(b);
  }
  const encoded = btoa(binary).replace(/\+/g, "-").replace(/\//g, "_");
  return `/player#/player/queue?items=${encoded}`;
}

/** Play All: the collection's playable queue, or `null` when nothing has a file. */
export async function playAllUrl(id: string): Promise<string | null> {
  const { data, error, response } = await api.GET("/api/v1/collections/{id}/playable", {
    params: { path: { id } },
  });
  checkStatus(response, error);
  const items = data?.items ?? [];
  return items.length === 0 ? null : queuePlayerUrl(items);
}
