import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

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
    episode(number, count - i, number === 2 && i === 0 ? { status: "upcoming", air_date: "2999-01-01" } : {}),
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
  seasons: [season(2, 3), season(1, 120)],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  ...over,
});

function routes(role: "admin" | "readonly", item: unknown | unknown[], extra = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    ["GET /api/v1/library/items/" + SHOW]: Array.isArray(item) ? item.map((body) => ({ body })) : { body: item },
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
  expect(screen.getByRole("link", { name: "TMDB" })).toHaveAttribute("href", "https://www.themoviedb.org/tv/11");
  expect(screen.getByRole("link", { name: "TVDB" })).toHaveAttribute("href", "https://thetvdb.com/?tab=series&id=22");
  expect(screen.getByRole("link", { name: "IMDb" })).toHaveAttribute("href", "https://www.imdb.com/title/tt33/");

  const headers = screen.getAllByRole("button", { name: /^S\d/ });
  expect(headers.map((h) => within(h).getByText(/^S\d$/).textContent)).toEqual(["S2", "S1"]);
  // The highest season is open, the other is closed.
  expect(headers[0]).toHaveAttribute("aria-expanded", "true");
  expect(headers[1]).toHaveAttribute("aria-expanded", "false");
  expect(screen.getByText("Episode 3")).toBeInTheDocument();
  expect(screen.queryByText("Episode 120")).not.toBeInTheDocument();

  fireEvent.click(headers[1]!);
  const chunks = await screen.findAllByRole("button", { name: /^Episodes \d+-\d+/ });
  expect(chunks.map((c) => c.textContent)).toEqual(["Episodes 101-12020", "Episodes 51-10050", "Episodes 1-5050"]);
  // Only the newest chunk starts open.
  expect(screen.getByText("Episode 120")).toBeInTheDocument();
  expect(screen.queryByText("Episode 100")).not.toBeInTheDocument();
  fireEvent.click(chunks[1]!);
  expect(await screen.findByText("Episode 100")).toBeInTheDocument();
});

test("monitor_toggle_calls_api_and_updates", async () => {
  const calls = stubApi(
    routes("admin", [detail(), detail({ monitored: false })], {
      ["PATCH /api/v1/library/items/" + SHOW]: { body: detail({ monitored: false }) },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  const toggle = document.querySelector<HTMLElement>("#media-monitor-toggle")!;
  expect(toggle).toHaveAttribute("aria-pressed", "true");
  expect(toggle).toHaveTextContent("Monitored");
  fireEvent.click(toggle);
  await waitFor(() => expect(document.querySelector("#media-monitor-toggle")).toHaveAttribute("aria-pressed", "false"));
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
  fireEvent.click(within(row).getByRole("button", { name: "Unmonitor" }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH" && c.path.endsWith(ep.id))).toBe(true));
  expect(calls.find((c) => c.path.endsWith(ep.id))!.body).toEqual({ monitored: false });

  fireEvent.click(screen.getAllByRole("button", { name: "Unmonitor season" })[0]!);
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/seasons/2/monitoring"))).toBe(true));
  expect(calls.find((c) => c.path.endsWith("/seasons/2/monitoring"))!.body).toEqual({ monitored: false });

  fireEvent.click(screen.getByRole("button", { name: /All Episodes/ }));
  fireEvent.click(await screen.findByRole("menuitem", { name: /Future Episodes/ }));
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/episode-monitoring"))).toBe(true));
  expect(calls.find((c) => c.path.endsWith("/episode-monitoring"))!.body).toEqual({ preset: "future" });
});

test("edit_controls_hidden_for_readonly", async () => {
  stubApi(routes("readonly", detail()));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  expect(document.querySelector("#media-monitor-toggle")).toBeNull();
  expect(screen.queryByRole("button", { name: /Unmonitor/ })).toBeNull();
  expect(screen.queryByRole("button", { name: "Click to change category" })).toBeNull();
  expect(screen.queryByRole("checkbox", { name: "New seasons" })).toBeNull();
  expect(screen.queryByRole("button", { name: /All Episodes/ })).toBeNull();
  // The category is still shown.
  const main = await screen.findByRole("main");
  expect(within(main).getByText("TV")).toBeInTheDocument();
});

test("missing_item_renders_not_found", async () => {
  stubApi(routes("admin", {}, { ["GET /api/v1/library/items/" + SHOW]: { status: 404, body: { error: "Media item not found" } } }));
  renderApp(`/media/${SHOW}`);
  expect(await screen.findByRole("heading", { name: "Page not found" })).toBeInTheDocument();
});

test("category_editor_sets_and_resets", async () => {
  const calls = stubApi(
    routes("admin", detail({ category: "anime_series", category_override: true }), {
      ["PATCH /api/v1/library/items/" + SHOW]: { body: detail() },
      [`POST /api/v1/library/items/${SHOW}/category/reset`]: { body: detail() },
    }),
  );
  renderApp(`/media/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
  const dialog = await screen.findByRole("dialog", { name: "Change Category" });
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Select Category" }), { target: { value: "cartoon_series" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Category" }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
  expect(calls.find((c) => c.method === "PATCH")!.body).toEqual({ category: "cartoon_series", category_override: true });
  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
  fireEvent.click(await within(await screen.findByRole("dialog")).findByRole("button", { name: "Reset to Auto" }));
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/category/reset"))).toBe(true));
});

test("failed_edit_shows_elixir_message_and_can_be_dismissed", async () => {
  stubApi(routes("admin", detail(), { ["PATCH /api/v1/library/items/" + SHOW]: { status: 500, body: { error: "x" } } }));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.querySelector("#media-monitor-toggle")!);
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to update monitoring");
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  expect(screen.queryByRole("alert")).toBeNull();
});

test("lock_category_checkbox_starts_from_the_current_override", async () => {
  stubApi(routes("admin", detail({ category_override: true })));
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
  expect(screen.getByRole("checkbox", { name: /Lock category/ })).toBeChecked();
  expect((screen.getByLabelText("Select Category") as HTMLSelectElement).value).toBe("tv_show");
});

test("category_edits_flash_success_and_failure_and_reset_reports_the_category", async () => {
  const calls = stubApi(
    routes("admin", detail({ category_override: true }), {
      [`PATCH /api/v1/library/items/${SHOW}`]: { body: detail({ category: "anime_series", category_override: true }) },
      [`POST /api/v1/library/items/${SHOW}/category/reset`]: { body: detail({ category: "tv_show", category_override: false }) },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Lock category/ }));
  fireEvent.change(screen.getByLabelText("Select Category"), { target: { value: "anime_series" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Category" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ category: "anime_series", category_override: false }),
  );
  expect(await screen.findByText("Category updated successfully")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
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
  fireEvent.click(screen.getByRole("button", { name: "Click to change category" }));
  fireEvent.change(screen.getByLabelText("Select Category"), { target: { value: "tv_show" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Category" }));
  expect(await screen.findByText("Failed to update category")).toBeInTheDocument();

  fireEvent.click(document.querySelector<HTMLElement>("#media-monitor-toggle")!);
  expect(await screen.findByText("Monitoring disabled")).toBeInTheDocument();
});
