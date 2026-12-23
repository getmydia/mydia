import { api } from "../../api/client";

/**
 * The server answers the nested list routes (`/downloads`, `/indexers`) without their trailing
 * slash, which is how the OpenAPI document spells them, so the request drops it.
 */
const withoutTrailingSlash = (request: Request) =>
  globalThis.fetch(new Request(request.url.replace(/\/$/, ""), request));

/** `SystemHealth`'s timer. */
export const HEALTH_REFRESH_MS = 60_000;

export const clientsQuery = {
  queryKey: ["library", "home", "clients"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/downloads/clients");
    if (error || !data) {
      throw new Error("could not load clients", { cause: error });
    }
    return data.data;
  },
  refetchInterval: HEALTH_REFRESH_MS,
  retry: false,
};

export const indexersQuery = {
  queryKey: ["library", "home", "indexers"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/indexers/", { fetch: withoutTrailingSlash });
    if (error || !data) {
      throw new Error("could not load indexers", { cause: error });
    }
    return data.data;
  },
  refetchInterval: HEALTH_REFRESH_MS,
  retry: false,
};

export const trackersQuery = {
  queryKey: ["library", "home", "cardigann"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/indexers/cardigann/health");
    if (error) {
      throw new Error("could not load the library trackers", { cause: error });
    }
    return data ?? null;
  },
  refetchInterval: HEALTH_REFRESH_MS,
  retry: false,
};
