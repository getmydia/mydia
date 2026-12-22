import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const entry = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000e1",
  plugin_slug: "demo",
  op: "playback_watched",
  surface: "playback:watched",
  args: {},
  result: {},
  inverse: {},
  description: "Marked Episode 1 watched",
  batch_id: "batch-1",
  status: "applied",
  inserted_at: "2026-12-15T10:05:00Z",
  updated_at: "2026-12-15T10:05:00Z",
  ...over,
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/plugins/pages": { body: [] },
    "GET /api/v1/plugins/demo/journal": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_batches_with_statuses_and_undo_actions", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/demo/journal": {
        body: [
          entry(),
          entry({
            id: "e2",
            description: "Marked Episode 2 watched",
            inserted_at: "2026-12-15T10:00:00Z",
          }),
          entry({
            id: "e3",
            batch_id: "batch-2",
            description: "Edited a collection",
            status: "irreversible",
            inserted_at: "2026-12-14T09:00:00Z",
          }),
          entry({
            id: "e4",
            batch_id: "batch-2",
            description: "Favorited a movie",
            status: "conflict",
            inserted_at: "2026-12-14T09:01:00Z",
          }),
          entry({
            id: "e5",
            batch_id: "batch-2",
            description: "Marked an item unwatched",
            status: "undone",
            inserted_at: "2026-12-14T09:02:00Z",
          }),
        ],
      },
    }),
  );
  renderApp("/plugins/demo/activity");

  expect(await screen.findByRole("heading", { name: "Activity" })).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Back" })).toHaveAttribute("href", "/plugins/demo");
  expect(calls.some((call) => call.path.includes("/journal?limit=100"))).toBe(true);

  const first = await waitFor(() => {
    const element = document.getElementById("batch-batch-1");
    expect(element).not.toBeNull();
    return element as HTMLElement;
  });
  expect(first.textContent).toContain("Marked Episode 1 watched");
  expect(first.textContent).toContain("Marked Episode 2 watched");
  expect(first.querySelector("#undo-batch-batch-1")).not.toBeNull();
  expect(first.querySelector("#undo-00000000-0000-4000-8000-0000000000e1")).not.toBeNull();

  const second = document.getElementById("batch-batch-2") as HTMLElement;
  expect(second.textContent).toContain("Can't undo");
  expect(second.textContent).toContain("Changed since");
  expect(second.textContent).toContain("Undone");
  expect(second.querySelector("#undo-batch-batch-2")).toBeNull();
  expect(second.querySelector("#undo-e3")).toBeNull();

  const batches = Array.from(document.querySelectorAll("[id^='batch-']")).map((el) => el.id);
  expect(batches).toEqual(["batch-batch-1", "batch-batch-2"]);
});

test("empty_journal_shows_nothing_yet", async () => {
  stubApi(base());
  renderApp("/plugins/demo/activity");
  expect(await screen.findByText("Nothing yet.")).toBeInTheDocument();
});

test("undo_entry_success_updates_flash_and_refreshes", async () => {
  let undone = false;
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/demo/journal": () => ({
        body: undone
          ? [
              entry({ status: "undone" }),
              entry({ id: "e2", description: "Second write", inserted_at: "2026-12-15T10:00:00Z" }),
            ]
          : [
              entry(),
              entry({ id: "e2", description: "Second write", inserted_at: "2026-12-15T10:00:00Z" }),
            ],
      }),
      "POST /api/v1/plugins/demo/journal/00000000-0000-4000-8000-0000000000e1/undo": () => {
        undone = true;
        return { body: entry({ status: "undone" }) };
      },
    }),
  );
  renderApp("/plugins/demo/activity");
  const buttons = await screen.findAllByRole("button", { name: "Undo" });
  fireEvent.click(buttons[0]!);
  expect(await screen.findByText("Undone.")).toBeInTheDocument();
  expect(
    calls.some(
      (call) =>
        call.method === "POST" &&
        call.path === "/api/v1/plugins/demo/journal/00000000-0000-4000-8000-0000000000e1/undo",
    ),
  ).toBe(true);
  await waitFor(() => expect(screen.getAllByText("Undone").length).toBeGreaterThan(0));
});

test("undo_entry_reports_conflict_irreversible_already_undone_and_generic_errors", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/demo/journal": { body: [entry()] },
      "POST /api/v1/plugins/demo/journal/00000000-0000-4000-8000-0000000000e1/undo": [
        { status: 409, body: { error: { code: "conflict", message: "conflict" } } },
        { status: 400, body: { error: { code: "irreversible", message: "irreversible" } } },
        { status: 409, body: { error: { code: "already_undone", message: "already undone" } } },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/plugins/demo/activity");
  const findUndo = () => screen.findByRole("button", { name: "Undo" });

  fireEvent.click(await findUndo());
  expect(
    await screen.findByText("That changed since, so it was left as it is."),
  ).toBeInTheDocument();
  await waitFor(() => expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled());
  fireEvent.click(await findUndo());
  expect(await screen.findByText("That change can no longer be undone.")).toBeInTheDocument();
  await waitFor(() => expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled());
  fireEvent.click(await findUndo());
  expect(await screen.findByText("That was already undone.")).toBeInTheDocument();
  await waitFor(() => expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled());
  fireEvent.click(await findUndo());
  expect(await screen.findByText("Could not undo that change.")).toBeInTheDocument();
});

test("undo_batch_reports_all_undone_or_partial", async () => {
  let result: { status: string }[] = [{ status: "undone" }, { status: "undone" }];
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/demo/journal": {
        body: [
          entry(),
          entry({ id: "e2", description: "Second write", inserted_at: "2026-12-15T10:00:00Z" }),
        ],
      },
      "POST /api/v1/plugins/demo/journal/batches/batch-1/undo": () => ({
        body: [
          entry({ status: result[0]!.status }),
          entry({ id: "e2", description: "Second write", status: result[1]!.status }),
        ],
      }),
    }),
  );
  renderApp("/plugins/demo/activity");
  const undoAll = await screen.findByRole("button", { name: "Undo all" });
  fireEvent.click(undoAll);
  expect(await screen.findByText("Undone.")).toBeInTheDocument();
  expect(
    calls.some(
      (call) =>
        call.method === "POST" && call.path === "/api/v1/plugins/demo/journal/batches/batch-1/undo",
    ),
  ).toBe(true);

  result = [{ status: "undone" }, { status: "conflict" }];
  await waitFor(() => expect(screen.getByRole("button", { name: "Undo all" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Undo all" }));
  expect(
    await screen.findByText("Some changes could not be undone, and were left as they are."),
  ).toBeInTheDocument();
});
