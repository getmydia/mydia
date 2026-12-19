import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const row = (over: Record<string, unknown> = {}) => ({
  id: 1,
  kind: "Elixir.RuntimeError",
  reason: "boom",
  source_line: "lib/x.ex:10",
  source_function: "X.run/1",
  status: "unresolved",
  fingerprint: "fp",
  muted: false,
  occurrences_count: 2,
  last_occurrence_at: "2026-12-15T10:00:00Z",
  inserted_at: "2026-12-15T09:00:00Z",
  updated_at: "2026-12-15T10:00:00Z",
  ...over,
});

function base(items = [row()], extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/errors": { body: { items, total: items.length, has_more: false } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("lists_errors_and_filters_update_the_query", async () => {
  const calls = stubApi(base());
  renderApp("/admin/errors");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Error Tracker" }),
  ).toBeInTheDocument();
  const line = (await screen.findByText("Elixir.RuntimeError")).closest("tr")!;
  expect(within(line).getByText("Elixir.RuntimeError")).toBeInTheDocument();
  expect(within(line).getByText("boom")).toBeInTheDocument();
  expect(within(line).getByText("Unresolved")).toBeInTheDocument();

  fireEvent.change(screen.getByLabelText("Status"), { target: { value: "resolved" } });
  await waitFor(() => expect(calls.some((c) => c.path.includes("status=resolved"))).toBe(true));
  fireEvent.change(screen.getByLabelText("Search errors"), { target: { value: "boom" } });
  await waitFor(() => expect(calls.some((c) => c.path.includes("search=boom"))).toBe(true));
});

test("resolves_mutes_and_deletes_errors", async () => {
  const calls = stubApi(
    base([row()], {
      "POST /api/v1/system/errors/1/resolve": { body: row({ status: "resolved" }) },
      "POST /api/v1/system/errors/1/mute": { body: row({ muted: true }) },
      "DELETE /api/v1/system/errors/1": { status: 204 },
    }),
  );
  renderApp("/admin/errors");
  const line = await screen.findByText("boom");
  const tr = line.closest("tr")!;

  fireEvent.click(within(tr).getByRole("button", { name: "Resolve" }));
  expect(await screen.findByText("Error resolved.")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/errors/1/resolve"),
  ).toBe(true);

  fireEvent.click(within(tr).getByRole("button", { name: "Mute" }));
  expect(await screen.findByText("Error muted.")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/errors/1/mute")).toBe(
    true,
  );

  fireEvent.click(within(tr).getByRole("button", { name: "Delete" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete Error" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Error deleted.")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/v1/system/errors/1")).toBe(
    true,
  );
});

test("detail_modal_loads_occurrences", async () => {
  stubApi(
    base([row()], {
      "GET /api/v1/system/errors/1": {
        body: {
          error: row(),
          occurrences_total: 1,
          has_more_occurrences: false,
          occurrences: [
            {
              id: 9,
              error_id: 1,
              reason: "boom again",
              context: { a: 1 },
              stacktrace: { b: 2 },
              breadcrumbs: [],
              inserted_at: "2026-12-15T10:00:00Z",
            },
          ],
        },
      },
    }),
  );
  renderApp("/admin/errors");
  const tr = (await screen.findByText("boom")).closest("tr")!;
  fireEvent.click(within(tr).getByRole("button", { name: "Details" }));
  const dialog = await screen.findByRole("dialog", { name: "Error Details" });
  expect(await within(dialog).findByText("boom again")).toBeInTheDocument();
  await waitFor(() => expect(within(dialog).getByText(/"a": 1/)).toBeInTheDocument());
});
