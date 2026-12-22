import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";

export type SubtitleTrack = components["schemas"]["Track"] & {
  // The Elixir track loader attaches these. Rust's `Track` does not carry them
  // yet; optional fields keep the rows working when it does.
  offset_ms?: number;
  resync_state?: string | null;
};
export type SubtitleSearchCandidate = components["schemas"]["SubtitlesSearchCandidate"];
export type SubtitleSearchProvider = components["schemas"]["SubtitlesSearchProvider"];
export type SubtitleSearchResponse = components["schemas"]["SubtitlesSearchResponse"];
export type SubtitleOffsetResponse = components["schemas"]["SubtitlesOffsetResponse"];
export type SubtitleRescanResponse = components["schemas"]["SubtitlesRescanResponse"];
export type SubtitleTrackFile = { id: string; path?: string | null; relative_path?: string | null };

/** `ApiFailure` carrying the HTTP status, so callers can tell 404 from 503. */
export class StatusFailure extends ApiFailure {
  constructor(
    readonly status: number,
    message: string | undefined,
    cause: unknown,
  ) {
    super(message, cause);
  }
}

export function checkStatus(response: Response, error: unknown): never {
  throw new StatusFailure(response.status, errorMessage(error), error);
}

export const subtitleKeys = {
  all: ["subtitles"] as const,
  tracks: (fileId: string) => [...subtitleKeys.all, "tracks", fileId] as const,
  offset: (fileId: string, trackRef: string) =>
    [...subtitleKeys.all, "offset", fileId, trackRef] as const,
};

/**
 * A file's subtitle tracks (embedded, then sidecars), through the player
 * endpoint (`/api/player/v1/subtitles/file/{id}`). A 404 means the file is
 * hidden or the player is off, so the row simply has no tracks to show.
 */
export function subtitleTracksQuery(fileId: string) {
  return queryOptions({
    queryKey: subtitleKeys.tracks(fileId),
    queryFn: async (): Promise<SubtitleTrack[]> => {
      const { data, error, response } = await api.GET("/api/player/v1/subtitles/{type}/{id}", {
        params: { path: { type: "file", id: fileId } },
      });
      if (response.status === 404) {
        return [];
      }
      if (!response.ok || !data) {
        checkStatus(response, error);
      }
      return data.data as SubtitleTrack[];
    },
  });
}

export async function searchSubtitles(
  fileId: string,
  languages: string[],
): Promise<SubtitleSearchResponse> {
  const { data, error, response } = await api.POST("/api/v1/subtitles/search", {
    body: { media_file_id: fileId, languages },
  });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data;
}

export async function downloadSubtitle(fileId: string, token: string): Promise<SubtitleTrack> {
  const { data, error, response } = await api.POST("/api/v1/subtitles/download", {
    body: { media_file_id: fileId, token },
  });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data as SubtitleTrack;
}

export async function uploadSubtitle(body: {
  media_file_id: string;
  language: string;
  content_base64: string;
  forced: boolean;
  hearing_impaired: boolean;
}): Promise<SubtitleTrack> {
  const { data, error, response } = await api.POST("/api/v1/subtitles/upload", { body });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data as SubtitleTrack;
}

export async function deleteSubtitle(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/subtitles/{id}", {
    params: { path: { id } },
  });
  if (!response.ok) {
    checkStatus(response, error);
  }
}

export async function setSubtitleOffset(body: {
  media_file_id: string;
  track_ref: string;
  offset_ms: number;
}): Promise<SubtitleOffsetResponse> {
  const { data, error, response } = await api.PUT("/api/v1/subtitles/offset", { body });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data;
}

export async function resyncSubtitle(body: {
  media_file_id: string;
  track_ref: string;
}): Promise<components["schemas"]["SubtitlesJobEnqueued"]> {
  const { data, error, response } = await api.POST("/api/v1/subtitles/resync", { body });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data;
}

export async function rescanSubtitles(fileId: string): Promise<SubtitleRescanResponse> {
  const { data, error, response } = await api.POST("/api/v1/subtitles/rescan", {
    body: { media_file_id: fileId },
  });
  if (!response.ok || !data) {
    checkStatus(response, error);
  }
  return data;
}

/** The server's message of a failed call (`ApiFailure`), if any. */
export function failureMessage(e: unknown): string | undefined {
  return e instanceof ApiFailure && e.message ? e.message : undefined;
}
