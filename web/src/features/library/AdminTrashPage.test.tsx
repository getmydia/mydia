import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const A = "00000000-0000-4000-8000-0000000000a1";
const B = "00000000-0000-4000-8000-0000000000a2";
const file = (id: string, label: string, reason: string | null) => ({
  id,
  label,
  size: 1048576,
  trashed_at: new Date().toISOString(),
  trashed_reason: reason,
});

function page(files: unknown[], over: Record<string, unknown> = {}) {
  return {
    files,
    counts: [
      { reason: "pruned", count: 1 },
      { reason: null, count: 1 },
    ],
    total_matching: files.length,
    page: 0,
    page_size: 50,
    summary: { count: 2, bytes: 2097152 },
    retention_days: 30,
    ...over,
  };
}

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/shell/flags": { body: { player_enabled: true, import_lists_enabled: true } },
    "GET /api/v1/library/trash": {
      body: page([file(A, "Film", "pruned"), file(B, "Show S01E02", null)]),
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("trash_lists_files_with_reasons_and_summary", async () => {
  const calls = stubApi(base());
  renderApp("/admin/trash");
  expect(await screen.findByText("Film")).toBeInTheDocument();
  expect(
    screen.getByText("2 files tracked, using 2.0 MB. Files are permanently deleted after 30 days."),
  ).toBeInTheDocument();
  expect(screen.getByText("Pruned", { selector: `#trash-reason-${A}` })).toBeInTheDocument();
  expect(screen.getByText("Unknown", { selector: `#trash-reason-${B}` })).toBeInTheDocument();
  expect(screen.getAllByText("1.0 MB · Trashed today · Purges in 30 days")).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Pruned (1)" }));
  expect(await screen.findByText("Film")).toBeInTheDocument();
  expect(calls.some((c) => c.path.includes("reason=pruned"))).toBe(true);
});

test("trash_restore_and_bulk_purge", async () => {
  const calls = stubApi(
    base({
      [`POST /api/v1/library/trash/${A}/restore`]: {
        body: { status: "trash_copy_retained", label: "Film" },
      },
      "POST /api/v1/library/trash/bulk": { status: 202 },
    }),
  );
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/admin/trash");
  await screen.findByText("Film");
  fireEvent.click(document.getElementById(`trash-restore-${A}`)!);
  expect(
    await screen.findByText(
      'Restored Film, but its library path was already occupied, so the trashed copy was kept. Run "Scan trash directory" to find and remove it.',
    ),
  ).toBeInTheDocument();
  fireEvent.click(document.getElementById(`trash-select-${A}`)!);
  fireEvent.click(document.getElementById(`trash-select-${B}`)!);
  const bar = document.getElementById("trash-bulk-bar")!;
  expect(within(bar).getByText("2 selected")).toBeInTheDocument();
  fireEvent.click(within(bar).getByRole("button", { name: "Delete permanently" }));
  expect(
    await screen.findByText("Working through the selected files in the background."),
  ).toBeInTheDocument();
  const sent = calls.find((c) => c.method === "POST" && c.path.endsWith("/bulk"))?.body as {
    action: string;
    selection: { type: string; ids: string[] };
  };
  expect(sent.action).toBe("purge");
  expect(sent.selection.type).toBe("ids");
  expect(sent.selection.ids.sort()).toEqual([A, B]);
});

test("trash_empty_and_audit_sweep", async () => {
  const shown = {
    retained: [{ path: "/t/x", media_file_id: A, bytes: 1024 }],
    orphaned: [{ path: "/t/y", bytes: 1024 }],
  };
  const calls = stubApi(
    base({
      "POST /api/v1/library/trash/empty": { body: { count: 2 } },
      "POST /api/v1/library/trash/audit": { body: shown },
      "POST /api/v1/library/trash/sweep": { body: { swept: 2, bytes: 2048, skipped: 0 } },
    }),
  );
  renderApp("/admin/trash");
  await screen.findByText("Film");
  fireEvent.click(screen.getByRole("button", { name: "Scan directory" }));
  expect(
    await screen.findByText("2 files in the trash directory that nothing will purge"),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Sweep them" }));
  expect(await screen.findByText("Swept 2 items, reclaiming 2.0 KB.")).toBeInTheDocument();
  const sent = calls.find((c) => c.method === "POST" && c.path.endsWith("/sweep"))?.body;
  expect(sent).toEqual(shown);
  fireEvent.click(screen.getByRole("button", { name: "Empty trash" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("Empty the trash?")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Empty trash" }));
  expect(await screen.findByText("Purged 2 files from the trash.")).toBeInTheDocument();
});
