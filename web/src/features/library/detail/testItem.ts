import { act } from "@testing-library/react";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../../test/app";

export const ID = "00000000-0000-4000-8000-00000000c001";
export const FILE = "00000000-0000-4000-8000-00000000f001";
export const ITEM = `/api/v1/library/items/${ID}`;

/** The live event stream; `emit` delivers one event as the server sends it. */
export class Events extends EventTarget {
  static last: Events | null = null;
  constructor() {
    super();
    Events.last = this;
  }
  close() {}
  static emit(topic: string, payload: unknown) {
    act(() => {
      Events.last?.dispatchEvent(
        new MessageEvent(topic, { data: JSON.stringify({ topic, payload }) }),
      );
    });
  }
}

export const file = (over: Record<string, unknown> = {}) => ({
  id: FILE,
  path: "Harbor Lights/Harbor.Lights.1080p.mkv",
  size: 1024 ** 3,
  resolution: "1080p",
  codec: "h264",
  audio_codec: "aac",
  audio_tracks: [],
  extra_kind: null,
  extra_source: null,
  ...over,
});

export const item = (over: Record<string, unknown> = {}) => ({
  id: ID,
  type: "movie",
  title: "Harbor Lights",
  original_title: null,
  year: 2020,
  category: "movie",
  category_override: false,
  monitored: true,
  monitor_new_seasons: "all",
  overview: null,
  genres: [],
  cast: [],
  crew: [],
  videos: [],
  files: [file()],
  availability: { state: "available", monitored: true },
  target_library: { name: "Films", reason: "type_default" },
  default_download_audio_language: "original",
  metadata_source: "tmdb",
  metadata_source_pinned: false,
  seasons: [],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  ...over,
});

export const show = (over: Record<string, unknown> = {}) =>
  item({
    type: "tv_show",
    category: "tv_show",
    files: [],
    metadata_source: "tvdb",
    seasons: [
      {
        season_number: 1,
        available: 1,
        total: 1,
        size: 10,
        episodes: [
          {
            id: "00000000-0000-4000-8000-00000000e001",
            season_number: 1,
            episode_number: 1,
            title: "Pilot",
            air_date: "2020-01-01",
            monitored: true,
            status: "downloaded",
            files: [file()],
          },
        ],
      },
    ],
    ...over,
  });

/** The detail page of `body`, with its API stubbed. */
export function open(body: unknown, extra = {}, role: "admin" | "readonly" = "admin") {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    [`GET ${ITEM}`]: { body },
    ...extra,
  } as Parameters<typeof stubApi>[0]);
  renderApp(`/movies/${ID}`);
  const sent = (method: string, path: string) =>
    calls.filter((c) => c.method === method && c.path === path);
  return { sent };
}
