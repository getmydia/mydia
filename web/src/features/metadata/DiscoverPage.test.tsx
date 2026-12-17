import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";
import { discoverSearch } from "./discoverParams";

afterEach(() => vi.unstubAllGlobals());

type Routes = Parameters<typeof stubApi>[0];

function item(id: number, title: string, extra: Record<string, unknown> = {}) {
  return {
    provider: "tmdb",
    provider_id: String(id),
    id,
    media_type: "movie",
    title,
    year: 1999,
    poster_path: `/p${id}.jpg`,
    vote_average: 7.94,
    genre_ids: [],
    origin_country: [],
    library_item_id: null,
    ignored: false,
    ...extra,
  };
}

function page(results: unknown[], extra: Record<string, unknown> = {}) {
  return {
    body: { category: "trending", media_type: "movie", results, page: 1, total_pages: 1, restricted: false, ...extra },
  };
}

function base(extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/metadata/ignores": { body: [] },
    "GET /api/v1/metadata/genres": { body: [{ id: 28, name: "Action" }, { id: 12, name: "Adventure" }] },
    ...extra,
  };
}

const card = (name: string) => screen.getByRole("listitem", { name });
const discoverCalls = (calls: { path: string }[]) =>
  calls.filter((c) => c.path.startsWith("/api/v1/metadata/discover")).map((c) => c.path);

test("discover_shows_trending_with_library_status", async () => {
  const owned = "00000000-0000-4000-8000-0000000000a1";
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": page(
        [item(603, "The Matrix", { library_item_id: owned }), item(27205, "Inception")],
        { total_pages: 2 },
      ),
    }),
  );
  renderApp("/discover");
  expect(await screen.findByRole("heading", { level: 1, name: "Discover" })).toBeInTheDocument();
  expect(screen.getByText("Find new movies to add to your library")).toBeInTheDocument();
  await screen.findByRole("listitem", { name: "The Matrix" });

  const matrix = card("The Matrix");
  expect(within(matrix).getByText("★ 7.9")).toBeInTheDocument();
  expect(within(matrix).getByRole("link", { name: "Go to Movie" })).toHaveAttribute("href", `/movies/${owned}`);
  // An owned title cannot be ignored.
  expect(within(matrix).queryByRole("button", { name: "Ignore" })).not.toBeInTheDocument();
  expect(within(card("Inception")).getByRole("button", { name: "Ignore" })).toBeInTheDocument();
  expect(within(card("Inception")).getByRole("img")).toHaveAttribute("src", "https://image.tmdb.org/t/p/w500/p27205.jpg");
  expect(screen.getByRole("tab", { name: "Trending" })).toHaveAttribute("aria-selected", "true");
  expect(discoverCalls(calls)).toEqual(["/api/v1/metadata/discover?type=movie&page=1"]);

  // Hide in library drops owned titles.
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  expect(screen.queryByRole("listitem", { name: "The Matrix" })).not.toBeInTheDocument();

  // More pages load on demand.
  fireEvent.click(screen.getByRole("button", { name: "Load more" }));
  await waitFor(() => expect(discoverCalls(calls).at(-1)).toBe("/api/v1/metadata/discover?type=movie&page=2"));
});

test("discover_tabs_filters_and_search_drive_the_url", async () => {
  const calls = stubApi(base({ "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]) }));
  const { router } = renderApp("/discover");
  await screen.findByRole("listitem", { name: "The Matrix" });

  fireEvent.click(screen.getByRole("button", { name: "TV Shows" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show" }));
  expect(screen.getByText("Find new TV shows to add to your library")).toBeInTheDocument();
  expect(screen.getByRole("tab", { name: "On The Air" })).toBeInTheDocument();
  expect(screen.queryByRole("tab", { name: "Upcoming" })).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("tab", { name: "Airing Today" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show", category: "airing_today" }));
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe("/api/v1/metadata/discover?type=tv_show&category=airing_today&page=1"),
  );

  fireEvent.click(screen.getByRole("tab", { name: "Custom" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show", category: "discover" }));
  const genre = await screen.findByRole("combobox", { name: "All Genres" });
  await within(genre).findByRole("option", { name: "Action" });
  fireEvent.change(genre, { target: { value: "28" } });
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", category: "discover", genre: 28 }),
  );
  fireEvent.change(screen.getByRole("combobox", { name: "Most Popular" }), { target: { value: "first_air_date.asc" } });
  fireEvent.change(screen.getByRole("combobox", { name: "Any Rating" }), { target: { value: "7" } });
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=tv_show&category=discover&page=1&genre=28&rating=7&sort=first_air_date.asc",
    ),
  );

  fireEvent.change(screen.getByRole("textbox", { name: "Search for a show to add" }), { target: { value: " breaking " } });
  fireEvent.click(screen.getByRole("button", { name: "Search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show", q: "breaking" }));
  expect(await screen.findByText('Results for "breaking"')).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show" }));
});

test("discover_ignores_and_unignores_titles", async () => {
  let ignored: { media_type: string; ref: string }[] = [];
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/ignores": () => ({ body: ignored }),
      "POST /api/v1/metadata/ignores": (call) => {
        ignored = [call.body as { media_type: string; ref: string }];
        return { status: 204 };
      },
      "DELETE /api/v1/metadata/ignores/movie/tmdb%3A27205": () => {
        ignored = [];
        return { status: 204 };
      },
      "GET /api/v1/metadata/discover": () =>
        page([item(603, "The Matrix"), item(27205, "Inception", { ignored: ignored.length > 0 })]),
    }),
  );
  renderApp("/discover");
  await screen.findByRole("listitem", { name: "Inception" });
  fireEvent.click(within(card("Inception")).getByRole("button", { name: "Ignore" }));
  expect(await screen.findByText("Ignored Inception")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({ media_type: "movie", ref: "tmdb:27205" });
  // Browsing hides ignored titles unless "Show ignored" is on.
  await waitFor(() => expect(screen.queryByRole("listitem", { name: "Inception" })).not.toBeInTheDocument());
  fireEvent.click(await screen.findByRole("checkbox", { name: "Show ignored (1)" }));
  const inception = await screen.findByRole("listitem", { name: "Inception" });
  expect(within(inception).getByText("Ignored")).toBeInTheDocument();
  fireEvent.click(within(inception).getByRole("button", { name: "Unignore" }));
  await waitFor(() => expect(calls.some((c) => c.method === "DELETE")).toBe(true));
  await waitFor(() =>
    expect(within(card("Inception")).getByRole("button", { name: "Ignore" })).toBeInTheDocument(),
  );
});

test("discover_empty_error_and_restricted_states", async () => {
  stubApi(base({ "GET /api/v1/metadata/discover": [page([], { restricted: true }), { status: 503, body: {} }, page([])] }));
  const { router } = renderApp("/discover");
  expect(await screen.findByText("Nothing here is available for your account.")).toBeInTheDocument();
  await router.navigate({ to: "/discover", search: { category: "popular" } as never });
  expect(await screen.findByText("Unable to load results")).toBeInTheDocument();
  await router.navigate({ to: "/discover", search: { category: "upcoming" } as never });
  expect(await screen.findByText("No results found")).toBeInTheDocument();
});

test("discover_search_params_fall_back_to_defaults", () => {
  expect(discoverSearch({})).toEqual({});
  expect(discoverSearch({ type: "person", category: "on_the_air", sort: "first_air_date.desc" })).toEqual({});
  expect(
    discoverSearch({
      type: "tv_show",
      category: "on_the_air",
      genre: " 28, ,12 ",
      year_from: "2010",
      year_to: 1999,
      rating: "11",
      sort: "first_air_date.desc",
      q: "  ",
    }),
  ).toEqual({
    type: "tv_show",
    category: "on_the_air",
    genre: "28,12",
    year_from: 1999,
    year_to: 2010,
    sort: "first_air_date.desc",
  });
  expect(discoverSearch({ category: "trending", sort: "popularity.desc", year_from: "1899", rating: "6.5" })).toEqual({
    rating: 6.5,
  });
});

test("discover_grid_density_and_saved_filters", async () => {
  window.localStorage.clear();
  const baseUser = user("user");
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": {
        body: {
          ...baseUser,
          preferences: {
            ...baseUser.preferences,
            discover_hide_owned: true,
            discover_show_ignored: true,
          },
        },
      },
      "GET /api/v1/metadata/discover": page([
        item(603, "The Matrix", { library_item_id: "00000000-0000-4000-8000-0000000000a1" }),
        item(27205, "Inception", { ignored: true }),
      ]),
      "GET /api/v1/metadata/ignores": { body: [{ media_type: "movie", ref: "tmdb:27205" }] },
      "PATCH /api/v1/accounts/me/preferences": (call) => ({ body: call.body as object }),
    }),
  );
  renderApp("/discover");
  await screen.findByRole("listitem", { name: "Inception" });
  expect(screen.queryByRole("listitem", { name: "The Matrix" })).not.toBeInTheDocument();
  const list = screen.getByRole("list", { name: "Discover" });
  expect(list.className).toContain("sm:grid-cols-3");
  fireEvent.click(screen.getByRole("radio", { name: "Dense" }));
  await waitFor(() => expect(list.className).toContain("sm:grid-cols-6"));
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ discover_hide_owned: false }),
  );
  expect(await screen.findByRole("listitem", { name: "The Matrix" })).toBeInTheDocument();
  window.localStorage.clear();
});
