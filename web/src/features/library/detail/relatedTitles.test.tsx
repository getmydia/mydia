import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, type stubApi as Stub, stubApi, user } from "../../../test/app";

beforeEach(() => vi.stubGlobal("scrollTo", vi.fn()));
afterEach(() => vi.unstubAllGlobals());

const ID = "00000000-0000-4000-8000-0000000000d1";
const OWNED = "00000000-0000-4000-8000-0000000000d2";
const PROFILE = "00000000-0000-4000-8000-0000000000d3";

const detail = (extra: Record<string, unknown> = {}) => ({
  id: ID,
  type: "movie",
  title: "Lantern Road",
  year: 2004,
  overview: "A long walk home.",
  tmdb_id: 910,
  monitored: false,
  monitor_new_seasons: "all",
  quality_profile_id: PROFILE,
  genres: [],
  cast: [
    { name: "Ilse Marrow", character: "The Captain", tmdb_person_id: 55 },
    { name: "Unknown Player", character: null, tmdb_person_id: null },
  ],
  crew: [],
  networks: [],
  videos: [],
  availability: { state: "missing", monitored: false },
  files: [],
  review_files: [],
  seasons: [],
  updated_at: "2026-02-13T10:18:46Z",
  ...extra,
});

const title = (id: number, name: string, extra: Record<string, unknown> = {}) => ({
  provider: "tmdb",
  provider_id: String(id),
  id,
  media_type: "movie",
  title: name,
  year: 2008,
  poster_path: null,
  vote_average: 0,
  genre_ids: [],
  origin_country: [],
  library_item_id: null,
  library_monitored: null,
  ignored: false,
  ...extra,
});

const metadata = (name: string, extra: Record<string, unknown> = {}) => ({
  title: name,
  media_type: "movie",
  overview: `${name} in full.`,
  genres: [],
  cast: [],
  crew: [],
  videos: [],
  ...extra,
});

type Routes = Parameters<typeof Stub>[0];

const base = (extra: Routes = {}): Routes => ({
  "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
  "GET /api/v1/accounts/me": { body: user("admin") },
  [`GET /api/v1/library/items/${ID}`]: { body: detail() },
  ...extra,
});

const rail = async (id: string) =>
  await waitFor(() => {
    const el = document.getElementById(id);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });

test("franchise_strip_marks_owned_movies_and_adds_a_missing_one_like_the_viewed_movie", async () => {
  const calls = stubApi(
    base({
      [`GET /api/v1/metadata/items/${ID}/franchise`]: {
        body: {
          name: "Lantern Road Collection",
          owned_count: 2,
          total_count: 3,
          entries: [
            title(910, "Lantern Road", {
              current: true,
              library_item_id: ID,
              library_monitored: false,
            }),
            title(911, "Lantern Road II", { current: false }),
            title(912, "Lantern Road III", {
              current: false,
              library_item_id: OWNED,
              library_monitored: true,
            }),
          ],
        },
      },
      "POST /api/v1/library/add/movie": {
        status: 201,
        body: {
          media_item: {
            id: "00000000-0000-4000-8000-0000000000d4",
            type: "movie",
            title: "Lantern Road II",
            monitored: false,
          },
          created: true,
          user_errors: [],
        },
      },
    }),
  );
  renderApp(`/movies/${ID}`);
  const strip = await rail("franchise-section");
  expect(within(strip).getByRole("heading", { name: "Lantern Road Collection" })).toBeVisible();
  expect(within(strip).getByText("2 of 3")).toBeInTheDocument();

  // The movie being viewed is there without an action, and an owned one links to its page.
  const card = (id: number) =>
    document.getElementById(`franchise-section-item-${id}`) as HTMLElement;
  expect(within(card(910)).queryAllByRole("button")).toEqual([]);
  expect(within(card(910)).queryAllByRole("link")).toEqual([]);
  expect(within(card(912)).getByRole("link", { name: "Lantern Road III" })).toHaveAttribute(
    "href",
    `/movies/${OWNED}`,
  );

  fireEvent.click(within(card(911)).getByRole("button", { name: "Add to Library" }));
  expect(await within(strip).findByText("3 of 3")).toBeInTheDocument();
  expect(within(card(911)).getByRole("link", { name: "Go to Movie" })).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/library/add/movie")?.body).toEqual({
    tmdb_id: 911,
    quality_profile_id: PROFILE,
    monitored: false,
    search_now: false,
  });
});

test("recommendations_fold_on_a_show_and_remember_it", async () => {
  const calls = stubApi(
    base({
      [`GET /api/v1/library/items/${ID}`]: {
        body: detail({ type: "tv_show", title: "Night Ferry" }),
      },
      "GET /api/v1/metadata/recommendations/tmdb%3A910": {
        body: [title(920, "Copper Tide", { media_type: "tv_show" })],
      },
      "PATCH /api/v1/accounts/me/preferences": { body: { recommendations_expanded: true } },
    }),
  );
  renderApp(`/tv/${ID}`);
  const toggle = await screen.findByRole("button", { name: /More like this/ });
  expect(toggle).toHaveAttribute("aria-expanded", "false");
  expect(screen.queryByRole("heading", { name: "Copper Tide" })).not.toBeInTheDocument();
  fireEvent.click(toggle);
  expect(screen.getByRole("heading", { name: "Copper Tide" })).toBeInTheDocument();
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({
      recommendations_expanded: true,
    }),
  );
});

test("a_cast_member_opens_their_titles_and_one_of_those_stacks_on_top", async () => {
  stubApi(
    base({
      "GET /api/v1/metadata/people/55": {
        body: {
          tmdb_id: 55,
          name: "Ilse Marrow",
          biography: "Born at sea.",
          birthday: "1970-02-03",
          place_of_birth: "Port Vell",
          known_for_department: "Acting",
          profile_path: null,
          movies: [
            title(930, "Salt Ledger", { character: "The Captain" }),
            title(931, "Button Parade", { character: null, library_item_id: OWNED }),
          ],
          shows: [title(932, "Night Ferry", { media_type: "tv_show", episode_count: 4 })],
        },
      },
      "GET /api/v1/metadata/details/tmdb%3A930": { body: metadata("Salt Ledger") },
    }),
  );
  renderApp(`/movies/${ID}`);
  // TMDB did not match this one, so the name is searched for instead.
  expect(await screen.findByRole("link", { name: /Unknown Player/ })).toHaveAttribute(
    "href",
    "/discover?type=person&q=Unknown+Player",
  );
  fireEvent.click(screen.getByRole("button", { name: /Ilse Marrow/ }));
  const person = await screen.findByRole("dialog", { name: "Ilse Marrow" });
  expect(
    await within(person).findByText("Acting · Born 1970 in Port Vell · 3 credits"),
  ).toBeInTheDocument();
  expect(within(person).getByText("1 in your library")).toBeInTheDocument();
  expect(within(person).getByText("2008 · 4 eps")).toBeInTheDocument();

  fireEvent.click(within(person).getByRole("button", { name: "In library" }));
  expect(within(person).queryByText("Salt Ledger")).not.toBeInTheDocument();
  fireEvent.click(within(person).getByRole("button", { name: "All" }));
  fireEvent.click(within(person).getByText("Salt Ledger"));
  const dialog = await screen.findByRole("dialog", { name: "Salt Ledger" });
  expect(await within(dialog).findByText("Salt Ledger in full.")).toBeInTheDocument();

  // Escape closes one popup at a time.
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "Salt Ledger" })).not.toBeInTheDocument();
  expect(screen.getByRole("dialog", { name: "Ilse Marrow" })).toBeInTheDocument();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("a_recommended_title_opens_its_popup_and_leads_on_to_others", async () => {
  stubApi(
    base({
      "GET /api/v1/metadata/recommendations/tmdb%3A910": { body: [title(940, "Tin Meadow")] },
      "GET /api/v1/metadata/recommendations/tmdb%3A940": { body: [title(941, "Quiet Orbit")] },
      "GET /api/v1/metadata/details/tmdb%3A940": { body: metadata("Tin Meadow") },
      "GET /api/v1/metadata/details/tmdb%3A941": { body: metadata("Quiet Orbit") },
    }),
  );
  renderApp(`/movies/${ID}`);
  const strip = await rail("recommendations-rail");
  fireEvent.click(within(strip).getByRole("button", { name: "View details for Tin Meadow" }));
  const first = await screen.findByRole("dialog", { name: "Tin Meadow" });
  // The detail page has no ignore list to put it on.
  expect(within(first).queryByRole("button", { name: "Ignore" })).not.toBeInTheDocument();
  fireEvent.click(
    await within(first).findByRole("button", { name: "View details for Quiet Orbit" }),
  );
  expect(await screen.findByRole("dialog", { name: "Quiet Orbit" })).toBeInTheDocument();
  expect(screen.queryByRole("dialog", { name: "Tin Meadow" })).not.toBeInTheDocument();
});
