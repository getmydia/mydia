import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, onTestFinished, test, vi } from "vitest";
import { BOOTSTRAP, type Call, lateReply, renderApp, stubApi, user } from "../../test/app";
import { type MatchGroup, withoutShown } from "./OtherMatches";
import type { Row } from "./PosterCard";

afterEach(() => vi.unstubAllGlobals());

const MATRIX = "00000000-0000-4000-8000-00000000a001";
const AKIRA = "00000000-0000-4000-8000-00000000a002";

const row = (over: Record<string, unknown>) => ({
  id: MATRIX,
  title: "The Matrix",
  original_title: null,
  year: 1999,
  category: "movie",
  content_rating: "R",
  vote_average: 8.2,
  runtime: 136,
  genres: ["Action", "Science Fiction"],
  monitored: true,
  poster_path: "/matrix.jpg",
  resolutions: ["720p", "1080p"],
  status: { state: "downloaded", monitored: true },
  total_size: 8 * 1024 ** 3,
  added_at: "2026-08-18T21:01:36Z",
  episode_count: null,
  show_status: null,
  last_air_date: null,
  next_air_date: null,
  ...over,
});

const page = (rows: unknown[], extra: Record<string, unknown> = {}) => ({
  rows,
  total: rows.length,
  total_size: 8 * 1024 ** 3,
  letter_offsets: { a: 0, m: 1 },
  description_match_start: null,
  ...extra,
});

function base(
  prefs: Record<string, unknown> = {},
  role: "admin" | "readonly" | "user" | "guest" = "admin",
  extra = {},
) {
  const me = user(role);
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: { ...me, preferences: { ...me.preferences, ...prefs } } },
    "GET /api/v1/library/counts": { body: { movies: 2, tv_shows: 5 } },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    "GET /api/v1/library/items": {
      body: page([
        row({ id: AKIRA, title: "Akira", year: 1988, category: "anime_movie" }),
        row({}),
      ]),
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

/** The grid's cards (the sidebar and menus are lists too). */
const findCards = async () =>
  within(await screen.findByRole("list", { name: "Media items" })).findAllByRole("listitem");

const itemCalls = (calls: Call[]) =>
  calls.filter((c) => c.path.startsWith("/api/v1/library/items?"));

test("renders_cards_header_and_sidebar_counts", async () => {
  stubApi(base());
  renderApp("/movies");
  expect(await screen.findByRole("heading", { name: "Movies" })).toBeInTheDocument();
  const cards = await findCards();
  expect(cards).toHaveLength(2);
  expect(within(cards[0]!).getByRole("link", { name: "Akira" })).toHaveAttribute(
    "href",
    `/movies/${AKIRA}`,
  );
  expect(within(cards[1]!).getByText("1080p")).toBeInTheDocument();
  expect(within(cards[1]!).getByText("1999")).toBeInTheDocument();
  expect(within(cards[0]!).getByText("Anime")).toBeInTheDocument();
  expect(screen.getByText("8.0 GB")).toBeInTheDocument();
  const sidebar = screen.getByRole("navigation", { name: "Sidebar" });
  await waitFor(() =>
    expect(within(sidebar).getByRole("link", { name: /Movies/ })).toHaveTextContent("2"),
  );
  expect(within(sidebar).getByRole("link", { name: /TV Shows/ })).toHaveTextContent("5");
});

test("grid_cards_tilt_on_hover_and_reserve_two_title_lines", async () => {
  stubApi(base());
  renderApp("/movies");
  for (const card of await findCards()) {
    // daisyUI's `hover-3d` reads the pointer from exactly eight zones after the figure.
    const tilt = card.querySelector("a .hover-3d");
    expect(tilt?.firstElementChild?.tagName).toBe("FIGURE");
    expect(tilt?.children).toHaveLength(9);
    // A one-line title takes the room of two, so the badges line up across a row.
    const title = within(card).getByRole("heading");
    expect(title).toHaveClass("line-clamp-2", "min-h-[2lh]");
    expect(title.nextElementSibling).toHaveClass("mt-auto");
  }
});

test("restores_saved_filters_when_url_empty", async () => {
  const calls = stubApi(
    base({ library_listing: { movies: { sort: "year_desc", quality: "1080p" } } }),
  );
  const { router } = renderApp("/movies");
  await waitFor(() =>
    expect(router.state.location.search).toMatchObject({ sort: "year_desc", quality: "1080p" }),
  );
  await waitFor(() => expect(itemCalls(calls).length).toBeGreaterThan(0));
  const q = new URL(itemCalls(calls)[0]!.path, "http://x").searchParams;
  expect(q.get("type")).toBe("movie");
  expect(q.get("sort")).toBe("year_desc");
  expect(q.get("quality")).toBe("1080p");
  expect((screen.getByRole("combobox", { name: "Sort by" }) as HTMLSelectElement).value).toBe(
    "year_desc",
  );
});

test("changing_sort_saves_listing_preference", async () => {
  const calls = stubApi(
    base({ library_listing: { tv_shows: { sort: "next_aired_asc" } } }, "admin", {
      "PATCH /api/v1/accounts/me/preferences": (call: Call) => ({ body: call.body }),
    }),
  );
  const { router } = renderApp("/movies");
  const sort = await screen.findByRole("combobox", { name: "Sort by" });
  fireEvent.change(sort, { target: { value: "size_desc" } });
  await waitFor(() => expect(router.state.location.search).toMatchObject({ sort: "size_desc" }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
  // The other page's entry is kept: the server merges only the top level.
  expect(calls.find((c) => c.method === "PATCH")!.body).toEqual({
    library_listing: { tv_shows: { sort: "next_aired_asc" }, movies: { sort: "size_desc" } },
  });
});

test("tv_only_sort_keys_hidden_on_movies", async () => {
  stubApi(base());
  renderApp("/movies");
  const sort = await screen.findByRole("combobox", { name: "Sort by" });
  const values = within(sort)
    .getAllByRole("option")
    .map((o) => (o as HTMLOptionElement).value);
  expect(values).toContain("year_desc");
  expect(values).not.toContain("last_aired_desc");
  expect(values).not.toContain("episode_count_asc");
});

test("tv_page_offers_tv_sorts_and_episode_counts", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "GET /api/v1/library/items": {
        body: page([
          row({
            title: "Severance",
            category: "tv_show",
            episode_count: { downloaded: 2, expected: 3 },
            status: { state: "partial", monitored: true },
          }),
        ]),
      },
    }),
  );
  renderApp("/tv");
  expect(await screen.findByRole("heading", { name: "TV Shows" })).toBeInTheDocument();
  const sort = screen.getByRole("combobox", { name: "Sort by" });
  expect(within(sort).getByRole("option", { name: "Next Airing (Soon)" })).toBeInTheDocument();
  expect(await screen.findByText("2/3 episodes")).toBeInTheDocument();
  expect(new URL(itemCalls(calls)[0]!.path, "http://x").searchParams.get("type")).toBe("tv_show");
});

test("monitored_toggle_and_batch_monitor_for_editors", async () => {
  const calls = stubApi(
    base({}, "admin", {
      [`PATCH /api/v1/library/items/${MATRIX}`]: { body: {} },
      "POST /api/v1/library/items/batch/monitored": { body: { updated: 2 } },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(within(cards[1]!).getByRole("button", { name: "Unmonitor" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ monitored: false }),
  );

  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Monitor" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "POST")?.body).toEqual({
      ids: [AKIRA, MATRIX],
      monitored: true,
    }),
  );
  expect(await screen.findByText("2 items set to monitored")).toBeInTheDocument();
});

test("readonly_users_get_no_edit_controls", async () => {
  stubApi(base({}, "readonly"));
  renderApp("/movies");
  await findCards();
  expect(screen.queryByRole("button", { name: "Unmonitor" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Select" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Auto Search" })).toBeNull();
});

test("guest_users_get_no_batch_auto_search", async () => {
  stubApi(base({}, "guest"));
  renderApp("/movies");
  await findCards();
  expect(screen.queryByRole("button", { name: "Select" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Auto Search" })).toBeNull();
});

test("poster_fields_preference_controls_card_fields", async () => {
  stubApi(base({ poster_fields: ["quality", "content_rating"] }));
  renderApp("/movies");
  const cards = await findCards();
  expect(within(cards[1]!).getByText("1080p")).toBeInTheDocument();
  expect(within(cards[1]!).getByText("R")).toBeInTheDocument();
  expect(within(cards[1]!).queryByText("1999")).toBeNull();
  expect(within(cards[0]!).queryByText("Anime")).toBeNull();
});

test("extra_poster_fields_are_off_by_default", async () => {
  stubApi(base());
  renderApp("/movies");
  const card = within((await findCards())[1]!);
  for (const text of ["8.2", "2h 16m", "Action, Science Fiction", "Added Aug 18, 2026"]) {
    expect(card.queryByText(text)).toBeNull();
  }
});

test("extra_poster_fields_show_what_the_title_has", async () => {
  const rows = [
    row({ next_air_date: "2026-10-04" }),
    row({ id: AKIRA, title: "Akira", vote_average: 0, runtime: null, genres: [], total_size: 0 }),
  ];
  stubApi(
    base(
      { poster_fields: ["rating", "runtime", "genres", "size", "next_airing", "added"] },
      "admin",
      {
        "GET /api/v1/library/items": { body: page(rows) },
      },
    ),
  );
  renderApp("/movies");
  const cards = await findCards();
  const full = within(cards[0]!);
  for (const text of [
    "8.2",
    "2h 16m",
    "8.0 GB",
    "Action, Science Fiction",
    "Airs Oct 4, 2026",
    "Added Aug 18, 2026",
  ]) {
    expect(full.getByText(text)).toBeInTheDocument();
  }
  const bare = within(cards[1]!);
  expect(bare.getByText("Added Aug 18, 2026")).toBeInTheDocument();
  expect(bare.queryByTitle("Rating")).toBeNull();
  expect(bare.queryByTitle("Runtime")).toBeNull();
  expect(bare.queryByTitle("Size on disk")).toBeNull();
  expect(bare.queryByText(/^Airs/)).toBeNull();
});

test("poster_menu_saves_an_extra_field", async () => {
  const calls = stubApi(
    base({}, "admin", { "PATCH /api/v1/accounts/me/preferences": { body: {} } }),
  );
  renderApp("/movies");
  await findCards();
  fireEvent.click(screen.getByRole("checkbox", { name: "Genres" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({
      poster_fields: ["playback", "quality", "status", "category", "year", "episodes", "genres"],
    }),
  );
});

test("list_view_shows_rows", async () => {
  stubApi(base());
  renderApp("/movies");
  await findCards();
  fireEvent.click(screen.getByRole("radio", { name: "List" }));
  expect(await screen.findByRole("columnheader", { name: "Title" })).toBeInTheDocument();
  expect(screen.getAllByRole("row")).toHaveLength(3);
});

test("letter_jump_starts_at_letter_offset", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "GET /api/v1/library/items": (call: Call) => {
        const offset = Number(new URL(call.path, "http://x").searchParams.get("offset") ?? 0);
        return {
          body: page(offset === 0 ? [row({ id: AKIRA, title: "Akira" }), row({})] : [row({})], {
            total: 2,
            letter_offsets: { a: 0, m: 1 },
          }),
        };
      },
    }),
  );
  const { router } = renderApp("/movies");
  const bar = await screen.findByRole("navigation", { name: "Jump to letter" });
  await waitFor(() => expect(within(bar).getByRole("link", { name: "M" })).toBeInTheDocument());
  expect(within(bar).queryByRole("link", { name: "B" })).toBeNull();
  fireEvent.click(within(bar).getByRole("link", { name: "M" }));
  await waitFor(() => expect(router.state.location.search).toMatchObject({ letter: "m" }));
  await waitFor(() => expect(itemCalls(calls).some((c) => c.path.includes("offset=1"))).toBe(true));
});

test("loading_more_rows_and_letter_jumps_keep_the_scroll_position", async () => {
  // The bottom sentinel is visible once `reached` is set, as after scrolling to it.
  let reached = false;
  const observers = new Set<() => void>();
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      check = () => {
        if (reached) {
          this.cb([{ isIntersecting: true }]);
        }
      };
      constructor(private cb: (entries: { isIntersecting: boolean }[]) => void) {}
      observe() {
        observers.add(this.check);
      }
      disconnect() {
        observers.delete(this.check);
      }
    },
  );
  const scrollTo = vi.fn();
  vi.stubGlobal("scrollTo", scrollTo);
  // jsdom has no scrollIntoView.
  const scrollIntoView = vi.fn();
  Element.prototype.scrollIntoView = scrollIntoView;
  onTestFinished(() => {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  });
  const TOTAL = 80;
  stubApi(
    base({}, "admin", {
      "GET /api/v1/library/items": (call: Call) => {
        const q = new URL(call.path, "http://x").searchParams;
        const offset = Number(q.get("offset"));
        const count = Math.min(Number(q.get("limit")), TOTAL - offset);
        const rows = Array.from({ length: count }, (_, i) =>
          row({ id: `movie-${offset + i}`, title: `Movie ${offset + i}` }),
        );
        return { body: page(rows, { total: TOTAL, letter_offsets: { a: 0, m: 60 } }) };
      },
    }),
  );
  const { router } = renderApp("/movies");
  expect(await findCards()).toHaveLength(50);
  scrollTo.mockClear();

  reached = true;
  for (const check of [...observers]) {
    check();
  }
  await waitFor(() => expect(router.state.location.search).toMatchObject({ shown: 80 }));
  await waitFor(async () => expect(await findCards()).toHaveLength(80));
  await waitFor(() => expect(router.state.status).toBe("idle"));
  expect(scrollTo).not.toHaveBeenCalled();

  // A jump scrolls to the letter itself; the router must not scroll away from it.
  // The second M is already cached, so its scroll runs before the router renders.
  const bar = screen.getByRole("navigation", { name: "Jump to letter" });
  for (const letter of ["M", "A", "M"]) {
    scrollIntoView.mockClear();
    fireEvent.click(within(bar).getByRole("link", { name: letter }));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ letter: letter.toLowerCase() }),
    );
    await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(router.state.status).toBe("idle"));
    expect(scrollTo).not.toHaveBeenCalled();
  }

  // Another sort is another listing, which starts at the top.
  fireEvent.change(screen.getByRole("combobox", { name: "Sort by" }), {
    target: { value: "year_desc" },
  });
  await waitFor(() => expect(scrollTo).toHaveBeenCalled());
});

test("select_all_failure_is_flashed", async () => {
  const ok = base()["GET /api/v1/library/items"];
  stubApi(
    base({}, "admin", {
      "GET /api/v1/library/items": [
        ok,
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/movies");
  await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select All" }));
  expect(await screen.findByText("Something went wrong")).toBeInTheDocument();
  expect(screen.getByText("Select All")).toBeInTheDocument();
});

test("poster_shows_playback_progress_and_badges", async () => {
  const progress = (completion_percentage: number, watched: boolean) => ({
    position_seconds: 10,
    duration_seconds: 100,
    completion_percentage,
    watched,
  });
  const rows = [
    row({ id: AKIRA, title: "Akira", progress: progress(40, false) }),
    row({ progress: progress(95, true) }),
  ];
  stubApi(base({}, "admin", { "GET /api/v1/library/items": { body: page(rows) } }));
  renderApp("/movies");
  const cards = await findCards();
  expect(within(cards[0]!).getByText("Continue")).toBeInTheDocument();
  expect(within(cards[0]!).getByTestId("progress-bar").firstElementChild).toHaveStyle({
    width: "40%",
  });
  expect(within(cards[1]!).getByText("Watched")).toBeInTheDocument();
  expect(within(cards[1]!).queryByTestId("progress-bar")).toBeNull();
});

test("playback_badges_follow_the_poster_field", async () => {
  const rows = [
    row({
      progress: {
        position_seconds: 10,
        duration_seconds: 100,
        completion_percentage: 40,
        watched: false,
      },
    }),
  ];
  stubApi(
    base({ poster_fields: ["quality"] }, "admin", {
      "GET /api/v1/library/items": { body: page(rows) },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  expect(within(cards[0]!).queryByText("Continue")).toBeNull();
  // The bar is not part of the field, as in Elixir.
  expect(within(cards[0]!).getByTestId("progress-bar")).toBeInTheDocument();
});

test("grid_density_toggle_changes_columns_and_persists", async () => {
  window.localStorage.clear();
  stubApi(base());
  renderApp("/movies");
  const list = await screen.findByRole("list", { name: "Media items" });
  expect(list.className).toContain("sm:grid-cols-3");
  fireEvent.click(screen.getByRole("radio", { name: "Compact" }));
  await waitFor(() => expect(list.className).toContain("sm:grid-cols-4"));
  expect(window.localStorage.getItem("mydia_grid_density")).toBe("compact");
  fireEvent.click(screen.getByRole("radio", { name: "Dense" }));
  await waitFor(() => expect(list.className).toContain("sm:grid-cols-6"));
  expect(window.localStorage.getItem("mydia_grid_density")).toBe("dense");
  window.localStorage.clear();
});

test("category_override_marker_is_shown_on_rows", async () => {
  const rows = [
    row({ id: AKIRA, title: "Akira", category: "anime_movie", category_override: true }),
    row({ id: MATRIX, category_override: false }),
  ];
  stubApi(base({}, "admin", { "GET /api/v1/library/items": { body: page(rows) } }));
  renderApp("/movies");
  const cards = await findCards();
  expect(within(cards[0]!).getByTitle("Anime (Manual override)")).toBeInTheDocument();
  expect(within(cards[1]!).getByTitle("Movie (Auto-detected)")).toBeInTheDocument();
});

test("batch_edit_applies_episode_monitoring_to_shows_only", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/edit": { body: { updated: 1 } },
      "GET /api/v1/quality/profiles": { body: [] },
    }),
  );
  renderApp("/tv");
  let cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Edit" }));
  fireEvent.change(await screen.findByLabelText("Episode Monitoring"), {
    target: { value: "future" },
  });
  fireEvent.submit(document.getElementById("batch-edit-form")!);
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("/batch/edit"))?.body).toEqual({
      ids: [AKIRA],
      episode_monitoring: "future",
    }),
  );
  cleanup();

  renderApp("/movies");
  cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Edit" }));
  await screen.findByLabelText("Monitored Status");
  expect(screen.queryByLabelText("Episode Monitoring")).toBeNull();
});

test("batch_edit_and_reclassify_actions_call_the_api_and_flash", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/edit": { body: { updated: 1 } },
      "POST /api/v1/library/items/batch/reclassify": {
        body: { total: 2, updated: 1, skipped: 1, unchanged: 0 },
      },
      "GET /api/v1/quality/profiles": { body: [{ id: "p1", name: "HD" }] },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Edit" }));
  await screen.findByRole("option", { name: "HD" });
  fireEvent.change(screen.getByLabelText("Quality Profile"), { target: { value: "p1" } });
  fireEvent.change(screen.getByLabelText("Monitored Status"), { target: { value: "true" } });
  fireEvent.submit(document.getElementById("batch-edit-form")!);
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("/batch/edit"))?.body).toEqual({
      ids: [AKIRA],
      quality_profile_id: "p1",
      monitored: true,
    }),
  );
  expect(await screen.findByText("1 item updated successfully")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Re-classify" }));
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("/batch/reclassify"))?.body).toEqual({ ids: [AKIRA] }),
  );
  expect(
    await screen.findByText("Reclassified 1 item, 1 skipped (category override)"),
  ).toBeInTheDocument();
});

test("rescan_works_for_editors_and_handles_already_queued_conflict", async () => {
  const calls = stubApi(
    base({}, "user", {
      "POST /api/v1/library/scan": [
        { status: 202, body: { job_id: 1, conflict: true } },
        { status: 202, body: { job_id: 2, conflict: false } },
      ],
    }),
  );
  renderApp("/movies");
  await findCards();
  const rescan = screen.getByRole("button", { name: "Re-scan" });
  fireEvent.click(rescan);
  expect(await screen.findByText("A library scan is already queued")).toBeInTheDocument();
  // A deduped insert must not switch the UI into a scanning state.
  expect(screen.getByRole("button", { name: "Re-scan" })).toBeEnabled();
  expect(screen.queryByText("Scanning...")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Re-scan" }));
  expect(await screen.findByText("Library scan started...")).toBeInTheDocument();
  await waitFor(() => expect(screen.getByRole("button", { name: /Scanning/ })).toBeDisabled());
  expect(
    calls.filter((c) => c.method === "POST" && c.path === "/api/v1/library/scan"),
  ).toHaveLength(2);
});

test("batch_delete_removes_selected_items_and_flashes", async () => {
  const calls = stubApi(
    base({}, "admin", {
      [`DELETE /api/v1/library/items/${AKIRA}`]: {
        status: 200,
        body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
      },
      [`DELETE /api/v1/library/items/${MATRIX}`]: {
        status: 200,
        body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete 2 Items?" });
  expect(within(dialog).getByRole("radio", { name: /Delete from disk/ })).toBeChecked();
  expect(
    within(dialog).getByText(
      "Deletes each item's folder and everything in it. A folder that also holds other media is kept, and only the item's files are removed from it.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Everything" }));
  await waitFor(() => expect(calls.filter((c) => c.method === "DELETE")).toHaveLength(2));
  expect(calls.filter((c) => c.method === "DELETE").map((c) => c.path)).toEqual([
    `/api/v1/library/items/${AKIRA}?delete_files=true`,
    `/api/v1/library/items/${MATRIX}?delete_files=true`,
  ]);
  expect(await screen.findByText("2 items deleted from disk.")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
});

test("batch_delete_flashes_files_that_could_not_be_removed", async () => {
  stubApi(
    base({}, "admin", {
      [`DELETE /api/v1/library/items/${AKIRA}`]: {
        status: 200,
        body: { files_deleted: 0, files_failed: 1, folders_removed: [], folders_kept: [] },
      },
      [`DELETE /api/v1/library/items/${MATRIX}`]: {
        status: 200,
        body: {
          files_deleted: 1,
          files_failed: 0,
          folders_removed: [],
          folders_kept: [{ path: "/movies/Shared", reason: "blocked" }],
        },
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete 2 Items?" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Everything" }));
  expect(
    await screen.findByText(
      "2 items deleted, but 1 file could not be removed from disk. Check permissions and remove them manually. Kept /movies/Shared because it holds other media.",
    ),
  ).toBeInTheDocument();
});

test("batch_delete_can_choose_remove_from_library_only", async () => {
  const calls = stubApi(
    base({}, "admin", {
      [`DELETE /api/v1/library/items/${AKIRA}`]: {
        status: 200,
        body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete 1 Item?" });
  fireEvent.click(within(dialog).getByRole("radio", { name: /Remove from library only/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove from Library" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "DELETE")?.path).toBe(
      `/api/v1/library/items/${AKIRA}?delete_files=false`,
    ),
  );
  expect(
    await screen.findByText("1 item removed from library (files preserved)"),
  ).toBeInTheDocument();
});

test("batch_delete_keeps_what_failed_selected", async () => {
  stubApi(
    base({}, "admin", {
      [`DELETE /api/v1/library/items/${AKIRA}`]: {
        body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
      },
      [`DELETE /api/v1/library/items/${MATRIX}`]: {
        status: 500,
        body: { error: { code: "internal", message: "internal error" } },
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  fireEvent.click(await screen.findByRole("button", { name: "Delete Everything" }));
  expect(
    await screen.findByText(
      "1 item deleted from disk. 1 item could not be deleted and is still selected.",
    ),
  ).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select The Matrix" })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).not.toBeChecked();
});

test("a_failed_delete_leaves_a_newer_selection_alone", async () => {
  const deletion = lateReply(500);
  const calls = stubApi(
    base({}, "admin", { [`DELETE /api/v1/library/items/${MATRIX}`]: deletion.reply }),
  );
  renderApp("/movies");
  await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select The Matrix" }));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  fireEvent.click(await screen.findByRole("button", { name: "Delete Everything" }));
  await waitFor(() => expect(calls.some((c) => c.method === "DELETE")).toBe(true));
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "Select Akira" }));
  deletion.send({ error: { code: "internal", message: "internal error" } });
  expect(await screen.findByText("1 item could not be deleted.")).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select The Matrix" })).not.toBeChecked();
});

test("a_selection_changed_during_a_delete_only_loses_what_was_deleted", async () => {
  const deletion = lateReply(500);
  const calls = stubApi(
    base({}, "admin", {
      [`DELETE /api/v1/library/items/${AKIRA}`]: {
        body: { files_deleted: 1, files_failed: 0, folders_removed: [], folders_kept: [] },
      },
      [`DELETE /api/v1/library/items/${MATRIX}`]: deletion.reply,
    }),
  );
  renderApp("/movies");
  await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select The Matrix" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Akira" }));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  fireEvent.click(await screen.findByRole("button", { name: "Delete Everything" }));
  await waitFor(() => expect(calls.filter((c) => c.method === "DELETE")).toHaveLength(2));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  deletion.send({ error: { code: "internal", message: "internal error" } });
  expect(
    await screen.findByText("1 item deleted from disk. 1 item could not be deleted."),
  ).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Select The Matrix" })).not.toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).not.toBeChecked();
});

test("batch_refresh_queues_the_selection_and_says_what_was_skipped", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/metadata/items/batch/refresh": [
        { body: { queued: 1, already_queued: 0, skipped: 1 } },
        { body: { queued: 0, already_queued: 1, skipped: 0 } },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  for (const expected of [
    "Refreshing metadata for 1 item in the background. 1 item has no TMDB or TVDB match.",
    "These items are already being refreshed.",
    "Failed to refresh metadata",
  ]) {
    fireEvent.click(screen.getByRole("button", { name: "Select" }));
    fireEvent.click(within(cards[0]!).getByRole("checkbox"));
    fireEvent.click(within(cards[1]!).getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: "Refresh metadata" }));
    expect(await screen.findByText(expected)).toBeInTheDocument();
  }
  expect(calls.find((c) => c.path === "/api/v1/metadata/items/batch/refresh")?.body).toEqual({
    ids: [AKIRA, MATRIX],
  });
  // A failure keeps the selection, to try again.
  expect(within(cards[0]!).getByRole("checkbox")).toBeChecked();
});

test("shift_click_selects_and_clears_a_range", async () => {
  const ids = [1, 2, 3, 4, 5].map((n) => `00000000-0000-4000-8000-00000000b00${n}`);
  stubApi(
    base({}, "admin", {
      "GET /api/v1/library/items": {
        body: page(ids.map((id, i) => row({ id, title: `Movie ${i + 1}` }))),
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  const checked = () =>
    cards.map((card) => within(card).getByRole<HTMLInputElement>("checkbox").checked);
  fireEvent.click(within(cards[1]!).getByRole("button", { name: "Select Movie 2" }));
  fireEvent.click(within(cards[3]!).getByRole("checkbox"), { shiftKey: true });
  expect(checked()).toEqual([false, true, true, true, false]);
  // Backwards, from a poster, clearing: the range takes the clicked card's new state.
  fireEvent.click(within(cards[2]!).getByRole("link"), { shiftKey: true });
  expect(checked()).toEqual([false, true, false, false, false]);

  // Clearing the last selected one still leaves it the start of the next range.
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  expect(checked()).toEqual([false, false, false, false, false]);
  fireEvent.click(within(cards[3]!).getByRole("checkbox"), { shiftKey: true });
  expect(checked()).toEqual([false, true, true, true, false]);

  // A new selection has no earlier click to start a range from.
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[4]!).getByRole("checkbox"), { shiftKey: true });
  expect(checked()).toEqual([false, false, false, false, true]);
});

test("batch_auto_search_queues_selected_items_and_flashes_elixir_counts", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/search": {
        body: { queued: 2, skipped: 1, already_queued: 0, items: [] },
      },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  const before = itemCalls(calls).length;
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  const button = document.getElementById("batch-auto-search-btn")!;
  expect(button).toHaveAttribute("aria-label", "Auto Search");
  fireEvent.click(button);
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === "/api/v1/library/items/batch/search")
        ?.body,
    ).toEqual({
      ids: [AKIRA, MATRIX],
    }),
  );
  expect(
    await screen.findByText("Queued 2 searches, skipped 1 that does not need one"),
  ).toBeInTheDocument();
  expect(document.getElementById("batch-auto-search-btn")).toBeNull();
  await waitFor(() => expect(itemCalls(calls).length).toBeGreaterThan(before));
});

test("batch_auto_search_reports_already_queued_and_failure", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/search": [
        { body: { queued: 0, skipped: 0, already_queued: 2, items: [] } },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(document.getElementById("batch-auto-search-btn")!);
  expect(await screen.findByText("Already searching for these items")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(document.getElementById("batch-auto-search-btn")!);
  expect(await screen.findByText("Failed to queue searches")).toBeInTheDocument();
  expect(
    calls.filter((c) => c.method === "POST" && c.path === "/api/v1/library/items/batch/search"),
  ).toHaveLength(2);
});

test("batch_auto_search_reports_nothing_to_search_and_skipped_counts", async () => {
  const calls = stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/search": [
        { body: { queued: 0, skipped: 0, already_queued: 0, items: [] } },
        { body: { queued: 0, skipped: 2, already_queued: 0, items: [] } },
        { body: { queued: 1, skipped: 0, already_queued: 0, items: [] } },
      ],
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  for (const expected of [
    "Nothing to search",
    "Nothing to search. None of the 2 selected items need a search.",
    "Queued 1 search",
  ]) {
    fireEvent.click(screen.getByRole("button", { name: "Select" }));
    fireEvent.click(within(cards[0]!).getByRole("checkbox"));
    fireEvent.click(document.getElementById("batch-auto-search-btn")!);
    expect(await screen.findByText(expected)).toBeInTheDocument();
  }
  expect(
    calls.filter((c) => c.method === "POST" && c.path === "/api/v1/library/items/batch/search"),
  ).toHaveLength(3);
});

test("a_card_or_row_starts_selecting_with_itself_selected", async () => {
  stubApi(base());
  const { router } = renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(within(cards[0]!).getByRole("button", { name: "Select Akira" }));
  expect(within(cards[0]!).getByRole("checkbox", { name: "Select Akira" })).toBeChecked();
  expect(within(cards[1]!).getByRole("checkbox")).not.toBeChecked();
  // The badges and the hover button make room for the selection.
  expect(within(cards[1]!).queryByText("1080p")).toBeNull();
  expect(screen.queryByRole("button", { name: /^Select (Akira|The Matrix)$/ })).toBeNull();

  // Anywhere on the card toggles it, once.
  fireEvent.click(within(cards[1]!).getByRole("heading"));
  expect(within(cards[1]!).getByRole("checkbox")).toBeChecked();
  fireEvent.click(within(cards[1]!).getByRole("link"));
  expect(within(cards[1]!).getByRole("checkbox")).not.toBeChecked();
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));
  expect(within(cards[1]!).getByRole("checkbox")).toBeChecked();
  expect(router.state.location.pathname).toBe("/movies");

  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(screen.getByRole("radio", { name: "List" }));
  fireEvent.click(await screen.findByRole("button", { name: "Select The Matrix" }));
  expect(screen.getByRole("checkbox", { name: "Select The Matrix" })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).not.toBeChecked();
  fireEvent.click(screen.getByText("1988"));
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).toBeChecked();
});

test("a_viewer_who_cannot_edit_gets_no_hover_selection", async () => {
  stubApi(base({}, "readonly"));
  renderApp("/movies");
  await findCards();
  expect(screen.queryByRole("button", { name: "Select Akira" })).toBeNull();
});

test("batch_move_sends_the_selection_and_ends_it_once_items_move", async () => {
  const batch = "/api/v1/library/items/batch/move";
  const calls = stubApi(
    base({}, "admin", {
      [`POST ${batch}/targets`]: { body: { libraries: [{ id: "b", name: "Films B" }] } },
      [`POST ${batch}/preview`]: {
        body: { files: 2, bytes: 1024, hardlinked: 2, copied: 0, skipped: 0, examples: [] },
      },
      [`POST ${batch}`]: [
        {
          body: {
            library: "Films B",
            moving: 0,
            refusals: [{ reason: "move_in_progress", count: 2 }],
          },
        },
        { body: { library: "Films B", moving: 2, refusals: [] } },
      ],
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  expect(screen.getByRole("button", { name: "Move to library" })).toBeDisabled();
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(within(cards[1]!).getByRole("checkbox"));

  const move = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Move to library" }));
    const dialog = await screen.findByRole("dialog", { name: "Move to library" });
    expect(await within(dialog).findByText("2 hardlinked, 0 copied")).toBeInTheDocument();
    fireEvent.submit(dialog.querySelector("form")!);
  };
  await move();
  expect(
    await screen.findByText("2 items were not moved: a move is already running."),
  ).toBeInTheDocument();
  // Nothing moved, so the selection stays for another try.
  expect(within(cards[0]!).getByRole("checkbox")).toBeChecked();
  await move();
  expect(await screen.findByText("Moving 2 items to Films B")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(calls.filter((c) => c.path === batch).map((c) => c.body)).toEqual([
    { ids: [AKIRA, MATRIX], library_path_id: "b" },
    { ids: [AKIRA, MATRIX], library_path_id: "b" },
  ]);
});

test("escape_closes_the_move_dialog_with_the_selection", async () => {
  stubApi(
    base({}, "admin", {
      "POST /api/v1/library/items/batch/move/targets": { body: { libraries: [] } },
    }),
  );
  renderApp("/movies");
  const cards = await findCards();
  fireEvent.click(within(cards[0]!).getByRole("button", { name: "Select Akira" }));
  fireEvent.click(screen.getByRole("button", { name: "Move to library" }));
  expect(await screen.findByText("No other library can hold this.")).toBeInTheDocument();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(within(cards[0]!).getByRole("button", { name: "Select Akira" }));
  expect(screen.queryByRole("dialog")).toBeNull();
});

const ANIME = "00000000-0000-4000-8000-00000000c001";
const DOCS = "00000000-0000-4000-8000-00000000c002";
const SPIRITED = "00000000-0000-4000-8000-00000000a003";
const SPIRIT_SHOW = "00000000-0000-4000-8000-00000000a004";

/** Movies, TV and two sections: Anime keeps its titles out of Movies and TV, Docs does not. */
function otherPages(movies: unknown, extra: Record<string, unknown> = {}) {
  const spirited = row({ id: SPIRITED, title: "Spirited Away", category: "anime_movie" });
  const show = row({ id: SPIRIT_SHOW, title: "Spirit Show", category: "tv_show" });
  return base({}, "admin", {
    "GET /api/v1/collections/sections": {
      body: [
        { id: ANIME, name: "Anime", sidebar_icon: null, exclusive: true, count: 1 },
        { id: DOCS, name: "Docs", sidebar_icon: null, exclusive: false, count: 1 },
      ],
    },
    "GET /api/v1/library/items": (call: Call) => ({
      body: call.path.includes("type=tv_show") ? page([show]) : movies,
    }),
    [`GET /api/v1/collections/sections/${ANIME}/items`]: { body: page([spirited]) },
    ...extra,
  });
}

test("search_shows_title_matches_from_other_pages", async () => {
  const calls = stubApi(otherPages(page([row({ title: "The Spirit" })])));
  renderApp("/movies?q=spirit&quality=1080p");
  const other = await screen.findByRole("region", { name: "Also in your library" });
  const anime = within(other).getByRole("list", { name: "Anime" });
  expect(within(anime).getByRole("link", { name: "Spirited Away" })).toHaveAttribute(
    "href",
    `/movies/${SPIRITED}`,
  );
  const tv = within(other).getByRole("list", { name: "TV Shows" });
  expect(within(tv).getByRole("link", { name: "Spirit Show" })).toHaveAttribute(
    "href",
    `/tv/${SPIRIT_SHOW}`,
  );
  // Neither this page nor a section whose titles are on it.
  expect(within(other).queryByRole("list", { name: "Movies" })).toBeNull();
  expect(calls.some((c) => c.path.includes(`/sections/${DOCS}/items`))).toBe(false);
  // The search and filters go along.
  expect(within(other).getByRole("link", { name: "See all matches in Anime" })).toHaveAttribute(
    "href",
    `/sections/${ANIME}?q=spirit&quality=1080p`,
  );
  const sent = calls.find((c) => c.path.includes(`/sections/${ANIME}/items`))!;
  expect(sent.path).toContain("quality=1080p");
  // The page's own figures stay its own, and selecting is about its rows only.
  expect(document.querySelector("#library-item-count")).toHaveTextContent("1");
  expect(within(other).queryByRole("button")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Select" }));
  expect(screen.queryByRole("region", { name: "Also in your library" })).toBeNull();
});

test("other_pages_matches_stand_in_for_an_empty_result", async () => {
  stubApi(otherPages(page([])));
  renderApp("/movies?q=spirit");
  expect(await screen.findByRole("link", { name: "Spirited Away" })).toBeInTheDocument();
  expect(screen.getByText('No results for "spirit" in Movies.')).toBeInTheDocument();
});

test("other_pages_matches_come_before_description_matches_and_skip_their_own", async () => {
  stubApi(
    otherPages(
      page([row({ title: "The Spirit" }), row({ id: AKIRA, title: "Akira" })], {
        description_match_start: 1,
      }),
      {
        [`GET /api/v1/collections/sections/${ANIME}/items`]: {
          body: page([row({ id: SPIRITED, title: "Only its overview" })], {
            description_match_start: 0,
          }),
        },
      },
    ),
  );
  renderApp("/movies?q=spirit");
  const other = await screen.findByRole("region", { name: "Also in your library" });
  expect(within(other).queryByText("Only its overview")).toBeNull();
  const described = screen.getByRole("list", { name: "Matched in description" });
  expect(within(described).getByRole("link", { name: "Akira" })).toBeInTheDocument();
  expect(other.compareDocumentPosition(described)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  expect(await findCards()).toHaveLength(1);
});

test("other_pages_are_not_asked_without_a_search", async () => {
  const calls = stubApi(otherPages(page([row({})])));
  renderApp("/movies");
  await findCards();
  expect(calls.some((c) => c.path.includes("type=tv_show"))).toBe(false);
  expect(screen.queryByRole("region", { name: "Also in your library" })).toBeNull();
});

test("section_search_shows_matches_from_movies_and_tv", async () => {
  stubApi(
    otherPages(page([row({ title: "The Spirit" })]), {
      [`GET /api/v1/collections/sections/${ANIME}`]: {
        body: { collection: { id: ANIME, name: "Anime", owned: false }, rules_error: false },
      },
    }),
  );
  renderApp(`/sections/${ANIME}?q=spirit`);
  const other = await screen.findByRole("region", { name: "Also in your library" });
  expect(within(other).getByRole("list", { name: "Movies" })).toHaveTextContent("The Spirit");
  expect(within(other).getByRole("list", { name: "TV Shows" })).toHaveTextContent("Spirit Show");
  expect(within(other).queryByRole("list", { name: "Anime" })).toBeNull();
});

test("see_all_keeps_the_search_as_typed_and_skips_the_saved_filters", async () => {
  const routes = otherPages(page([]));
  stubApi({
    ...routes,
    "GET /api/v1/accounts/me": {
      body: {
        ...user("admin"),
        preferences: {
          ...user("admin").preferences,
          library_listing: { tv_shows: { quality: "2160p" } },
        },
      },
    },
  });
  const { router } = renderApp(`/movies?q=${encodeURIComponent('"1.0"')}`);
  fireEvent.click(await screen.findByRole("link", { name: "See all matches in TV Shows" }));
  expect(await screen.findByRole("heading", { name: "TV Shows", level: 1 })).toBeInTheDocument();
  expect(router.state.location.pathname).toBe("/tv");
  expect(router.state.location.search).toEqual({ q: "1.0" });
  // Still so for the same entry after the page rewrote its URL.
  fireEvent.change(screen.getByRole("textbox", { name: "Search media..." }), {
    target: { value: "spirit" },
  });
  await waitFor(() => expect(router.state.location.search).toEqual({ q: "spirit" }));
  expect(router.state.location.state).toMatchObject({ exactListing: true });
});

test("groups_drop_only_rows_on_screen_and_keep_matches_past_the_fetched_rows", () => {
  const group = (key: string, ids: number[], total = ids.length): MatchGroup => ({
    key,
    name: key,
    kind: "movies",
    icon: "hero-film",
    to: "/movies",
    search: {},
    rows: ids.map((id) => ({ id: String(id) }) as Row),
    total,
  });
  const upTo = (n: number) => Array.from({ length: n }, (_, i) => i);
  // The 13th match of the first group is not shown there, so the second keeps it.
  const [first, second] = withoutShown([group("a", upTo(13)), group("b", [0, 12])], []);
  expect(first).toMatchObject({ total: 13, rows: { length: 12 } });
  expect(second).toMatchObject({ total: 1, rows: [{ id: "12" }] });
  // Everything fetched is on screen: gone, unless more matches were not fetched.
  expect(withoutShown([group("a", upTo(3))], ["0", "1", "2"])).toEqual([]);
  expect(withoutShown([group("a", upTo(3), 4)], ["0", "1", "2"])).toMatchObject([
    { total: 1, rows: [] },
  ]);
});
