import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { check } from "../accounts/adminUi";

export type DownloadView = components["schemas"]["DownloadView"];
export type DownloadResponse = components["schemas"]["DownloadResponse"];
export type ClientSummary = components["schemas"]["ClientSummary"];
export type ClientView = components["schemas"]["ClientView"];
export type ClientConfigInput = components["schemas"]["ClientConfigInput"];
export type ClientType = components["schemas"]["ClientType"];
export type HealthResult = components["schemas"]["HealthResult"];
export type PathMappingView = components["schemas"]["PathMappingView"];
export type PathMappingInput = components["schemas"]["PathMappingInput"];
export type PathMappingSuggestion = components["schemas"]["PathMappingSuggestion"];
export type ReleaseBlacklistView = components["schemas"]["ReleaseBlacklistView"];
export type ReleaseBlacklistInput = components["schemas"]["ReleaseBlacklistInput"];

export type DownloadViewFilter = "active" | "imported" | "all";
export type RemovalKind = "cancel" | "clear" | "reject";
export type RetryKind = "import" | "regrab";

export const BLACKLIST_PAGE_SIZE = 25;

export const downloadsKeys = {
  all: ["downloads"] as const,
  lists: () => [...downloadsKeys.all, "list"] as const,
  list: (view: DownloadViewFilter) => [...downloadsKeys.all, "list", view] as const,
  clients: () => [...downloadsKeys.all, "clients"] as const,
  client: (id: string) => [...downloadsKeys.all, "clients", "detail", id] as const,
  pathMappings: () => [...downloadsKeys.all, "path-mappings"] as const,
  pathMappingSuggestions: () => [...downloadsKeys.all, "path-mappings", "suggestions"] as const,
  blacklist: (failureReason: string, page: number) =>
    [...downloadsKeys.all, "release-blacklist", failureReason, page] as const,
};

export function downloadsListQuery(view: DownloadViewFilter) {
  return queryOptions({
    queryKey: downloadsKeys.list(view),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/", {
        params: { query: { filter: view } },
      });
      check(response.ok, error);
      if (!data) throw new Error("could not load downloads");
      return data.data;
    },
    // The downloads slice has no SSE topics; poll while work is in flight.
    refetchInterval: (query) => {
      const rows = query.state.data ?? [];
      return rows.some(
        (row) =>
          row.imported_at == null &&
          ["downloading", "seeding", "checking", "paused", "queued", "grabbing"].includes(row.status),
      )
        ? 3000
        : false;
    },
  });
}

export function clientsQuery() {
  return queryOptions({
    queryKey: downloadsKeys.clients(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/clients");
      check(response.ok, error);
      if (!data) throw new Error("could not load download clients");
      return data.data;
    },
  });
}

export function clientQuery(id: string) {
  return queryOptions({
    queryKey: downloadsKeys.client(id),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/clients/{id}", {
        params: { path: { id } },
      });
      check(response.ok, error);
      if (!data) throw new Error("could not load download client");
      return data.data;
    },
  });
}

export function pathMappingsQuery() {
  return queryOptions({
    queryKey: downloadsKeys.pathMappings(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/path-mappings");
      check(response.ok, error);
      if (!data) throw new Error("could not load path mappings");
      return data.data;
    },
  });
}

export function pathMappingSuggestionsQuery(enabled = true) {
  return queryOptions({
    queryKey: downloadsKeys.pathMappingSuggestions(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/path-mappings/suggestions");
      check(response.ok, error);
      return data?.data ?? [];
    },
    enabled,
  });
}

export function blacklistQuery(failureReason: string, page: number) {
  return queryOptions({
    queryKey: downloadsKeys.blacklist(failureReason, page),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/release-blacklist", {
        params: {
          query: {
            ...(failureReason ? { failure_reason: failureReason } : {}),
            limit: String(BLACKLIST_PAGE_SIZE),
            offset: String((page - 1) * BLACKLIST_PAGE_SIZE),
          },
        },
      });
      check(response.ok, error);
      if (!data) throw new Error("could not load release blacklist");
      return data;
    },
  });
}

const downloadPath = (id: string) => ({ params: { path: { id } } });
const clientPath = (id: string) => ({ params: { path: { id } } });
const mappingPath = (id: string) => ({ params: { path: { id } } });
const blacklistPath = (id: string) => ({ params: { path: { id } } });

export async function pauseDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/pause", downloadPath(id));
  check(response.ok, error);
  if (!data) throw new Error("could not pause download");
  return data.data;
}

export async function resumeDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/resume", downloadPath(id));
  check(response.ok, error);
  if (!data) throw new Error("could not resume download");
  return data.data;
}

export async function removeDownload(id: string, kind: RemovalKind, deleteFiles: boolean): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/remove", {
    ...downloadPath(id),
    body: { kind, delete_files: deleteFiles },
  });
  check(response.ok, error);
  if (!data) throw new Error("could not request removal");
  return data.data;
}

export async function rejectDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/reject", {
    ...downloadPath(id),
    body: {},
  });
  check(response.ok, error);
  if (!data) throw new Error("could not reject release");
  return data.data;
}

export async function retryDownload(id: string, kind: RetryKind): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/retry", {
    ...downloadPath(id),
    body: { kind },
  });
  check(response.ok, error);
  if (!data) throw new Error("could not retry download");
  return data.data;
}

export async function retryRemoval(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/retry-removal", downloadPath(id));
  check(response.ok, error);
  if (!data) throw new Error("could not retry removal");
  return data.data;
}

export async function dismissDownload(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/{id}", downloadPath(id));
  check(response.ok, error);
}

export async function clearCompleted(deleteFiles: boolean): Promise<number> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clear-completed", {
    body: { delete_files: deleteFiles },
  });
  check(response.ok, error);
  return data?.cleared ?? 0;
}

/** `Downloads.clear_downloads_for_removed_client/1`: the Issues tab's "Clear them". */
export async function clearRemovedClient(client: string): Promise<number> {
  const { data, error, response } = await api.POST("/api/v1/downloads/removed-clients/clear", {
    body: { client },
  });
  check(response.ok, error);
  return data?.cleared ?? 0;
}

export async function createClient(input: ClientConfigInput): Promise<ClientView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients", { body: input });
  check(response.ok, error);
  if (!data) throw new Error("could not create download client");
  return data.data;
}

export async function updateClient(id: string, input: ClientConfigInput): Promise<ClientView> {
  const { data, error, response } = await api.PATCH("/api/v1/downloads/clients/{id}", {
    ...clientPath(id),
    body: input,
  });
  check(response.ok, error);
  if (!data) throw new Error("could not update download client");
  return data.data;
}

export async function deleteClient(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/clients/{id}", clientPath(id));
  check(response.ok, error);
}

export async function testClient(id: string): Promise<HealthResult> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients/{id}/test", clientPath(id));
  check(response.ok, error);
  if (!data) throw new Error("could not test download client");
  return data.data;
}

export async function refreshClients(): Promise<string> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients/refresh");
  check(response.ok, error);
  return data?.message ?? "";
}

export async function createPathMapping(input: PathMappingInput): Promise<PathMappingView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/path-mappings", { body: input });
  check(response.ok, error);
  if (!data) throw new Error("could not create path mapping");
  return data.data;
}

export async function updatePathMapping(id: string, input: PathMappingInput): Promise<PathMappingView> {
  const { data, error, response } = await api.PATCH("/api/v1/downloads/path-mappings/{id}", {
    ...mappingPath(id),
    body: input,
  });
  check(response.ok, error);
  if (!data) throw new Error("could not update path mapping");
  return data.data;
}

export async function deletePathMapping(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/path-mappings/{id}", mappingPath(id));
  check(response.ok, error);
}

export async function createBlacklist(input: ReleaseBlacklistInput): Promise<ReleaseBlacklistView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/release-blacklist", { body: input });
  check(response.ok, error);
  if (!data) throw new Error("could not add release to blacklist");
  return data.data;
}

export async function deleteBlacklist(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/release-blacklist/{id}", blacklistPath(id));
  check(response.ok, error);
}

export async function blockBlacklistForever(id: string): Promise<ReleaseBlacklistView> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/release-blacklist/{id}/block-forever",
    blacklistPath(id),
  );
  check(response.ok, error);
  if (!data) throw new Error("could not block release forever");
  return data.data;
}

export async function cleanupBlacklist(): Promise<number> {
  const { data, error, response } = await api.POST("/api/v1/downloads/release-blacklist/cleanup");
  check(response.ok, error);
  return data?.deleted ?? 0;
}
