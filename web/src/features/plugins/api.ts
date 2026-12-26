import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";

export type PluginConfig = components["schemas"]["PluginConfig"];
export type PluginInstance = components["schemas"]["PluginInstance"];
export type PluginSource = components["schemas"]["PluginSource"];
export type PluginLog = components["schemas"]["PluginLog"];
export type PluginRequest = components["schemas"]["PluginRequest"];
export type PluginStore = components["schemas"]["PluginStore"];
export type PluginStoreItem = components["schemas"]["PluginStoreItem"];
export type PluginPageLink = components["schemas"]["PluginPageLink"];
export type PluginConnectable = components["schemas"]["PluginConnectable"];
export type PluginGrant = components["schemas"]["PluginGrant"];
export type PluginAccountLink = components["schemas"]["PluginAccountLink"];
export type PluginJournalEntry = components["schemas"]["PluginJournalEntry"];
export type PluginPendingWrite = components["schemas"]["PluginPendingWrite"];
export type PluginConfirmResult = components["schemas"]["PluginConfirmResult"];
export type PluginShelfFailures = components["schemas"]["PluginShelfFailures"];
export type PluginMessage = components["schemas"]["PluginMessage"];
export type PluginInstallInput = components["schemas"]["PluginInstallInput"];
export type PluginSideloadInput = components["schemas"]["PluginSideloadInput"];
export type PluginMediaServers = components["schemas"]["PluginMediaServers"];
export type PluginMediaServer = components["schemas"]["PluginMediaServer"];
export type PluginEndpoint = components["schemas"]["PluginEndpoint"];
export type PluginSetupSession = components["schemas"]["PluginSetupSession"];
export type PluginSetupScreen = components["schemas"]["PluginSetupScreen"];
export type PluginSetupField = components["schemas"]["PluginSetupField"];
export type PluginSetupStep = components["schemas"]["SetupEntryStep"];
export type PluginSettingsInput = components["schemas"]["PluginSettingsInput"];
export type PluginCeilingsInput = components["schemas"]["PluginCeilingsInput"];
export type PluginSourceInput = components["schemas"]["PluginSourceInput"];
export type PluginConnectPollInput = components["schemas"]["PluginConnectPollInput"];

/** The `json!` body of `POST /api/v1/plugins/sources/preview` (schema `unknown`). */
export type SourcePreview = {
  url: string;
  name: string;
  public_key: string;
  fingerprint: string;
  plugin_count: number;
};

/** The `json!` body of `POST /api/v1/plugins/integrations/{slug}/connect` (schema `unknown`). */
export type DeviceCode = {
  user_code: string;
  device_code: string;
  verification_url: string | null;
  interval_ms: number;
  expires_in_s: number;
};

/** The `json!` body of `POST /api/v1/plugins/integrations/{slug}/poll` (schema `unknown`). */
export type PollOutcome = {
  status: string;
  error?: string | null;
};

/** The `json!` body of `POST /api/v1/plugins/{slug}/page-session` (schema `unknown`). */
export type PageSession = {
  slug: string;
  title: string;
  icon: string;
  session_id: string;
  frame_token: string;
  frame_url: string;
  choices: string[];
};

/** The `json!` body of `POST /api/v1/plugins/install` and `/sideload` (schema `unknown`). */
export type Activation = {
  status: string;
  slug?: string;
  name?: string;
  version?: string;
};

export const pluginsKeys = {
  all: ["plugins"] as const,
  installed: ["plugins", "installed"] as const,
  store: ["plugins", "store"] as const,
  sources: ["plugins", "sources"] as const,
  logs: (slug: string, level: string, query: string) =>
    ["plugins", "logs", slug, level, query] as const,
  requests: (slug: string) => ["plugins", "requests", slug] as const,
  journal: (slug: string) => ["plugins", "journal", slug] as const,
  connectable: ["plugins", "connectable"] as const,
  grants: ["plugins", "grants"] as const,
  accountLinks: ["plugins", "account-links"] as const,
  mediaServers: ["plugins", "media-servers"] as const,
  pages: ["plugins", "pages"] as const,
  pageSession: (slug: string) => ["plugins", "page-session", slug] as const,
};

const BASE = "/api/v1/plugins";

async function unwrap<T>(
  request: Promise<{ data?: T; error?: unknown; response: Response }>,
): Promise<T> {
  const { data, error, response } = await request;
  if (!response.ok) {
    throw new ApiFailure(errorMessage(error), error);
  }
  return data as T;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const text = (value: unknown): string | null => (typeof value === "string" ? value : null);

const number = (value: unknown): number | null => (typeof value === "number" ? value : null);

function parseSourcePreview(body: unknown): SourcePreview {
  if (!isRecord(body)) {
    throw new Error("invalid source preview response");
  }
  const url = text(body.url);
  const name = text(body.name);
  const publicKey = text(body.public_key);
  const fingerprint = text(body.fingerprint);
  const pluginCount = number(body.plugin_count);
  if (!url || !name || !publicKey || !fingerprint || pluginCount === null) {
    throw new Error("invalid source preview response");
  }
  return { url, name, public_key: publicKey, fingerprint, plugin_count: pluginCount };
}

function parseDeviceCode(body: unknown): DeviceCode {
  if (!isRecord(body)) {
    throw new Error("invalid device code response");
  }
  const userCode = text(body.user_code);
  const deviceCode = text(body.device_code);
  const interval = number(body.interval_ms);
  const expires = number(body.expires_in_s);
  if (!userCode || !deviceCode || interval === null || expires === null) {
    throw new Error("invalid device code response");
  }
  return {
    user_code: userCode,
    device_code: deviceCode,
    verification_url: text(body.verification_url),
    interval_ms: interval,
    expires_in_s: expires,
  };
}

function parsePollOutcome(body: unknown): PollOutcome {
  if (!isRecord(body)) {
    throw new Error("invalid poll response");
  }
  const status = text(body.status);
  if (!status) {
    throw new Error("invalid poll response");
  }
  return { status, error: text(body.error) };
}

function parsePageSession(body: unknown): PageSession {
  if (!isRecord(body)) {
    throw new Error("invalid page session response");
  }
  const slug = text(body.slug);
  const title = text(body.title);
  const icon = text(body.icon);
  const sessionId = text(body.session_id);
  const frameToken = text(body.frame_token);
  const frameUrl = text(body.frame_url);
  const choices = Array.isArray(body.choices)
    ? body.choices.filter((c): c is string => typeof c === "string")
    : null;
  if (!slug || !title || !icon || !sessionId || !frameToken || !frameUrl || !choices) {
    throw new Error("invalid page session response");
  }
  return {
    slug,
    title,
    icon,
    session_id: sessionId,
    frame_token: frameToken,
    frame_url: frameUrl,
    choices,
  };
}

function parseActivation(body: unknown): Activation {
  if (!isRecord(body)) {
    return { status: "inactive" };
  }
  const status = text(body.status) ?? "inactive";
  return {
    status,
    ...(text(body.slug) ? { slug: text(body.slug) as string } : {}),
    ...(text(body.name) ? { name: text(body.name) as string } : {}),
    ...(text(body.version) ? { version: text(body.version) as string } : {}),
  };
}

export function listInstalled() {
  return unwrap(api.GET(BASE));
}

/** The installed plugins; admins only. */
export const installedPluginsQuery = queryOptions({
  queryKey: pluginsKeys.installed,
  queryFn: listInstalled,
});

export function getInstalled(slug: string) {
  return unwrap(api.GET(`${BASE}/{slug}`, { params: { path: { slug } } }));
}

export function setEnabled(slug: string, enabled: boolean) {
  return unwrap(
    api.PATCH(`${BASE}/{slug}/enabled`, { params: { path: { slug } }, body: { enabled } }),
  );
}

export function approvePlugin(slug: string) {
  return unwrap(api.POST(`${BASE}/{slug}/approve`, { params: { path: { slug } } }));
}

export function revokePlugin(slug: string) {
  return unwrap(api.POST(`${BASE}/{slug}/revoke`, { params: { path: { slug } } }));
}

export function removePlugin(slug: string) {
  return unwrap(api.DELETE(`${BASE}/{slug}`, { params: { path: { slug } } }));
}

export function updateSettings(slug: string, settings: Record<string, unknown>) {
  return unwrap(
    api.PATCH(`${BASE}/{slug}/settings`, { params: { path: { slug } }, body: { settings } }),
  );
}

export function putCeilings(slug: string, ceilings: Record<string, unknown>) {
  return unwrap(
    api.PUT(`${BASE}/{slug}/ceilings`, { params: { path: { slug } }, body: { ceilings } }),
  );
}

function browseStore() {
  return unwrap(api.GET(`${BASE}/store`));
}

/**
 * What the sources offer. Every read makes the server contact each source, so
 * an answer is kept for a while and coming back to the window asks nothing.
 */
export const storeQuery = queryOptions({
  queryKey: pluginsKeys.store,
  queryFn: browseStore,
  staleTime: 5 * 60_000,
  refetchOnWindowFocus: false,
});

export function listSources() {
  return unwrap(api.GET(`${BASE}/sources`));
}

export function addSource(input: PluginSourceInput) {
  return unwrap(api.POST(`${BASE}/sources`, { body: input }));
}

export async function previewSource(url: string): Promise<SourcePreview> {
  const body = await unwrap(api.POST(`${BASE}/sources/preview`, { body: { url } }));
  return parseSourcePreview(body);
}

export function removeSource(id: string) {
  return unwrap(api.DELETE(`${BASE}/sources/{id}`, { params: { path: { id } } }));
}

export async function installEntry(input: PluginInstallInput): Promise<Activation> {
  const body = await unwrap(api.POST(`${BASE}/install`, { body: input }));
  return parseActivation(body);
}

export async function installSideload(input: PluginSideloadInput): Promise<Activation> {
  const body = await unwrap(api.POST(`${BASE}/sideload`, { body: input }));
  return parseActivation(body);
}

export function listLogs(slug: string, level: string, query: string, limit = 200) {
  return unwrap(
    api.GET(`${BASE}/{slug}/logs`, {
      params: { path: { slug }, query: { level, query, limit } },
    }),
  );
}

export function listRequests(slug: string) {
  return unwrap(api.GET(`${BASE}/{slug}/requests`, { params: { path: { slug } } }));
}

export function testInvoke(slug: string, event: string) {
  return unwrap(api.POST(`${BASE}/{slug}/test`, { params: { path: { slug } }, body: { event } }));
}

export function listPages() {
  return unwrap(api.GET(`${BASE}/pages`));
}

export function listConnectable() {
  return unwrap(api.GET(`${BASE}/connectable`));
}

export async function connectStart(slug: string): Promise<DeviceCode> {
  const body = await unwrap(
    api.POST(`${BASE}/integrations/{slug}/connect`, { params: { path: { slug } } }),
  );
  return parseDeviceCode(body);
}

export async function connectPoll(
  slug: string,
  input: PluginConnectPollInput,
): Promise<PollOutcome> {
  const body = await unwrap(
    api.POST(`${BASE}/integrations/{slug}/poll`, { params: { path: { slug } }, body: input }),
  );
  return parsePollOutcome(body);
}

export function disconnect(slug: string) {
  return unwrap(api.DELETE(`${BASE}/integrations/{slug}`, { params: { path: { slug } } }));
}

export function listGrants() {
  return unwrap(api.GET(`${BASE}/grants`));
}

export function revokeGrant(id: string) {
  return unwrap(api.DELETE(`${BASE}/grants/{id}`, { params: { path: { id } } }));
}

export function listAccountLinks() {
  return unwrap(api.GET(`${BASE}/account-links`));
}

export function listMediaServers() {
  return unwrap(api.GET(`${BASE}/media-servers`));
}

/** Runs the plugin's schedule for one instance; answers once it has started. */
export function syncInstance(slug: string, id: string) {
  return unwrap(api.POST(`${BASE}/{slug}/instances/{id}/sync`, { params: { path: { slug, id } } }));
}

export function checkInstance(slug: string, id: string) {
  return unwrap(
    api.POST(`${BASE}/{slug}/instances/{id}/health`, { params: { path: { slug, id } } }),
  );
}

export function setInstanceEnabled(slug: string, id: string, enabled: boolean) {
  return unwrap(
    api.PATCH(`${BASE}/{slug}/instances/{id}`, {
      params: { path: { slug, id } },
      body: { enabled },
    }),
  );
}

export function deleteInstance(slug: string, id: string) {
  return unwrap(api.DELETE(`${BASE}/{slug}/instances/{id}`, { params: { path: { slug, id } } }));
}

export function removeInstanceEndpoint(slug: string, id: string, endpoint: PluginEndpoint) {
  const { scheme, host, port } = endpoint;
  return unwrap(
    api.DELETE(`${BASE}/{slug}/instances/{id}/endpoints`, {
      params: { path: { slug, id }, query: { scheme, host, port } },
    }),
  );
}

/** Starts a setup walk, on a new instance without `instanceId`. */
export function startSetup(slug: string, instanceId: string | null, step: PluginSetupStep) {
  return unwrap(
    api.POST(`${BASE}/{slug}/setup/start`, {
      params: { path: { slug } },
      body: { instance_id: instanceId, step },
    }),
  );
}

export function advanceSetup(session: PluginSetupSession, input: Record<string, unknown>) {
  return unwrap(
    api.POST(`${BASE}/{slug}/setup/{session_id}/advance`, {
      params: { path: { slug: session.slug, session_id: session.session_id } },
      body: input,
    }),
  );
}

export function pollSetup(session: PluginSetupSession) {
  return unwrap(
    api.POST(`${BASE}/{slug}/setup/{session_id}/poll`, {
      params: { path: { slug: session.slug, session_id: session.session_id } },
    }),
  );
}

export function cancelSetup(session: PluginSetupSession) {
  return unwrap(
    api.POST(`${BASE}/{slug}/setup/{session_id}/cancel`, {
      params: { path: { slug: session.slug, session_id: session.session_id } },
    }),
  );
}

export async function pageSession(slug: string): Promise<PageSession> {
  const body = await unwrap(
    api.POST(`${BASE}/{slug}/page-session`, { params: { path: { slug } } }),
  );
  return parsePageSession(body);
}

/** A new frame token for an open page session, whose token lasts an hour. */
export async function refreshFrameToken(slug: string, sessionId: string): Promise<string> {
  const { frame_token } = await unwrap(
    api.POST(`${BASE}/{slug}/page-session/{session_id}/token`, {
      params: { path: { slug, session_id: sessionId } },
    }),
  );
  return frame_token;
}

export function getPending(slug: string, sessionId: string, ids: string[]) {
  return unwrap(
    api.POST(`${BASE}/{slug}/pending`, {
      params: { path: { slug } },
      body: { session_id: sessionId, ids },
    }),
  );
}

export function confirmPending(slug: string, sessionId: string, ids: string[], choice: string) {
  return unwrap(
    api.POST(`${BASE}/{slug}/pending/confirm`, {
      params: { path: { slug } },
      body: { session_id: sessionId, ids, choice },
    }),
  );
}

export function denyPending(slug: string, sessionId: string, ids: string[]) {
  return unwrap(
    api.POST(`${BASE}/{slug}/pending/deny`, {
      params: { path: { slug } },
      body: { session_id: sessionId, ids },
    }),
  );
}

export function listJournal(slug: string, limit = 100) {
  return unwrap(
    api.GET(`${BASE}/{slug}/journal`, {
      params: { path: { slug }, query: { limit } },
    }),
  );
}

export function undoJournalEntry(slug: string, id: string) {
  return unwrap(
    api.POST(`${BASE}/{slug}/journal/{id}/undo`, {
      params: { path: { slug, id } },
    }),
  );
}

export function undoJournalBatch(slug: string, batchId: string) {
  return unwrap(
    api.POST(`${BASE}/{slug}/journal/batches/{batch_id}/undo`, {
      params: { path: { slug, batch_id: batchId } },
    }),
  );
}

/** The `error.code` of a plugin API failure (undo conflicts, denied choices). */
export function pluginErrorCode(error: unknown): string | undefined {
  const cause = error instanceof ApiFailure ? error.cause : error;
  const inner = (cause as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "code" in inner) {
    return String(inner.code);
  }
  return undefined;
}
