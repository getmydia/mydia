import { type QueryClient, queryOptions, useQueryClient } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerReconnectInvalidations, useEventPayload } from "../../app/events";
import { check } from "../accounts/adminUi";

export type IndexerListItem = components["schemas"]["IndexerListItem"];
export type IndexerDetail = components["schemas"]["IndexerDetail"];
export type IndexerConfig = components["schemas"]["IndexerConfig"];
export type IndexerConfigInput = components["schemas"]["IndexerConfigInput"];
export type IndexerHealth = components["schemas"]["IndexerHealth"];
export type IndexerSearchResult = components["schemas"]["IndexerSearchResult"];
export type ManualSearchRequest = components["schemas"]["ManualSearchRequest"];
export type ManualSearchResponse = components["schemas"]["ManualSearchResponse"];
export type ManualSearchResult = components["schemas"]["ManualSearchResult"];
export type ManualSearchEvent = components["schemas"]["ManualSearchEvent"];
export type ManualIndexerProgress = components["schemas"]["ManualIndexerProgress"];
export type ManualGrabRequest = components["schemas"]["ManualGrabRequest"];
export type ManualGrabOutcome = components["schemas"]["ManualGrabOutcome"];
export type FileChoice = components["schemas"]["FileChoice"];
export type ManualFilePreview = components["schemas"]["ManualFilePreview"];
export type FilePreviewResponse = components["schemas"]["FilePreviewResponse"];
export type FilePreviewUnavailable = components["schemas"]["FilePreviewUnavailable"];
export type ExistingFilesSummary = components["schemas"]["ExistingFilesSummary"];
export type BlockingDownload = components["schemas"]["BlockingDownload"];
export type IndexerScoreBreakdown = components["schemas"]["IndexerScoreBreakdown"];
export type PriorAttempt = components["schemas"]["PriorAttempt"];
export type IndexerCardigannDefinition = components["schemas"]["IndexerCardigannDefinition"];
export type IndexerCardigannTestResult = components["schemas"]["IndexerCardigannTestResult"];
export type IndexerDefinitionSetting = components["schemas"]["IndexerDefinitionSetting"];
export type IndexerDefinitionSyncStats = components["schemas"]["IndexerDefinitionSyncStats"];
export type IndexerTrackerRow = components["schemas"]["IndexerTrackerRow"];
export type TrackerRuleConfig = components["schemas"]["TrackerRuleConfig"];
export type TrackerRuleInput = components["schemas"]["TrackerRuleInput"];
export type IndexerProwlarrIndexer = components["schemas"]["IndexerProwlarrIndexer"];
export type TrackerTerms = components["schemas"]["TrackerTerms"];
export type FlareSolverrSummary = components["schemas"]["FlareSolverrSummary"];
export type CardigannEngineKind = components["schemas"]["CardigannEngineKind"];
export type CardigannTransition = components["schemas"]["CardigannTransition"];
export type CardigannEngineStatus = components["schemas"]["CardigannEngineStatus"];
export type SearchStatsSummary = components["schemas"]["IndexerSearchStatsSummary"];
export type PausedIndexerRetest = components["schemas"]["IndexerPausedIndexerRetest"];
export type StatsWindow = "day" | "week";

export const indexersKeys = {
  all: ["indexers"] as const,
  list: () => ["indexers", "list"] as const,
  detail: (id: string) => ["indexers", "detail", id] as const,
  definitionSettings: (id: string) => ["indexers", "definition-settings", id] as const,
  definitions: () => ["indexers", "definitions"] as const,
  trackers: () => ["indexers", "trackers"] as const,
  flaresolverr: () => ["indexers", "flaresolverr"] as const,
  engine: () => ["indexers", "engine"] as const,
  stats: (window: StatsWindow) => ["indexers", "stats", window] as const,
  prowlarrIndexers: (id: string) => ["indexers", "prowlarr", id] as const,
  searchable: ["indexers", "searchable"] as const,
  categories: ["indexers", "categories"] as const,
};

/** The `{data: HealthResult}` wrapper of `POST /{id}/test` (the schema types it `unknown`). */
export function healthFromTestResponse(body: unknown): IndexerHealth | null {
  if (typeof body !== "object" || body === null || !("data" in body)) {
    return null;
  }
  const { data } = body;
  if (typeof data !== "object" || data === null || !("status" in data)) {
    return null;
  }
  if (typeof data.status !== "string") {
    return null;
  }
  const checkedAt =
    "checked_at" in data && typeof data.checked_at === "string" ? data.checked_at : null;
  const details = "details" in data ? data.details : {};
  const error = "error" in data && typeof data.error === "string" ? data.error : null;
  return { status: data.status, checked_at: checkedAt, details, error };
}

export function indexersQuery() {
  return queryOptions({
    queryKey: indexersKeys.list(),
    queryFn: async (): Promise<IndexerListItem[]> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load indexers");
      }
      return data.data;
    },
  });
}

export function indexerDetailQuery(id: string) {
  return queryOptions({
    queryKey: indexersKeys.detail(id),
    queryFn: async (): Promise<IndexerDetail> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/{id}", {
        params: { path: { id } },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load indexer");
      }
      return data.data;
    },
  });
}

export function definitionsQuery() {
  return queryOptions({
    queryKey: indexersKeys.definitions(),
    queryFn: async (): Promise<IndexerCardigannDefinition[]> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/cardigann/definitions");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load Cardigann definitions");
      }
      return data;
    },
  });
}

export function trackersQuery() {
  return queryOptions({
    queryKey: indexersKeys.trackers(),
    queryFn: async (): Promise<IndexerTrackerRow[]> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/trackers");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load trackers");
      }
      return data;
    },
  });
}

export function flaresolverrQuery() {
  return queryOptions({
    queryKey: indexersKeys.flaresolverr(),
    queryFn: async (): Promise<FlareSolverrSummary> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/flaresolverr");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load FlareSolverr");
      }
      return data;
    },
  });
}

/**
 * How often the engine's state was written. Events, answers and loads overlap,
 * and the state has no version, so a request that saw another write land while
 * it ran cannot tell which of the two is newer.
 */
function engineWrites(client: QueryClient): number {
  return client.getQueryState(indexersKeys.engine())?.dataUpdateCount ?? 0;
}

/** Repairs a missed event: the stream does not repeat those of a lost connection. */
const ENGINE_POLL_MS = 10_000;

export function cardigannEngineQuery() {
  return queryOptions({
    queryKey: indexersKeys.engine(),
    queryFn: async ({ client }): Promise<CardigannEngineStatus> => {
      const writes = engineWrites(client);
      const { data, error, response } = await api.GET("/api/v1/indexers/cardigann/engine");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the Cardigann engine");
      }
      // What was written meanwhile stays. Should it be the older one, the event
      // of the change in between is still to come.
      const current = client.getQueryData<CardigannEngineStatus>(indexersKeys.engine());
      return current && engineWrites(client) !== writes ? current : data;
    },
    refetchInterval: ({ state }) => (state.data?.transition ? ENGINE_POLL_MS : false),
  });
}

registerReconnectInvalidations([indexersKeys.engine()]);

/**
 * Shows each event at once. Refetching on events would do so once a second at
 * most, and make the progress jump.
 */
export function useCardigannEngineEvents() {
  const client = useQueryClient();
  useEventPayload("indexers.cardigann_engine", (payload) => {
    client.setQueryData(indexersKeys.engine(), payload as CardigannEngineStatus);
  });
}

/** Runs one of the calls below and shows the state it answers with, or a newer one. */
export async function changeCardigannEngine(
  client: QueryClient,
  call: () => Promise<CardigannEngineStatus>,
): Promise<void> {
  const writes = engineWrites(client);
  const status = await call();
  if (engineWrites(client) === writes) {
    client.setQueryData(indexersKeys.engine(), status);
  } else {
    await client.invalidateQueries({ queryKey: indexersKeys.engine() });
  }
}

export async function chooseCardigannEngine(
  engine: CardigannEngineKind,
): Promise<CardigannEngineStatus> {
  const { data, error, response } = await api.PUT("/api/v1/indexers/cardigann/engine", {
    body: { engine },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not switch the Cardigann engine");
  }
  return data;
}

export async function retryCardigannEngine(): Promise<CardigannEngineStatus> {
  const { data, error, response } = await api.POST("/api/v1/indexers/cardigann/engine/retry");
  check(response.ok, error);
  if (!data) {
    throw new Error("could not retry the Cardigann engine");
  }
  return data;
}

export async function removeCardigannEngineCache(): Promise<CardigannEngineStatus> {
  const { data, error, response } = await api.DELETE("/api/v1/indexers/cardigann/engine/cache");
  check(response.ok, error);
  if (!data) {
    throw new Error("could not remove the cached Cardigann engine");
  }
  return data;
}

/** Per-indexer search stats over the last day or week, keyed by indexer id. */
export function searchStatsQuery(window: StatsWindow) {
  return queryOptions({
    queryKey: indexersKeys.stats(window),
    queryFn: async (): Promise<Record<string, SearchStatsSummary[]>> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/search/stats", {
        params: { query: { window } },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load search stats");
      }
      return data;
    },
  });
}

export function prowlarrIndexersQuery(id: string, enabled: boolean) {
  return queryOptions({
    queryKey: indexersKeys.prowlarrIndexers(id),
    enabled,
    queryFn: async (): Promise<IndexerProwlarrIndexer[]> => {
      const { data, error, response } = await api.GET("/api/v1/indexers/prowlarr/{id}/indexers", {
        params: { path: { id } },
      });
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load Prowlarr indexers");
      }
      return data;
    },
  });
}

/** The enabled indexers a search can be limited to, for any signed-in user. */
export function searchableIndexersQuery() {
  return queryOptions({
    queryKey: indexersKeys.searchable,
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/indexers/searchable");
      check(response.ok, error);
      return data ?? [];
    },
  });
}

/** The Torznab categories, to name a release's. */
export function categoriesQuery() {
  return queryOptions({
    queryKey: indexersKeys.categories,
    staleTime: Number.POSITIVE_INFINITY,
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/indexers/categories");
      check(response.ok, error);
      return data ?? [];
    },
  });
}

/**
 * Profile-aware manual search from the media detail page
 * (`POST /api/v1/indexers/search/manual`). The server answers a newline-delimited
 * JSON stream of progress events ending with the ranked response; `onEvent`
 * receives each start/indexer event as it arrives.
 */
export async function manualSearch(
  body: ManualSearchRequest,
  onEvent: (event: ManualSearchEvent) => void,
  signal?: AbortSignal,
): Promise<ManualSearchResponse> {
  const { data, error, response } = await api.POST("/api/v1/indexers/search/manual", {
    body,
    parseAs: "stream",
    signal,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not search indexers");
  }
  const reader = data.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let final: ManualSearchResponse | undefined;
  const handleLine = (raw: string) => {
    const line = raw.trim();
    if (line === "") {
      return;
    }
    const event = JSON.parse(line) as ManualSearchEvent;
    if (event.type === "done") {
      final = event.response;
      return;
    }
    if (event.type === "error") {
      throw new Error(event.message);
    }
    onEvent(event);
  };
  for (;;) {
    const { value, done } = await reader.read();
    if (value) {
      buffer += decoder.decode(value, { stream: true });
    }
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      handleLine(buffer.slice(0, newline));
      buffer = buffer.slice(newline + 1);
      newline = buffer.indexOf("\n");
    }
    if (done) {
      break;
    }
  }
  buffer += decoder.decode();
  handleLine(buffer);
  if (!final) {
    throw new Error("search stream ended without a response");
  }
  return final;
}

/** Manual grab of a manual-search result (`POST /api/v1/indexers/grab`). */
export async function manualGrab(body: ManualGrabRequest): Promise<ManualGrabOutcome> {
  const { data, error, response } = await api.POST("/api/v1/indexers/grab", { body });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not start download");
  }
  return data;
}

/** Lists a release's files with Mydia's picks; adds nothing to the client. */
export async function previewGrabFiles(
  body: ManualGrabRequest,
  signal?: AbortSignal,
): Promise<FilePreviewResponse> {
  const { data, error, response } = await api.POST("/api/v1/indexers/grab/files", { body, signal });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not list the release's files");
  }
  return data;
}

export async function createIndexer(body: IndexerConfigInput): Promise<IndexerConfig> {
  const { data, error, response } = await api.POST("/api/v1/indexers/", { body });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create indexer");
  }
  return data;
}

export async function updateIndexer(id: string, body: IndexerConfigInput): Promise<IndexerConfig> {
  const { data, error, response } = await api.PATCH("/api/v1/indexers/{id}", {
    params: { path: { id } },
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update indexer");
  }
  return data;
}

export async function deleteIndexer(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/indexers/{id}", {
    params: { path: { id } },
  });
  check(response.ok, error);
}

export async function testIndexer(id: string): Promise<IndexerHealth | null> {
  const { data, error, response } = await api.POST("/api/v1/indexers/{id}/test", {
    params: { path: { id } },
  });
  check(response.ok, error);
  return healthFromTestResponse(data);
}

/** Asks Prowlarr to retest the indexers it paused (`retest_paused_prowlarr_indexers/1`). */
export async function retestPausedIndexers(id: string): Promise<PausedIndexerRetest> {
  const { data, error, response } = await api.POST("/api/v1/indexers/{id}/retest-paused", {
    params: { path: { id } },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not retest paused indexers");
  }
  return data;
}

export async function testUnsavedIndexer(body: IndexerConfigInput): Promise<IndexerHealth | null> {
  const { data, error, response } = await api.POST("/api/v1/indexers/test", { body });
  check(response.ok, error);
  return healthFromTestResponse(data);
}

export async function resetIndexerFailures(id: string): Promise<string> {
  const { data, error, response } = await api.POST("/api/v1/indexers/{id}/reset-failures", {
    params: { path: { id } },
  });
  check(response.ok, error);
  return data?.message ?? "";
}

export async function refreshIndexers(): Promise<string> {
  const { data, error, response } = await api.POST("/api/v1/indexers/refresh");
  check(response.ok, error);
  return data?.message ?? "";
}

export async function createTrackerRule(body: TrackerRuleInput): Promise<TrackerRuleConfig> {
  const { data, error, response } = await api.POST("/api/v1/indexers/tracker-rules", { body });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create tracker rule");
  }
  return data;
}

export async function updateTrackerRule(
  id: string,
  body: TrackerRuleInput,
): Promise<TrackerRuleConfig> {
  const { data, error, response } = await api.PATCH("/api/v1/indexers/tracker-rules/{id}", {
    params: { path: { id } },
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update tracker rule");
  }
  return data;
}

export async function deleteTrackerRule(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/indexers/tracker-rules/{id}", {
    params: { path: { id } },
  });
  check(response.ok, error);
}

export async function syncDefinitions(): Promise<IndexerDefinitionSyncStats> {
  const { data, error, response } = await api.POST("/api/v1/indexers/cardigann/sync");
  check(response.ok, error);
  if (!data) {
    throw new Error("could not sync definitions");
  }
  return data;
}

export async function addDefinition(id: string): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/add",
    {
      params: { path: { id } },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not add definition");
  }
  return data;
}

export async function removeDefinition(id: string): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/remove",
    {
      params: { path: { id } },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not remove definition");
  }
  return data;
}

export async function enableDefinition(id: string): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/enable",
    {
      params: { path: { id } },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not enable definition");
  }
  return data;
}

export async function disableDefinition(id: string): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/disable",
    {
      params: { path: { id } },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not disable definition");
  }
  return data;
}

/** The settings a definition declares, for its configure dialog. */
export function definitionSettingsQuery(id: string) {
  return queryOptions({
    queryKey: indexersKeys.definitionSettings(id),
    queryFn: async (): Promise<IndexerDefinitionSetting[]> => {
      const { data, error, response } = await api.GET(
        "/api/v1/indexers/cardigann/definitions/{id}/settings",
        { params: { path: { id } } },
      );
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load definition settings");
      }
      return data;
    },
  });
}

export async function configureDefinition(
  id: string,
  config: Record<string, unknown>,
): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.PUT(
    "/api/v1/indexers/cardigann/definitions/{id}/config",
    {
      params: { path: { id } },
      body: { config },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not configure definition");
  }
  return data;
}

export async function setDefinitionFlaresolverr(
  id: string,
  flags: { enabled?: boolean; required?: boolean },
): Promise<IndexerCardigannDefinition> {
  const { data, error, response } = await api.PUT(
    "/api/v1/indexers/cardigann/definitions/{id}/flaresolverr",
    {
      params: { path: { id } },
      body: flags,
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update FlareSolverr flags");
  }
  return data;
}

export async function testDefinition(id: string): Promise<IndexerCardigannTestResult> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/test",
    { params: { path: { id } } },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test definition");
  }
  return data;
}

export type IndexerLoginResult = components["schemas"]["IndexerLoginResult"];
export type IndexerLoginChallenge = components["schemas"]["IndexerLoginChallenge"];

/** Starts logging in to a definition's tracker. */
export async function beginDefinitionLogin(id: string): Promise<IndexerLoginResult> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/login",
    { params: { path: { id } } },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not start the login");
  }
  return data;
}

/** Answers what the tracker asked for `challengeId`. */
export async function answerDefinitionLogin(
  id: string,
  challengeId: string,
  answers: Record<string, string>,
): Promise<IndexerLoginResult> {
  const { data, error, response } = await api.POST(
    "/api/v1/indexers/cardigann/definitions/{id}/login/answers",
    { params: { path: { id } }, body: { challenge_id: challengeId, answers } },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not finish the login");
  }
  return data;
}

export type FlareSolverrTestResult = components["schemas"]["FlareSolverrTestResult"];
export type SettingRow = components["schemas"]["SettingRow"];

export const FLARESOLVERR_KEYS = [
  "flaresolverr.enabled",
  "flaresolverr.url",
  "flaresolverr.timeout",
  "flaresolverr.max_timeout",
] as const;

/** The `flaresolverr.*` rows (value + source) of the general settings page. */
export function flaresolverrSettingsQuery() {
  return queryOptions({
    queryKey: [...indexersKeys.all, "flaresolverr-settings"] as const,
    queryFn: async (): Promise<Record<string, SettingRow>> => {
      const rows: Record<string, SettingRow> = {};
      await Promise.all(
        FLARESOLVERR_KEYS.map(async (key) => {
          const { data, error, response } = await api.GET("/api/v1/settings/general/{key}", {
            params: { path: { key } },
          });
          check(response.ok, error);
          if (data) {
            rows[key] = data;
          }
        }),
      );
      return rows;
    },
  });
}

export async function testFlaresolverr(url: string): Promise<FlareSolverrTestResult> {
  const { data, error, response } = await api.POST("/api/v1/indexers/flaresolverr/test", {
    body: { url },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test FlareSolverr");
  }
  return data;
}

export async function saveFlaresolverrSetting(key: string, value: string): Promise<void> {
  const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
    params: { path: { key } },
    body: { value },
  });
  check(response.ok, error);
}
