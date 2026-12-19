import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { deviceProfileHeader } from "./deviceProfile";

export type PlayType = "movie" | "episode";
export type Progress = components["schemas"]["PlaybackProgressBody"];
export type Candidates = components["schemas"]["CandidatesResponse"];
export type Candidate = components["schemas"]["Candidate"];

export const playbackKey = ["playback"] as const;
const streamingKey = ["streaming"] as const;

export const isPlayType = (value: string | undefined): value is PlayType =>
  value === "movie" || value === "episode";

/** No saved progress: where a failed fetch starts from, as `fetchProgress` does. */
export const NO_PROGRESS: Progress = {
  position_seconds: 0,
  duration_seconds: null,
  completion_percentage: 0,
  watched: false,
};

/** `GET /api/v1/playback/{movie,episode}/{id}`: zeros when there is none; a failure reads as none. */
export const progressQuery = (type: PlayType, id: string) => ({
  queryKey: [...playbackKey, type, id] as const,
  queryFn: async (): Promise<Progress> => {
    const { data } =
      type === "movie"
        ? await api.GET("/api/v1/playback/movie/{id}", { params: { path: { id } } })
        : await api.GET("/api/v1/playback/episode/{id}", { params: { path: { id } } });
    return data ?? NO_PROGRESS;
  },
});

/**
 * `GET /api/v1/playback/show/{id}/next`: the show's episode to play next for
 * the viewer, or null (nothing playable, all watched, or the read failed).
 * Under `playbackKey`, so a progress write refreshes it.
 */
export const nextUpQuery = (showId: string) => ({
  queryKey: [...playbackKey, "show-next", showId] as const,
  queryFn: async () => {
    const { data } = await api.GET("/api/v1/playback/show/{id}/next", {
      params: { path: { id: showId } },
    });
    return data?.next_up ?? null;
  },
});

/** The server's playable ways, most preferred first, for this device (`fetchCandidates`). */
export const candidatesQuery = (type: PlayType, id: string) => ({
  queryKey: [...streamingKey, "candidates", type, id] as const,
  queryFn: async (): Promise<Candidates> => {
    const { data, error } = await api.GET("/api/v1/stream/{content_type}/{id}/candidates", {
      params: { path: { content_type: type, id } },
      headers: { "X-Mydia-Device-Profile": await deviceProfileHeader() },
    });
    if (error || !data) {
      throw new Error("could not load the streaming candidates", { cause: error });
    }
    return data;
  },
});

export const streamPath = (type: PlayType, id: string, strategy: string) =>
  `/api/v1/stream/${type}/${id}?strategy=${strategy}`;

/** `?resolve=json` on an HLS strategy: starts the session and names its playlist. */
export const hlsSessionQuery = (type: PlayType, id: string, strategy: string) => ({
  queryKey: [...streamingKey, "hls", type, id, strategy] as const,
  queryFn: async (): Promise<{ hls_url: string; duration?: number | null }> => {
    const query = { strategy, resolve: "json" };
    const { data, error } =
      type === "movie"
        ? await api.GET("/api/v1/stream/movie/{id}", { params: { path: { id }, query } })
        : await api.GET("/api/v1/stream/episode/{id}", { params: { path: { id }, query } });
    const body = data as { hls_url?: string; duration?: number | null } | undefined;
    if (error || !body?.hls_url) {
      throw new Error("could not start the HLS session", { cause: error });
    }
    return { hls_url: body.hls_url, duration: body.duration };
  },
});

/** `GET /api/v1/playback/episode/{id}/context`: the episode's show and skip marks, or null when it is not visible. */
export const episodeContextQuery = (id: string) => ({
  queryKey: [...streamingKey, "episode-context", id] as const,
  queryFn: async () => {
    const { data, response } = await api.GET("/api/v1/playback/episode/{id}/context", {
      params: { path: { id } },
    });
    if (response.status === 404) {
      return null;
    }
    if (!data) {
      throw new Error("could not load the episode");
    }
    return data;
  },
});
