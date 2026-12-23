import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";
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
    body: {
      category: "trending",
      media_type: "movie",
      results,
      page: 1,
      total_pages: 1,
      restricted: false,
      ...extra,
    },
  };
}

function base(extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/metadata/ignores": { body: [] },
    "GET /api/v1/metadata/genres": {
      body: [
        { id: 28, name: "Action" },
        { id: 12, name: "Adventure" },
      ],
    },
    ...extra,
  };
}

/** A card is the `.card` around its title heading. */
const card = (name: string) =>
  screen.getByRole("heading", { level: 3, name }).closest(".card") as HTMLElement;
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
        page([item(603, "The Matrix", { library_item_id: owned }), item(27205, "Inception")], {
          total_pages: 2,
        }),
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
  expect(within(matrix).getByRole("link", { name: "Go to Movie" })).toHaveAttribute(
    "href",
    `/movies/${owned}`,
  );
  // An owned title cannot be ignored.
  expect(within(matrix).queryByRole("button", { name: "Ignore" })).not.toBeInTheDocument();
  expect(within(card("Inception")).getByRole("button", { name: "Ignore" })).toBeInTheDocument();
  expect(within(card("Inception")).getByRole("img")).toHaveAttribute(
    "src",
    "https://image.tmdb.org/t/p/w500/p27205.jpg",
  );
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
  expect(
    within(types)
      .getAllByRole("button")
      .map((b) => b.textContent),
  ).toEqual(["Movies", "TV Shows", "People"]);
  expect(within(types).getByRole("button", { name: "Movies" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  const density = screen.getByRole("group", { name: "Grid density" });
  expect(within(density).getByRole("button", { name: "Comfortable" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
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
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", category: "airing_today" }),
  );
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=tv_show&category=airing_today&page=1",
    ),
  );

  fireEvent.click(screen.getByRole("tab", { name: "Custom" }));
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", category: "discover" }),
  );
  const genre = document.querySelector<HTMLSelectElement>(
    "#discover-filter-form select[name=genre]",
  )!;
  await within(genre).findByRole("option", { name: "Action" });
  fireEvent.change(genre, { target: { value: "28" } });
  await waitFor(() =>
    expect(router.state.location.search).toEqual({
      type: "tv_show",
      category: "discover",
      genre: 28,
    }),
  );
  fireEvent.change(document.querySelector("#discover-filter-form select[name=sort]")!, {
    target: { value: "first_air_date.asc" },
  });
  fireEvent.change(document.querySelector("#discover-filter-form select[name=rating]")!, {
    target: { value: "7" },
  });
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=tv_show&category=discover&page=1&genre=28&rating=7&sort=first_air_date.asc",
    ),
  );

  fireEvent.change(screen.getByRole("textbox", { name: "Search for a show to add" }), {
    target: { value: " breaking " },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search" }));
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", q: "breaking" }),
  );
  expect(await screen.findByText('Results for "breaking"')).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ type: "tv_show" }));
});

test("discover_switching_media_type_keeps_the_search", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": page([item(603, "The Hollow Orchard")]),
      "GET /api/v1/metadata/people": { body: { page: 1, total_pages: 1, results: [] } },
    }),
  );
  const { router } = renderApp("/discover?q=orchard&genre=28");
  expect(await screen.findByText('Results for "orchard"')).toBeInTheDocument();

  // The term carries over and runs for the new type; the filters do not.
  fireEvent.click(screen.getByRole("button", { name: "TV Shows" }));
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "tv_show", q: "orchard" }),
  );
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=tv_show&q=orchard&page=1",
    ),
  );
  expect(screen.getByRole("textbox", { name: "Search for a show to add" })).toHaveValue("orchard");

  fireEvent.click(screen.getByRole("button", { name: "People" }));
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ type: "person", q: "orchard" }),
  );

  // Text that was typed but not submitted carries over too.
  fireEvent.change(screen.getByRole("textbox", { name: "Search people" }), {
    target: { value: " lantern " },
  });
  fireEvent.click(screen.getByRole("button", { name: "Movies" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ q: "lantern" }));

  // An emptied box leaves the search.
  fireEvent.change(screen.getByRole("textbox", { name: "Search for a movie to add" }), {
    target: { value: "" },
  });
  fireEvent.click(screen.getByRole("button", { name: "TV Shows" }));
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
        {
          body: {
            page: 1,
            total_pages: 2,
            results: [person(6384, "Keanu Reeves", { known_for: ["The Matrix", "John Wick"] })],
          },
        },
        {
          body: {
            page: 2,
            total_pages: 2,
            results: [person(6384, "Keanu Reeves"), person(1, "Carrie-Anne Moss")],
          },
        },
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
  expect(
    calls.filter((c) => c.path.startsWith("/api/v1/metadata/people")).map((c) => c.path),
  ).toEqual(["/api/v1/metadata/people?page=1", "/api/v1/metadata/people?page=2"]);
  // No title controls on People.
  expect(screen.queryByRole("tab")).not.toBeInTheDocument();
  expect(screen.queryByRole("checkbox", { name: "Hide in library" })).not.toBeInTheDocument();
  expect(screen.queryByRole("group", { name: "Grid density" })).not.toBeInTheDocument();

  fireEvent.change(screen.getByRole("textbox", { name: "Search people" }), {
    target: { value: "keanu" },
  });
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
  expect(
    await screen.findByText("Could not load people. The metadata service may be unavailable."),
  ).toBeInTheDocument();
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
  expect(await screen.findByRole("tab", { name: /Canada/ })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  const cinemas = await screen.findByRole("heading", { level: 2, name: "In cinemas" });
  expect(cinemas).toBeInTheDocument();
  expect(screen.getByRole("heading", { level: 2, name: "Latest on Netflix" })).toBeInTheDocument();
  await within(document.getElementById("discover-row-in_cinemas")!).findByRole("heading", {
    level: 3,
    name: "The Matrix",
  });
  expect(await screen.findByText("Could not load this row.")).toBeInTheDocument();
  expect(await screen.findByText("Nothing here right now.")).toBeInTheDocument();
  expect(screen.queryByText("Pick your streaming services")).not.toBeInTheDocument();
  const rowCalls = discoverCalls(calls);
  expect(rowCalls).toContain(
    "/api/v1/metadata/discover?type=movie&category=home&source=in_cinemas&country=CA",
  );

  // See all opens the source's grid with its filters.
  fireEvent.click(document.getElementById("discover-row-in_cinemas-see-all")!);
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ category: "home", source: "in_cinemas" }),
  );
  expect(await screen.findByRole("heading", { level: 2, name: "In cinemas" })).toHaveAttribute(
    "id",
    "discover-see-all-title",
  );
  expect(document.getElementById("discover-filter-form")).not.toBeNull();
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=movie&category=home&page=1&country=CA&source=in_cinemas",
    ),
  );

  // The settings dialog saves a new country and services, and lands on the tab.
  fireEvent.click(screen.getByRole("button", { name: "Your country" }));
  const dialog = await screen.findByRole("dialog", { name: "Your country" });
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Country" }), {
    target: { value: "US" },
  });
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
  await waitFor(() =>
    expect(screen.queryByRole("dialog", { name: "Your country" })).not.toBeInTheDocument(),
  );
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
        body: {
          ...baseUser,
          preferences: { ...baseUser.preferences, discover_home_country: "CA" },
        },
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
  const calls = stubApi(base({ "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]) }));
  const { router } = renderApp("/discover?category=home");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  expect(screen.getByRole("tab", { name: "Trending" })).toHaveAttribute("aria-selected", "true");
  expect(document.getElementById("discover-home-tab")).toBeNull();
  // The request is Trending's, not the raw `category=home`.
  expect(discoverCalls(calls)).toEqual(["/api/v1/metadata/discover?type=movie&page=1"]);
  expect(discoverCalls(calls).some((p) => p.includes("category="))).toBe(false);

  // Filters fall back to Custom like any unknown category.
  await router.navigate({ to: "/discover", search: { category: "home", genre: 28 } as never });
  await waitFor(() =>
    expect(discoverCalls(calls).at(-1)).toBe(
      "/api/v1/metadata/discover?type=movie&category=discover&page=1&genre=28",
    ),
  );
});

test("discover_home_link_with_a_stale_country_is_trending", async () => {
  const baseUser = user("user");
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": {
        body: {
          ...baseUser,
          preferences: { ...baseUser.preferences, discover_home_country: "XX" },
        },
      },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
    }),
  );
  renderApp("/discover?category=home&source=in_cinemas");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  expect(screen.getByRole("tab", { name: "Trending" })).toHaveAttribute("aria-selected", "true");
  expect(document.getElementById("discover-home-tab")).toBeNull();
  expect(discoverCalls(calls)).toEqual(["/api/v1/metadata/discover?type=movie&page=1"]);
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
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    media_type: "movie",
    ref: "tmdb:27205",
  });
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
  stubApi(
    base({
      "GET /api/v1/metadata/discover": [
        page([], { restricted: true }),
        { status: 503, body: {} },
        page([]),
      ],
    }),
  );
  const { router } = renderApp("/discover");
  expect(
    await screen.findByText("Nothing here is available for your account."),
  ).toBeInTheDocument();
  await router.navigate({ to: "/discover", search: { category: "popular" } as never });
  expect(await screen.findByText("Unable to load results")).toBeInTheDocument();
  await router.navigate({ to: "/discover", search: { category: "upcoming" } as never });
  expect(await screen.findByText("No results found")).toBeInTheDocument();
});

test("discover_auto_advances_past_a_page_emptied_by_hide_in_library", async () => {
  const owned = "00000000-0000-4000-8000-0000000000a1";
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": [
        page([item(603, "The Matrix", { library_item_id: owned })], { total_pages: 2 }),
        page([item(27205, "Inception")], { page: 2, total_pages: 2 }),
      ],
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  // No IntersectionObserver is stubbed, so the sentinel cannot load page 2.
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  expect(await screen.findByRole("heading", { level: 3, name: "Inception" })).toBeInTheDocument();
  expect(hasCard("The Matrix")).toBe(false);
  expect(discoverCalls(calls)).toEqual([
    "/api/v1/metadata/discover?type=movie&page=1",
    "/api/v1/metadata/discover?type=movie&page=2",
  ]);
});

test("discover_auto_advances_while_a_partly_hidden_page_leaves_the_grid_short", async () => {
  const owned = "00000000-0000-4000-8000-0000000000a1";
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": [
        page(
          [item(603, "Marooned Aurora", { library_item_id: owned }), item(27205, "Paper Comet")],
          { total_pages: 2 },
        ),
        page([item(155, "Velvet Static")], { page: 2, total_pages: 2 }),
      ],
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "Paper Comet" });
  fireEvent.click(screen.getByRole("checkbox", { name: "Hide in library" }));
  expect(
    await screen.findByRole("heading", { level: 3, name: "Velvet Static" }),
  ).toBeInTheDocument();
  expect(hasCard("Marooned Aurora")).toBe(false);
  expect(hasCard("Paper Comet")).toBe(true);
  expect(discoverCalls(calls)).toHaveLength(2);
});

test("discover_auto_advance_stops_after_three_pages_when_every_page_is_hidden", async () => {
  const owned = "00000000-0000-4000-8000-0000000000a1";
  const baseUser = user("user");
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": {
        body: {
          ...baseUser,
          preferences: { ...baseUser.preferences, discover_hide_owned: true },
        },
      },
      "GET /api/v1/metadata/discover": (call) => {
        const n = Number(new URL(call.path, "http://localhost").searchParams.get("page") ?? "1");
        return page([item(6000 + n, `Owned ${n}`, { library_item_id: owned })], {
          page: n,
          total_pages: 10,
        });
      },
    }),
  );
  renderApp("/discover");
  await waitFor(() => expect(discoverCalls(calls)).toHaveLength(4));
  // Pages remain, but the three-fetch bound stops the chain.
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(discoverCalls(calls)).toEqual(
    Array.from({ length: 4 }, (_, i) => `/api/v1/metadata/discover?type=movie&page=${i + 1}`),
  );
  expect(await screen.findByText("No results found")).toBeInTheDocument();
});

test("discover_restricted_refill_advances_past_an_emptied_page", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": [
        page([], { total_pages: 2, restricted: true }),
        page([item(27205, "Kite Harbor")], { page: 2, total_pages: 2, restricted: true }),
      ],
    }),
  );
  renderApp("/discover");
  expect(await screen.findByRole("heading", { level: 3, name: "Kite Harbor" })).toBeInTheDocument();
  expect(discoverCalls(calls)).toEqual([
    "/api/v1/metadata/discover?type=movie&page=1",
    "/api/v1/metadata/discover?type=movie&page=2",
  ]);
});

test("discover_restricted_refill_stops_once_the_grid_holds_a_page_worth", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": (call) => {
        const n = Number(new URL(call.path, "http://localhost").searchParams.get("page") ?? "1");
        const results =
          n === 1 ? [] : Array.from({ length: 20 }, (_, i) => item(7300 + i, `Allowed ${i}`));
        return page(results, { page: n, total_pages: 5, restricted: true });
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "Allowed 0" });
  await waitFor(() => expect(discoverCalls(calls)).toHaveLength(2));
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(discoverCalls(calls)).toHaveLength(2);
});

test("discover_restricted_scope_refills_up_to_eight_pages", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": (call) => {
        const n = Number(new URL(call.path, "http://localhost").searchParams.get("page") ?? "1");
        return page([], { page: n, total_pages: 12, restricted: true });
      },
    }),
  );
  renderApp("/discover");
  await waitFor(() => expect(discoverCalls(calls)).toHaveLength(9));
  // Pages remain, but eight advances is the restricted bound.
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(discoverCalls(calls)).toEqual(
    Array.from({ length: 9 }, (_, i) => `/api/v1/metadata/discover?type=movie&page=${i + 1}`),
  );
  expect(document.getElementById("discover-restricted-empty")).toBeNull();
  expect(await screen.findByText("No results found")).toBeInTheDocument();
});

test("discover_search_params_fall_back_to_defaults", () => {
  expect(discoverSearch({})).toEqual({});
  // People keeps its query and nothing else.
  expect(
    discoverSearch({
      type: "person",
      q: " keanu ",
      category: "on_the_air",
      sort: "first_air_date.desc",
    }),
  ).toEqual({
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
  expect(
    discoverSearch({
      category: "trending",
      sort: "popularity.desc",
      year_from: "1899",
      rating: "6.5",
    }),
  ).toEqual({
    rating: 6.5,
  });
  // A country source keeps its own default sort, so popularity is explicit there.
  expect(
    discoverSearch({ category: "home", source: "coming_soon", sort: "popularity.desc" }),
  ).toEqual({
    category: "home",
    source: "coming_soon",
    sort: "popularity.desc",
  });
  expect(
    discoverSearch({ category: "home", source: "coming_soon", sort: "primary_release_date.asc" }),
  ).toEqual({
    category: "home",
    source: "coming_soon",
  });
  // A source belongs to the home tab.
  expect(discoverSearch({ category: "popular", source: "in_cinemas" })).toEqual({
    category: "popular",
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

const addedMovie = {
  id: "00000000-0000-4000-8000-00000000add1",
  title: "The Matrix",
  type: "movie",
  monitored: true,
};

test("discover_adds_a_movie_through_the_library_rest_add_route", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "POST /api/v1/library/add/movie": {
        status: 201,
        body: { media_item: addedMovie, created: true, user_errors: [] },
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  const matrix = card("The Matrix");
  const add = within(matrix).getByRole("button", { name: "Add to Library" });
  expect(add).toHaveTextContent("Add");
  fireEvent.click(add);

  expect(await screen.findByText("The Matrix has been added to your library")).toBeInTheDocument();
  const post = calls.find((c) => c.path === "/api/v1/library/add/movie") as Call;
  expect(post.method).toBe("POST");
  expect(post.headers.get("content-type")).toContain("application/json");
  expect(post.headers.get("x-mydia-csrf")).toBe("1");
  // Plain add leaves every default to the backend's AddDefaults resolution.
  const body = post.body as Record<string, unknown>;
  expect(body).toEqual({ tmdb_id: 603 });
  expect(body).not.toHaveProperty("monitored");
  expect(body).not.toHaveProperty("search_now");
  expect(body).not.toHaveProperty("season_monitoring");

  // The card flips to owned and the grid refreshes afterwards.
  expect(
    await within(card("The Matrix")).findByRole("link", { name: "Go to Movie" }),
  ).toHaveAttribute("href", `/movies/${addedMovie.id}`);
  await waitFor(() =>
    expect(
      calls.filter((c) => c.path.startsWith("/api/v1/metadata/discover")).length,
    ).toBeGreaterThan(1),
  );
});

test("discover_add_config_modal_sends_the_chosen_options_for_a_tv_show", async () => {
  const shows = "00000000-0000-4000-8000-00000000lp02";
  const profile = "00000000-0000-4000-8000-00000000qp02";
  const tv = {
    provider: "tvdb",
    provider_id: "81189",
    id: 81189,
    media_type: "tv_show",
    name: "Breaking Bad",
    year: 2008,
    poster_path: "/bb.jpg",
    vote_average: 9.2,
    genre_ids: [],
    origin_country: [],
    library_item_id: null,
    ignored: false,
  };
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": page([tv], { media_type: "tv_show" }),
      "GET /api/v1/settings/library-paths/options": {
        body: [
          { id: "00000000-0000-4000-8000-00000000lp01", label: "Movies", type: "movies" },
          { id: shows, label: "Shows", type: "series" },
        ],
      },
      "GET /api/v1/quality/profiles": {
        body: [{ id: profile, name: "HD", is_default: true }],
      },
      "POST /api/v1/library/add/tv-show": {
        status: 201,
        body: {
          media_item: {
            id: "00000000-0000-4000-8000-00000000add2",
            title: "Breaking Bad",
            type: "tv_show",
            monitored: true,
          },
          created: true,
          user_errors: [],
        },
      },
    }),
  );
  renderApp("/discover?type=tv_show");
  await screen.findByRole("heading", { level: 3, name: "Breaking Bad" });
  const breaking = card("Breaking Bad");
  expect(within(breaking).queryByRole("button", { name: "Request" })).toBeNull();
  fireEvent.click(within(breaking).getByRole("button", { name: "Configure before adding" }));
  const dialog = await screen.findByRole("dialog", { name: "Configure Before Adding" });
  const library = await within(dialog).findByRole("combobox", { name: "Library" });
  await waitFor(() => expect(library).toHaveValue(shows));
  expect(
    within(dialog).getByRole("heading", { level: 4, name: "Breaking Bad" }),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("2008")).toBeInTheDocument();

  fireEvent.change(within(dialog).getByRole("combobox", { name: "Quality Profile" }), {
    target: { value: profile },
  });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "Monitor this series" }));
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Season Monitoring" }), {
    target: { value: "future" },
  });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "Search on Add" }));
  fireEvent.submit(document.getElementById("add-config-form")!);

  expect(
    await screen.findByText(
      "Breaking Bad has been added. Episodes are being fetched in the background.",
    ),
  ).toBeInTheDocument();
  const body = calls.find((c) => c.path === "/api/v1/library/add/tv-show")!.body as Record<
    string,
    unknown
  >;
  expect(body).toEqual({
    tvdb_id: 81189,
    library_path_id: shows,
    quality_profile_id: profile,
    monitored: false,
    season_monitoring: "future",
    search_now: false,
  });
  expect(await screen.findByRole("link", { name: "Go to Show" })).toBeInTheDocument();
});

test("discover_add_reports_permission_and_already_in_library_answers", async () => {
  stubApi(
    base({
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "POST /api/v1/library/add/movie": [
        {
          status: 403,
          body: {
            error: "Forbidden",
            message: "You do not have permission to access this resource",
          },
        },
        {
          status: 409,
          body: {
            media_item: addedMovie,
            created: false,
            user_errors: [
              {
                field: null,
                code: "ALREADY_IN_LIBRARY",
                message: "The Matrix is already in the library",
              },
            ],
          },
        },
      ],
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  fireEvent.click(within(card("The Matrix")).getByRole("button", { name: "Add to Library" }));
  expect(
    await screen.findByText("You do not have permission to add media items"),
  ).toBeInTheDocument();

  fireEvent.click(within(card("The Matrix")).getByRole("button", { name: "Add to Library" }));
  expect(await screen.findByText("The Matrix is already in your library")).toBeInTheDocument();
  expect(
    await within(card("The Matrix")).findByRole("link", { name: "Go to Movie" }),
  ).toBeInTheDocument();
});

test("discover_add_maps_invalid_and_metadata_errors", async () => {
  stubApi(
    base({
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "POST /api/v1/library/add/movie": [
        {
          status: 422,
          body: {
            media_item: null,
            created: false,
            user_errors: [
              {
                field: ["input", "quality_profile_id"],
                code: "INVALID_INPUT",
                message: "Not a valid id",
              },
            ],
          },
        },
        {
          status: 503,
          body: {
            media_item: null,
            created: false,
            user_errors: [
              {
                field: null,
                code: "METADATA_UNAVAILABLE",
                message: "The metadata relay could not provide this title",
              },
            ],
          },
        },
      ],
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  fireEvent.click(within(card("The Matrix")).getByRole("button", { name: "Add to Library" }));
  expect(
    await screen.findByText("Failed to add: input.quality_profile_id: Not a valid id"),
  ).toBeInTheDocument();

  fireEvent.click(within(card("The Matrix")).getByRole("button", { name: "Add to Library" }));
  expect(
    await screen.findByText(
      "Failed to fetch metadata: The metadata relay could not provide this title",
    ),
  ).toBeInTheDocument();
});

test("discover_guest_requests_a_title_and_shows_requested_state", async () => {
  const guest = user("guest");
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": { body: guest },
      "GET /api/v1/requests/me": { body: [] },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "POST /api/v1/requests": {
        status: 201,
        body: {
          id: "00000000-0000-4000-8000-0000000000r1",
          media_type: "movie",
          title: "The Matrix",
          year: 1999,
          tmdb_id: 603,
          tvdb_id: null,
          poster_path: "/p603.jpg",
          status: "pending",
          requester_id: guest.id,
          requester: null,
          inserted_at: "2026-12-15T10:00:00Z",
          updated_at: "2026-12-15T10:00:00Z",
        },
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  const matrix = card("The Matrix");
  expect(within(matrix).queryByRole("button", { name: "Add to Library" })).toBeNull();
  fireEvent.click(within(matrix).getByRole("button", { name: "Request" }));

  expect(
    await screen.findByText("The Matrix requested. An admin will review it soon."),
  ).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST" && c.path === "/api/v1/requests")!;
  expect(post.body).toMatchObject({
    media_type: "movie",
    title: "The Matrix",
    year: 1999,
    poster_path: "/p603.jpg",
    tmdb_id: 603,
  });
  const requested = await within(card("The Matrix")).findByRole("button", { name: "Requested" });
  expect(requested).toBeDisabled();
});

test("discover_guest_request_warns_when_already_in_library_or_pending", async () => {
  const guest = user("guest");
  stubApi(
    base({
      "GET /api/v1/accounts/me": { body: guest },
      "GET /api/v1/requests/me": { body: [] },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "POST /api/v1/requests": {
        status: 409,
        body: { error: { code: "conflict", message: "This media item is already in the library" } },
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  fireEvent.click(within(card("The Matrix")).getByRole("button", { name: "Request" }));
  expect(await screen.findByText("That title is already in the library.")).toBeInTheDocument();
  expect(within(card("The Matrix")).getByRole("button", { name: "Request" })).toBeEnabled();
});

test("discover_guest_shows_existing_requests_as_requested", async () => {
  const guest = user("guest");
  stubApi(
    base({
      "GET /api/v1/accounts/me": { body: guest },
      "GET /api/v1/requests/me": {
        body: [
          {
            id: "00000000-0000-4000-8000-0000000000r1",
            media_type: "movie",
            title: "The Matrix",
            status: "pending",
            tmdb_id: 603,
            tvdb_id: null,
            poster_path: "/p603.jpg",
            requester_id: guest.id,
            requester: null,
            inserted_at: "2026-12-15T10:00:00Z",
            updated_at: "2026-12-15T10:00:00Z",
          },
        ],
      },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  expect(await screen.findByRole("button", { name: "Requested" })).toBeDisabled();
});

test("discover_readonly_gets_no_add_or_request_action", async () => {
  stubApi(
    base({
      "GET /api/v1/accounts/me": { body: user("readonly") },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  const matrix = card("The Matrix");
  expect(within(matrix).queryByRole("button", { name: "Add to Library" })).toBeNull();
  expect(within(matrix).queryByRole("button", { name: "Request" })).toBeNull();
});

const metadataDetails = {
  alternative_titles: [],
  backdrop_path: "/b.jpg",
  cast: [
    { name: " Carrie-Anne Moss", character: "Trinity", profile_path: "/p.jpg", tmdb_person_id: 1 },
  ],
  crew: [],
  genres: ["Action"],
  media_type: "movie",
  origin_country: [],
  provider: "tmdb",
  provider_id: "603",
  recommended_tmdb_ids: [],
  production_companies: [],
  production_countries: [],
  spoken_languages: [],
  schema_version: 1,
  title: "The Matrix",
  overview: "A hacker learns the truth.",
  runtime: 136,
  videos: [{ key: "abc", name: "Trailer", site: "YouTube", type: "Trailer" }],
  year: 1999,
  vote_average: 8.2,
};

test("discover_detail_modal_adds_and_requests_from_its_actions", async () => {
  const guest = user("guest");
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": { body: guest },
      "GET /api/v1/requests/me": { body: [] },
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "GET /api/v1/metadata/details/tmdb%3A603": { body: metadataDetails },
      "POST /api/v1/requests": {
        status: 201,
        body: {
          id: "00000000-0000-4000-8000-0000000000r1",
          media_type: "movie",
          title: "The Matrix",
          tmdb_id: 603,
          tvdb_id: null,
          status: "pending",
          requester_id: guest.id,
          requester: null,
          inserted_at: "2026-12-15T10:00:00Z",
          updated_at: "2026-12-15T10:00:00Z",
        },
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  fireEvent.click(
    within(card("The Matrix")).getByRole("button", { name: "View details for The Matrix" }),
  );
  const dialog = await screen.findByRole("dialog", { name: "The Matrix" });
  expect(await within(dialog).findByText("A hacker learns the truth.")).toBeInTheDocument();
  expect(within(dialog).getByText("Trinity")).toBeInTheDocument();
  expect(within(dialog).getByRole("link", { name: "Open on YouTube" })).toHaveAttribute(
    "href",
    "https://www.youtube.com/watch?v=abc",
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Request" }));
  expect(await within(dialog).findByRole("button", { name: "Requested" })).toBeDisabled();
  expect(calls.some((c) => c.path === "/api/v1/requests")).toBe(true);
  fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

test("discover_detail_modal_adds_as_editor_and_refreshes", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/metadata/discover": page([item(603, "The Matrix")]),
      "GET /api/v1/metadata/details/tmdb%3A603": { body: metadataDetails },
      "POST /api/v1/library/add/movie": {
        status: 201,
        body: { media_item: addedMovie, created: true, user_errors: [] },
      },
    }),
  );
  renderApp("/discover");
  await screen.findByRole("heading", { level: 3, name: "The Matrix" });
  fireEvent.click(
    within(card("The Matrix")).getByRole("button", { name: "View details for The Matrix" }),
  );
  const dialog = await screen.findByRole("dialog", { name: "The Matrix" });
  await within(dialog).findByText("A hacker learns the truth.");
  const actions = document.getElementById("trending-detail-modal-actions")!;
  expect(within(actions).getByText("Add to Library")).toBeInTheDocument();
  // Beside the title block, not under its badges.
  expect(actions.previousElementSibling).toContainElement(
    within(dialog).getByRole("heading", { level: 2, name: "The Matrix" }),
  );
  expect(document.getElementById("trending-detail-genres")).toHaveTextContent("Action");
  fireEvent.click(within(dialog).getByRole("button", { name: "Add to Library" }));
  expect(await screen.findByText("The Matrix has been added to your library")).toBeInTheDocument();
  expect(await within(dialog).findByRole("link", { name: "Go to Movie" })).toBeInTheDocument();
  expect(calls.some((c) => c.path === "/api/v1/library/add/movie")).toBe(true);
});
