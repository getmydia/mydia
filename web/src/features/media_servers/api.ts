import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";

export type MediaServerConfigView = components["schemas"]["MediaServerConfigView"];
export type MediaServerConfigInput = components["schemas"]["MediaServerConfigInput"];
export type HealthView = components["schemas"]["HealthView"];
export type UserLinkView = components["schemas"]["UserLinkView"];
export type LinkInput = components["schemas"]["LinkInput"];
export type LinkUpdateInput = components["schemas"]["LinkUpdateInput"];
export type RemoteAccountView = components["schemas"]["RemoteAccountView"];
export type ApplyMappingInput = components["schemas"]["ApplyMappingInput"];
export type SyncRunView = components["schemas"]["SyncRunView"];
export type WatchSyncStatusView = components["schemas"]["WatchSyncStatusView"];
export type TestConnectionInput = {
  name?: string | null;
  type?: string | null;
  url?: string | null;
  token?: string | null;
};
export type AdminUser = components["schemas"]["AdminUser"];

const BASE = "/api/v1/media-servers";

async function unwrap<T>(request: Promise<{ data?: T; error?: unknown; response: Response }>): Promise<T> {
  const { data, error, response } = await request;
  if (!response.ok) throw new ApiFailure(errorMessage(error), error);
  return data as T;
}

export const mediaServersKeys = {
  all: ["media-servers"] as const,
  configs: ["media-servers", "configs"] as const,
  health: ["media-servers", "health"] as const,
  runs: ["media-servers", "runs"] as const,
  users: ["media-servers", "users"] as const,
  links: (id: string) => ["media-servers", "links", id] as const,
  accounts: (id: string) => ["media-servers", "accounts", id] as const,
  watchSync: (id: string) => ["media-servers", "watch-sync", id] as const,
  configRuns: (id: string) => ["media-servers", "sync-runs", id] as const,
};

export function listConfigs() {
  return unwrap(api.GET(`${BASE}/configs`));
}

export function healthMap() {
  return unwrap(api.GET(`${BASE}/health`));
}

export function listAllSyncRuns() {
  return unwrap(api.GET(`${BASE}/sync-runs`));
}

export function createConfig(input: MediaServerConfigInput) {
  return unwrap(api.POST(`${BASE}/configs`, { body: input }));
}

export function updateConfig(id: string, input: MediaServerConfigInput) {
  return unwrap(api.PATCH(`${BASE}/configs/{id}`, { params: { path: { id } }, body: input }));
}

export function deleteConfig(id: string) {
  return unwrap(api.DELETE(`${BASE}/configs/{id}`, { params: { path: { id } } }));
}

export function testNewConfig(input: TestConnectionInput) {
  // The generated `TestConnectionInput` component is the import-lists one
  // (same schema name in two slices); the media-servers route accepts
  // `{name?, type?, url?, token?}` per its Rust handler.
  const body = input as unknown as components["schemas"]["TestConnectionInput"];
  return unwrap(api.POST(`${BASE}/configs/test`, { body }));
}

export function testConfig(id: string) {
  return unwrap(api.POST(`${BASE}/configs/{id}/test`, { params: { path: { id } } }));
}

export function listLinks(id: string) {
  return unwrap(api.GET(`${BASE}/configs/{id}/links`, { params: { path: { id } } }));
}

export function createLink(id: string, input: LinkInput) {
  return unwrap(api.POST(`${BASE}/configs/{id}/links`, { params: { path: { id } }, body: input }));
}

export function updateLink(id: string, linkId: string, input: LinkUpdateInput) {
  return unwrap(
    api.PATCH(`${BASE}/configs/{id}/links/{link_id}`, {
      params: { path: { id, link_id: linkId } },
      body: input,
    }),
  );
}

export function deleteLink(id: string, linkId: string) {
  return unwrap(
    api.DELETE(`${BASE}/configs/{id}/links/{link_id}`, {
      params: { path: { id, link_id: linkId } },
    }),
  );
}

export function listAccounts(id: string) {
  return unwrap(api.GET(`${BASE}/configs/{id}/accounts`, { params: { path: { id } } }));
}

export function applyMapping(id: string, input: ApplyMappingInput) {
  return unwrap(api.PUT(`${BASE}/configs/{id}/mapping`, { params: { path: { id } }, body: input }));
}

export function syncNow(id: string) {
  return unwrap(api.POST(`${BASE}/configs/{id}/sync`, { params: { path: { id } } }));
}

export function listConfigSyncRuns(id: string) {
  return unwrap(api.GET(`${BASE}/configs/{id}/sync-runs`, { params: { path: { id } } }));
}

export function watchSyncStatus(id: string) {
  return unwrap(api.GET(`${BASE}/configs/{id}/watch-sync`, { params: { path: { id } } }));
}

export function triggerWatchSync(id: string) {
  return unwrap(api.POST(`${BASE}/configs/{id}/watch-sync/trigger`, { params: { path: { id } } }));
}

export function listUsers() {
  return unwrap(api.GET("/api/v1/accounts/users"));
}
