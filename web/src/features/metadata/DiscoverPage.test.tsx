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

/** A card is the `.card` around its title heading. */
const card = (name: string) => screen.getByRole("heading", { level: 3, name }).closest(".card") as HTMLElement;
const hasCard = (name: string) => screen.queryByRole("heading", { level: 3, name }) !== null;
const discoverCalls = (calls: { path: string }[]) =>
  calls.filter((c) => c.path.startsWith("/api/v1/metadata/discover")).map((c) => c.path);

/** An IntersectionObserver that reports every observed element as visible, once it is observed. */
function stubVisibleObserver() {
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(private cb: (entries: { isIntersecting: boolean }[]) => void) {}
      observe() {
        queueMicrotask(() => this.cb([{ isIntersecting: true }]));
      }
      disconnect() {}
    },
  );
}

test("discover_shows_trending_with_library_status", async () => {
  const owned = "00000000-0000-4000-8000-0000000000a1";
  stubVisibleObserver();
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": [
        page([item(603, "The Matrix", { library_item_id: owned }), item(27205, "Inception")], { total_pages: 2 }),
        page([item(155, "The Dark Knight")], { page: 2, total_pages: 2 }),
      ],
    }),
  );
  renderApp("/discover");
  expect(await screen.findByRole("heading", { level: 1, name: "Discover" })).toBeInTheDocument();
  expect(screen.getByText("Find new movies to add to your library")).toBeInTheDocument();
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  expect(document.title).toBe("Discover · Mydia");

  const matrix = card("The Matrix");
  expect(within(matrix).getByText("7.9")).toBeInTheDocument();
  expect(within(matrix).getByRole("link", { name: "Go to Movie" })).toHaveAttribute("href", `/movies/${owned}`);
  // An owned title cannot be ignored.
  expect(within(matrix).queryByRole("button", { name: "Ignore" })).not.toBeInTheDocument();
  expect(within(card("Inception")).getByRole("button", { name: "Ignore" })).toBeInTheDocument();
  expect(within(card("Inception")).getByRole("img")).toHaveAttribute("src", "https://image.tmdb.org/t/p/w500/p27205.jpg");
  expect(screen.getByRole("tab", { name: "Trending" })).toHaveAttribute("aria-selected", "true");

  // Hide in library drops owned titles.
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  expect(hasCard("The Matrix")).toBe(false);

  // The sentinel pages in the next one.
  await screen.findByRole("heading", { level: 3, name: "The Dark Knight" });
  expect(discoverCalls(calls)).toEqual([
    "/api/v1/metadata/discover?type=movie&page=1",
    "/api/v1/metadata/discover?type=movie&page=2",
  ]);
});

test("discover_loading_shows_the_card_skeleton", async () => {
  stubApi(base({ "GET /api/v1/metadata/discover": () => new Promise(() => {}) as never }));
  renderApp("/discover");
  const skeleton = await screen.findByRole("status", { name: "Loading titles" });
  expect(skeleton.children).toHaveLength(20);
  expect(skeleton.id).toBe("discover-grid-skeleton");
});

test("discover_controls_match_the_elixir_markup", async () => {
  window.localStorage.clear();
  stubApi(base({ "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]) }));
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  const types = screen.getByRole("group", { name: "Media type" });
  expect(within(types).getAllByRole("button").map((b) => b.textContent)).toEqual(["Movies", "TV Shows", "People"]);
  expect(within(types).getByRole("button", { name: "Movies" })).toHaveAttribute("aria-pressed", "true");
  const density = screen.getByRole("group", { name: "Grid density" });
  expect(within(density).getByRole("button", { name: "Comfortable" })).toHaveAttribute("aria-pressed", "true");
  expect(screen.getByRole("button", { name: "Your country" })).toBeInTheDocument();
  // The filters exist only on Custom; the year selects are the only labelled ones.
  expect(document.getElementById("discover-filter-form")).toBeNull();
  fireEvent.click(screen.getByRole("tab", { name: "Custom" }));
  await screen.findByRole("combobox", { name: "From year" });
  expect(screen.getByRole("combobox", { name: "To year" })).toBeInTheDocument();
  expect(document.querySelectorAll("#discover-filter-form select")).toHaveLength(6);
});

test("discover_tabs_filters_and_search_drive_the_url", async () => {
  const calls = stubApi(base({ "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]) }));
  const { router } = renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });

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
  const genre = document.querySelector<HTMLSelectElement>("#discover-filter-form select[name=genre]")!;
  await within(genre).findByRole("option", { name: "Action" });
  fireEvent.change(genre, { target: { value: "28" } });
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", category: "discover", genre: 28 }),
  );
  fireEvent.change(document.querySelector("#discover-filter-form select[name=sort]")!, {
    target: { value: "first_air_date.asc" },
  });
  fireEvent.change(document.querySelector("#discover-filter-form select[name=rating]")!, { target: { value: "7" } });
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

test("discover_people_search_and_paging", async () => {
  stubVisibleObserver();
  const person = (id: number, name: string, extra: Record<string, unknown> = {}) => ({
    tmdb_id: id,
    name,
    profile_path: null,
    known_for_department: "Acting",
    known_for: [],
    ...extra,
  });
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/people": [
        { body: { page: 1, total_pages: 2, results: [person(6384, "Keanu Reeves", { known_for: ["The Matrix", "John Wick"] })] } },
        { body: { page: 2, total_pages: 2, results: [person(6384, "Keanu Reeves"), person(1, "Carrie-Anne Moss")] } },
      ],
    }),
  );
  const { router } = renderApp("/discover");
  await screen.findByRole("button", { name: "Movies" });
  fireEvent.click(screen.getByRole("button", { name: "People" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "person" }));
  expect(screen.getByText("Find people and the titles they appear in")).toBeInTheDocument();
  expect(await screen.findByText("Keanu Reeves")).toBeInTheDocument();
  expect(screen.getByText("The Matrix, John Wick")).toBeInTheDocument();
  // The second page repeats Keanu, who is dropped; Acting is shown for someone known for nothing.
  expect(await screen.findByText("Carrie-Anne Moss")).toBeInTheDocument();
  expect(screen.getAllByText("Keanu Reeves")).toHaveLength(1);
  expect(screen.getByText("Acting")).toBeInTheDocument();
  expect(calls.filter((c) => c.path.startsWith("/api/v1/metadata/people")).map((c) => c.path)).toEqual([
    "/api/v1/metadata/people?page=1",
    "/api/v1/metadata/people?page=2",
  ]);
  // No title controls on People.
  expect(screen.queryByRole("tab")).not.toBeInTheDocument();
  expect(screen.queryByRole("checkbox", { name: "Hide in library" })).not.toBeInTheDocument();
  expect(screen.queryByRole("group", { name: "Grid density" })).not.toBeInTheDocument();

  fireEvent.change(screen.getByRole("textbox", { name: "Search people" }), { target: { value: "keanu" } });
  fireEvent.click(screen.getByRole("button", { name: "Search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "person", q: "keanu" }));
  fireEvent.click(await screen.findByRole("button", { name: "Clear search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "person" }));
});

test("discover_people_error_offers_a_retry", async () => {
  stubApi(
    base({
      "GET /api/v1/metadata/people": [
        { status: 503, body: {} },
        { body: { page: 1, total_pages: 1, results: [] } },
      ],
    }),
  );
  renderApp("/discover?type=person");
  expect(await screen.findByText("Could not load people. The metadata service may be unavailable.")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(await screen.findByText("No people found")).toBeInTheDocument();
});

test("discover_country_tab_rows_see_all_and_settings", async () => {
  const baseUser = user("user");
  let prefs: Record<string, unknown> = {
    ...baseUser.preferences,
    discover_home_country: "CA",
    discover_streaming_services: [{ id: 8, name: "Netflix" }],
  };
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": () => ({ body: { ...baseUser, preferences: prefs } }),
      "PATCH /api/v1/accounts/me/preferences": (call) => {
        prefs = { ...prefs, ...(call.body as object) };
        return { body: prefs };
      },
      "GET /api/v1/metadata/regional/services": {
        body: [
          { id: 8, name: "Netflix", logo_path: null, display_priority: 1 },
          { id: 337, name: "Disney Plus", logo_path: null, display_priority: 2 },
        ],
      },
      "GET /api/v1/metadata/discover": (call) =>
        call.path.includes("source=in_cinemas")
          ? page([item(603, "The Matrix")], { category: "home" })
          : call.path.includes("source=coming_soon")
            ? { status: 503, body: {} }
            : page([], { category: "home" }),
    }),
  );
  const { router } = renderApp("/discover?category=home");
  // The home tab carries the flag and country; its landing page is a row per source.
  expect(await screen.findByRole("tab", { name: /Canada/ })).toHaveAttribute("aria-selected", "true");
  const cinemas = await screen.findByRole("heading", { level: 2, name: "In cinemas" });
  expect(cinemas).toBeInTheDocument();
  expect(screen.getByRole("heading", { level: 2, name: "Latest on Netflix" })).toBeInTheDocument();
  await within(document.getElementById("discover-row-in_cinemas")!).findByRole("heading", { level: 3, name: "The Matrix" });
  expect(await screen.findByText("Could not load this row.")).toBeInTheDocument();
  expect(await screen.findByText("Nothing here right now.")).toBeInTheDocument();
  expect(screen.queryByText("Pick your streaming services")).not.toBeInTheDocument();
  const rowCalls = discoverCalls(calls);
  expect(rowCalls).toContain("/api/v1/metadata/discover?type=movie&category=home&source=in_cinemas&country=CA");

  // See all opens the source's grid with its filters.
  fireEvent.click(document.getElementById("discover-row-in_cinemas-see-all")!);
  await waitFor(() => expect(router.state.location.search).toEqual({ category: "home", source: "in_cinemas" }));
  expect(await screen.findByRole("heading", { level: 2, name: "In cinemas" })).toHaveAttribute("id", "discover-see-all-title");
  expect(document.getElementById("discover-filter-form")).not.toBeNull();
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=movie&category=home&page=1&country=CA&source=in_cinemas",
    ),
  );

  // The settings dialog saves a new country and services, and lands on the tab.
  fireEvent.click(screen.getByRole("button", { name: "Your country" }));
  const dialog = await screen.findByRole("dialog", { name: "Your country" });
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Country" }), { target: { value: "US" } });
  const disney = await within(dialog).findByRole("checkbox", { name: "Disney Plus" });
  expect(within(dialog).getByRole("checkbox", { name: "Netflix" })).toBeChecked();
  fireEvent.click(disney);
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({
      discover_home_country: "US",
      discover_streaming_services: [
        { id: 8, name: "Netflix" },
        { id: 337, name: "Disney Plus" },
      ],
    }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Your country" })).not.toBeInTheDocument());
  await waitFor(() => expect(router.state.location.search).toEqual({ category: "home" }));
  expect(await screen.findByRole("tab", { name: /United States/ })).toBeInTheDocument();

  // Remove clears them and leaves the tab.
  fireEvent.click(screen.getByRole("button", { name: "Your country" }));
  fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
  await waitFor(() =>
    expect(calls.filter((c) => c.method === "PATCH").at(-1)?.body).toEqual({
      discover_home_country: null,
      discover_streaming_services: [],
    }),
  );
  await waitFor(() => expect(router.state.location.search).toEqual({}));
});

test("discover_country_tab_prompts_for_streaming_services", async () => {
  const baseUser = user("user");
  stubApi(
    base({
      "GET /api/v1/accounts/me": {
        body: { ...baseUser, preferences: { ...baseUser.preferences, discover_home_country: "CA" } },
      },
      "GET /api/v1/metadata/discover": page([], { category: "home" }),
    }),
  );
  renderApp("/discover?category=home");
  expect(await screen.findByText("Pick your streaming services")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Pick services" }));
  expect(await screen.findByRole("dialog", { name: "Your country" })).toBeInTheDocument();
});

test("discover_home_link_without_a_country_is_trending", async () => {
  stubApi(base({ "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]) }));
  renderApp("/discover?category=home");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  expect(screen.getByRole("tab", { name: "Trending" })).toHaveAttribute("aria-selected", "true");
  expect(document.getElementById("discover-home-tab")).toBeNull();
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
  await screen.findByRole("heading", { level: 3, name: "Inception" });
  fireEvent.click(within(card("Inception")).getByRole("button", { name: "Ignore" }));
  expect(await screen.findByText("Ignored Inception")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({ media_type: "movie", ref: "tmdb:27205" });
  // Browsing hides ignored titles unless "Show ignored" is on.
  await waitFor(() => expect(hasCard("Inception")).toBe(false));
  fireEvent.click(await screen.findByRole("checkbox", { name: "Show ignored (1)" }));
  await screen.findByRole("heading", { level: 3, name: "Inception" });
  const inception = card("Inception");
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
  // People keeps its query and nothing else.
  expect(discoverSearch({ type: "person", q: " keanu ", category: "on_the_air", sort: "first_air_date.desc" })).toEqual({
    type: "person",
    q: "keanu",
  });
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
  // A country source keeps its own default sort, so popularity is explicit there.
  expect(discoverSearch({ category: "home", source: "coming_soon", sort: "popularity.desc" })).toEqual({
    category: "home",
    source: "coming_soon",
    sort: "popularity.desc",
  });
  expect(discoverSearch({ category: "home", source: "coming_soon", sort: "primary_release_date.asc" })).toEqual({
    category: "home",
    source: "coming_soon",
  });
  // A source belongs to the home tab.
  expect(discoverSearch({ category: "popular", source: "in_cinemas" })).toEqual({ category: "popular" });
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
  await screen.findByRole("heading", { level: 3, name: "Inception" });
  expect(hasCard("The Matrix")).toBe(false);
  const grid = document.getElementById("discover-grid")!;
  expect(grid.className).toContain("sm:grid-cols-3");
  fireEvent.click(screen.getByRole("button", { name: "Dense" }));
  await waitFor(() => expect(grid.className).toContain("sm:grid-cols-6"));
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ discover_hide_owned: false }),
  );
  expect(await screen.findByRole("heading", { level: 3, name: "The Matrix" })).toBeInTheDocument();
  window.localStorage.clear();
});
