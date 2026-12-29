import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../../test/app";
import { FakeEventSource } from "../../../test/events";
import { pickTrailer } from "./Hero";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const OWNED = "00000000-0000-4000-8000-00000000e101";

const title = (id: number, name: string, over: Record<string, unknown> = {}) => ({
  provider: "tmdb",
  provider_id: String(id),
  media_type: "movie",
  title: name,
  year: 2026,
  vote_average: 7.25,
  poster_path: `/p${id}.jpg`,
  backdrop_path: `/b${id}.jpg`,
  genre_ids: [1, 2, 3],
  origin_country: [],
  library_item_id: null,
  library_monitored: null,
  ignored: false,
  ...over,
});

const movies = [
  title(1, "Harbour Lights"),
  title(2, "Copper Tide", { library_item_id: OWNED, library_monitored: true }),
  title(3, "Paper Moons", { backdrop_path: null }),
  ...[4, 5, 6, 7].map((n) => title(n, `Lantern Row ${n}`)),
];

type Routes = Parameters<typeof stubApi>[0];

function routes(widgets: string[], over: Routes = {}, prefs: Record<string, unknown> = {}): Routes {
  const me = user("admin");
  const page = (results: unknown[]) => ({ body: { results, page: 1, total_pages: 1 } });
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": {
      body: { ...me, preferences: { ...me.preferences, home_widgets: widgets, ...prefs } },
    },
    "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: true } },
    "GET /api/v1/library/home": {
      body: {
        recently_added: [],
        recently_added_movies: [],
        recently_added_tv: [],
        stats: {
          movies: 1,
          tv_shows: 1,
          movies_added_7d: 0,
          tv_shows_added_7d: 0,
          downloaded_episodes: 0,
        },
        episodes_recent: [],
        episodes_upcoming: [],
      },
    },
    "GET /api/v1/metadata/discover": (call) => page(call.path.includes("type=movie") ? movies : []),
    "GET /api/v1/metadata/genres": {
      body: [
        { id: 1, name: "Drama" },
        { id: 3, name: "Mystery" },
        { id: 2, name: "Western" },
      ],
    },
    ...over,
  };
}

const activeSlide = () => document.querySelector("#hero-movie [aria-hidden=false]") as HTMLElement;

test("home_hero_rotates_and_stops_when_paused_or_pointed_at", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  stubApi(routes(["hero"]));
  renderApp("/");
  await screen.findByRole("button", { name: "Pause rotation" });
  expect(activeSlide().getAttribute("aria-label")).toBe("Harbour Lights");
  // The rating, and two genres after the year.
  expect(await within(activeSlide()).findByText("2026 · Drama · Western")).toBeTruthy();
  // Five slides at most; a title without a backdrop is not one of them.
  expect(document.querySelectorAll("#hero-movie article")).toHaveLength(5);
  expect(document.getElementById("hero-movie-slide-3")).toBeNull();

  act(() => void vi.advanceTimersByTime(8000));
  expect(activeSlide().getAttribute("aria-label")).toBe("Copper Tide");
  expect(within(activeSlide()).getByRole("link", { name: "Go to Movie" })).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "Pause rotation" }));
  act(() => void vi.advanceTimersByTime(20_000));
  expect(activeSlide().getAttribute("aria-label")).toBe("Copper Tide");

  fireEvent.click(screen.getByRole("button", { name: "Show slide 4" }));
  expect(activeSlide().getAttribute("aria-label")).toBe("Lantern Row 5");
  fireEvent.keyDown(screen.getByRole("button", { name: "Show slide 4" }), { key: "ArrowRight" });
  expect(activeSlide().getAttribute("aria-label")).toBe("Lantern Row 6");
});

test("home_trending_rail_adds_titles_and_skips_the_hero_slides", async () => {
  const calls = stubApi(
    routes(["hero", "trending_movies"], {
      "POST /api/v1/library/media": {
        status: 201,
        body: { id: OWNED, title: "Paper Moons", type: "movie", monitored: true },
      },
    }),
  );
  renderApp("/");
  const rail = await waitFor(() => {
    const el = document.getElementById("trending-movies-rail");
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  expect(within(rail).queryByText("Harbour Lights")).toBeNull();
  const card = document.getElementById("trending-movies-rail-item-3") as HTMLElement;
  expect(within(card).getByText("Paper Moons")).toBeTruthy();
  // daisyUI's `hover-3d` reads the pointer from exactly eight zones after the figure.
  const tilt = card.querySelector("button.hover-3d");
  expect(tilt?.firstElementChild?.tagName).toBe("FIGURE");
  expect(tilt?.children).toHaveLength(9);
  fireEvent.click(within(card).getByRole("button", { name: "Add to Library" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "POST" && c.path.startsWith("/api/v1/library"))).toBe(
      true,
    ),
  );
});

test("home_shelf_rates_a_title_and_takes_the_rating_back", async () => {
  const item = {
    id: "00000000-0000-4000-8000-0000000000a1",
    position: 0,
    media_type: "movie",
    provider: "tmdb",
    provider_id: 77,
    reason: "Because you liked Harbour Lights",
    title: "Copper Tide",
    year: 2020,
    poster_path: null,
    added: false,
    library_item_id: null,
    library_monitored: null,
  };
  const shelf = (items: unknown[]) => ({
    body: [{ slug: "picks", key: "for-you", title: "Picked for you", items, added: [] }],
  });
  const calls = stubApi(
    routes(["shelves"], {
      "GET /api/v1/plugins/shelves": [shelf([item]), shelf([]), shelf([{ ...item, added: true }])],
      [`POST /api/v1/plugins/shelves/items/${item.id}/rate`]: {
        body: { ...item, shelf_id: "s1" },
      },
      [`POST /api/v1/plugins/shelves/items/${item.id}/undo-rating`]: { body: { restored: true } },
    }),
  );
  renderApp("/");
  expect(await screen.findByText("Because you liked Harbour Lights")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Not for me" }));
  expect(await screen.findByText("Copper Tide won't be suggested again.")).toBeTruthy();
  await waitFor(() => expect(screen.queryByText("Picked for you")).toBeNull());

  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  expect(await screen.findByText("Good pick, noted")).toBeTruthy();
  const undo = calls.find((c) => c.path.endsWith("/undo-rating"));
  expect(undo?.body).toMatchObject({ id: item.id, shelf_id: "s1" });
});

test("home_shelf_title_can_be_rated_from_its_popup", async () => {
  const item = {
    id: "00000000-0000-4000-8000-0000000000a1",
    position: 0,
    media_type: "movie",
    provider: "tmdb",
    provider_id: 77,
    reason: "Because you liked Harbour Lights",
    title: "Copper Tide",
    year: 2020,
    poster_path: null,
    added: false,
    library_item_id: null,
    library_monitored: null,
  };
  const other = { ...item, id: "00000000-0000-4000-8000-0000000000a2", provider_id: 78 };
  const added = { ...other, title: "Paper Lanterns", added: true };
  const shelf = (items: unknown[]) => ({
    body: [{ slug: "picks", key: "for-you", title: "Picked for you", items, added: [] }],
  });
  const calls = stubApi(
    routes(["shelves"], {
      "GET /api/v1/plugins/shelves": [shelf([item, added]), shelf([added])],
      [`POST /api/v1/plugins/shelves/items/${item.id}/rate`]: { body: { ...item, shelf_id: "s1" } },
    }),
  );
  renderApp("/");
  const open = async (name: string) => {
    fireEvent.click(await screen.findByRole("button", { name: `View details for ${name}` }));
    return within(await screen.findByRole("dialog"));
  };
  // An added title was a good pick already.
  const noted = await open("Paper Lanterns");
  expect(noted.queryByRole("button", { name: "Not for me" })).toBeNull();
  fireEvent.click(noted.getByRole("button", { name: "Close" }));

  const popup = await open("Copper Tide");
  expect(popup.getByRole("button", { name: "Seen it, liked it" })).toBeInTheDocument();
  fireEvent.click(popup.getByRole("button", { name: "Not for me" }));
  expect(await screen.findByText("Copper Tide won't be suggested again.")).toBeTruthy();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(calls.find((c) => c.path.endsWith("/rate"))?.body).toEqual({ rating: "down" });
});

test("home_regional_rail_switches_source", async () => {
  const calls = stubApi(
    routes(
      ["regional"],
      { "GET /api/v1/metadata/regional/titles": { body: [title(8, "Glass Orchard")] } },
      {
        discover_home_country: "CA",
        discover_streaming_services: [{ id: 8, name: "Streamly" }],
      },
    ),
  );
  renderApp("/");
  expect(await screen.findByText("Glass Orchard")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Streamly" }));
  await waitFor(() =>
    expect(
      calls.filter((c) => c.path.includes("/regional/titles")).map((c) => c.path.split("?")[1]),
    ).toEqual(["country=CA&source=in_cinemas", "country=CA&source=service-8"]),
  );
});

test("home_health_tile_counts_library_trackers", async () => {
  stubApi(
    routes(["system_health"], {
      "GET /api/v1/indexers": {
        body: { data: [{ enabled: true, health: { status: "healthy" } }] },
      },
      "GET /api/v1/indexers/cardigann/health": {
        body: { engine: "builtin", enabled: 2, installed: 3, trackers: ["healthy", "unhealthy"] },
      },
      "GET /api/v1/indexers/flaresolverr": { body: { enabled: true, status: "healthy" } },
    }),
  );
  renderApp("/");
  const tile = await waitFor(() => {
    const el = document.getElementById("health-tile-indexers");
    expect(el?.textContent).toContain("2/3 healthy");
    return el as HTMLElement;
  });
  expect(tile.textContent).toContain("Cardigann: Built-in · 2/3");
  expect(tile.textContent).toContain("FlareSolverr: ok");
  // The server has its player off, so Home does not offer it.
  expect(document.getElementById("player-cta-banner")).toBeNull();
});

test("home_health_tile_follows_a_switch_of_the_cardigann_engine", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  let engine = "builtin";
  const health = "/api/v1/indexers/cardigann/health";
  const calls = stubApi(
    routes(["system_health"], {
      "GET /api/v1/indexers": { body: { data: [] } },
      [`GET ${health}`]: () => ({ body: { engine, enabled: 2, installed: 3, trackers: [] } }),
    }),
  );
  renderApp("/");
  await screen.findByText("Cardigann: Built-in · 2/3");
  const loads = () => calls.filter((call) => call.path === health).length;
  const before = loads();
  const emit = (active: string) =>
    act(async () => FakeEventSource.last!.emit("indexers.cardigann_engine", { active }));

  // The download's progress, while the built-in engine still serves.
  await emit("builtin");
  expect(loads()).toBe(before);

  engine = "prowlarr";
  await emit("prowlarr");
  await screen.findByText("Cardigann: Prowlarr-based · 2/3");
});

/** Answers of the health route, each held back until `answer` is called for it. */
function heldHealth() {
  const answers: ((engine: string) => void)[] = [];
  const reply = () => ({
    stream: new ReadableStream<Uint8Array>({
      start(stream) {
        answers.push((engine) => {
          const body = { engine, enabled: 2, installed: 3, trackers: [] };
          try {
            stream.enqueue(new TextEncoder().encode(JSON.stringify(body)));
            stream.close();
          } catch {
            // Nobody waits for this answer any more.
          }
        });
      },
    }),
  });
  const answer = (n: number, engine: string) =>
    act(async () => {
      answers[n]!(engine);
      await new Promise((done) => setTimeout(done, 20));
    });
  return { answers, reply, answer };
}

test.each([
  ["the_first_load", false],
  ["a_switch_back", true],
])("home_engine_label_ignores_an_answer_from_before_%s", async (_name, back) => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const { answers, reply, answer } = heldHealth();
  stubApi(
    routes(["system_health"], {
      "GET /api/v1/indexers": { body: { data: [] } },
      "GET /api/v1/indexers/cardigann/health": reply,
    }),
  );
  const emit = (active: string) =>
    act(async () => FakeEventSource.last!.emit("indexers.cardigann_engine", { active }));
  renderApp("/");
  await waitFor(() => expect(answers).toHaveLength(1));
  if (back) {
    await answer(0, "builtin");
    await screen.findByText("Cardigann: Built-in · 2/3");
  }

  await emit("prowlarr");
  await waitFor(() => expect(answers).toHaveLength(2));
  if (back) {
    await emit("builtin");
    await waitFor(() => expect(answers).toHaveLength(3));
    await answer(1, "prowlarr");
    await answer(2, "builtin");
    await screen.findByText("Cardigann: Built-in · 2/3");
  } else {
    // More events of the same engine leave the new request alone.
    await emit("prowlarr");
    expect(answers).toHaveLength(2);
    await answer(0, "builtin");
    expect(screen.queryByText(/^Cardigann:/)).toBeNull();
    await answer(1, "prowlarr");
    await screen.findByText("Cardigann: Prowlarr-based · 2/3");
  }
});

test("hero_trailer_prefers_an_official_trailer", () => {
  const video = (key: string, type: string, official = false, site = "YouTube") => ({
    key,
    type,
    official,
    site,
  });
  expect(
    pickTrailer([video("a", "Teaser", true), video("b", "Trailer"), video("c", "Trailer", true)]),
  ).toBe("c");
  expect(pickTrailer([video("a", "Teaser"), video("b", "Trailer", true, "Vimeo")])).toBe("a");
  expect(pickTrailer([video("a", "Clip")])).toBeNull();
});
