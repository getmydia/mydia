import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { msgid } from "../../i18n";
import type { Item } from "./DiscoverParts";

export type DiscoverMediaType = "movie" | "tv_show";

/** What an add can monitor of a show, with its label. */
export const SEASON_MONITORING = [
  ["all", msgid("Monitor All Seasons")],
  ["first", msgid("Monitor First Season Only")],
  ["first_episode", msgid("Monitor First Episode Only")],
  ["future", msgid("Monitor Future Episodes Only")],
  ["none", msgid("Don't Monitor Any Seasons")],
] as const;

export type SeasonMonitoring = (typeof SEASON_MONITORING)[number][0];

/** The choice an `add_season_monitoring` preference opens on. */
export function seasonMonitoringChoice(preference: unknown): SeasonMonitoring {
  return SEASON_MONITORING.find(([value]) => value === preference)?.[0] ?? "all";
}

export type AddMediaConfig = {
  libraryPathId?: string | null;
  qualityProfileId?: string | null;
  monitored?: boolean | null;
  seasonMonitoring?: SeasonMonitoring | "latest" | null;
  searchNow?: boolean | null;
  /** Have a new show's episodes in place when the add answers. */
  episodesInline?: boolean;
};

/** What an add needs of a title. */
export type AddableItem = Pick<Item, "media_type" | "provider" | "provider_id">;

export type AddedMedia = components["schemas"]["LibraryAddedMedia"];

export type AddUserError = components["schemas"]["LibraryAddUserError"];

export type AddMediaResult =
  | { kind: "created"; media: AddedMedia | null }
  | { kind: "already"; media: AddedMedia | null }
  | {
      kind: "error";
      code: "forbidden" | "restricted" | "invalid" | "metadata" | "generic";
      message: string;
    };

type AddResponse = components["schemas"]["LibraryAddResponse"];
type AddMovieBody = components["schemas"]["LibraryAddMovieRequest"];
type AddTvShowBody = components["schemas"]["LibraryAddTvShowRequest"];

function formatUserErrors(errors: AddUserError[]): string {
  return errors
    .map((e) => {
      const field = (e.field ?? []).filter((f): f is string => !!f).join(".");
      return field ? `${field}: ${e.message}` : e.message;
    })
    .join("; ");
}

function isForbidden(message: string, status: number) {
  const text = message.toLowerCase();
  return (
    status === 401 ||
    status === 403 ||
    text.includes("forbidden") ||
    text.includes("permission") ||
    text.includes("unauthorized") ||
    text.includes("missing api key")
  );
}

function isRestricted(message: string) {
  return message.toLowerCase().includes("outside what your account is allowed");
}

/** The Elixir `{error, message}` / `{error: {code, message}}` body text. */
function responseMessage(body: unknown): string {
  if (!body || typeof body !== "object") {
    return typeof body === "string" ? body : "";
  }
  const candidate = body as { error?: unknown; message?: unknown };
  if (typeof candidate.message === "string" && candidate.message) {
    return candidate.message;
  }
  if (typeof candidate.error === "string" && candidate.error) {
    return candidate.error;
  }
  if (candidate.error && typeof candidate.error === "object") {
    const nested = (candidate.error as { message?: unknown }).message;
    if (typeof nested === "string") {
      return nested;
    }
  }
  return "";
}

function isAddResponse(body: unknown): body is AddResponse {
  if (!body || typeof body !== "object") {
    return false;
  }
  const candidate = body as Partial<AddResponse>;
  return typeof candidate.created === "boolean" && Array.isArray(candidate.user_errors);
}

/** Maps the REST add response's status and `user_errors` to the Discover UI outcomes. */
function mapAddResponse(
  status: number,
  ok: boolean,
  data: unknown,
  error: unknown,
): AddMediaResult {
  if (status === 401 || status === 403) {
    const message =
      responseMessage(error) ||
      responseMessage(data) ||
      (status === 401 ? "Unauthorized" : "Forbidden");
    return { kind: "error", code: "forbidden", message };
  }

  const payload = isAddResponse(data) ? data : isAddResponse(error) ? error : null;
  if (payload) {
    const errors = payload.user_errors ?? [];
    if (status === 409 || errors.some((e) => e.code === "ALREADY_IN_LIBRARY")) {
      return { kind: "already", media: payload.media_item ?? null };
    }
    if (errors.length > 0) {
      const message = formatUserErrors(errors);
      if (errors.some((e) => e.code === "METADATA_UNAVAILABLE")) {
        return { kind: "error", code: "metadata", message };
      }
      if (errors.some((e) => e.code === "INVALID_INPUT" || e.code === "NOT_FOUND")) {
        return { kind: "error", code: "invalid", message };
      }
      return { kind: "error", code: "generic", message };
    }
    if (ok && payload.created) {
      return { kind: "created", media: payload.media_item ?? null };
    }
  }

  const message = responseMessage(error) || responseMessage(data);
  if (isForbidden(message, status)) {
    return { kind: "error", code: "forbidden", message };
  }
  if (isRestricted(message)) {
    return { kind: "error", code: "restricted", message };
  }
  return { kind: "error", code: "generic", message };
}

async function postAddMovie(body: AddMovieBody): Promise<AddMediaResult> {
  try {
    const { data, error, response } = await api.POST("/api/v1/library/add/movie", { body });
    return mapAddResponse(response.status, response.ok, data, error);
  } catch {
    return { kind: "error", code: "generic", message: "network error" };
  }
}

async function postAddTvShow(body: AddTvShowBody): Promise<AddMediaResult> {
  try {
    const { data, error, response } = await api.POST("/api/v1/library/add/tv-show", { body });
    return mapAddResponse(response.status, response.ok, data, error);
  } catch {
    return { kind: "error", code: "generic", message: "network error" };
  }
}

/** Builds the REST body for one Discover item (`snake_case`; omitted fields keep `AddDefaults`). */
export function addInputFor(
  item: AddableItem,
  config?: AddMediaConfig,
): { kind: "ok"; input: Record<string, unknown> } | { kind: "error"; result: AddMediaResult } {
  const mediaType: DiscoverMediaType = item.media_type === "tv_show" ? "tv_show" : "movie";
  const providerId = Number(item.provider_id);
  if (!Number.isFinite(providerId)) {
    return {
      kind: "error",
      result: { kind: "error", code: "invalid", message: "invalid provider id" },
    };
  }
  if (mediaType === "movie" && item.provider !== "tmdb") {
    return {
      kind: "error",
      result: { kind: "error", code: "metadata", message: "tvdb_ref_for_movie" },
    };
  }

  const input: Record<string, unknown> =
    mediaType === "movie"
      ? { tmdb_id: providerId }
      : item.provider === "tvdb"
        ? { tvdb_id: providerId }
        : { tmdb_id: providerId };

  if (!config) {
    return { kind: "ok", input };
  }

  if (config.libraryPathId) {
    input.library_path_id = config.libraryPathId;
  }
  if (config.qualityProfileId) {
    input.quality_profile_id = config.qualityProfileId;
  }
  if (config.monitored !== undefined && config.monitored !== null) {
    input.monitored = config.monitored;
  }
  if (mediaType === "tv_show" && config.seasonMonitoring) {
    input.season_monitoring = config.seasonMonitoring.toLowerCase();
  }
  if (mediaType === "tv_show" && config.episodesInline) {
    input.episodes_inline = true;
  }
  if (config.searchNow !== undefined && config.searchNow !== null) {
    input.search_now = config.searchNow;
  }
  return { kind: "ok", input };
}

/** Adds a Discover card's movie or show through the cookie-authenticated REST add routes. */
export async function addMedia(
  item: AddableItem,
  config?: AddMediaConfig,
): Promise<AddMediaResult> {
  const built = addInputFor(item, config);
  if (built.kind === "error") {
    return built.result;
  }
  if (item.media_type === "tv_show") {
    return postAddTvShow(built.input as AddTvShowBody);
  }
  return postAddMovie(built.input as AddMovieBody);
}

/** The request body Elixir's `MediaRequestHelpers.handle_request_media/3` builds. */
export function requestBodyFor(
  item: Item,
): { body: components["schemas"]["CreateRequestInput"] } | { error: "tvdb_movie" } {
  const mediaType = item.media_type === "tv_show" ? "tv_show" : "movie";
  const base: components["schemas"]["CreateRequestInput"] = {
    media_type: mediaType,
    title: item.title ?? item.name ?? item.original_title ?? item.original_name ?? "",
    year: item.year ?? null,
    poster_path: item.poster_path ?? null,
  };
  if (mediaType === "movie" && item.provider !== "tmdb") {
    return { error: "tvdb_movie" };
  }
  if (mediaType === "tv_show" && item.provider === "tvdb") {
    return { body: { ...base, tvdb_id: Number(item.provider_id) } };
  }
  return { body: { ...base, tmdb_id: Number(item.provider_id) } };
}

export type RequestOutcome =
  | {
      ok: true;
      title: string;
      mediaType: DiscoverMediaType;
      tmdbId?: number | null;
      tvdbId?: number | null;
    }
  | { ok: false; status: number; code?: string; message?: string };

/** Submits a guest's media request through the existing REST route. */
export async function submitRequest(item: Item): Promise<RequestOutcome> {
  const built = requestBodyFor(item);
  if ("error" in built) {
    return { ok: false, status: 422, code: "metadata", message: "tvdb_ref_for_movie" };
  }
  try {
    const { data, error, response } = await api.POST("/api/v1/requests", { body: built.body });
    if (!response.ok || error || !data) {
      const inner = (error as { error?: { code?: string; message?: string } } | undefined)?.error;
      return { ok: false, status: response.status, code: inner?.code, message: inner?.message };
    }
    return {
      ok: true,
      title: data.title,
      mediaType: data.media_type,
      tmdbId: data.tmdb_id ?? null,
      tvdbId: data.tvdb_id ?? null,
    };
  } catch {
    return { ok: false, status: 0 };
  }
}

/** `ProviderKey` for an item, as `MediaRequestHelpers` keys request status. */
export const itemStatusKey = (mediaType: string, provider: string, providerId: string | number) =>
  `${mediaType}|${provider}|${providerId}`;

export const itemKey = (item: Item) =>
  itemStatusKey(item.media_type, item.provider, item.provider_id);

export const requestStatusKey = (
  request: components["schemas"]["MediaRequestView"],
): string | null => {
  if (request.tmdb_id != null) {
    return itemStatusKey(request.media_type, "tmdb", request.tmdb_id);
  }
  if (request.tvdb_id != null) {
    return itemStatusKey(request.media_type, "tvdb", request.tvdb_id);
  }
  return null;
};
