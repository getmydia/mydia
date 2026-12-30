import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { type Call, renderApp, stubApi } from "../../test/app";
import { base, collection, MANUAL, SMART } from "./fixtures";

afterEach(() => vi.unstubAllGlobals());

const listCalls = (calls: Call[]) =>
  calls.filter(
    (c) =>
      c.method === "GET" &&
      (c.path === "/api/v1/collections" || c.path.startsWith("/api/v1/collections?")),
  );

test("lists_collections_and_filters_by_type", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections": {
        body: [
          collection(),
          collection({
            id: SMART,
            name: "Eighties",
            type: "smart",
            visibility: "shared",
            item_count: 1,
            poster_paths: [],
          }),
        ],
      },
    }),
  );
  renderApp("/collections");
  expect(await screen.findByRole("heading", { name: "Collections", level: 1 })).toBeInTheDocument();
  const grid = await waitFor(() => document.getElementById("collections-grid")!);
  await waitFor(() => expect(grid.children).toHaveLength(2));
  expect(within(grid).getByRole("heading", { level: 3, name: "Weekend" })).toBeInTheDocument();
  expect(grid.querySelector(`a[href="/collections/${MANUAL}"]`)).not.toBeNull();
  expect(within(grid).getByText("2 items")).toBeInTheDocument();
  expect(within(grid).getByText("Shared")).toBeInTheDocument();

  fireEvent.change(document.querySelector("#collection-filter-form select")!, {
    target: { value: "smart" },
  });
  await waitFor(() =>
    expect(listCalls(calls).some((c) => c.path.includes("type=smart"))).toBe(true),
  );

  // The list view shows the same collections as table rows.
  fireEvent.click(screen.getByRole("button", { name: "List" }));
  await waitFor(() => expect(document.getElementById("collections-list")).not.toBeNull());
  expect(document.getElementById("collections-list")!.children).toHaveLength(2);
});

test("empty_state_offers_create_and_presets", async () => {
  stubApi(base("admin", { "GET /api/v1/collections": { body: [] } }));
  renderApp("/collections");
  expect(await screen.findByText("No collections found")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Create your first collection" })).toBeInTheDocument();
});

test("creates_manual_collection_and_opens_it", async () => {
  const created = collection({ id: MANUAL, name: "Date night", item_count: 0, poster_paths: [] });
  const calls = stubApi(
    base("user", {
      "GET /api/v1/collections": { body: [] },
      "POST /api/v1/collections": { status: 201, body: created },
      [`GET /api/v1/collections/${MANUAL}`]: { body: created },
      [`GET /api/v1/collections/${MANUAL}/items`]: { body: { items: [], total: 0 } },
    }),
  );
  const { router } = renderApp("/collections");
  fireEvent.click(await screen.findByRole("button", { name: "New Collection" }));
  const dialog = await screen.findByRole("dialog");
  // Only admins choose the visibility.
  expect(within(dialog).queryByRole("combobox")).not.toBeInTheDocument();
  fireEvent.change(within(dialog).getByPlaceholderText("My Collection"), {
    target: { value: "Date night" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Create Collection" }));
  await waitFor(() => expect(router.state.location.pathname).toBe(`/collections/${MANUAL}`));
  const post = calls.find((c) => c.method === "POST" && c.path === "/api/v1/collections")!;
  expect(post.body).toMatchObject({
    type: "manual",
    name: "Date night",
    visibility: "private",
    rules: null,
  });
  expect(await screen.findByText("Collection created successfully")).toBeInTheDocument();
  expect(await screen.findByText("No items yet")).toBeInTheDocument();
});

test("creates_smart_collection_with_rules", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections": { body: [] },
      "POST /api/v1/collections": {
        status: 422,
        body: { error: { code: "invalid", message: "has already been taken" } },
      },
    }),
  );
  renderApp("/collections");
  fireEvent.click(await screen.findByRole("button", { name: "New Collection" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("radio", { name: /Smart/ }));
  fireEvent.change(within(dialog).getByPlaceholderText("My Collection"), {
    target: { value: "Recent" },
  });
  await waitFor(() => expect(dialog.querySelector(".space-y-2 > div")).not.toBeNull());
  const row = dialog.querySelector<HTMLElement>(".space-y-2 > div")!;
  fireEvent.change(within(row).getAllByRole("combobox")[0]!, { target: { value: "year" } });
  const operator = within(row).getAllByRole("combobox")[1] as HTMLSelectElement;
  await waitFor(() => expect(operator.value).toBe("eq"));
  fireEvent.change(operator, { target: { value: "gt" } });
  fireEvent.change(within(row).getByRole("spinbutton"), { target: { value: "2000" } });

  // Elixir has no live preview: nothing is requested while the rules change.
  expect(calls.some((c) => c.path === "/api/v1/collections/rules/preview")).toBe(false);

  fireEvent.click(within(dialog).getByRole("button", { name: "Create Collection" }));
  // A changeset error is flashed as Elixir's translated message.
  expect(await screen.findByText("has already been taken")).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST" && c.path === "/api/v1/collections")!;
  expect(post.body).toMatchObject({
    type: "smart",
    name: "Recent",
    rules: {
      match_type: "all",
      conditions: [{ field: "year", operator: "gt", value: "2000" }],
      sort_field: "",
      limit: "",
    },
  });
});

test("preset_gallery_adds_a_preset", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections": { body: [] },
      "GET /api/v1/collections/presets": {
        body: {
          groups: ["Decades", "Highlights"],
          presets: [
            {
              key: "decade_1980s",
              name: "1980s",
              description: "x",
              group: "Decades",
              icon: "hero-film",
              rules: {},
              count: 1,
              added: false,
            },
            {
              key: "highly_rated",
              name: "Highly Rated",
              description: "y",
              group: "Highlights",
              icon: "hero-star",
              rules: {},
              count: 3,
              added: true,
            },
          ],
        },
      },
      "POST /api/v1/collections/presets/decade_1980s": {
        status: 201,
        body: collection({ id: SMART, name: "1980s", type: "smart" }),
      },
    }),
  );
  renderApp("/collections");
  fireEvent.click(await screen.findByRole("button", { name: /Browse presets/ }));
  const dialog = await screen.findByRole("dialog");
  const decades = (await within(dialog).findByRole("heading", { name: "Decades" })).parentElement!;
  expect(
    within(decades).getByText("Everything released between 1980 and 1989."),
  ).toBeInTheDocument();
  expect(within(decades).getByText("1 item")).toBeInTheDocument();
  // A preset whose name the user already has carries the soft hint.
  expect(
    within(dialog).getByText("You already have a collection with this name."),
  ).toBeInTheDocument();

  fireEvent.click(within(decades).getByRole("button", { name: "Add" }));
  expect(await within(decades).findByText("Added")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === "/api/v1/collections/presets/decade_1980s"),
  ).toBe(true);
  fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
  expect(await screen.findByText('Added "1980s"')).toBeInTheDocument();
});

test("player_off_hides_play_all", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: true } },
      "GET /api/v1/collections": { body: [collection()] },
    }),
  );
  renderApp("/collections");
  expect(await screen.findByRole("heading", { level: 3, name: "Weekend" })).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByTitle("Play All")).not.toBeInTheDocument());
  fireEvent.click(screen.getByRole("button", { name: "List" }));
  await waitFor(() => expect(document.getElementById("collections-list")).not.toBeNull());
  expect(screen.queryByTitle("Play All")).not.toBeInTheDocument();
});
