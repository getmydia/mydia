import { infiniteQueryOptions, keepPreviousData, queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { ApiFailure, check } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";
import { importedClientSilent } from "./format";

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
export type ApplyPathMappingResult = components["schemas"]["ApplyPathMappingResponse"];
export type ReleaseBlacklistView = components["schemas"]["ReleaseBlacklistView"];
export type ReleaseBlacklistInput = components["schemas"]["ReleaseBlacklistInput"];
export type RematchDownloadRequest = components["schemas"]["RematchDownloadRequest"];
export type RematchDownloadResponse = components["schemas"]["RematchDownloadResponse"];
export type RematchOutcome = components["schemas"]["RematchOutcome"];

export type BuiltInPanelData = components["schemas"]["BuiltInPanel"];
export type BuiltInField = components["schemas"]["BuiltInField"];
export type SaveBuiltInResult = components["schemas"]["SaveBuiltInResponse"];
export type BuiltInConfirm = NonNullable<SaveBuiltInResult["confirm"]>;
export type SeedingGoal = components["schemas"]["SeedingGoalView"];
export type TorrentFile = components["schemas"]["TorrentFile"];

export type UnmatchedTorrents = components["schemas"]["UnmatchedTorrentsResponse"];
export type UnmatchedTorrent = components["schemas"]["UnmatchedTorrentView"];
export type MatchFiles = components["schemas"]["MatchFiles"];
export type MatchFile = components["schemas"]["MatchFile"];
export type MatchFileChoice = components["schemas"]["MatchFileChoice"];

export type DownloadViewFilter = "active" | "imported" | "current";
export type RemovalKind = "cancel" | "clear" | "reject";
export type RetryKind = "import" | "regrab";

export const BLACKLIST_PAGE_SIZE = 25;

export const downloadsKeys = {
  all: ["downloads"] as const,
  lists: () => [...downloadsKeys.all, "list"] as const,
  list: (view: DownloadViewFilter) => [...downloadsKeys.all, "list", view] as const,
  history: (q: string | null, client: string | null) =>
    [...downloadsKeys.lists(), "history", q, client] as const,
  clients: () => [...downloadsKeys.all, "clients"] as const,
  client: (id: string) => [...downloadsKeys.all, "clients", "detail", id] as const,
  pathMappings: () => [...downloadsKeys.all, "path-mappings"] as const,
  pathMappingDirectories: (path: string) =>
    [...downloadsKeys.all, "path-mappings", "directories", path] as const,
  pathMappingSuggestions: () => [...downloadsKeys.all, "path-mappings", "suggestions"] as const,
  builtIn: () => [...downloadsKeys.all, "built-in"] as const,
  builtInDisk: () => [...downloadsKeys.all, "built-in-disk"] as const,
  unmatched: () => [...downloadsKeys.all, "unmatched"] as const,
  files: (id: string) => [...downloadsKeys.all, "files", id] as const,
  blacklist: (failureReason: string, page: number) =>
    [...downloadsKeys.all, "release-blacklist", failureReason, page] as const,
};

/** A manual grab's background outcome (`DownloadGrabCompleted`/`Failed`/`Duplicate`). */
export const GRAB_EVENT_TOPICS = [
  "download.grab_completed",
  "download.grab_failed",
  "download.grab_duplicate",
] as const;
export type GrabEventTopic = (typeof GRAB_EVENT_TOPICS)[number];

/**
 * The payload of a `download.grab_*` event: the optimistic row's id, plus the
 * failure message (`grab_failed`) or `duplicate_download`/`already_have_files`
 * (`grab_duplicate`).
 */
export interface GrabEventPayload {
  download_id: string;
  reason?: string;
}

/**
 * The `download.*` topics the downloads slice publishes on the event bus
 * (`crates/features/downloads/src/events.rs`), Elixir's `"downloads"` PubSub
 * topic split by lifecycle stage.
 */
export const DOWNLOAD_EVENT_TOPICS = [
  "download.started",
  "download.updated",
  "download.completed",
  "download.failed",
  "download.imported",
  ...GRAB_EVENT_TOPICS,
] as const;

/** Reads a `download.grab_*` payload, or null when it lacks a download id. */
export function grabEventPayload(payload: unknown): GrabEventPayload | null {
  if (typeof payload !== "object" || payload === null) {
    return null;
  }
  const { download_id, reason } = payload as Record<string, unknown>;
  if (typeof download_id !== "string") {
    return null;
  }
  return typeof reason === "string" ? { download_id, reason } : { download_id };
}

// Download activity changes the queue (and its sidebar badge), every library
// query that reads the downloads hook (listing statuses, calendar in-flight
// marks, detail availability/downloads, home stats and counts), and downloads
// whose import set `imported_at`. Elixir's `MediaLive.Index`, `CalendarLive`,
// `DashboardLive`, `MediaLive.Show` and `DownloadsLive.Index` all subscribe to
// `"downloads"` and reload the same data. A manual grab's background outcome
// (`download.grab_*`) attaches, fails or deletes its optimistic row, so those
// topics refresh the same queries.
for (const topic of DOWNLOAD_EVENT_TOPICS) {
  registerEventInvalidations(topic, [
    downloadsKeys.lists(),
    ["nav", "downloads-active"],
    ["library"],
  ]);
}

// The built-in client's engine, port, disk or run state changed
// (`Mydia.Downloads.BuiltIn.Status`'s PubSub topic). Starting and stopping also
// adds or removes its client row.
registerEventInvalidations("downloads.built_in_status", [
  downloadsKeys.builtIn(),
  downloadsKeys.builtInDisk(),
  downloadsKeys.clients(),
]);

// The panel shows the built-in VPN's state too.
registerEventInvalidations("vpn.status_changed", [downloadsKeys.builtIn()]);

// A new scan of the clients landed, or a torrent left it.
registerEventInvalidations("download.unmatched_updated", [downloadsKeys.unmatched()]);

export function downloadsListQuery(view: DownloadViewFilter) {
  return queryOptions({
    queryKey: downloadsKeys.list(view),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/", {
        params: { query: { filter: view } },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load downloads");
      }
      return data.data;
    },
    // Row changes arrive live as `download.*` events; the client's synthesized
    // progress and status are not persisted, so keep polling while work is in
    // flight (Elixir's `@progress_refresh_interval_ms`).
    refetchInterval: (query) => {
      const rows = query.state.data ?? [];
      const working = rows.some(
        (row) =>
          row.imported_at == null &&
          ["downloading", "seeding", "checking", "paused", "queued", "grabbing"].includes(
            row.status,
          ),
      );
      if (working) {
        return 3000;
      }
      // An imported torrent stopped or started in its client sends no event, nor
      // does a client that answers again.
      return rows.some((row) => row.imported_seeding != null || importedClientSilent(row))
        ? 15_000
        : false;
    },
  });
}

/** Past imports, a page at a time. Row changes arrive as `download.*` events. */
export function downloadHistoryQuery(q: string | null, client: string | null) {
  return infiniteQueryOptions({
    queryKey: downloadsKeys.history(q, client),
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      const { data, error, response } = await api.GET("/api/v1/downloads/history", {
        params: {
          query: { offset: pageParam, ...(q ? { search: q } : {}), ...(client ? { client } : {}) },
        },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the import history");
      }
      return data;
    },
    getNextPageParam: (last, pages) =>
      last.has_more ? pages.reduce((n, page) => n + page.data.length, 0) : undefined,
    placeholderData: keepPreviousData,
  });
}

export function clientsQuery() {
  return queryOptions({
    queryKey: downloadsKeys.clients(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/clients");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load download clients");
      }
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
      if (!data) {
        throw new Error("could not load download client");
      }
      return data.data;
    },
  });
}

/** The clients page's built-in panel and its form's fields. */
export function builtInQuery() {
  return queryOptions({
    queryKey: downloadsKeys.builtIn(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/built-in");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the built-in client");
      }
      return data.data;
    },
  });
}

/** Saves the submitted fields together, or says what is wrong or must be confirmed. */
export async function saveBuiltIn(
  values: Record<string, string>,
  confirmed?: BuiltInConfirm["kind"],
): Promise<SaveBuiltInResult> {
  const { data, error, response } = await api.PUT("/api/v1/downloads/built-in", {
    body: { values, confirmed },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not save the built-in client's settings");
  }
  return data;
}

export async function restartBuiltIn(): Promise<void> {
  const { error, response } = await api.POST("/api/v1/downloads/built-in/restart");
  check(response.ok, error);
}

/** Why the built-in client's downloads are paused for lack of space, or null. */
export function builtInDiskQuery() {
  return queryOptions({
    queryKey: downloadsKeys.builtInDisk(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/built-in/disk");
      check(response.ok, error);
      return data?.data.low_disk ?? null;
    },
  });
}

/** The files of a download's torrent; `supported` is false when its client cannot select files. */
export async function torrentFiles(id: string) {
  const { data, error, response } = await api.GET("/api/v1/downloads/{id}/files", downloadPath(id));
  if (response.status === 409) {
    return { supported: false, editable: false, files: [] };
  }
  check(response.ok, error);
  return { supported: true, editable: data?.data.editable ?? false, files: data?.data.files ?? [] };
}

export async function saveTorrentFiles(id: string, indexes: number[]): Promise<void> {
  const { error, response } = await api.PUT("/api/v1/downloads/{id}/files", {
    ...downloadPath(id),
    body: { indexes },
  });
  if (!response.ok) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
}

export function pathMappingsQuery() {
  return queryOptions({
    queryKey: downloadsKeys.pathMappings(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/path-mappings");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load path mappings");
      }
      return data.data;
    },
  });
}

export function pathMappingSuggestionsQuery(enabled = true) {
  return queryOptions({
    queryKey: downloadsKeys.pathMappingSuggestions(),
    queryFn: async () => {
      const { data, error, response } = await api.GET(
        "/api/v1/downloads/path-mappings/suggestions",
      );
      check(response.ok, error);
      return data?.data ?? [];
    },
    enabled,
  });
}

/** Directories on Mydia's own filesystem that `path`, as typed so far, may mean. */
export function pathMappingDirectoriesQuery(path: string) {
  return queryOptions({
    queryKey: downloadsKeys.pathMappingDirectories(path),
    queryFn: async () => {
      const { data, error, response } = await api.GET(
        "/api/v1/downloads/path-mappings/directories",
        { params: { query: { path } } },
      );
      check(response.ok, error);
      return data?.data ?? [];
    },
    placeholderData: keepPreviousData,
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
      if (!data) {
        throw new Error("could not load release blacklist");
      }
      return data;
    },
  });
}

const downloadPath = (id: string) => ({ params: { path: { id } } });
const clientPath = (id: string) => ({ params: { path: { id } } });
const mappingPath = (id: string) => ({ params: { path: { id } } });
const blacklistPath = (id: string) => ({ params: { path: { id } } });

export async function pauseDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/{id}/pause",
    downloadPath(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not pause download");
  }
  return data.data;
}

export async function resumeDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/{id}/resume",
    downloadPath(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not resume download");
  }
  return data.data;
}

export async function removeDownload(
  id: string,
  kind: RemovalKind,
  deleteFiles: boolean,
): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/remove", {
    ...downloadPath(id),
    body: { kind, delete_files: deleteFiles },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not request removal");
  }
  return data.data;
}

export async function rejectDownload(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/reject", {
    ...downloadPath(id),
    body: {},
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not reject release");
  }
  return data.data;
}

export async function retryDownload(id: string, kind: RetryKind): Promise<DownloadView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/retry", {
    ...downloadPath(id),
    body: { kind },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not retry download");
  }
  return data.data;
}

export async function retryRemoval(id: string): Promise<DownloadView> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/{id}/retry-removal",
    downloadPath(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not retry removal");
  }
  return data.data;
}

export async function dismissDownload(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/{id}", downloadPath(id));
  check(response.ok, error);
}

export async function clearCompleted(
  deleteFiles: boolean,
): Promise<{ cleared: number; failed: number }> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clear-completed", {
    body: { delete_files: deleteFiles },
  });
  check(response.ok, error);
  return data ?? { cleared: 0, failed: 0 };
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
  if (!data) {
    throw new Error("could not create download client");
  }
  return data.data;
}

export async function updateClient(id: string, input: ClientConfigInput): Promise<ClientView> {
  const { data, error, response } = await api.PATCH("/api/v1/downloads/clients/{id}", {
    ...clientPath(id),
    body: input,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update download client");
  }
  return data.data;
}

export async function deleteClient(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/downloads/clients/{id}", clientPath(id));
  check(response.ok, error);
}

export async function testClient(id: string): Promise<HealthResult> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/clients/{id}/test",
    clientPath(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test download client");
  }
  return data.data;
}

/** Tests the values in the client form, saved or not. */
export async function testClientInput(
  id: string | null,
  config: ClientConfigInput,
): Promise<HealthResult> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients/test", {
    body: { id, config },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test download client");
  }
  return data.data;
}

/** Opens an SFTP connection with the form's seedbox values; the reason when it fails. */
export async function testSeedbox(remoteFetch: Record<string, unknown>): Promise<string | null> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients/test-seedbox", {
    body: { remote_fetch: remoteFetch },
  });
  check(response.ok, error);
  return data?.ok ? null : (data?.error ?? "");
}

export async function refreshClients(): Promise<string> {
  const { data, error, response } = await api.POST("/api/v1/downloads/clients/refresh");
  check(response.ok, error);
  return data?.message ?? "";
}

export async function createPathMapping(input: PathMappingInput): Promise<PathMappingView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/path-mappings", {
    body: input,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create path mapping");
  }
  return data.data;
}

/** `ApiFailure` carrying the HTTP status, so callers can tell 403 from 409/422. */
export class StatusFailure extends ApiFailure {
  constructor(
    readonly status: number,
    message: string | undefined,
    cause: unknown,
  ) {
    super(message, cause);
  }
}

/**
 * `apply_mapping_and_retry` (`DownloadsLive.Index`): creates the mapping and
 * re-runs every failed import under its remote prefix. Returns how many
 * downloads were re-queued.
 */
export async function applyPathMapping(input: PathMappingInput): Promise<ApplyPathMappingResult> {
  const { data, error, response } = await api.POST("/api/v1/downloads/path-mappings/apply", {
    body: input,
  });
  if (!response.ok || !data) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
  return data;
}

export async function updatePathMapping(
  id: string,
  input: PathMappingInput,
): Promise<PathMappingView> {
  const { data, error, response } = await api.PATCH("/api/v1/downloads/path-mappings/{id}", {
    ...mappingPath(id),
    body: input,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update path mapping");
  }
  return data.data;
}

export async function deletePathMapping(id: string): Promise<void> {
  const { error, response } = await api.DELETE(
    "/api/v1/downloads/path-mappings/{id}",
    mappingPath(id),
  );
  check(response.ok, error);
}

export async function createBlacklist(input: ReleaseBlacklistInput): Promise<ReleaseBlacklistView> {
  const { data, error, response } = await api.POST("/api/v1/downloads/release-blacklist", {
    body: input,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not add release to blacklist");
  }
  return data.data;
}

export async function deleteBlacklist(id: string): Promise<void> {
  const { error, response } = await api.DELETE(
    "/api/v1/downloads/release-blacklist/{id}",
    blacklistPath(id),
  );
  check(response.ok, error);
}

export async function blockBlacklistForever(id: string): Promise<ReleaseBlacklistView> {
  const { data, error, response } = await api.POST(
    "/api/v1/downloads/release-blacklist/{id}/block-forever",
    blacklistPath(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not block release forever");
  }
  return data.data;
}

export async function cleanupBlacklist(): Promise<number> {
  const { data, error, response } = await api.POST("/api/v1/downloads/release-blacklist/cleanup");
  check(response.ok, error);
  return data?.deleted ?? 0;
}

/**
 * `DownloadsLive.Index`'s post-import rematch (`Queue.rematch_imported_download/3`).
 * Refusals carry Elixir's error code as the message on a 422.
 */
export async function rematchDownload(
  id: string,
  body: RematchDownloadRequest,
): Promise<RematchDownloadResponse> {
  const { data, error, response } = await api.POST("/api/v1/downloads/{id}/rematch", {
    ...downloadPath(id),
    body,
  });
  if (!response.ok || !data) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
  return data;
}

function answered<T>(result: { data?: T; error?: unknown; response: Response }): T {
  if (!result.response.ok || result.data === undefined) {
    throw new StatusFailure(result.response.status, errorMessage(result.error), result.error);
  }
  return result.data;
}

/** The last scan for torrents without a library title (`ExternalTorrents.get/0`). */
export function unmatchedTorrentsQuery() {
  return queryOptions({
    queryKey: downloadsKeys.unmatched(),
    queryFn: async () => answered(await api.GET("/api/v1/downloads/unmatched")),
  });
}

export async function rescanUnmatchedTorrents(): Promise<UnmatchedTorrents> {
  return answered(await api.POST("/api/v1/downloads/unmatched/rescan"));
}

export async function adoptUnmatchedTorrent(id: string, mediaItemId: string): Promise<void> {
  answered(
    await api.POST("/api/v1/downloads/unmatched/{id}/adopt", {
      params: { path: { id } },
      body: { media_item_id: mediaItemId },
    }),
  );
}

export async function removeUnmatchedTorrent(id: string, deleteFiles: boolean): Promise<void> {
  const { error, response } = await api.POST("/api/v1/downloads/unmatched/{id}/remove", {
    params: { path: { id } },
    body: { delete_files: deleteFiles },
  });
  if (!response.ok) {
    throw new StatusFailure(response.status, errorMessage(error), error);
  }
}

/** Corrects a download's title before its import (`Queue.manually_match_download/3`). */
export async function matchDownload(
  id: string,
  mediaItemId: string,
  episodeId: string | null,
): Promise<void> {
  answered(
    await api.POST("/api/v1/downloads/{id}/match", {
      ...downloadPath(id),
      body: { media_item_id: mediaItemId, episode_id: episodeId },
    }),
  );
}

export async function listMatchFiles(id: string): Promise<MatchFiles> {
  return answered(await api.GET("/api/v1/downloads/{id}/match-files", downloadPath(id)));
}

/** Queues the import of the chosen files; answers how many. */
export async function importMatchFiles(id: string, files: MatchFileChoice[]): Promise<number> {
  const { queued } = answered(
    await api.POST("/api/v1/downloads/{id}/match-files", { ...downloadPath(id), body: { files } }),
  );
  return queued;
}

export async function keepWaiting(id: string): Promise<void> {
  answered(await api.POST("/api/v1/downloads/{id}/keep-waiting", downloadPath(id)));
}

/** A movie or show found in the library. */
export type LibraryMatch = {
  id: string;
  title: string;
  year: number | null;
  type: "movie" | "tv_show";
  posterPath: string | null;
};

const LIBRARY_MATCH_LIMIT = 10;

/** `Media.list_media_items(search: query, limit: 10)`: movies and shows together, by title. */
export function searchLibraryQuery(query: string) {
  return queryOptions({
    queryKey: [...downloadsKeys.all, "library-search", query] as const,
    enabled: query.length >= 2,
    retry: false,
    queryFn: async (): Promise<LibraryMatch[]> => {
      const pages = await Promise.all(
        (["movie", "tv_show"] as const).map(async (type) => {
          const { rows } = answered(
            await api.GET("/api/v1/library/items", {
              params: {
                query: { type, q: query, limit: LIBRARY_MATCH_LIMIT, include_claimed: true },
              },
            }),
          );
          return rows.map((row) => ({
            id: row.id,
            title: row.title,
            year: row.year ?? null,
            type,
            posterPath: row.poster_path ?? null,
          }));
        }),
      );
      return pages
        .flat()
        .sort((a, b) => a.title.localeCompare(b.title))
        .slice(0, LIBRARY_MATCH_LIMIT);
    },
  });
}
