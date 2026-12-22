import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const MOVIE = "00000000-0000-4000-8000-00000000d001";
const SHOW = "00000000-0000-4000-8000-00000000d002";
const FILE = "00000000-0000-4000-8000-00000000d0f1";

const file = (id: string) => ({
  id,
  path: `/m/${id}.mp4`,
  relative_path: `${id}.mp4`,
  size: 100,
  resolution: "1080p",
  audio_tracks: [],
});
const episode = (season: number, n: number) => ({
  id: `00000000-0000-4000-8000-0000000d${season}${String(n).padStart(4, "0")}`,
  season_number: season,
  episode_number: n,
  title: `S${season}E${n}`,
  overview: null,
  air_date: "2020-01-01",
  monitored: true,
  status: "downloaded",
  still_path: null,
  files: [file(`00000000-0000-4000-8000-0000000f${season}${String(n).padStart(4, "0")}`)],
});

const base = {
  original_title: null,
  year: 2020,
  release_date: null,
  first_air_date: null,
  runtime: null,
  vote_average: null,
  status: null,
  content_rating: null,
  category: "movie",
  category_override: false,
  monitored: true,
  monitor_new_seasons: "all",
  overview: "x",
  target_library: null,
  default_download_audio_language: "original",
  metadata_source_pinned: false,
  genres: [],
  poster_path: null,
  backdrop_path: null,
  tmdb_id: null,
  tvdb_id: null,
  imdb_id: null,
  cast: [],
  crew: [],
  videos: [],
  availability: { state: "downloaded", monitored: true },
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

const movie = {
  ...base,
  id: MOVIE,
  type: "movie",
  title: "Film",
  files: [file(FILE)],
  seasons: [],
};

const season = (number: number) => {
  const episodes = [episode(number, 1), episode(number, 2), episode(number, 3)];
  return { season_number: number, available: 3, total: 3, size: 300, episodes };
};
const show = {
  ...base,
  id: SHOW,
  type: "tv_show",
  title: "Serial",
  category: "tv_show",
  files: [],
  seasons: [season(2), season(1)],
};

const progress = (over: Record<string, unknown>) => ({
  position_seconds: 0,
  duration_seconds: 1000,
  completion_percentage: 0,
  watched: false,
  ...over,
});

const shell = {
  "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
  "GET /api/v1/accounts/me": { body: user("admin") },
  "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
  "GET /api/v1/shell/flags": { body: { player_enabled: true, import_lists_enabled: true } },
};

test("movie_detail_has_play_progress_and_copies_a_stream_link", async () => {
  const writeText = vi.fn(async () => undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  const calls = stubApi({
    ...shell,
    [`GET /api/v1/library/items/${MOVIE}`]: { body: movie },
    "POST /api/v1/streaming/stream-link": { body: { url: "/stream/tok/film.mp4" } },
  });
  renderApp(`/movies/${MOVIE}`);
  const play = await screen.findByRole("link", { name: /Play Movie/ });
  expect(play).toHaveAttribute("href", `/player/#/player/movie/${MOVIE}?title=Film&fileId=${FILE}`);

  fireEvent.click(screen.getByRole("button", { name: /Copy stream link/ }));
  await waitFor(() =>
    expect(writeText).toHaveBeenCalledWith(`${window.location.origin}/stream/tok/film.mp4`),
  );
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({ media_file_id: FILE });
  expect(await screen.findByText("Copied")).toBeInTheDocument();
});

test("show_detail_plays_the_next_episode_and_opens_its_season", async () => {
  const s1 = season(1).episodes;
  const half = progress({
    position_seconds: 500,
    completion_percentage: 50,
    last_watched_at: "2026-01-02T00:00:00Z",
  });
  const calls = stubApi({
    ...shell,
    [`GET /api/v1/library/items/${SHOW}`]: { body: show },
    // One read for the whole show: the server picks the episode.
    [`GET /api/v1/playback/show/${SHOW}/next`]: {
      body: { next_up: { state: "continue", episode_id: s1[1]!.id } },
    },
    [`GET /api/v1/playback/episode/${s1[1]!.id}`]: { body: half },
    // Season 2's progress reads fail (unstubbed: 404); the button does not depend on them.
    ...Object.fromEntries(
      [s1[0]!, s1[2]!].map((e) => [`GET /api/v1/playback/episode/${e.id}`, { body: progress({}) }]),
    ),
  });
  renderApp(`/tv/${SHOW}`);
  const next = await screen.findByRole("link", { name: /Continue Watching/ });
  const url = `/player/#/player/episode/${s1[1]!.id}?title=S1E2&fileId=${s1[1]!.files[0]!.id}`;
  expect(next).toHaveAttribute("href", url);
  // Season 1 holds the episode to resume, so it starts open instead of the newest season.
  const headers = screen.getAllByRole("button", { name: /^S\d/ });
  await waitFor(() => expect(headers[1]).toHaveAttribute("aria-expanded", "true"));
  expect(headers[0]).toHaveAttribute("aria-expanded", "false");
  const row = screen.getByText("S1E2").closest("li")!;
  expect(within(row).getByRole("link", { name: "Play" })).toHaveAttribute("href", url);
  // Rows do not ask for each episode's progress.
  expect(calls.filter((c) => c.path.startsWith("/api/v1/playback/episode/"))).toHaveLength(0);
  expect(calls.filter((c) => c.path === `/api/v1/playback/show/${SHOW}/next`)).toHaveLength(1);
});

test("show_detail_hides_the_play_button_when_nothing_is_next", async () => {
  stubApi({
    ...shell,
    [`GET /api/v1/library/items/${SHOW}`]: { body: show },
    [`GET /api/v1/playback/show/${SHOW}/next`]: { body: { next_up: null } },
    ...Object.fromEntries(
      [...season(1).episodes, ...season(2).episodes].map((e) => [
        `GET /api/v1/playback/episode/${e.id}`,
        { body: progress({ watched: true }) },
      ]),
    ),
  });
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Serial" })).toBeInTheDocument();
  await waitFor(() =>
    expect(screen.getAllByRole("button", { name: /^S\d\D*\d+\/\d+/ }).length).toBe(2),
  );
  expect(
    screen.queryByRole("link", { name: /Continue Watching|Play Next Episode|Start Watching/ }),
  ).toBeNull();
});
