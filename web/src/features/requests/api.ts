import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { check } from "../accounts/adminUi";

export type MediaRequestView = components["schemas"]["MediaRequestView"];
export type RequestStatus = components["schemas"]["RequestStatus"];
export type RequestMediaType = components["schemas"]["RequestMediaType"];
export type RequestUserView = components["schemas"]["RequestUserView"];
export type CreateRequestInput = components["schemas"]["CreateRequestInput"];
export type ApproveRequestInput = components["schemas"]["ApproveRequestInput"];
export type RejectRequestInput = components["schemas"]["RejectRequestInput"];
export type RequestStatsResponse = components["schemas"]["RequestStatsResponse"];
export type UserRequestStats = components["schemas"]["UserRequestStats"];

export type StatusFilter = RequestStatus | "all";
export type MediaTypeFilter = RequestMediaType | "all";

export const requestsKeys = {
  all: ["requests"] as const,
  mine: (status: StatusFilter, mediaType: MediaTypeFilter) =>
    ["requests", "me", status, mediaType] as const,
  admin: (status: StatusFilter, mediaType: MediaTypeFilter, requesterId: string | null) =>
    ["requests", "admin", status, mediaType, requesterId ?? "all"] as const,
  stats: (userId?: string | null) => ["requests", "stats", userId ?? "all"] as const,
};

export function myRequestsQuery(status: StatusFilter, mediaType: MediaTypeFilter) {
  return queryOptions({
    queryKey: requestsKeys.mine(status, mediaType),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/requests/me", {
        params: {
          query: {
            ...(status !== "all" ? { status } : {}),
            ...(mediaType !== "all" ? { media_type: mediaType } : {}),
          },
        },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load requests");
      }
      return data;
    },
  });
}

export function adminRequestsQuery(
  status: StatusFilter,
  mediaType: MediaTypeFilter,
  requesterId: string | null,
) {
  return queryOptions({
    queryKey: requestsKeys.admin(status, mediaType, requesterId),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/requests", {
        params: {
          query: {
            ...(status !== "all" ? { status } : {}),
            ...(mediaType !== "all" ? { media_type: mediaType } : {}),
            ...(requesterId ? { requester_id: requesterId } : {}),
          },
        },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load requests");
      }
      return data;
    },
  });
}

export function requestStatsQuery(userId?: string | null) {
  return queryOptions({
    queryKey: requestsKeys.stats(userId),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/requests/stats", {
        params: {
          query: {
            ...(userId ? { user_id: userId } : {}),
          },
        },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load request stats");
      }
      return data;
    },
  });
}

export async function createRequest(body: CreateRequestInput): Promise<MediaRequestView> {
  const { data, error, response } = await api.POST("/api/v1/requests", { body });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create request");
  }
  return data;
}

export async function cancelRequest(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/requests/{id}", {
    params: { path: { id } },
  });
  check(response.ok, error);
}

export async function approveRequest(
  id: string,
  body: ApproveRequestInput,
): Promise<MediaRequestView> {
  const { data, error, response } = await api.POST("/api/v1/requests/{id}/approve", {
    params: { path: { id } },
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not approve request");
  }
  return data;
}

export async function rejectRequest(
  id: string,
  body: RejectRequestInput,
): Promise<MediaRequestView> {
  const { data, error, response } = await api.POST("/api/v1/requests/{id}/reject", {
    params: { path: { id } },
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not reject request");
  }
  return data;
}
