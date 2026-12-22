import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const LIST_ID = "00000000-0000-4000-8000-0000000000a1";
const LIST_TWO_ID = "00000000-0000-4000-8000-0000000000a2";
const COLLECTION_ID = "00000000-0000-4000-8000-0000000000c1";
const PROFILE_ID = "00000000-0000-4000-8000-0000000000d1";
const PATH_MOVIES = "00000000-0000-4000-8000-0000000000p1";
const PATH_TV = "00000000-0000-4000-8000-0000000000p2";
const PATH_MIXED = "00000000-0000-4000-8000-0000000000p3";
const ITEM_PENDING_ID = "00000000-0000-4000-8000-0000000000e1";
const ITEM_FAILED_ID = "00000000-0000-4000-8000-0000000000e2";
const ITEM_LIBRARY_ID = "00000000-0000-4000-8000-0000000000e3";

const sampleList = (over: Record<string, unknown> = {}) => ({
  id: LIST_ID,
  name: "TMDB Trending Movies",
  type: "tmdb_trending",
  media_type: "movie",
  enabled: true,
  sync_interval: 360,
  auto_add: false,
  monitored: true,
  list_url: null,
  config: {},
  last_synced_at: null,
  sync_error: null,
  quality_profile_id: null,
  library_path_id: null,
  target_collection_id: null,
  item_counts: { total: 3, pending: 2, in_library: 1, failed: 0 },
  inserted_at: "2026-12-15T00:00:00Z",
  updated_at: "2026-12-15T00:00:00Z",
  ...over,
});

const preset = (over: Record<string, unknown> = {}) => ({
  id: "tmdb_trending_movies",
  name: "TMDB Trending Movies",
  type: "tmdb_trending",
  media_type: "movie",
  description: "Movies trending on TMDB this week",
  configured: false,
  ...over,
});

const sampleItem = (over: Record<string, unknown> = {}) => ({
  id: ITEM_PENDING_ID,
  import_list_id: LIST_ID,
  tmdb_id: 329865,
  title: "Arrival",
  year: 2016,
  poster_path: null,
  poster_url: null,
  status: "pending",
  effective_status: "pending",
  in_library: false,
  skip_reason: null,
  discovered_at: "2026-12-15T10:00:00Z",
  media_item_id: null,
  inserted_at: "2026-12-15T10:00:00Z",
  updated_at: "2026-12-15T10:00:00Z",
  ...over,
});

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 0, tv_shows: 0 } },
    "GET /api/v1/settings/library-paths": { body: [] },
    "GET /api/v1/quality/profiles": { body: [] },
    "GET /api/v1/collections": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("import_lists_shows_rows_counts_badges_presets_and_errors", async () => {
  const listOne = sampleList({
    sync_error: "provider down",
    target_collection_id: COLLECTION_ID,
    last_synced_at: null,
  });
  const listTwo = sampleList({
    id: LIST_TWO_ID,
    name: "TMDB Trending TV Shows",
    type: "tmdb_trending",
    media_type: "tv_show",
    enabled: false,
    auto_add: true,
    item_counts: { total: 2, pending: 0, in_library: 2, failed: 0 },
  });
  stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": { body: [listOne, listTwo] },
      "GET /api/v1/import-lists/presets": {
        body: [
          preset({
            id: "tmdb_upcoming_movies",
            name: "TMDB Upcoming Movies",
            type: "tmdb_upcoming",
            description: "Upcoming movie releases",
            configured: false,
          }),
          preset({
            id: "tmdb_popular_tv",
            name: "TMDB Popular TV Shows",
            type: "tmdb_popular",
            media_type: "tv_show",
            configured: true,
          }),
        ],
      },
      "GET /api/v1/collections": { body: [{ id: COLLECTION_ID, name: "Watchlist" }] },
    }),
  );

  renderApp("/admin/import-lists");

  expect(
    await screen.findByRole("heading", { name: "Import Lists", level: 1 }),
  ).toBeInTheDocument();
  expect(screen.getByText("Lists that add media automatically")).toBeInTheDocument();
  expect(await screen.findByText("TMDB Trending Movies")).toBeInTheDocument();
  expect(screen.getByText("TMDB Trending · Movies · 6 hours · Synced Never")).toBeInTheDocument();
  expect(screen.getByText("provider down")).toBeInTheDocument();
  expect(screen.getByText("2 to add / 3 total")).toBeInTheDocument();
  expect(screen.getByText("Watchlist")).toBeInTheDocument();
  expect(screen.getByText("Auto-add")).toBeInTheDocument();
  expect(screen.getByText("2 items, all in library")).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: "Disable TMDB Trending Movies" })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Enable TMDB Trending TV Shows" })).not.toBeChecked();
  expect(screen.getByRole("button", { name: /2 pending/ })).toBeInTheDocument();

  expect(screen.getByRole("button", { name: "TMDB Upcoming Movies" })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "TMDB Popular TV Shows" })).not.toBeInTheDocument();
});

test("import_lists_toggle_sync_sync_all_add_pending_and_delete", async () => {
  let rows = [sampleList({ item_counts: { total: 3, pending: 2, in_library: 1, failed: 0 } })];
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": () => ({ body: rows }),
      "GET /api/v1/import-lists/presets": { body: [] },
      [`POST /api/v1/import-lists/${LIST_ID}/toggle`]: () => {
        rows = [{ ...rows[0]!, enabled: false }];
        return { body: rows[0] };
      },
      [`POST /api/v1/import-lists/${LIST_ID}/sync`]: {
        status: 202,
        body: { job_id: 1, conflict: false },
      },
      "POST /api/v1/import-lists/sync": { status: 202, body: { count: 1 } },
      [`POST /api/v1/import-lists/${LIST_ID}/items/add-pending`]: { body: { added: 2, failed: 0 } },
      [`DELETE /api/v1/import-lists/${LIST_ID}`]: () => {
        rows = [];
        return { status: 204 };
      },
    }),
  );

  renderApp("/admin/import-lists");
  expect(await screen.findByText("TMDB Trending Movies")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("checkbox", { name: "Disable TMDB Trending Movies" }));
  expect(await screen.findByText("TMDB Trending Movies disabled")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/import-lists/${LIST_ID}/toggle`),
  ).toBe(true);

  fireEvent.click(screen.getByRole("button", { name: "Sync" }));
  expect(await screen.findByText("Sync started for TMDB Trending Movies")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/import-lists/${LIST_ID}/sync`),
  ).toBe(true);

  fireEvent.click(screen.getByRole("button", { name: "Sync All" }));
  expect(await screen.findByText("Sync started for 1 list")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/import-lists/sync")).toBe(
    true,
  );

  fireEvent.click(screen.getByRole("button", { name: /2 pending/ }));
  expect(await screen.findByText("Added 2 items to library")).toBeInTheDocument();
  expect(
    calls.some(
      (c) => c.method === "POST" && c.path === `/api/v1/import-lists/${LIST_ID}/items/add-pending`,
    ),
  ).toBe(true);

  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(confirm).toHaveBeenCalledWith("Are you sure you want to delete this import list?");
  confirm.mockRestore();
  expect(await screen.findByText("TMDB Trending Movies deleted")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/import-lists/${LIST_ID}`),
  ).toBe(true);
  await waitFor(() => expect(screen.queryByText("TMDB Trending Movies")).not.toBeInTheDocument());
});

test("import_lists_preset_enable_flow_sends_auto_add_choice", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": { body: [] },
      "GET /api/v1/import-lists/presets": {
        body: [
          preset({ id: "tmdb_trending_movies", name: "TMDB Trending Movies", configured: false }),
        ],
      },
      "POST /api/v1/import-lists/presets/tmdb_trending_movies": (call: Call) => {
        const body = call.body;
        const autoAdd =
          body &&
          typeof body === "object" &&
          "auto_add" in body &&
          typeof body.auto_add === "boolean"
            ? body.auto_add
            : undefined;
        return {
          status: 201,
          body: sampleList({
            name: "TMDB Trending Movies",
            auto_add: autoAdd === true,
            type: "tmdb_trending",
            media_type: "movie",
          }),
        };
      },
    }),
  );

  renderApp("/admin/import-lists");
  fireEvent.click(await screen.findByRole("button", { name: "TMDB Trending Movies" }));
  let dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Enable TMDB Trending Movies?")).toBeInTheDocument();
  expect(
    within(dialog).getByText("How would you like to handle new items from this list?"),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: /No, I'll review first/ }));
  expect(
    await screen.findByText(
      "TMDB Trending Movies enabled and syncing (you'll review items before adding)",
    ),
  ).toBeInTheDocument();
  expect(
    calls.find((c) => c.path === "/api/v1/import-lists/presets/tmdb_trending_movies")?.body,
  ).toEqual({ auto_add: false });

  fireEvent.click(screen.getByRole("button", { name: "TMDB Trending Movies" }));
  dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: /Yes, auto-add new items/ }));
  expect(
    await screen.findByText("TMDB Trending Movies enabled with auto-add and syncing"),
  ).toBeInTheDocument();
  expect(
    calls.filter((c) => c.path === "/api/v1/import-lists/presets/tmdb_trending_movies").at(-1)
      ?.body,
  ).toEqual({ auto_add: true });
});

test("import_list_create_validates_tests_payload_and_edits", async () => {
  let rows = [
    sampleList({
      id: LIST_ID,
      name: "TMDB List",
      type: "tmdb_list",
      list_url: "12345",
      config: { list_url: "12345" },
      sync_interval: 360,
    }),
  ];
  const created = sampleList({
    id: LIST_TWO_ID,
    name: "My List",
    type: "tmdb_list",
    media_type: "tv_show",
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": () => ({ body: rows }),
      "GET /api/v1/import-lists/presets": { body: [] },
      "GET /api/v1/quality/profiles": { body: [{ id: PROFILE_ID, name: "HD-1080p" }] },
      "GET /api/v1/settings/library-paths": {
        body: [
          { id: PATH_MOVIES, path: "/movies", type: "movies" },
          { id: PATH_TV, path: "/tv", type: "series" },
          { id: PATH_MIXED, path: "/mixed", type: "mixed" },
        ],
      },
      "GET /api/v1/collections": { body: [{ id: COLLECTION_ID, name: "Watchlist" }] },
      "POST /api/v1/import-lists/test-connection": {
        body: { ok: true, item_count: 3, sample_items: [], error: null },
      },
      "POST /api/v1/import-lists": () => {
        rows = [created, ...rows];
        return { status: 201, body: created };
      },
      [`PATCH /api/v1/import-lists/${LIST_ID}`]: (call: Call) => {
        const body = call.body as Record<string, unknown>;
        rows = [{ ...rows[0]!, name: String(body.name) }];
        return { body: rows[0] };
      },
    }),
  );

  renderApp("/admin/import-lists");
  expect(await screen.findByText("TMDB List")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "New TMDB List" }));
  let dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Create Import List")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
  expect(await within(dialog).findByText("Name: can't be blank")).toBeInTheDocument();
  expect(within(dialog).getByText("List Source: can't be blank")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/import-lists")).toBe(false);

  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "My List" } });
  fireEvent.change(within(dialog).getByLabelText("List Source"), {
    target: { value: "tmdb_list" },
  });
  expect(within(dialog).getByLabelText("TMDB List ID")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
  expect(await within(dialog).findByText("TMDB List ID: can't be blank")).toBeInTheDocument();

  fireEvent.change(within(dialog).getByLabelText("TMDB List ID"), { target: { value: "12345" } });
  fireEvent.change(within(dialog).getByLabelText("Media Type"), { target: { value: "tv_show" } });
  fireEvent.change(within(dialog).getByLabelText("Sync Interval"), { target: { value: "720" } });
  fireEvent.change(within(dialog).getByLabelText("Quality Profile (Optional)"), {
    target: { value: PROFILE_ID },
  });
  const pathSelect = within(dialog).getByLabelText("Library Path (Optional)") as HTMLSelectElement;
  expect(within(pathSelect).queryByRole("option", { name: "/movies" })).not.toBeInTheDocument();
  expect(within(pathSelect).getByRole("option", { name: "/tv" })).toBeInTheDocument();
  expect(within(pathSelect).getByRole("option", { name: "/mixed" })).toBeInTheDocument();
  fireEvent.change(pathSelect, { target: { value: PATH_TV } });
  fireEvent.change(within(dialog).getByLabelText("Target Collection (Optional)"), {
    target: { value: COLLECTION_ID },
  });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "Monitor new items" }));

  fireEvent.click(within(dialog).getByRole("button", { name: "Test Connection" }));
  expect(
    await within(dialog).findByText("Connection successful: 3 items found"),
  ).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/import-lists/test-connection")?.body).toEqual({
    type: "tmdb_list",
    media_type: "tv_show",
    list_url: "12345",
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
  expect(await screen.findByText("Import list created")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/import-lists")?.body).toEqual(
    {
      name: "My List",
      type: "tmdb_list",
      media_type: "tv_show",
      list_url: "12345",
      sync_interval: 720,
      quality_profile_id: PROFILE_ID,
      library_path_id: PATH_TV,
      target_collection_id: COLLECTION_ID,
      auto_add: false,
      monitored: false,
      enabled: true,
    },
  );

  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  const row = (await screen.findByText("TMDB List")).closest('[id^="import-list-"]') as HTMLElement;
  fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Edit Import List")).toBeInTheDocument();
  expect(within(dialog).getByLabelText("List Type")).toHaveValue("TMDB List");
  expect(within(dialog).getByLabelText("Media Type")).toHaveValue("Movies");
  expect(within(dialog).getByLabelText("TMDB List ID")).toHaveValue("12345");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Renamed" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Import list updated")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "PATCH" && c.path === `/api/v1/import-lists/${LIST_ID}`)?.body,
  ).toMatchObject({
    name: "Renamed",
    list_url: "12345",
    sync_interval: 360,
    auto_add: false,
    monitored: true,
    enabled: true,
  });
});

test("import_list_items_filters_add_reset_and_ignore", async () => {
  const pending = sampleItem({
    id: ITEM_PENDING_ID,
    title: "Arrival",
    effective_status: "pending",
  });
  const failed = sampleItem({
    id: ITEM_FAILED_ID,
    tmdb_id: 438631,
    title: "Dune",
    year: 2021,
    effective_status: "failed",
    status: "failed",
    skip_reason: "Failed to fetch metadata",
  });
  const inLibrary = sampleItem({
    id: ITEM_LIBRARY_ID,
    tmdb_id: 949,
    title: "Heat",
    year: 1995,
    effective_status: "in_library",
    status: "added",
    in_library: true,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": { body: [sampleList()] },
      "GET /api/v1/import-lists/presets": { body: [] },
      [`GET /api/v1/import-lists/${LIST_ID}/items`]: (call: Call) => {
        if (call.path.includes("status=all")) {
          return { body: [pending, failed, inLibrary] };
        }
        if (call.path.includes("status=in_library")) {
          return { body: [inLibrary] };
        }
        return { body: [pending] };
      },
      [`GET /api/v1/import-lists/${LIST_ID}/items/count`]: { body: { count: 3 } },
      [`POST /api/v1/import-lists/${LIST_ID}/items/${ITEM_PENDING_ID}/add`]: {
        body: { ...pending, in_library: true, effective_status: "in_library", status: "added" },
      },
      [`POST /api/v1/import-lists/${LIST_ID}/items/add-pending`]: { body: { added: 2, failed: 0 } },
      [`POST /api/v1/import-lists/${LIST_ID}/items/${ITEM_FAILED_ID}/reset`]: {
        body: { ...failed, effective_status: "pending", status: "pending", skip_reason: null },
      },
      [`POST /api/v1/import-lists/${LIST_ID}/items/${ITEM_FAILED_ID}/ignore`]: {
        body: { ...failed, skip_reason: "Ignored by admin" },
      },
    }),
  );

  renderApp("/admin/import-lists");
  fireEvent.click(await screen.findByRole("button", { name: "Items" }));
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("TMDB Trending Movies - Items")).toBeInTheDocument();
  expect(await within(dialog).findByText("Arrival")).toBeInTheDocument();
  expect(within(dialog).getByRole("tab", { name: "To add" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  expect(calls.some((c) => c.path === `/api/v1/import-lists/${LIST_ID}/items?status=to_add`)).toBe(
    true,
  );

  const pendingTile = document.getElementById(`import-list-item-${ITEM_PENDING_ID}`)!;
  fireEvent.click(within(pendingTile).getByRole("button", { name: /Add/ }));
  expect(await screen.findByText("Arrival added to library")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path.includes(`/items/${ITEM_PENDING_ID}/add`)),
  ).toBe(true);

  fireEvent.click(within(dialog).getByRole("button", { name: "Add All Pending to Library" }));
  expect(await screen.findByText("Added 2 items to library")).toBeInTheDocument();
  expect(
    calls.some(
      (c) => c.method === "POST" && c.path === `/api/v1/import-lists/${LIST_ID}/items/add-pending`,
    ),
  ).toBe(true);

  fireEvent.click(within(dialog).getByRole("tab", { name: "All" }));
  expect(await within(dialog).findByText("Dune")).toBeInTheDocument();
  expect(within(dialog).getByText("Failed to fetch metadata")).toBeInTheDocument();
  expect(await within(dialog).findByText("Heat")).toBeInTheDocument();

  const failedTile = document.getElementById(`import-list-item-${ITEM_FAILED_ID}`)!;
  fireEvent.click(within(failedTile).getByRole("button", { name: "Reset" }));
  await waitFor(() =>
    expect(
      calls.some(
        (c) =>
          c.method === "POST" &&
          c.path === `/api/v1/import-lists/${LIST_ID}/items/${ITEM_FAILED_ID}/reset`,
      ),
    ).toBe(true),
  );
  fireEvent.click(within(failedTile).getByRole("button", { name: "Ignore" }));
  await waitFor(() =>
    expect(
      calls.some(
        (c) =>
          c.method === "POST" &&
          c.path === `/api/v1/import-lists/${LIST_ID}/items/${ITEM_FAILED_ID}/ignore`,
      ),
    ).toBe(true),
  );

  fireEvent.click(within(dialog).getByRole("tab", { name: "In library" }));
  await waitFor(() =>
    expect(
      calls.some((c) => c.path === `/api/v1/import-lists/${LIST_ID}/items?status=in_library`),
    ).toBe(true),
  );
});

test("import_lists_handles_all_owned_items_and_empty_items_states", async () => {
  const list = sampleList({ item_counts: { total: 2, pending: 0, in_library: 2, failed: 0 } });
  stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": { body: [list] },
      "GET /api/v1/import-lists/presets": { body: [] },
      [`GET /api/v1/import-lists/${LIST_ID}/items`]: (call: Call) => {
        if (call.path.includes("status=to_add")) {
          return { body: [] };
        }
        return { body: [] };
      },
      [`GET /api/v1/import-lists/${LIST_ID}/items/count`]: { body: { count: 2 } },
    }),
  );

  renderApp("/admin/import-lists");
  fireEvent.click(await screen.findByRole("button", { name: "Items" }));
  const dialog = await screen.findByRole("dialog");
  expect(
    await within(dialog).findByText("Everything on this list is already in your library."),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("tab", { name: "All" }));
  expect(
    await within(dialog).findByText("No items found. Sync the list to fetch items."),
  ).toBeInTheDocument();
});

test("import_lists_shows_disabled_empty_and_error_states", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": {
        status: 403,
        body: { error: { code: "disabled", message: "Import Lists is currently disabled" } },
      },
      "GET /api/v1/import-lists/presets": {
        status: 403,
        body: { error: { code: "disabled", message: "Import Lists is currently disabled" } },
      },
    }),
  );
  renderApp("/admin/import-lists");
  expect(await screen.findByText("Import Lists is currently disabled")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "New TMDB List" })).not.toBeInTheDocument();
});

test("import_lists_shows_empty_state_and_all_presets_enabled", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": { body: [] },
      "GET /api/v1/import-lists/presets": {
        body: [
          preset({ id: "tmdb_trending_movies", configured: true }),
          preset({
            id: "tmdb_trending_tv",
            name: "TMDB Trending TV Shows",
            media_type: "tv_show",
            configured: true,
          }),
        ],
      },
    }),
  );
  renderApp("/admin/import-lists");
  expect(
    await screen.findByText(
      "No import lists configured. Enable a preset above or create a custom list.",
    ),
  ).toBeInTheDocument();
  expect(screen.getByText("All presets enabled")).toBeInTheDocument();
});

test("import_lists_shows_error_state", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/import-lists": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
      "GET /api/v1/import-lists/presets": { body: [] },
    }),
  );
  renderApp("/admin/import-lists");
  expect(await screen.findByRole("alert")).toHaveTextContent("An error occurred");
});
