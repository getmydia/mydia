import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { clearFlash } from "../../components/Flash";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  clearFlash("info");
  clearFlash("error");
});

const SHOW = "00000000-0000-4000-8000-00000000b001";

const episode = (season: number, n: number, over: Record<string, unknown> = {}) => ({
  id: `00000000-0000-4000-8000-0000${String(season).padStart(2, "0")}${String(n).padStart(6, "0")}`,
  season_number: season,
  episode_number: n,
  title: `Episode ${n}`,
  overview: null,
  air_date: "2020-01-01",
  monitored: true,
  status: "missing",
  still_path: null,
  files: [],
  ...over,
});

const season = (number: number, count: number) => {
  const episodes = Array.from({ length: count }, (_, i) =>
    episode(
      number,
      count - i,
      number === 2 && i === 0 ? { status: "upcoming", air_date: "2999-01-01" } : {},
    ),
  );
  return { season_number: number, available: 0, total: count, size: 0, episodes };
};

const detail = (over: Record<string, unknown> = {}) => ({
  id: SHOW,
  type: "tv_show",
  title: "Long Show",
  original_title: "Lang Show",
  year: 2020,
  release_date: null,
  first_air_date: "2020-01-05",
  runtime: 135,
  vote_average: 8.25,
  status: "Returning Series",
  content_rating: "TV-MA",
  category: "tv_show",
  category_override: false,
  monitored: true,
  monitor_new_seasons: "all",
  overview: "A very long show.",
  genres: ["Drama"],
  poster_path: "/p.jpg",
  backdrop_path: "/b.jpg",
  tmdb_id: 11,
  tvdb_id: 22,
  imdb_id: "tt33",
  cast: [{ name: "Ann Actor", character: "Lead", profile_path: "/a.jpg", tmdb_person_id: 1 }],
  crew: [{ name: "Dee Director", job: "Director" }],
  videos: [{ key: "abc", name: "Official Trailer", type: "Trailer", official: true }],
  files: [],
  availability: { state: "missing", monitored: true },
  target_library: { name: "Shows", reason: "type_default" },
  quality_profile_id: null,
  quality_profile_name: null,
  library_path_id: null,
  download_audio_language: null,
  default_download_audio_language: "original",
  original_language: "en",
  metadata_source: "tmdb",
  metadata_source_pinned: false,
  path: "/shows/Long Show",
  seasons: [season(2, 3), season(1, 120)],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  ...over,
});

/** The badge under the title; the hero's Category row opens the same editor. */
const changeCategory = () => screen.getByRole("button", { name: "Click to change category" });

function routes(role: "admin" | "readonly" | "guest", item: unknown | unknown[], extra = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    [`GET /api/v1/library/items/${SHOW}`]: Array.isArray(item)
      ? item.map((body) => ({ body }))
      : { body: item },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_seasons_desc_with_chunks_over_50", async () => {
  stubApi(routes("admin", detail()));
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  expect(screen.getByText("Lang Show")).toBeInTheDocument();
  expect(screen.getByText("2h 15m")).toBeInTheDocument();
  expect(screen.getByText("8.3/10")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "TMDB" })).toHaveAttribute(
    "href",
    "https://www.themoviedb.org/tv/11",
  );
  expect(screen.getByRole("link", { name: "TVDB" })).toHaveAttribute(
    "href",
    "https://thetvdb.com/?tab=series&id=22",
  );
  expect(screen.getByRole("link", { name: "IMDb" })).toHaveAttribute(
    "href",
    "https://www.imdb.com/title/tt33/",
  );

  const headers = screen.getAllByRole("button", { name: /^S\d/ });
  expect(headers.map((h) => within(h).getByText(/^S\d$/).textContent)).toEqual(["S2", "S1"]);
  // The highest season is open, the other is closed.
  expect(headers[0]).toHaveAttribute("aria-expanded", "true");
  expect(headers[1]).toHaveAttribute("aria-expanded", "false");
  expect(screen.getByText("Episode 3")).toBeInTheDocument();
  expect(screen.queryByText("Episode 120")).not.toBeInTheDocument();

  fireEvent.click(headers[1]!);
  const chunks = await screen.findAllByRole("button", { name: /^Episodes \d+-\d+/ });
  expect(chunks.map((c) => c.textContent)).toEqual([
    "Episodes 101-12020",
    "Episodes 51-10050",
    "Episodes 1-5050",
  ]);
  // Only the newest chunk starts open.
  expect(screen.getByText("Episode 120")).toBeInTheDocument();
  expect(screen.queryByText("Episode 100")).not.toBeInTheDocument();
  fireEvent.click(chunks[1]!);
  expect(await screen.findByText("Episode 100")).toBeInTheDocument();
});

test("monitor_toggle_calls_api_and_updates", async () => {
  const calls = stubApi(
    routes("admin", [detail(), detail({ monitored: false })], {
      [`PATCH /api/v1/library/items/${SHOW}`]: { body: detail({ monitored: false }) },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const toggle = document.querySelector<HTMLElement>("#media-monitor-toggle")!;
  expect(toggle).toHaveAttribute("aria-pressed", "true");
  expect(toggle).toHaveTextContent("Monitored");
  fireEvent.click(toggle);
  await waitFor(() =>
    expect(document.querySelector("#media-monitor-toggle")).toHaveAttribute(
      "aria-pressed",
      "false",
    ),
  );
  expect(document.querySelector("#media-monitor-toggle")).toHaveTextContent("Not Monitored");
  const patch = calls.find((c) => c.method === "PATCH")!;
  expect(patch.path).toBe(`/api/v1/library/items/${SHOW}`);
  expect(patch.body).toEqual({ monitored: false });
  expect(patch.headers.get("x-mydia-csrf")).toBe("1");
});

test("episode_toggle_and_preset_menu_call_api", async () => {
  const ep = episode(2, 3);
  const calls = stubApi(
    routes("admin", detail(), {
      [`PATCH /api/v1/library/episodes/${ep.id}`]: { status: 204 },
      [`POST /api/v1/library/items/${SHOW}/episode-monitoring`]: { body: { updated: 3 } },
      [`POST /api/v1/library/items/${SHOW}/seasons/2/monitoring`]: { body: { updated: 3 } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const row = screen.getByText("Episode 3").closest("li")!;
  fireEvent.click(within(row).getByRole("button", { name: "Stop monitoring" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "PATCH" && c.path.endsWith(ep.id))).toBe(true),
  );
  expect(calls.find((c) => c.path.endsWith(ep.id))!.body).toEqual({ monitored: false });

  fireEvent.click(screen.getAllByRole("button", { name: "Unmonitor season" })[0]!);
  await waitFor(() =>
    expect(calls.some((c) => c.path.endsWith("/seasons/2/monitoring"))).toBe(true),
  );
  expect(calls.find((c) => c.path.endsWith("/seasons/2/monitoring"))!.body).toEqual({
    monitored: false,
  });

  fireEvent.click(screen.getByRole("button", { name: /All Episodes/ }));
  fireEvent.click(await screen.findByRole("menuitem", { name: /Future Episodes/ }));
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/episode-monitoring"))).toBe(true));
  expect(calls.find((c) => c.path.endsWith("/episode-monitoring"))!.body).toEqual({
    preset: "future",
  });
});

test("future_and_first_episode_presets_work_on_an_ended_show", async () => {
  const episodes = [episode(1, 2), episode(1, 1)];
  const seasons = [{ season_number: 1, available: 0, total: 2, size: 0, episodes }];
  const calls = stubApi(
    routes("admin", detail({ seasons }), {
      [`POST /api/v1/library/items/${SHOW}/episode-monitoring`]: { body: { updated: 2 } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  fireEvent.click(await screen.findByRole("button", { name: "Monitoring: All Episodes" }));
  // Nothing is announced, yet the preset still says what to do from now on.
  const future = screen.getByRole("menuitem", { name: /Future Episodes/ });
  expect(future).toBeEnabled();
  expect(future).toHaveTextContent("(0)");
  expect(future).toHaveTextContent("Includes episodes announced later");
  expect(screen.getByRole("menuitem", { name: /First Episode/ })).toBeEnabled();
  fireEvent.click(future);
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("/episode-monitoring"))?.body).toEqual({
      preset: "future",
    }),
  );
});

test("monitoring_menu_reads_the_stored_mode", async () => {
  const episodes = [episode(1, 2, { monitored: false }), episode(1, 1, { monitored: false })];
  const seasons = [{ season_number: 1, available: 0, total: 2, size: 0, episodes }];
  stubApi(routes("admin", detail({ seasons, monitor_new_seasons: "future" })));
  renderApp(`/tv/${SHOW}`);
  expect(
    await screen.findByRole("button", { name: "Monitoring: Future Episodes" }),
  ).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "New seasons" })).toBeChecked();
});

test("season_subtitles_fetch_queues_the_season_job", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      "POST /api/v1/subtitles/seasons/2/fetch": {
        status: 202,
        body: { job_id: 1, conflict: false },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const fetch = document.getElementById("season-2-subtitles")!;
  expect(fetch).toHaveAttribute("aria-label", "Get subtitles for this season");
  fireEvent.click(fetch);
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === "/api/v1/subtitles/seasons/2/fetch")
        ?.body,
    ).toEqual({
      media_item_id: SHOW,
    }),
  );
  expect(await screen.findByText("Fetching subtitles for season 2...")).toBeInTheDocument();
});

test("edit_controls_hidden_for_readonly", async () => {
  stubApi(routes("readonly", detail()));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  expect(document.querySelector("#media-monitor-toggle")).toBeNull();
  expect(screen.queryByRole("button", { name: /[Mm]onitoring$|Unmonitor/ })).toBeNull();
  expect(document.getElementById("auto-search-button")).toBeNull();
  expect(document.getElementById("fix-match-button")).toBeNull();
  expect(document.getElementById("season-2-auto-search")).toBeNull();
  expect(screen.queryByRole("button", { name: "Auto search" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Click to change category" })).toBeNull();
  expect(screen.queryByRole("checkbox", { name: "New seasons" })).toBeNull();
  expect(document.getElementById("episode-monitoring-menu-preset-all")).toBeNull();
  expect(document.getElementById("season-2-subtitles")).toBeNull();
  // The category is still shown.
  const main = await screen.findByRole("main");
  expect(within(main).getAllByText("TV")).toHaveLength(2);
});

test("readonly_sees_monitoring_menu_with_disabled_smart_space_entry", async () => {
  stubApi(
    routes("readonly", detail(), {
      [`GET /api/v1/collections/smart-space/shows/${SHOW}`]: {
        body: { rule: { unit: "season", grace_days: 7 }, override: null, due: [], keeps: [] },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  // As Elixir, the trigger renders for every role and reads the rows back.
  const trigger = document.getElementById("episode-monitoring-menu");
  expect(trigger).not.toBeNull();
  expect(trigger).toHaveTextContent("All Episodes");
  fireEvent.click(trigger!);
  const entry = await screen.findByRole("menuitem", {
    name: "Smart Space: Inherit (season, 7 days)",
  });
  expect(entry).toHaveAttribute("id", "smart-space-menu");
  expect(entry).toBeDisabled();
  // The preset actions and the standing rule stay hidden.
  expect(screen.getAllByRole("menuitem")).toEqual([entry]);
  expect(document.getElementById("episode-monitoring-menu-preset-all")).toBeNull();
  expect(screen.queryByRole("checkbox", { name: "New seasons" })).toBeNull();
  fireEvent.click(entry);
  expect(screen.queryByRole("dialog", { name: "Smart Space" })).toBeNull();
});

test("missing_item_renders_not_found", async () => {
  stubApi(
    routes(
      "admin",
      {},
      {
        [`GET /api/v1/library/items/${SHOW}`]: {
          status: 404,
          body: { error: "Media item not found" },
        },
      },
    ),
  );
  renderApp(`/media/${SHOW}`);
  expect(await screen.findByRole("heading", { name: "Page not found" })).toBeInTheDocument();
});

test("category_editor_sets_and_resets", async () => {
  const calls = stubApi(
    routes("admin", detail({ category: "anime_series", category_override: true }), {
      [`PATCH /api/v1/library/items/${SHOW}`]: { body: detail() },
      [`POST /api/v1/library/items/${SHOW}/category/reset`]: { body: detail() },
    }),
  );
  renderApp(`/media/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(changeCategory());
  const dialog = await screen.findByRole("dialog", { name: "Change Category" });
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Select Category" }), {
    target: { value: "cartoon_series" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Category" }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
  expect(calls.find((c) => c.method === "PATCH")!.body).toEqual({
    category: "cartoon_series",
    category_override: true,
  });
  fireEvent.click(changeCategory());
  fireEvent.click(
    await within(await screen.findByRole("dialog")).findByRole("button", { name: "Reset to Auto" }),
  );
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/category/reset"))).toBe(true));
});

test("failed_edit_shows_elixir_message_and_can_be_dismissed", async () => {
  stubApi(
    routes("admin", detail(), {
      [`PATCH /api/v1/library/items/${SHOW}`]: { status: 500, body: { error: "x" } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.querySelector("#media-monitor-toggle")!);
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to update monitoring");
  fireEvent.click(screen.getByRole("alert"));
  expect(screen.queryByRole("alert")).toBeNull();
});

test("lock_category_checkbox_starts_from_the_current_override", async () => {
  stubApi(routes("admin", detail({ category_override: true })));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(changeCategory());
  expect(screen.getByRole("checkbox", { name: /Lock category/ })).toBeChecked();
  expect((screen.getByLabelText("Select Category") as HTMLSelectElement).value).toBe("tv_show");
});

test("category_edits_flash_success_and_failure_and_reset_reports_the_category", async () => {
  const calls = stubApi(
    routes("admin", detail({ category_override: true }), {
      [`PATCH /api/v1/library/items/${SHOW}`]: {
        body: detail({ category: "anime_series", category_override: true }),
      },
      [`POST /api/v1/library/items/${SHOW}/category/reset`]: {
        body: detail({ category: "tv_show", category_override: false }),
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(changeCategory());
  fireEvent.click(screen.getByRole("checkbox", { name: /Lock category/ }));
  fireEvent.change(screen.getByLabelText("Select Category"), { target: { value: "anime_series" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Category" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({
      category: "anime_series",
      category_override: false,
    }),
  );
  expect(await screen.findByText("Category updated successfully")).toBeInTheDocument();

  fireEvent.click(changeCategory());
  fireEvent.click(screen.getByRole("button", { name: "Reset to Auto" }));
  expect(await screen.findByText("Category reset to auto-detected: TV Show")).toBeInTheDocument();
});

test("category_save_failure_and_monitoring_flashes", async () => {
  stubApi(
    routes("admin", detail(), {
      [`PATCH /api/v1/library/items/${SHOW}`]: [
        { status: 422, body: { error: { code: "invalid", message: "not a valid category" } } },
        { body: detail({ monitored: false }) },
      ],
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(changeCategory());
  fireEvent.change(screen.getByLabelText("Select Category"), { target: { value: "tv_show" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Category" }));
  expect(await screen.findByText("Failed to update category")).toBeInTheDocument();

  fireEvent.click(document.querySelector<HTMLElement>("#media-monitor-toggle")!);
  expect(await screen.findByText("Monitoring disabled")).toBeInTheDocument();
});

const listing = {
  rows: [],
  total: 0,
  total_size: 0,
  letter_offsets: {},
  description_match_start: null,
};

const mediaFile = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  path: `/library/movies/${id}.mp4`,
  relative_path: `${id}.mp4`,
  size: 1024,
  resolution: "1080p",
  codec: "h264",
  hdr_format: null,
  audio_codec: "aac",
  audio_tracks: [],
  extra_kind: null,
  extra_source: null,
  ...over,
});

test("delete_movie_item_deletes_everything_and_redirects", async () => {
  const movieId = "00000000-0000-4000-8000-00000000c001";
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "GET /api/v1/library/items": { body: listing },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    [`GET /api/v1/library/items/${movieId}`]: {
      body: detail({
        id: movieId,
        type: "movie",
        title: "The Matrix",
        original_title: null,
        seasons: [],
        files: [],
      }),
    },
    [`DELETE /api/v1/library/items/${movieId}`]: {
      status: 200,
      body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
    },
  } as Parameters<typeof stubApi>[0]);
  const { router } = renderApp(`/movies/${movieId}`);
  await screen.findByRole("heading", { level: 1, name: "The Matrix" });
  fireEvent.click(document.getElementById("delete-media-button")!);
  const dialog = await screen.findByRole("dialog", { name: "Delete The Matrix?" });
  expect(within(dialog).getByRole("radio", { name: /Delete from disk/ })).toBeChecked();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Everything" }));

  await waitFor(() => expect(calls.some((c) => c.method === "DELETE")).toBe(true));
  expect(calls.find((c) => c.method === "DELETE")!.path).toBe(
    `/api/v1/library/items/${movieId}?delete_files=true`,
  );
  await waitFor(() => expect(router.state.location.pathname).toBe("/movies"));
  expect(await screen.findByText("The Matrix deleted from disk.")).toBeInTheDocument();
});

test("delete_movie_item_can_keep_files_and_flashes_preserved", async () => {
  const movieId = "00000000-0000-4000-8000-00000000c002";
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "GET /api/v1/library/items": { body: listing },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    [`GET /api/v1/library/items/${movieId}`]: {
      body: detail({
        id: movieId,
        type: "movie",
        title: "Akira",
        original_title: null,
        seasons: [],
        files: [],
      }),
    },
    [`DELETE /api/v1/library/items/${movieId}`]: {
      status: 200,
      body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
    },
  } as Parameters<typeof stubApi>[0]);
  const { router } = renderApp(`/media/${movieId}`);
  await screen.findByRole("heading", { level: 1, name: "Akira" });
  fireEvent.click(document.getElementById("delete-media-button")!);
  const dialog = await screen.findByRole("dialog", { name: "Delete Akira?" });
  fireEvent.click(within(dialog).getByRole("radio", { name: /Remove from library only/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove from Library" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "DELETE")?.path).toBe(
      `/api/v1/library/items/${movieId}?delete_files=false`,
    ),
  );
  await waitFor(() => expect(router.state.location.pathname).toBe("/movies"));
  expect(
    await screen.findByText("Akira removed from library (files preserved)"),
  ).toBeInTheDocument();
});

test("delete_file_modes_call_the_routes_and_flash_elixir_messages", async () => {
  const fileA = mediaFile("00000000-0000-4000-8000-00000000f001");
  const fileB = mediaFile("00000000-0000-4000-8000-00000000f002");
  const calls = stubApi(
    routes("admin", detail({ files: [fileA, fileB] }), {
      [`DELETE /api/v1/library/files/${fileA.id}`]: {
        status: 200,
        body: { file_delete_failed: false },
      },
      [`DELETE /api/v1/library/files/${fileB.id}`]: {
        status: 200,
        body: { file_delete_failed: false },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });

  fireEvent.click(document.getElementById(`file-delete-${fileA.id}`)!);
  let dialog = await screen.findByRole("dialog", { name: "Delete Media File?" });
  expect(within(dialog).getByText(fileA.path)).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("radio", { name: /Delete permanently/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete permanently" }));
  await waitFor(() =>
    expect(calls.some((c) => c.path === `/api/v1/library/files/${fileA.id}?mode=permanent`)).toBe(
      true,
    ),
  );
  expect(
    await screen.findByText("Media file deleted, including the file on disk"),
  ).toBeInTheDocument();

  await waitFor(() => expect(document.getElementById(`file-delete-${fileB.id}`)).not.toBeNull());
  fireEvent.click(document.getElementById(`file-delete-${fileB.id}`)!);
  dialog = await screen.findByRole("dialog", { name: "Delete Media File?" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Move to trash" }));
  await waitFor(() =>
    expect(calls.some((c) => c.path === `/api/v1/library/files/${fileB.id}?mode=trash`)).toBe(true),
  );
  expect(
    await screen.findByText(
      "Moved to trash. Restore it from Configuration > Trash until it's purged.",
    ),
  ).toBeInTheDocument();
});

test("delete_item_flashes_files_that_could_not_be_removed_and_kept_folders", async () => {
  const movieId = "00000000-0000-4000-8000-00000000c003";
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "GET /api/v1/library/items": { body: listing },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    [`GET /api/v1/library/items/${movieId}`]: {
      body: detail({
        id: movieId,
        type: "movie",
        title: "The Matrix",
        original_title: null,
        seasons: [],
        files: [],
      }),
    },
    [`DELETE /api/v1/library/items/${movieId}`]: {
      status: 200,
      body: {
        files_deleted: 1,
        files_failed: 2,
        folders_removed: [],
        folders_kept: [
          { path: "/movies/The Matrix (1999)", reason: "blocked" },
          { path: "/movies/Locked", reason: "error", error: "eacces" },
        ],
      },
    },
  } as Parameters<typeof stubApi>[0]);
  const { router } = renderApp(`/movies/${movieId}`);
  await screen.findByRole("heading", { level: 1, name: "The Matrix" });
  fireEvent.click(document.getElementById("delete-media-button")!);
  const dialog = await screen.findByRole("dialog", { name: "Delete The Matrix?" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Everything" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/movies"));
  expect(
    await screen.findByText(
      "The Matrix removed, but 2 files could not be deleted from disk. Check permissions and remove them manually. Kept /movies/The Matrix (1999) because it holds other media. Couldn't remove /movies/Locked (eacces).",
    ),
  ).toBeInTheDocument();
  expect(screen.queryByText("The Matrix deleted from disk.")).toBeNull();
});

test("delete_file_permanent_flashes_when_the_file_stayed_on_disk", async () => {
  const file = mediaFile("00000000-0000-4000-8000-00000000f301");
  stubApi(
    routes("admin", detail({ files: [file] }), {
      [`DELETE /api/v1/library/files/${file.id}`]: {
        status: 200,
        body: { file_delete_failed: true },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById(`file-delete-${file.id}`)!);
  const dialog = await screen.findByRole("dialog", { name: "Delete Media File?" });
  fireEvent.click(within(dialog).getByRole("radio", { name: /Delete permanently/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete permanently" }));
  expect(
    await screen.findByText(
      "Removed the file record, but the file on disk could not be deleted. Check the file permissions and remove it manually if needed.",
    ),
  ).toBeInTheDocument();
  expect(screen.queryByText("Media file deleted, including the file on disk")).toBeNull();
});

test("delete_file_failure_flashes_the_server_message", async () => {
  const file = mediaFile("00000000-0000-4000-8000-00000000f201");
  stubApi(
    routes("admin", detail({ files: [file] }), {
      [`DELETE /api/v1/library/files/${file.id}`]: {
        status: 409,
        body: { error: { code: "conflict", message: "The bytes could not be moved to the trash" } },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById(`file-delete-${file.id}`)!);
  const dialog = await screen.findByRole("dialog", { name: "Delete Media File?" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Move to trash" }));
  expect(await screen.findByText("The bytes could not be moved to the trash")).toBeInTheDocument();
});

test("delete_season_files_skips_shared_files_and_unmonitors_released_episodes", async () => {
  const removableFile = mediaFile("00000000-0000-4000-8000-00000000f101", { size: 1024 });
  const sharedFile = mediaFile("00000000-0000-4000-8000-00000000f102", { size: 2048 });
  const epReleased = "00000000-0000-4000-8000-00000000e101";
  const epShared = "00000000-0000-4000-8000-00000000e102";
  const epOtherSeason = "00000000-0000-4000-8000-00000000e103";
  const seasons = [
    {
      season_number: 2,
      available: 1,
      total: 2,
      size: 3072,
      episodes: [
        episode(2, 1, { id: epReleased, files: [removableFile] }),
        episode(2, 2, { id: epShared, files: [sharedFile] }),
      ],
    },
    {
      season_number: 1,
      available: 1,
      total: 1,
      size: 2048,
      episodes: [episode(1, 1, { id: epOtherSeason, files: [sharedFile] })],
    },
  ];
  const calls = stubApi(
    routes("admin", detail({ seasons }), {
      [`DELETE /api/v1/library/files/${removableFile.id}`]: { status: 204 },
      [`DELETE /api/v1/library/files/${sharedFile.id}`]: { status: 204 },
      [`PATCH /api/v1/library/episodes/${epReleased}`]: { status: 204 },
      [`PATCH /api/v1/library/episodes/${epShared}`]: { status: 204 },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("season-2-delete-files")!);
  const dialog = await screen.findByRole("dialog", { name: "Delete files for season 2?" });
  expect(within(dialog).getByText("1 file")).toBeInTheDocument();
  expect(
    within(dialog).getByText(
      "1 file is skipped because it also holds episodes from another season",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Move to trash" }));

  await waitFor(() =>
    expect(
      calls.some((c) => c.path === `/api/v1/library/files/${removableFile.id}?mode=trash`),
    ).toBe(true),
  );
  expect(calls.some((c) => c.method === "DELETE" && c.path.includes(sharedFile.id))).toBe(false);
  await waitFor(() =>
    expect(
      calls.some(
        (c) => c.method === "PATCH" && c.path === `/api/v1/library/episodes/${epReleased}`,
      ),
    ).toBe(true),
  );
  const unmonitor = calls.find(
    (c) => c.method === "PATCH" && c.path === `/api/v1/library/episodes/${epReleased}`,
  )!;
  expect(unmonitor.body).toEqual({ monitored: false });
  expect(
    calls.some((c) => c.method === "PATCH" && c.path === `/api/v1/library/episodes/${epShared}`),
  ).toBe(false);
  expect(await screen.findByText("Moved 1 file to trash")).toBeInTheDocument();
});

function manualResult(over: Record<string, unknown> = {}) {
  return {
    result: {
      title: "Long.Show.S02.1080p.BluRay.x264",
      size: 4 * 1024 * 1024 * 1024,
      seeders: 120,
      leechers: 8,
      download_url: "https://example.com/dl/long-show",
      info_url: "https://example.com/release/long-show",
      indexer: "Indexer One",
      downloads: undefined,
      quality: {
        resolution: "1080p",
        source: "BluRay",
        codec: "x264",
        audio: "DTS",
        hdr_format: null,
        dolby_vision: false,
        proper: false,
        repack: false,
      },
      download_protocol: "torrent",
      published_at: new Date(Date.now() - 2 * 24 * 3600 * 1000).toISOString(),
      category: 5040,
    },
    score: 87.6,
    breakdown: {
      age: 1,
      audio_assumed: false,
      audio_languages: ["en"],
      custom_format_score: 0,
      freeleech: 0,
      identity_penalty: 0,
      language_matches: 0,
      language_rank: 0,
      limit_violation: "resolution too low",
      quality: 100,
      seeder_penalty: 0,
      seeders: 20,
      size: 5,
      tag_bonus: 0,
      title_match: 10,
      total: 87.6,
    },
    limit_violation: "resolution too low",
    prior_attempt: {
      kind: "failed",
      reason: "permission denied",
      at: new Date(Date.now() - 3 * 3600 * 1000).toISOString(),
    },
    limit_reason: "daily grab limit reached (5/5)",
    stream_position: 0,
    ...over,
  };
}

function manualSearchResponse(over: Record<string, unknown> = {}) {
  return {
    query: "Long Show",
    results: [manualResult()],
    indexer_errors: [],
    indexers_searched: 2,
    existing_files: {
      kind: "season",
      filename: null,
      resolution: "1080p",
      codec: "AVC",
      size: null,
      source: "BluRay",
      on_disk: 1,
      total: 3,
      extra_count: 0,
    },
    blocking_downloads: [
      {
        id: "00000000-0000-4000-8000-0000000000d1",
        title: "Long.Show.S02.1080p.WEB-DL",
        status: "downloading",
        inserted_at: "2026-12-16T10:00:00Z",
        updated_at: "2026-12-16T10:05:00Z",
        metadata: {},
        download_url: null,
        download_client: "qbit",
        download_client_id: "hash-1",
        media_item_id: SHOW,
        episode_id: null,
        library_path_id: null,
        indexer: "Indexer One",
      },
    ],
    ...over,
  };
}

/** The manual search's newline-delimited JSON answer with one final `done` event. */
function manualSearchStream(response: ReturnType<typeof manualSearchResponse>) {
  return `${JSON.stringify({ type: "done", response })}\n`;
}

const grabOutcome = {
  download: {
    id: "00000000-0000-4000-8000-0000000000d9",
    title: "Long.Show.S02.1080p.BluRay.x264",
    indexer: "Indexer One",
    download_url: "https://example.com/dl/long-show",
    media_item_id: SHOW,
    episode_id: null,
    library_path_id: null,
    download_client: "qbit",
    download_client_id: "hash-9",
    metadata: {},
    inserted_at: "2026-12-16T10:00:00Z",
    updated_at: "2026-12-16T10:00:00Z",
  },
  target: {
    media_item_id: SHOW,
    episode_id: null,
    season_number: null,
    season_pack: false,
    library_path_id: null,
    client_name: null,
    category: null,
  },
};

test("detail_manual_search_shows_results_context_and_grabs", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      "POST /api/v1/indexers/search/manual": {
        rawBody: manualSearchStream(manualSearchResponse()),
      },
      "POST /api/v1/indexers/grab": { status: 201, body: grabOutcome },
    }),
  );
  const { queryClient } = renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");

  fireEvent.click(document.getElementById("manual-search-button")!);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByRole("heading", { name: "Manual Search" })).toBeInTheDocument();
  expect(within(dialog).getByText("for Long Show")).toBeInTheDocument();
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === "/api/v1/indexers/search/manual")?.body,
    ).toEqual({
      query: "Long Show",
      media_item_id: SHOW,
    }),
  );

  expect(await within(dialog).findByText("Long.Show.S02.1080p.BluRay.x264")).toBeInTheDocument();
  expect(within(dialog).getByText("Searching for:")).toBeInTheDocument();
  expect(
    within(dialog).getByText("1/3 episodes on disk · mostly 1080p BluRay AVC"),
  ).toBeInTheDocument();
  expect(within(dialog).getByText(/Long\.Show\.S02\.1080p\.WEB-DL/)).toBeInTheDocument();
  expect(within(dialog).getByText("is already downloading.")).toBeInTheDocument();
  expect(
    within(dialog).getByText(
      "New grabs for this movie are blocked until it finishes or is removed.",
    ),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("Failed 3h ago")).toBeInTheDocument();
  expect(within(dialog).getByText("permission denied")).toBeInTheDocument();
  expect(within(dialog).getByText("daily grab limit reached (5/5)")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "87" }));
  expect(
    within(dialog).getByText("Outside profile limits: resolution too low"),
  ).toBeInTheDocument();

  // A release that failed before offers a retry in place of the plain download.
  fireEvent.click(within(dialog).getByRole("button", { name: "Failed — retry" }));
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === "/api/v1/indexers/grab")?.body,
    ).toMatchObject({
      media_item_id: SHOW,
      result: {
        download_url: "https://example.com/dl/long-show",
        title: "Long.Show.S02.1080p.BluRay.x264",
      },
    }),
  );
  // The 201 leaves the row grabbing until its background `download.grab_*` event.
  expect(await within(dialog).findByTitle("Grabbing…")).toBeDisabled();
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["downloads"] }));
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] }));
});

/** Stands in for the browser's EventSource; `emit` delivers one SSE message. */
class FakeEventSource {
  static last: FakeEventSource | null = null;
  listeners = new Map<string, ((e: MessageEvent) => void)[]>();
  constructor(public url: string) {
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  close() {}
  emit(topic: string, payload: unknown) {
    for (const fn of this.listeners.get(topic) ?? []) {
      fn(
        new MessageEvent(topic, {
          data: JSON.stringify({ topic, at: new Date().toISOString(), payload }),
        }),
      );
    }
  }
}

/** Opens the manual search, grabs its one row and waits for the 201. */
async function grabFromManualSearch(
  grab: Parameters<typeof stubApi>[0][string] = { status: 201, body: grabOutcome },
) {
  vi.stubGlobal("EventSource", FakeEventSource);
  const calls = stubApi(
    routes("admin", detail(), {
      "POST /api/v1/indexers/search/manual": {
        rawBody: manualSearchStream(manualSearchResponse()),
      },
      "POST /api/v1/indexers/grab": grab,
    }),
  );
  const { queryClient } = renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("manual-search-button")!);
  const dialog = await screen.findByRole("dialog");
  await within(dialog).findByText("Long.Show.S02.1080p.BluRay.x264");
  expect(within(dialog).getByText("Failed 3h ago")).toBeInTheDocument();
  const es = FakeEventSource.last!;
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");
  return { calls, dialog, es, invalidate };
}

const GRABBED_ID = grabOutcome.download.id;

test("manual_search_grab_completed_event_marks_the_row_grabbed", async () => {
  const { calls, dialog, es, invalidate } = await grabFromManualSearch();
  fireEvent.click(document.getElementById("manual-download-0")!);
  expect(await within(dialog).findByTitle("Grabbing…")).toBeDisabled();
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/indexers/grab")).toBe(true));
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] }));
  invalidate.mockClear();

  // Another page's grab has no row here.
  es.emit("download.grab_completed", { download_id: "00000000-0000-4000-8000-0000000000ff" });
  expect(within(dialog).getByTitle("Grabbing…")).toBeDisabled();

  es.emit("download.grab_completed", { download_id: GRABBED_ID });
  expect(await within(dialog).findByTitle("Grabbed")).toBeDisabled();
  expect(within(dialog).queryByTitle("Grabbing…")).toBeNull();
  // A live grab state hides the recorded prior attempt.
  expect(within(dialog).queryByText("Failed 3h ago")).toBeNull();
  expect(within(dialog).queryByText("permission denied")).toBeNull();
  // The topic refreshes the download queries, as every `download.*` topic.
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["downloads", "list"] }));
  expect(invalidate).toHaveBeenCalledWith({ queryKey: ["nav", "downloads-active"] });
  expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] });
});

test("manual_search_grab_failed_event_shows_the_reason_and_retries", async () => {
  const { calls, dialog, es, invalidate } = await grabFromManualSearch();
  fireEvent.click(document.getElementById("manual-download-0")!);
  expect(await within(dialog).findByTitle("Grabbing…")).toBeDisabled();
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/indexers/grab")).toBe(true));
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] }));
  invalidate.mockClear();

  es.emit("download.grab_failed", {
    download_id: GRABBED_ID,
    reason: "Download client error: connection refused",
  });
  const retry = await within(dialog).findByTitle(
    "Failed: Download client error: connection refused — click to retry",
  );
  expect(retry).toBeEnabled();
  expect(retry).toHaveTextContent("Failed — retry");
  expect(within(dialog).getByText("Download client error: connection refused")).toBeInTheDocument();
  expect(within(dialog).queryByText("permission denied")).toBeNull();
  expect(within(dialog).queryByText("Failed 3h ago")).toBeNull();
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["downloads", "list"] }));

  fireEvent.click(retry);
  await waitFor(() =>
    expect(calls.filter((c) => c.path === "/api/v1/indexers/grab")).toHaveLength(2),
  );
  expect(await within(dialog).findByTitle("Grabbing…")).toBeDisabled();
});

test("manual_search_grab_duplicate_event_marks_the_row_already_downloading", async () => {
  const { calls, dialog, es, invalidate } = await grabFromManualSearch();
  fireEvent.click(document.getElementById("manual-download-0")!);
  expect(await within(dialog).findByTitle("Grabbing…")).toBeDisabled();
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/indexers/grab")).toBe(true));
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] }));
  invalidate.mockClear();

  es.emit("download.grab_duplicate", { download_id: GRABBED_ID, reason: "duplicate_download" });
  const button = await within(dialog).findByTitle("Already downloading");
  expect(button).toBeDisabled();
  expect(button).toHaveTextContent("Already downloading");
  expect(within(dialog).queryByText("Failed 3h ago")).toBeNull();
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["downloads", "list"] }));
});

test("manual_search_grab_event_before_the_grab_response_still_marks_the_row", async () => {
  let body: ReadableStreamDefaultController<Uint8Array> | undefined;
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      body = controller;
    },
  });
  const { calls, dialog, es } = await grabFromManualSearch({
    status: 201,
    stream,
    contentType: "application/json",
  });
  fireEvent.click(document.getElementById("manual-download-0")!);
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/indexers/grab")).toBe(true));
  // The background task finished before the POST's answer was read.
  es.emit("download.grab_completed", { download_id: GRABBED_ID });
  body?.enqueue(new TextEncoder().encode(JSON.stringify(grabOutcome)));
  body?.close();
  expect(await within(dialog).findByTitle("Grabbed")).toBeDisabled();
});

test("detail_manual_search_modal_streams_indexer_states_and_rows_as_they_arrive", async () => {
  const encoder = new TextEncoder();
  let controller: ReadableStreamDefaultController<Uint8Array> | undefined;
  const stream = new ReadableStream<Uint8Array>({
    start(streamController) {
      controller = streamController;
    },
  });
  const send = (event: unknown) => {
    controller?.enqueue(encoder.encode(`${JSON.stringify(event)}\n`));
  };
  stubApi(
    routes("admin", detail(), {
      "POST /api/v1/indexers/search/manual": { stream },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("manual-search-button")!);
  const dialog = await screen.findByRole("dialog");

  const pending = (indexer: string, indexerId: string) => ({
    indexer,
    indexer_id: indexerId,
    status: "pending",
    result_count: 0,
    error: null,
    error_type: null,
    duration_ms: 0,
    paused: [],
    completed: 0,
    total: 2,
    results: [],
  });
  send({
    type: "start",
    query: "Long Show",
    total: 2,
    profile: true,
    cardigann: null,
    existing_files: null,
    blocking_downloads: [],
    indexers: [pending("Fast Indexer", "fast"), pending("Slow Indexer", "slow")],
  });
  expect(await within(dialog).findByText("0 results · 0/2 indexers")).toBeInTheDocument();
  expect(within(dialog).getAllByText("searching...")).toHaveLength(2);

  const fastRow = manualResult();
  send({
    type: "indexer_result",
    indexer: {
      indexer: "Fast Indexer",
      indexer_id: "fast",
      status: "ok",
      result_count: 1,
      error: null,
      error_type: null,
      duration_ms: 12,
      paused: [],
      completed: 1,
      total: 2,
      results: [fastRow],
    },
  });
  expect(await within(dialog).findByText("Long.Show.S02.1080p.BluRay.x264")).toBeInTheDocument();
  expect(within(dialog).getByText("1 result · 1/2 indexers")).toBeInTheDocument();
  expect(within(dialog).getByText("1 result · 12ms")).toBeInTheDocument();
  expect(document.getElementById("manual-search-loading-state")).toBeNull();

  const slowRow = manualResult({
    result: {
      ...fastRow.result,
      title: "Long.Show.S02.1080p.WEB-DL.x264",
      download_url: "https://example.com/dl/long-show-web",
    },
    stream_position: 1,
  });
  send({
    type: "indexer_result",
    indexer: {
      indexer: "Slow Indexer",
      indexer_id: "slow",
      status: "ok",
      result_count: 1,
      error: null,
      error_type: null,
      duration_ms: 250,
      paused: [],
      completed: 2,
      total: 2,
      results: [fastRow, slowRow],
    },
  });
  expect(await within(dialog).findByText("Long.Show.S02.1080p.WEB-DL.x264")).toBeInTheDocument();
  expect(within(dialog).getByText("2 results · 2/2 indexers")).toBeInTheDocument();
  expect(within(dialog).getByText("1 result · 250ms")).toBeInTheDocument();

  send({
    type: "done",
    response: manualSearchResponse({
      results: [fastRow, slowRow],
      indexer_errors: [],
      existing_files: null,
      blocking_downloads: [],
    }),
  });
  controller?.close();
  await waitFor(() => expect(document.getElementById("manual-search-loading-state")).toBeNull());
});

test("detail_manual_search_grab_is_hidden_for_readonly", async () => {
  stubApi(
    routes("readonly", detail(), {
      "POST /api/v1/indexers/search/manual": {
        rawBody: manualSearchStream(
          manualSearchResponse({ existing_files: null, blocking_downloads: [] }),
        ),
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("manual-search-button")!);
  const dialog = await screen.findByRole("dialog");
  expect(await within(dialog).findByText("Long.Show.S02.1080p.BluRay.x264")).toBeInTheDocument();
  expect(within(dialog).queryByRole("button", { name: "Download" })).toBeNull();
  expect(document.getElementById("manual-download-0")).toBeNull();
});

test("detail_season_and_episode_manual_search_send_their_context", async () => {
  const ep = episode(2, 3);
  const calls = stubApi(
    routes("admin", detail(), {
      "POST /api/v1/indexers/search/manual": (call: Call) => ({
        rawBody: manualSearchStream(
          manualSearchResponse({
            query: (call.body as { query?: string }).query ?? "",
            existing_files: null,
            blocking_downloads: [],
            results: [],
          }),
        ),
      }),
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });

  fireEvent.click(document.getElementById("season-2-manual-search")!);
  await waitFor(() =>
    expect(calls.filter((c) => c.path === "/api/v1/indexers/search/manual").at(-1)?.body).toEqual({
      query: "Long Show S02",
      media_item_id: SHOW,
      season_number: 2,
    }),
  );
  expect(await screen.findByText("for Long Show - Season 2")).toBeInTheDocument();
  fireEvent.click(document.getElementById("manual-search-close")!);

  fireEvent.click(document.getElementById(`episode-${ep.id}-manual-search`)!);
  await waitFor(() =>
    expect(calls.filter((c) => c.path === "/api/v1/indexers/search/manual").at(-1)?.body).toEqual({
      query: "Long Show S02E03",
      media_item_id: SHOW,
      episode_id: ep.id,
    }),
  );
  expect(await screen.findByText("for Episode")).toBeInTheDocument();
  expect(await screen.findByText("No Results Found")).toBeInTheDocument();
});

test("detail_movie_manual_search_uses_title_and_year", async () => {
  const movieId = "00000000-0000-4000-8000-00000000c001";
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "GET /api/v1/library/items": {
      body: {
        rows: [],
        total: 0,
        total_size: 0,
        letter_offsets: {},
        description_match_start: null,
      },
    },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    [`GET /api/v1/library/items/${movieId}`]: {
      body: detail({
        id: movieId,
        type: "movie",
        title: "The Matrix",
        original_title: null,
        year: 1999,
        seasons: [],
        files: [],
      }),
    },
    "POST /api/v1/indexers/search/manual": {
      rawBody: manualSearchStream(
        manualSearchResponse({
          query: "The Matrix 1999",
          results: [],
          existing_files: null,
          blocking_downloads: [],
        }),
      ),
    },
  } as Parameters<typeof stubApi>[0]);
  renderApp(`/movies/${movieId}`);
  await screen.findByRole("heading", { level: 1, name: "The Matrix" });
  fireEvent.click(document.getElementById("manual-search-button")!);
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/indexers/search/manual")?.body).toEqual({
      query: "The Matrix 1999",
      media_item_id: movieId,
    }),
  );
  expect(await screen.findByText("for The Matrix")).toBeInTheDocument();
});

/** The server says how a search of the show ended. */
function searchFinished(over: Record<string, unknown> = {}) {
  act(() =>
    FakeEventSource.last!.emit("indexers.item_search_finished", {
      media_item_id: SHOW,
      season_number: null,
      episode_id: null,
      indexers_searched: 1,
      results_found: 0,
      downloads_started: 0,
      error: null,
      ...over,
    }),
  );
}

test("auto_search_item_queues_and_flashes_conflict_and_failure", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const calls = stubApi(
    routes("admin", detail(), {
      [`POST /api/v1/library/items/${SHOW}/search`]: [
        { body: { queued: true, conflict: false, job_id: 1 } },
        { body: { queued: true, conflict: true, job_id: 1 } },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const button = document.getElementById("auto-search-button")!;
  expect(button).toHaveTextContent("Auto");
  fireEvent.click(button);
  expect(
    await screen.findByText("Searching for all missing episodes of Long Show..."),
  ).toBeInTheDocument();
  const first = calls.find(
    (c) => c.method === "POST" && c.path === `/api/v1/library/items/${SHOW}/search`,
  )!;
  expect(first.headers.get("x-mydia-csrf")).toBe("1");

  // Busy until the search reports back.
  expect(document.getElementById("auto-search-button")).toBeDisabled();
  searchFinished();
  await waitFor(() => expect(document.getElementById("auto-search-button")).toBeEnabled());
  fireEvent.click(document.getElementById("auto-search-button")!);
  expect(await screen.findByText("Already searching for these items")).toBeInTheDocument();
  searchFinished();
  await waitFor(() => expect(document.getElementById("auto-search-button")).toBeEnabled());
  fireEvent.click(document.getElementById("auto-search-button")!);
  expect(await screen.findByText("Could not queue the search")).toBeInTheDocument();
  expect(
    calls.filter((c) => c.method === "POST" && c.path === `/api/v1/library/items/${SHOW}/search`),
  ).toHaveLength(3);
});

test("auto_search_movie_uses_the_movie_message", async () => {
  const movieId = "00000000-0000-4000-8000-00000000c101";
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "GET /api/v1/library/items": {
      body: {
        rows: [],
        total: 0,
        total_size: 0,
        letter_offsets: {},
        description_match_start: null,
      },
    },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    [`GET /api/v1/library/items/${movieId}`]: {
      body: detail({
        id: movieId,
        type: "movie",
        title: "The Matrix",
        original_title: null,
        year: 1999,
        seasons: [],
        files: [],
      }),
    },
    [`POST /api/v1/library/items/${movieId}/search`]: {
      body: { queued: true, conflict: false, job_id: 1 },
    },
  } as Parameters<typeof stubApi>[0]);
  renderApp(`/movies/${movieId}`);
  await screen.findByRole("heading", { level: 1, name: "The Matrix" });
  fireEvent.click(document.getElementById("auto-search-button")!);
  expect(await screen.findByText("Searching indexers for The Matrix...")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/library/items/${movieId}/search`),
  ).toBe(true);
});

test("auto_search_season_and_episode_queue_and_flash", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const ep = episode(2, 3);
  const calls = stubApi(
    routes("admin", detail(), {
      [`POST /api/v1/library/items/${SHOW}/seasons/2/search`]: {
        body: { queued: true, conflict: false, job_id: 1 },
      },
      [`POST /api/v1/library/episodes/${ep.id}/search`]: [
        { body: { queued: true, conflict: false, job_id: 2 } },
        { body: { queued: true, conflict: true, job_id: 2 } },
      ],
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });

  const season = document.getElementById("season-2-auto-search")!;
  expect(season).toHaveAttribute("aria-label", "Auto search season");
  expect(season).toHaveTextContent("Auto");
  fireEvent.click(season);
  expect(
    await screen.findByText("Searching for season 2 (preferring season pack)..."),
  ).toBeInTheDocument();
  expect(
    calls.some(
      (c) => c.method === "POST" && c.path === `/api/v1/library/items/${SHOW}/seasons/2/search`,
    ),
  ).toBe(true);

  const row = screen.getByText("Episode 3").closest("li")!;
  const episodeButton = within(row).getByRole("button", { name: "Auto search" });
  expect(episodeButton).toHaveAttribute("id", `episode-${ep.id}-auto-search`);
  fireEvent.click(episodeButton);
  expect(await screen.findByText("Searching for S2E3...")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/library/episodes/${ep.id}/search`),
  ).toBe(true);

  searchFinished({ episode_id: ep.id });
  const again = () => within(row).getByRole("button", { name: "Auto search" });
  await waitFor(() => expect(again()).toBeEnabled());
  fireEvent.click(again());
  expect(await screen.findByText("Already searching for these items")).toBeInTheDocument();
});

test("auto_search_controls_hidden_for_guest", async () => {
  stubApi(routes("guest", detail()));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  expect(document.getElementById("auto-search-button")).toBeNull();
  expect(document.getElementById("fix-match-button")).toBeNull();
  expect(document.getElementById("season-2-auto-search")).toBeNull();
  expect(screen.queryByRole("button", { name: "Auto search" })).toBeNull();
});

test("fix_match_search_pick_and_confirm_adopts_and_flashes", async () => {
  const results = [
    {
      provider_id: "11",
      provider: "tmdb",
      media_type: "tv_show",
      title: "Long Show",
      year: 2020,
      poster_path: "/p.jpg",
    },
    {
      provider_id: "33",
      provider: "tmdb",
      media_type: "tv_show",
      title: "Other Show",
      year: 2021,
      poster_path: null,
    },
  ];
  const calls = stubApi(
    routes("admin", [detail(), detail({ title: "Other Show" })], {
      [`GET /api/v1/media/${SHOW}/fix-match`]: {
        body: { provider: "tmdb", current_provider_id: "11" },
      },
      [`POST /api/v1/media/${SHOW}/fix-match/search`]: {
        body: { provider: "tmdb", results },
      },
      [`POST /api/v1/media/${SHOW}/fix-match/adopt`]: {
        body: { id: SHOW, title: "Other Show", message: "Match changed to Other Show" },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("fix-match-button")!);
  const searchButton = await screen.findByRole("button", { name: "Search" });
  const dialog = screen.getByRole("dialog", { name: "Fix match" });
  expect(within(dialog).getByText("Search TMDB for the title this really is.")).toBeInTheDocument();
  expect(within(dialog).getByRole("button", { name: "TVDB" })).toBeInTheDocument();

  // The query starts at the stored (wrong) title; submit runs the search.
  expect(within(dialog).getByPlaceholderText("Title")).toHaveValue("Long Show");
  expect(within(dialog).getByPlaceholderText("Year")).toHaveValue("2020");
  fireEvent.click(searchButton);
  const current = await within(dialog).findByRole("button", { name: /Long Show/ });
  expect(current).toBeDisabled();
  expect(within(current).getByText("Current match")).toBeInTheDocument();
  expect(calls.find((c) => c.path.endsWith("/fix-match/search"))!.body).toEqual({
    query: "Long Show",
    year: "2020",
    provider: "tmdb",
  });

  // Picking another result asks for confirmation and warns about the rebuild.
  fireEvent.click(within(dialog).getByRole("button", { name: /Other Show/ }));
  expect(
    within(dialog).getByText("Change Long Show (2020) to Other Show (2021)?"),
  ).toBeInTheDocument();
  expect(
    within(dialog).getByText(/Episodes are rebuilt from TMDB\. Files go back to Import/),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Back" }));
  expect(await within(dialog).findByRole("button", { name: /Other Show/ })).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: /Other Show/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Confirm" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "POST" && c.path.endsWith("/fix-match/adopt"))).toBe(
      true,
    ),
  );
  expect(calls.find((c) => c.path.endsWith("/fix-match/adopt"))!.body).toEqual({
    provider_id: "33",
    provider: "tmdb",
    candidate_provider: "tmdb",
  });
  expect(await screen.findByText("Match changed to Other Show")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Fix match" })).toBeNull());
  await waitFor(() =>
    expect(
      calls.filter((c) => c.method === "GET" && c.path === `/api/v1/library/items/${SHOW}`).length,
    ).toBeGreaterThan(1),
  );
});

test("fix_match_provider_toggle_searches_the_other_provider", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      [`GET /api/v1/media/${SHOW}/fix-match`]: {
        body: { provider: "tmdb", current_provider_id: "11" },
      },
      [`POST /api/v1/media/${SHOW}/fix-match/search`]: {
        body: {
          provider: "tvdb",
          results: [
            {
              provider_id: "22",
              provider: "tvdb",
              media_type: "tv_show",
              title: "Other Show",
              year: 2021,
              poster_path: null,
            },
          ],
        },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("fix-match-button")!);
  const toggle = await screen.findByRole("button", { name: "TVDB" });
  const dialog = screen.getByRole("dialog", { name: "Fix match" });
  fireEvent.click(toggle);
  await waitFor(() =>
    expect(calls.some((c) => c.method === "POST" && c.path.endsWith("/fix-match/search"))).toBe(
      true,
    ),
  );
  // The toggle clears the old provider's results and re-searches immediately.
  expect(calls.find((c) => c.path.endsWith("/fix-match/search"))!.body).toEqual({
    query: "Long Show",
    year: "2020",
    provider: "tvdb",
  });
  expect(within(dialog).getByText("Search TVDB for the title this really is.")).toBeInTheDocument();
  expect(await within(dialog).findByRole("button", { name: /TVDB ID 22/ })).toBeInTheDocument();
});

test("fix_match_adopt_conflict_flashes_the_server_message", async () => {
  stubApi(
    routes("admin", detail(), {
      [`GET /api/v1/media/${SHOW}/fix-match`]: {
        body: { provider: "tmdb", current_provider_id: "11" },
      },
      [`POST /api/v1/media/${SHOW}/fix-match/search`]: {
        body: {
          provider: "tmdb",
          results: [
            {
              provider_id: "33",
              provider: "tmdb",
              media_type: "tv_show",
              title: "Other Show",
              year: 2021,
              poster_path: null,
            },
          ],
        },
      },
      [`POST /api/v1/media/${SHOW}/fix-match/adopt`]: {
        status: 409,
        body: {
          error:
            'Other Show is already in your library. Use "Not this show" on the files to move them there.',
        },
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("fix-match-button")!);
  const search = await screen.findByRole("button", { name: "Search" });
  const dialog = screen.getByRole("dialog", { name: "Fix match" });
  fireEvent.click(search);
  fireEvent.click(await within(dialog).findByRole("button", { name: /Other Show/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Confirm" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(
    'Other Show is already in your library. Use "Not this show" on the files to move them there.',
  );
  expect(screen.queryByRole("dialog", { name: "Fix match" })).toBeNull();
});

const movieDetail = (over: Record<string, unknown> = {}) =>
  detail({
    type: "movie",
    title: "Paper Harbor",
    category: "movie",
    seasons: [],
    quality_profile_name: "Any",
    quality_profile_id: "00000000-0000-4000-8000-00000000c001",
    search_start: { level: "released", eligible_on: "2030-02-03", available: false },
    files: [
      mediaFile("harbor-1080", {
        audio_tracks: [
          { label: "AAC 5.1", language: "eng", title: "AAC", commentary: false },
          { label: "AAC Stereo", language: "fra", title: "AAC", commentary: true },
        ],
      }),
      mediaFile("harbor-extra", { extra_kind: "trailer", extra_source: "filename" }),
    ],
    ...over,
  });

const options = {
  quality_profiles: [
    { id: "00000000-0000-4000-8000-00000000c001", name: "Any" },
    { id: "00000000-0000-4000-8000-00000000c002", name: "HD" },
  ],
  default_quality_profile: "HD",
  libraries: [
    { id: "00000000-0000-4000-8000-00000000c011", name: "Films" },
    { id: "00000000-0000-4000-8000-00000000c012", name: "More Films" },
  ],
  default_minimum_availability: "announced",
};

test("hero_column_shows_the_download_settings_and_saves_a_choice", async () => {
  const calls = stubApi(
    routes("admin", movieDetail(), {
      [`GET /api/v1/library/items/${SHOW}/options`]: { body: options },
      [`PATCH /api/v1/library/items/${SHOW}`]: { body: movieDetail() },
    }),
  );
  renderApp(`/movies/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Paper Harbor" });
  const row = (id: string) => document.getElementById(id)!;
  expect(row("quality-profile-row")).toHaveTextContent("Any");
  expect(row("download-audio-row")).toHaveTextContent("Server default (Original)");
  expect(row("availability-row")).toHaveTextContent("On Feb 03, 2030 · Released");
  expect(row("target-library-row")).toHaveTextContent("Shows library default");

  fireEvent.click(row("quality-profile-row"));
  const quality = await screen.findByRole("dialog", { name: "Quality Profile" });
  fireEvent.click(await within(quality).findByRole("button", { name: "Use default (HD)" }));
  expect(await screen.findByText("Quality profile updated")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PATCH")!.body).toEqual({ quality_profile_id: null });
  expect(screen.queryByRole("dialog", { name: "Quality Profile" })).toBeNull();

  // The library is a choice once there are two to choose from.
  await waitFor(() => expect(row("target-library-row").tagName).toBe("BUTTON"));
  fireEvent.click(row("target-library-row"));
  const library = await screen.findByRole("dialog", { name: "Download Library" });
  fireEvent.click(within(library).getByRole("button", { name: "More Films" }));
  expect(
    await screen.findByText("Future downloads will go to the selected library"),
  ).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "PATCH")[1]!.body).toEqual({
    library_path_id: options.libraries[1]!.id,
  });
});

test("favorite_and_collection_buttons_call_the_api", async () => {
  const collection = (id: string, over: Record<string, unknown>) => ({
    id,
    name: "Rainy Days",
    type: "manual",
    is_system: false,
    owned: true,
    ...over,
  });
  const favorites = collection("00000000-0000-4000-8000-00000000c021", {
    name: "Favorites",
    is_system: true,
  });
  const rainy = collection("00000000-0000-4000-8000-00000000c022", {});
  const calls = stubApi(
    routes("readonly", movieDetail(), {
      "GET /api/v1/collections": { body: [favorites, rainy] },
      [`GET /api/v1/collections/for-item/${SHOW}`]: [{ body: [] }, { body: [favorites] }],
      [`POST /api/v1/collections/favorites/${SHOW}/toggle`]: { body: { favorite: true } },
      [`POST /api/v1/collections/${rainy.id}/items`]: { body: { added: 1 } },
    }),
  );
  renderApp(`/movies/${SHOW}`);
  fireEvent.click(await screen.findByRole("button", { name: "Add to Favorites" }));
  expect(await screen.findByText("Added to Favorites")).toBeInTheDocument();
  expect(await screen.findByRole("button", { name: "Remove from Favorites" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  fireEvent.click(document.getElementById("collection-button")!);
  const dialog = await screen.findByRole("dialog", { name: "Add to Collection" });
  fireEvent.click(await within(dialog).findByRole("button", { name: "Rainy Days" }));
  expect(await screen.findByText("Added to Rainy Days")).toBeInTheDocument();
  expect(calls.find((c) => c.path.endsWith("/items"))!.body).toEqual({ media_item_ids: [SHOW] });
});

test("history_rail_folds_after_five_events_and_media_files_fold_extras", async () => {
  const event = (n: number, over: Record<string, unknown> = {}) => ({
    id: `00000000-0000-4000-8000-0000000e${String(n).padStart(4, "0")}`,
    category: "media",
    type: "media_item.added",
    actor_type: "system",
    actor_id: null,
    actor_label: "System",
    resource_type: "media_item",
    resource_id: SHOW,
    severity: "info",
    metadata: { title: `Event ${n}` },
    inserted_at: "2026-01-01T00:00:00Z",
    ...over,
  });
  stubApi(
    routes("admin", movieDetail(), {
      "GET /api/v1/system/activity": {
        body: {
          categories: ["all"],
          has_more: false,
          items: [
            event(0, {
              type: "media_item.updated",
              metadata: { title: "Hidden", reason: "Metadata enriched" },
            }),
            ...Array.from({ length: 7 }, (_, i) => event(i + 1)),
          ],
        },
      },
    }),
  );
  renderApp(`/movies/${SHOW}`);
  const rail = await waitFor(() => {
    const node = document.getElementById("timeline-section");
    expect(node).not.toBeNull();
    return node!;
  });
  expect(within(rail).getByText("Event 5")).toBeInTheDocument();
  expect(within(rail).queryByText("Event 6")).toBeNull();
  expect(within(rail).queryByText(/Hidden/)).toBeNull();
  fireEvent.click(within(rail).getByRole("button", { name: "Show 2 more" }));
  expect(within(rail).getByText("Event 7")).toBeInTheDocument();

  const files = document.getElementById("media-files-section")!;
  expect(within(files).getByText("Extras (1)")).toBeInTheDocument();
  expect(within(files).getByText("detected by filename")).toBeInTheDocument();
  expect(within(files).getByText("commentary")).toBeInTheDocument();
});
