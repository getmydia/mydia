import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const MOVIE = "00000000-0000-4000-8000-00000000a001";
const BEST = "00000000-0000-4000-8000-00000000f001";
const WORSE = "00000000-0000-4000-8000-00000000f002";
const WORST = "00000000-0000-4000-8000-00000000f003";
const EPISODE = "00000000-0000-4000-8000-00000000e001";

const file = (id: string, name: string, resolution: string, size: number) => ({
  id,
  relative_path: `Film (2020)/${name}`,
  size,
  resolution,
  codec: "h264",
  bitrate: 4_000_000,
  extra_kind: null,
});

const DECISION = {
  subject_id: MOVIE,
  subject_type: "movie",
  label: "Film",
  reason: "No quality profile, ranked by resolution then bitrate (2160p, h264, 4.0 Mbps)",
  ranker: "fallback",
  keeper: file(BEST, "Film.2160p.mkv", "2160p", 4 * 1024 ** 3),
  losers: [
    file(WORSE, "Film.1080p.mkv", "1080p", 2 * 1024 ** 3),
    file(WORST, "Film.720p.mkv", "720p", 1024 ** 3),
  ],
};

const REFUSAL = {
  subject_id: EPISODE,
  subject_type: "episode",
  label: "Show S01E02",
  reason: "duration_mismatch",
  detail: {
    path: null,
    unanalyzed_count: null,
    paths: null,
    spread: 0.25,
    tolerance: 0.02,
    longest: 2400,
    shortest: 1800,
    expected_season: null,
    expected_episode: null,
    count: null,
  },
  files: [
    {
      ...file("00000000-0000-4000-8000-00000000f010", "Show.S01E02.mkv", "1080p", 1000),
      relative_path: "Show/Show.S01E02.mkv",
    },
    {
      ...file("00000000-0000-4000-8000-00000000f011", "Other.S01E02.mkv", "1080p", 1000),
      relative_path: "Other/Other.S01E02.mkv",
    },
  ],
  suspects: ["00000000-0000-4000-8000-00000000f011"],
};

function plan(decisions: unknown[] = [DECISION], refusals: unknown[] = []) {
  return { body: { decisions, refusals, retention_days: 30 } };
}

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    "POST /api/v1/library/duplicates/plan": plan(),
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const radio = (id: string, kind: "keep" | "trash") =>
  document.getElementById(`duplicates-${kind}-${id}`) as HTMLInputElement;

test("duplicates_page_marks_every_loser_for_trash", async () => {
  stubApi(base());
  renderApp("/admin/duplicates");
  const group = await screen.findByText("Film");
  expect(group).toBeInTheDocument();
  await waitFor(() => expect(document.title).toBe("Configuration - Duplicates · Mydia"));
  expect(screen.getByText(DECISION.reason)).toBeInTheDocument();
  expect(screen.getByText("Best copy")).toBeInTheDocument();
  expect(screen.getByText("3 files")).toBeInTheDocument();
  expect(screen.getByText("2 to trash · 3.0 GB")).toBeInTheDocument();
  expect(radio(BEST, "keep").checked).toBe(true);
  expect(radio(WORSE, "trash").checked).toBe(true);
  expect(radio(WORST, "trash").checked).toBe(true);
  expect(document.getElementById("duplicates-trash-selected")).toHaveTextContent(
    "Trash 2 files (3.0 GB)",
  );
  // Everything is already marked, so the header offers no "Mark all".
  expect(document.getElementById("duplicates-trash-all")).toBeNull();
  expect(
    screen.getByText(/Trashed files are held for 30 days before permanent deletion/),
  ).toBeInTheDocument();
});

test("duplicates_page_keeps_a_loser_and_toggles_the_group", async () => {
  stubApi(base());
  renderApp("/admin/duplicates");
  await screen.findByText("Film");
  fireEvent.click(radio(WORSE, "keep"));
  expect(radio(WORSE, "keep").checked).toBe(true);
  expect(screen.getByText("1 to trash · 1.0 GB")).toBeInTheDocument();
  expect(document.getElementById("duplicates-trash-selected")).toHaveTextContent(
    "Trash 1 file (1.0 GB)",
  );
  expect(document.getElementById("duplicates-trash-all")).not.toBeNull();

  fireEvent.click(document.getElementById(`duplicates-group-mark-${MOVIE}`)!);
  expect(screen.getByText("Keeping all")).toBeInTheDocument();
  expect(document.getElementById("duplicates-trash-selected")).toBeDisabled();
  expect(document.getElementById(`duplicates-group-mark-${MOVIE}`)).toHaveAttribute(
    "title",
    "Mark all for trash",
  );

  fireEvent.click(document.getElementById("duplicates-trash-all")!);
  expect(screen.getByText("2 to trash · 3.0 GB")).toBeInTheDocument();
});

test("duplicates_page_trashing_the_keeper_promotes_a_successor", async () => {
  const calls = stubApi(base());
  renderApp("/admin/duplicates");
  await screen.findByText("Film");
  fireEvent.click(radio(BEST, "trash"));
  await waitFor(() =>
    expect(calls.filter((c) => c.path === "/api/v1/library/duplicates/plan").at(-1)?.body).toEqual({
      keepers: { [MOVIE]: WORSE },
    }),
  );
});

test("duplicates_page_confirms_trashes_and_undoes", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/library/duplicates/execute": {
        body: {
          trashed: [DECISION.losers[0], DECISION.losers[1]],
          failed: [],
          aborted: [{ id: BEST, reason: "would_leave_no_file" }],
          bytes: 3 * 1024 ** 3,
        },
      },
      "POST /api/v1/library/duplicates/undo": {
        body: { restored: [DECISION.losers[0]], failed: [{ id: WORST, reason: "x" }] },
      },
    }),
  );
  renderApp("/admin/duplicates");
  await screen.findByText("Film");
  fireEvent.click(document.getElementById("duplicates-trash-selected")!);
  const modal = await screen.findByRole("dialog");
  expect(within(modal).getByText("Trash 2 files?")).toBeInTheDocument();
  expect(within(modal).getByText("Across 1 item, reclaiming 3.0 GB.")).toBeInTheDocument();
  fireEvent.click(within(modal).getByRole("button", { name: "Move to trash" }));

  const toast = await screen.findByText("Trashed 2 files across 1 item (3.0 GB)");
  expect(toast).toBeInTheDocument();
  expect(screen.getByRole("alert")).toHaveTextContent("1 was skipped by re-verification.");
  expect(calls.find((c) => c.path === "/api/v1/library/duplicates/execute")?.body).toEqual({
    file_ids: [WORSE, WORST],
    keepers: {},
  });

  fireEvent.click(document.getElementById("duplicates-undo")!);
  await waitFor(() => expect(document.getElementById("duplicates-undo-toast")).toBeNull());
  expect(calls.find((c) => c.path === "/api/v1/library/duplicates/undo")?.body).toEqual({
    file_ids: [WORSE, WORST],
  });
  expect(screen.getByRole("alert")).toHaveTextContent("1 file could not be restored.");
  // A restored file comes back set to Keep.
  expect(radio(WORSE, "keep").checked).toBe(true);
});

test("duplicates_page_trashes_one_group_from_its_row", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/library/duplicates/execute": {
        body: {
          trashed: [DECISION.losers[1]],
          failed: [{ id: WORSE, reason: "trash_move_failed" }],
          aborted: [],
          bytes: 1024 ** 3,
        },
      },
    }),
  );
  renderApp("/admin/duplicates");
  await screen.findByText("Film");
  fireEvent.click(document.getElementById(`duplicates-group-trash-${MOVIE}`)!);
  expect(await screen.findByText("Trashed 1 file from Film (1.0 GB)")).toBeInTheDocument();
  expect(screen.getByRole("alert")).toHaveTextContent("1 could not be moved.");
  expect(calls.find((c) => c.path === "/api/v1/library/duplicates/execute")?.body).toEqual({
    file_ids: [WORSE, WORST],
    keepers: {},
  });
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  expect(document.getElementById("duplicates-undo-toast")).toBeNull();
});

test("duplicates_page_explains_refused_groups", async () => {
  stubApi(base({ "POST /api/v1/library/duplicates/plan": plan([], [REFUSAL]) }));
  renderApp("/admin/duplicates");
  expect(
    await screen.findByText(
      "Nothing can be trashed safely right now. Every item below needs attention first.",
    ),
  ).toBeInTheDocument();
  const row = document.getElementById(`duplicates-refusal-${EPISODE}`)!;
  expect(within(row).getByText("Show S01E02")).toBeInTheDocument();
  expect(within(row).getByText("Different lengths")).toBeInTheDocument();
  expect(
    within(row).getByText(
      "These files are 25.0% apart in length, more than the 2.0% allowed, so they are not the same content. This is usually bonus features or a file matched to the wrong item.",
    ),
  ).toBeInTheDocument();
  expect(
    document.getElementById("duplicates-suspect-00000000-0000-4000-8000-00000000f011"),
  ).toHaveTextContent("Doesn't match");
  expect(
    document.getElementById("duplicates-suspect-00000000-0000-4000-8000-00000000f010"),
  ).toBeNull();
});

test("duplicates_page_shows_the_empty_state", async () => {
  stubApi(base({ "POST /api/v1/library/duplicates/plan": plan([]) }));
  renderApp("/admin/duplicates");
  expect(
    await screen.findByText("No item holds more than one file. There are no duplicates to review."),
  ).toBeInTheDocument();
  expect(document.getElementById("duplicates-needs-attention")).toBeNull();
});

test("duplicates_page_scans_for_misfiled_files", async () => {
  const finding = {
    media_item_id: MOVIE,
    title: "Garden",
    file_count: 2,
    nothing_binds: true,
    suspects: [{ file: file(WORSE, "Other.Picture.1999.mkv", "720p", 10), reason: "unbound" }],
  };
  stubApi(
    base({
      "POST /api/v1/library/duplicates/plan": plan([]),
      "POST /api/v1/library/duplicates/misfiled/scan": [
        { body: { findings: [finding] } },
        { body: { findings: [] } },
        { status: 500, body: { error: "boom" } },
      ],
    }),
  );
  renderApp("/admin/duplicates");
  fireEvent.click(await screen.findByRole("button", { name: "Scan for misfiled files" }));
  expect(await screen.findByText("Garden")).toBeInTheDocument();
  const item = document.getElementById(`misfiled-item-${MOVIE}`)!;
  expect(within(item).getByText("1 file of 2 flagged")).toBeInTheDocument();
  expect(within(item).getByText("Nothing matches")).toBeInTheDocument();
  expect(document.getElementById(`misfiled-suspect-${WORSE}`)).toHaveTextContent("Doesn't match");

  fireEvent.click(screen.getByRole("button", { name: "Scan again" }));
  expect(await screen.findByText("No misfiled files found.")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Scan again" }));
  expect(
    await screen.findByText("The scan failed. Check the server logs, then try again."),
  ).toBeInTheDocument();
});

test("duplicates_page_is_admin_only", async () => {
  stubApi(base({ "GET /api/v1/accounts/me": { body: user("user") } }));
  renderApp("/admin/duplicates");
  await waitFor(() => expect(screen.queryByText("Mark all for trash")).not.toBeInTheDocument());
  expect(document.getElementById("duplicates-groups")).toBeNull();
});
