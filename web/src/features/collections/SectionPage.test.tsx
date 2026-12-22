import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, stubApi } from "../../test/app";
import { AKIRA, base, collection, MANUAL, MATRIX, SMART } from "./fixtures";

afterEach(() => vi.unstubAllGlobals());

const row = (over: Record<string, unknown>) => ({
  id: MATRIX,
  title: "The Matrix",
  original_title: null,
  year: 1999,
  category: "movie",
  content_rating: null,
  monitored: true,
  poster_path: null,
  resolutions: [],
  status: { state: "downloaded", monitored: true },
  total_size: 0,
  added_at: "2026-08-18T21:01:36Z",
  episode_count: null,
  show_status: null,
  last_air_date: null,
  next_air_date: null,
  ...over,
});

const listing = (rows: unknown[]) => ({
  rows,
  total: rows.length,
  total_size: 0,
  letter_offsets: {},
  description_match_start: null,
});

const anime = collection({
  id: SMART,
  name: "Anime",
  type: "smart",
  pinned: true,
  exclusive: true,
  exclusive_eligible: true,
  sidebar_icon: "hero-sparkles",
});

test("section_lists_items_and_shows_in_sidebar", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections/sections": {
        body: [
          { id: SMART, name: "Anime", sidebar_icon: "hero-sparkles", exclusive: true, count: 1 },
        ],
      },
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: { collection: anime, rules_error: false },
      },
      [`GET /api/v1/collections/sections/${SMART}/items`]: {
        body: listing([row({ id: AKIRA, title: "Akira", category: "anime_movie" })]),
      },
    }),
  );
  const { router } = renderApp(`/sections/${SMART}`);
  expect(await screen.findByRole("heading", { name: "Anime", level: 1 })).toBeInTheDocument();
  const cards = await within(
    await screen.findByRole("list", { name: "Media items" }),
  ).findAllByRole("listitem");
  expect(cards).toHaveLength(1);
  expect(within(cards[0]!).getByRole("link", { name: "Akira" })).toHaveAttribute(
    "href",
    `/movies/${AKIRA}`,
  );
  // No library filter on a section.
  expect(screen.queryByRole("combobox", { name: "Library" })).not.toBeInTheDocument();

  const sidebar = screen.getByRole("navigation", { name: "Sidebar" });
  const link = await within(sidebar).findByRole("link", { name: /Anime/ });
  expect(link).toHaveAttribute("href", `/sections/${SMART}`);
  expect(link).toHaveAttribute("aria-current", "page");
  expect(within(sidebar).getByRole("link", { name: "Add section" })).toHaveAttribute(
    "href",
    "/sections/new",
  );
  expect(within(sidebar).getByRole("link", { name: "Collections" })).toHaveAttribute(
    "href",
    "/collections",
  );

  // Filters go to the section's own items and stay in its URL.
  fireEvent.change(screen.getByRole("combobox", { name: "Sort by" }), {
    target: { value: "year_desc" },
  });
  await waitFor(() => expect(router.state.location.search).toMatchObject({ sort: "year_desc" }));
  await waitFor(() =>
    expect(
      calls.some(
        (c) =>
          c.path.startsWith(`/api/v1/collections/sections/${SMART}/items?`) &&
          c.path.includes("sort=year_desc"),
      ),
    ).toBe(true),
  );
  expect(calls.some((c) => c.path.startsWith("/api/v1/library/items"))).toBe(false);
});

test("section_settings_save_name_icon_and_exclusive", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: { collection: anime, rules_error: false },
      },
      [`GET /api/v1/collections/sections/${SMART}/items`]: { body: listing([]) },
      [`PATCH /api/v1/collections/sections/${SMART}`]: { body: anime },
    }),
  );
  renderApp(`/sections/${SMART}`);
  fireEvent.click(await screen.findByRole("button", { name: "Section settings" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByDisplayValue("Anime"), {
    target: { value: "Japanimation" },
  });
  fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "hero-tv" } });
  const toggle = within(dialog).getByRole("checkbox", { name: "Keep these out of Movies and TV" });
  expect(toggle).toBeChecked();
  fireEvent.click(toggle);
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Section updated")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PATCH")!.body).toEqual({
    name: "Japanimation",
    sidebar_icon: "hero-tv",
    exclusive: false,
  });
});

test("section_settings_only_for_owner_and_exclusive_only_when_eligible", async () => {
  stubApi(
    base("user", {
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: {
          collection: { ...anime, owned: false, exclusive_eligible: false },
          rules_error: false,
        },
      },
      [`GET /api/v1/collections/sections/${SMART}/items`]: { body: listing([]) },
    }),
  );
  renderApp(`/sections/${SMART}`);
  expect(await screen.findByRole("heading", { name: "Anime", level: 1 })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Section settings" })).not.toBeInTheDocument();
});

test("section_with_unreadable_rules_shows_error_state", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: { collection: anime, rules_error: true },
      },
    }),
  );
  renderApp(`/sections/${SMART}`);
  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent(
    "This section's rules can't be read, so it has nothing to show. Edit the collection to fix them.",
  );
  expect(within(alert).getByRole("link", { name: "Edit rules" })).toHaveAttribute(
    "href",
    `/collections/${SMART}`,
  );
  expect(screen.getByText("No media found")).toBeInTheDocument();
  expect(calls.some((c) => c.path.includes("/items"))).toBe(false);
});

test("unknown_section_is_no_longer_available", async () => {
  stubApi(base("user"));
  renderApp(`/sections/${MANUAL}`);
  expect(await screen.findByText("That section is no longer available.")).toBeInTheDocument();
});

test("new_section_adds_preset_and_opens_it", async () => {
  const calls = stubApi(
    base("user", {
      "GET /api/v1/collections/sections/presets": {
        body: [
          {
            key: "anime",
            name: "Anime",
            description: "x",
            icon: "hero-bolt",
            exclusive: true,
            rules: {},
          },
          {
            key: "documentaries",
            name: "Documentaries",
            description: "y",
            icon: "hero-book-open",
            exclusive: false,
            rules: {},
          },
        ],
      },
      "POST /api/v1/collections/sections": { body: anime },
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: { collection: anime, rules_error: false },
      },
      [`GET /api/v1/collections/sections/${SMART}/items`]: { body: listing([]) },
    }),
  );
  const { router } = renderApp("/sections/new");
  expect(await screen.findByRole("heading", { name: "Add a section" })).toBeInTheDocument();
  expect(
    await screen.findByText("Japanese animation, movies and series, out of Movies and TV."),
  ).toBeInTheDocument();
  expect(screen.getByRole("link", { name: /Custom/ })).toHaveAttribute("href", "/collections");
  fireEvent.click(screen.getByRole("button", { name: /Anime/ }));
  await waitFor(() => expect(router.state.location.pathname).toBe(`/sections/${SMART}`));
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({ preset: "anime" });
});

test("listing_adds_selection_to_a_manual_collection", async () => {
  const calls = stubApi(
    base("user", {
      "GET /api/v1/settings/library-paths/options": { body: [] },
      "GET /api/v1/library/items": { body: listing([row({}), row({ id: AKIRA, title: "Akira" })]) },
      "GET /api/v1/collections": {
        body: [
          collection(),
          collection({ id: SMART, name: "Eighties", type: "smart" }),
          collection({ id: "00000000-0000-4000-8000-00000000c003", name: "Theirs", owned: false }),
        ],
      },
      [`POST /api/v1/collections/${MANUAL}/items`]: { body: { added: 1 } },
    }),
  );
  renderApp("/movies");
  const cards = await within(
    await screen.findByRole("list", { name: "Media items" }),
  ).findAllByRole("listitem");
  fireEvent.click(screen.getByRole("button", { name: /Select/ }));
  fireEvent.click(within(cards[0]!).getByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: "Add to Collection" }));
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("1 item selected")).toBeInTheDocument();
  // Only the user's own manual collections are targets.
  await within(dialog).findByText("Weekend");
  expect(within(dialog).queryByText("Eighties")).not.toBeInTheDocument();
  expect(within(dialog).queryByText("Theirs")).not.toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: /Weekend/ }));
  expect(await screen.findByText("Added 1 item to Weekend")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({ media_item_ids: [MATRIX] });
});
