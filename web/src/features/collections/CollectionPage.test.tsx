import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { lateReply, renderApp, stubApi } from "../../test/app";
import { AKIRA, base, collection, MANUAL, MATRIX, SMART } from "./fixtures";

afterEach(() => vi.unstubAllGlobals());

const ITEMS = {
  items: [
    { id: MATRIX, title: "The Matrix", year: 1999, type: "movie", poster_path: "/matrix.jpg" },
    { id: AKIRA, title: "Akira", year: 1988, type: "movie", poster_path: null },
  ],
  total: 2,
};

test("shows_items_and_removes_one", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection({ description: "Friday picks" }) },
      [`GET /api/v1/collections/${MANUAL}/items`]: [
        { body: ITEMS },
        { body: { items: [ITEMS.items[1]], total: 1 } },
      ],
      [`DELETE /api/v1/collections/${MANUAL}/items/${MATRIX}`]: { status: 204 },
    }),
  );
  renderApp(`/collections/${MANUAL}`);
  expect(await screen.findByRole("heading", { name: "Weekend" })).toBeInTheDocument();
  expect(screen.getByText("Friday picks")).toBeInTheDocument();
  const grid = await waitFor(() => document.getElementById("collection-items")!);
  const cards = Array.from(grid.children) as HTMLElement[];
  expect(cards).toHaveLength(2);
  expect(
    within(cards[0]!).getByRole("heading", { level: 3, name: "The Matrix" }),
  ).toBeInTheDocument();
  expect(cards[0]!.querySelector("a")).toHaveAttribute("href", `/movies/${MATRIX}`);
  expect(screen.getByText("2 items")).toBeInTheDocument();

  fireEvent.click(within(cards[0]!).getByRole("button", { name: "Remove from collection" }));
  expect(await screen.findByText("Item removed from collection")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE" && c.path.endsWith(`/items/${MATRIX}`))).toBe(
    true,
  );
  await waitFor(() =>
    expect(document.getElementById("collection-items")!.children).toHaveLength(1),
  );
});

test("selects_items_and_removes_them_together", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: [
        { body: ITEMS },
        { body: ITEMS },
        { body: { items: [], total: 0 } },
      ],
      [`POST /api/v1/collections/${MANUAL}/items/remove`]: { body: { removed: 2 } },
    }),
  );
  const { router } = renderApp(`/collections/${MANUAL}`);
  fireEvent.click(await screen.findByRole("button", { name: "Select The Matrix" }));
  expect(screen.getByRole("checkbox", { name: "Select The Matrix" })).toBeChecked();
  // The per-card remove button makes room for the selection.
  expect(screen.getAllByRole("button", { name: "Remove from collection" })).toHaveLength(1);

  // A card's link selects instead of opening the title.
  const second = document.getElementById("collection-items")!.children[1] as HTMLElement;
  fireEvent.click(within(second).getByRole("link"));
  expect(within(second).getByRole("checkbox")).toBeChecked();
  fireEvent.click(within(second).getByRole("link"));
  expect(router.state.location.pathname).toBe(`/collections/${MANUAL}`);
  fireEvent.click(screen.getByRole("button", { name: "Select all 2" }));
  await waitFor(() => expect(within(second).getByRole("checkbox")).toBeChecked());

  fireEvent.click(screen.getByRole("button", { name: "Remove from collection" }));
  const dialog = await screen.findByRole("dialog", {
    name: "Remove 2 items from this collection?",
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("2 items removed from collection")).toBeInTheDocument();
  expect(calls.find((c) => c.path.endsWith("/items/remove"))?.body).toEqual({
    media_item_ids: ITEMS.items.map((i) => i.id),
  });
  expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
});

test("answers_for_an_ended_selection_leave_the_next_one_alone", async () => {
  const members = lateReply();
  const removal = lateReply();
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: [
        { body: ITEMS },
        members.reply,
        { body: ITEMS },
      ],
      [`POST /api/v1/collections/${MANUAL}/items/remove`]: removal.reply,
    }),
  );
  renderApp(`/collections/${MANUAL}`);
  fireEvent.click(await screen.findByRole("button", { name: "Select The Matrix" }));
  const cards = [...document.getElementById("collection-items")!.children] as HTMLElement[];
  const box = (n: number) => within(cards[n]!).getByRole("checkbox");
  const reselect = (n: number) => {
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Select" }));
    fireEvent.click(box(n));
  };

  fireEvent.click(screen.getByRole("button", { name: "Select all 2" }));
  await waitFor(() => expect(calls.filter((c) => c.path.includes("/items"))).toHaveLength(2));
  reselect(0);
  members.send(ITEMS);
  await waitFor(() => expect(screen.getByRole("button", { name: "Select all 2" })).toBeEnabled());
  expect(box(0)).toBeChecked();
  expect(box(1)).not.toBeChecked();

  fireEvent.click(screen.getByRole("button", { name: "Remove from collection" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/items/remove"))).toBe(true));
  reselect(1);
  removal.send({ removed: 1 });
  expect(await screen.findByText("1 item removed from collection")).toBeInTheDocument();
  expect(box(1)).toBeChecked();
});

test("a_click_while_selecting_all_wins_and_another_collection_asks_nothing", async () => {
  const other = "00000000-0000-4000-8000-00000000c0ff";
  const members = lateReply();
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: [{ body: ITEMS }, members.reply],
      [`GET /api/v1/collections/${other}`]: { body: collection({ id: other, name: "Other" }) },
      [`GET /api/v1/collections/${other}/items`]: { body: ITEMS },
    }),
  );
  const { router } = renderApp(`/collections/${MANUAL}`);
  fireEvent.click(await screen.findByRole("button", { name: "Select Akira" }));
  fireEvent.click(screen.getByRole("button", { name: "Select all 2" }));
  await waitFor(() => expect(calls.filter((c) => c.path.includes("/items"))).toHaveLength(2));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Akira" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  members.send(ITEMS);
  await waitFor(() => expect(screen.getByRole("button", { name: "Select all 2" })).toBeEnabled());
  expect(screen.getByRole("checkbox", { name: "Select Akira" })).not.toBeChecked();

  fireEvent.click(screen.getByRole("button", { name: "Remove from collection" }));
  expect(await screen.findByRole("dialog")).toBeInTheDocument();
  await act(() => router.navigate({ to: "/collections/$id", params: { id: other } }));
  expect(await screen.findByRole("heading", { name: "Other" })).toBeInTheDocument();
  fireEvent.click(await screen.findByRole("button", { name: "Select Akira" }));
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("play_all_queues_the_collections_playable_files", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: ITEMS },
      [`GET /api/v1/collections/${MANUAL}/playable`]: {
        body: { items: [{ type: "movie", id: MATRIX, file_id: AKIRA, title: "The Matrix" }] },
      },
    }),
  );
  const assign = vi.fn();
  vi.stubGlobal("location", {
    ...window.location,
    assign,
    set href(v: string) {
      assign(v);
    },
  });
  renderApp(`/collections/${MANUAL}`);
  await waitFor(() => expect(document.getElementById("collection-items")).not.toBeNull());
  // Elixir has no reorder controls on a collection page.
  expect(screen.queryByRole("button", { name: "Move down" })).not.toBeInTheDocument();
  fireEvent.click(await screen.findByRole("button", { name: "Play All" }));
  await waitFor(() => expect(calls.some((c) => c.path.endsWith("/playable"))).toBe(true));
});

test("someone_elses_collection_is_read_only", async () => {
  stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: {
        body: collection({ owned: false, visibility: "shared" }),
      },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: ITEMS },
    }),
  );
  renderApp(`/collections/${MANUAL}`);
  await waitFor(() => expect(document.getElementById("collection-items")).not.toBeNull());
  expect(screen.queryByRole("button", { name: "Add Items" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Remove from collection" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Actions" })).not.toBeInTheDocument();
});

test("pins_smart_collection_and_opens_section", async () => {
  const smart = collection({
    id: SMART,
    name: "Eighties",
    type: "smart",
    rules: { match_type: "all", conditions: [] },
  });
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${SMART}`]: { body: smart },
      [`GET /api/v1/collections/${SMART}/items`]: { body: { items: [], total: 0 } },
      [`POST /api/v1/collections/${SMART}/pin`]: { body: { ...smart, pinned: true } },
      [`GET /api/v1/collections/sections/${SMART}`]: {
        body: { collection: { ...smart, pinned: true }, rules_error: false },
      },
      [`GET /api/v1/collections/sections/${SMART}/items`]: {
        body: {
          rows: [],
          total: 0,
          total_size: 0,
          letter_offsets: {},
          description_match_start: null,
        },
      },
    }),
  );
  const { router } = renderApp(`/collections/${SMART}`);
  expect(
    await screen.findByText("No items match your smart rules. Try adjusting the conditions."),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Pin to sidebar" }));
  await waitFor(() => expect(router.state.location.pathname).toBe(`/sections/${SMART}`));
  expect(calls.find((c) => c.method === "POST" && c.path.endsWith("/pin"))!.body).toEqual({});
  expect(await screen.findByText("Pinned to sidebar")).toBeInTheDocument();
});

test("edit_dialog_validates_rules_before_saving", async () => {
  const smart = collection({
    id: SMART,
    name: "Eighties",
    type: "smart",
    rules: {
      match_type: "all",
      conditions: [{ field: "year", operator: "between", value: [1980, 1989] }],
    },
  });
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${SMART}`]: { body: smart },
      [`GET /api/v1/collections/${SMART}/items`]: { body: ITEMS },
      "POST /api/v1/collections/rules/preview": [
        { body: { count: 2, errors: [], items: [], rules: {} } },
        { body: { count: 2, errors: [], items: [], rules: {} } },
      ],
      [`PATCH /api/v1/collections/${SMART}`]: (call) => ({
        body: { ...smart, ...(call.body as object) },
      }),
    }),
  );
  renderApp(`/collections/${SMART}?edit=true`);
  const dialog = await screen.findByRole("dialog");
  // The stored rules fill the editor: a between range reads as "min, max".
  await waitFor(() => expect(dialog.querySelector(".space-y-2 > div")).not.toBeNull());
  const row = dialog.querySelector<HTMLElement>(".space-y-2 > div")!;
  await waitFor(() => expect(within(row).getByRole("textbox")).toHaveValue("1980, 1989"));
  fireEvent.change(within(dialog).getByDisplayValue("Eighties"), { target: { value: "1980s" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Collection updated")).toBeInTheDocument();
  const patch = calls.find((c) => c.method === "PATCH")!;
  expect(patch.body).toMatchObject({
    name: "1980s",
    rules: { conditions: [{ field: "year", operator: "between", value: "1980, 1989" }] },
  });
});

test("edit_dialog_flashes_invalid_rules", async () => {
  const smart = collection({
    id: SMART,
    name: "Eighties",
    type: "smart",
    rules: { match_type: "all", conditions: [] },
  });
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${SMART}`]: { body: smart },
      [`GET /api/v1/collections/${SMART}/items`]: { body: ITEMS },
      "POST /api/v1/collections/rules/preview": {
        body: { count: 0, errors: ["conditions[0]: value is required"], items: [], rules: {} },
      },
    }),
  );
  renderApp(`/collections/${SMART}`);
  fireEvent.click(await screen.findByRole("button", { name: "Edit Rules" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  expect(
    await screen.findByText("Invalid smart rules: conditions[0]: value is required"),
  ).toBeInTheDocument();
  expect(calls.some((c) => c.method === "PATCH")).toBe(false);
});

test("deletes_collection_and_returns_to_list", async () => {
  stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: ITEMS },
      [`DELETE /api/v1/collections/${MANUAL}`]: { status: 204 },
      "GET /api/v1/collections": { body: [] },
    }),
  );
  const { router } = renderApp(`/collections/${MANUAL}`);
  fireEvent.click(await screen.findByRole("button", { name: "Delete Collection" }));
  const dialog = await screen.findByRole("dialog");
  expect(
    within(dialog).getByText(
      "Are you sure you want to delete Weekend? This action cannot be undone.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Collection" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/collections"));
  expect(await screen.findByText("Collection deleted")).toBeInTheDocument();
});

test("unknown_collection_returns_to_list", async () => {
  stubApi(base("user", { "GET /api/v1/collections": { body: [] } }));
  const { router } = renderApp(`/collections/${MANUAL}`);
  await waitFor(() => expect(router.state.location.pathname).toBe("/collections"));
  expect(await screen.findByText("Collection not found")).toBeInTheDocument();
});

test("add_items_dialog_searches_and_adds", async () => {
  const calls = stubApi(
    base("user", {
      [`GET /api/v1/collections/${MANUAL}`]: {
        body: collection({ item_count: 0, poster_paths: [] }),
      },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: { items: [], total: 0 } },
      "GET /api/v1/library/items": (call) => ({
        body: {
          rows: call.path.includes("type=movie")
            ? [
                {
                  id: AKIRA,
                  title: "Akira",
                  year: 1988,
                  poster_path: null,
                  resolutions: [],
                  status: { state: "missing" },
                  total_size: 0,
                  added_at: "",
                },
              ]
            : [],
          total: 1,
          total_size: 0,
          letter_offsets: {},
        },
      }),
      [`POST /api/v1/collections/${MANUAL}/items`]: { body: { added: 1 } },
    }),
  );
  renderApp(`/collections/${MANUAL}`);
  fireEvent.click((await screen.findAllByRole("button", { name: "Add Items" }))[0]!);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Type at least 2 characters to search")).toBeInTheDocument();
  fireEvent.change(within(dialog).getByRole("textbox"), { target: { value: "aki" } });
  const result = await within(dialog).findByRole("button", { name: /Akira/ });
  await waitFor(() => expect(result).not.toBeDisabled());
  fireEvent.click(result);
  expect(await screen.findByText("Item added to collection")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path.endsWith("/items"))!.body).toEqual({
    media_item_ids: [AKIRA],
  });
});

test("player_off_hides_play_all", async () => {
  stubApi(
    base("user", {
      "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: true } },
      [`GET /api/v1/collections/${MANUAL}`]: { body: collection() },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: ITEMS },
    }),
  );
  renderApp(`/collections/${MANUAL}`);
  await waitFor(() => expect(document.getElementById("collection-items")).not.toBeNull());
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Play All" })).not.toBeInTheDocument(),
  );
});
