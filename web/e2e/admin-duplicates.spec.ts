import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, test } from "@playwright/test";

// A movie of its own holding two copies of one file, in its own temp library
// path, inserted before and removed after, so the seeded library (and the
// counts other specs assert) is left as it was.
const LIBRARY = "00000000-0000-4000-8000-0000000d0001";
const MOVIE = "00000000-0000-4000-8000-0000000d0101";
const BEST = "00000000-0000-4000-8000-0000000d0201";
const WORSE = "00000000-0000-4000-8000-0000000d0202";
const STRAY_MOVIE = "00000000-0000-4000-8000-0000000d0102";
const STRAY = "00000000-0000-4000-8000-0000000d0203";
const REFUSED_MOVIE = "00000000-0000-4000-8000-0000000d0103";
const REFUSED_OWN = "00000000-0000-4000-8000-0000000d0204";
const REFUSED_STRAY = "00000000-0000-4000-8000-0000000d0205";
const REFUSED_MOVIE_B = "00000000-0000-4000-8000-0000000d0104";
const REFUSED_B_OWN = "00000000-0000-4000-8000-0000000d0206";
const REFUSED_B_STRAY = "00000000-0000-4000-8000-0000000d0207";
const MISFILED_SHOW = "00000000-0000-4000-8000-0000000d0105";
const MISFILED_EPISODE_1 = "00000000-0000-4000-8000-0000000d0106";
const MISFILED_EPISODE_2 = "00000000-0000-4000-8000-0000000d0107";
const MISFILED_OWN = "00000000-0000-4000-8000-0000000d0208";
const MISFILED_STRAY = "00000000-0000-4000-8000-0000000d0209";
const REFUSED_STRAY_PATH = "Starveil (2031)/Starveil.2031.1080p.mkv";
const MISFILED_STRAY_PATH = "Vardo/Season 01/Vardo.S01E02.1080p.mkv";
const TS = "2026-08-18T21:01:36Z";
const FOLDER = "Duplicated Picture (2020)";

let root = "";

function withDb(fn: (db: DatabaseSync) => void) {
  const db = new DatabaseSync(process.env.MYDIA_E2E_DB!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    db.exec("BEGIN IMMEDIATE");
    fn(db);
    db.exec("COMMIT");
  } finally {
    db.close();
  }
}

test.beforeAll(() => {
  root = mkdtempSync(join(tmpdir(), "mydia-e2e-duplicates-"));
  const files: [string, string, string, string, number, string][] = [
    [
      BEST,
      MOVIE,
      `${FOLDER}/Duplicated.Picture.2020.1080p.mkv`,
      "1080p",
      2_000_000,
      '{"duration":1320}',
    ],
    [
      WORSE,
      MOVIE,
      `${FOLDER}/Duplicated.Picture.2020.720p.mkv`,
      "720p",
      1_000_000,
      '{"duration":1320}',
    ],
    [
      STRAY,
      STRAY_MOVIE,
      "Unrelated Feature (1999)/Unrelated.Feature.1999.720p.mkv",
      "720p",
      1_000_000,
      '{"duration":1320}',
    ],
    [
      REFUSED_OWN,
      REFUSED_MOVIE,
      "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
      "1080p",
      2_000_000,
      '{"duration":6000}',
    ],
    [REFUSED_STRAY, REFUSED_MOVIE, REFUSED_STRAY_PATH, "720p", 1_000_000, '{"duration":7000}'],
    [
      REFUSED_B_OWN,
      REFUSED_MOVIE_B,
      "Emberline (2031)/Emberline.2031.1080p.mkv",
      "1080p",
      2_000_000,
      '{"duration":6000}',
    ],
    [
      REFUSED_B_STRAY,
      REFUSED_MOVIE_B,
      "Quillmoor (2032)/Quillmoor.2032.1080p.mkv",
      "720p",
      1_000_000,
      '{"duration":7000}',
    ],
    [
      MISFILED_OWN,
      MISFILED_SHOW,
      "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv",
      "1080p",
      2_000_000,
      '{"duration":1320}',
    ],
    [MISFILED_STRAY, MISFILED_SHOW, MISFILED_STRAY_PATH, "720p", 1_000_000, '{"duration":1320}'],
  ];
  for (const [, , rel] of files) {
    mkdirSync(dirname(join(root, rel)), { recursive: true });
    writeFileSync(join(root, rel), rel);
  }
  withDb((db) => {
    db.prepare(
      "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES (?, ?, 'movies', ?, ?)",
    ).run(LIBRARY, root, TS, TS);
    for (const [id, title, year] of [
      [MOVIE, "Duplicated Picture", 2020],
      [STRAY_MOVIE, "Quiet Garden", 2020],
      [REFUSED_MOVIE, "Zephyr Station", 2030],
      [REFUSED_MOVIE_B, "Emberline", 2031],
    ]) {
      db.prepare(
        `INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at)
         VALUES (?, 'movie', ?, ?, 1, ?, ?, ?)`,
      ).run(id!, title!, year!, LIBRARY, TS, TS);
    }
    db.prepare(
      `INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at)
       VALUES (?, 'tv_show', 'Harbor Lights', 2013, 1, ?, ?, ?)`,
    ).run(MISFILED_SHOW, LIBRARY, TS, TS);
    for (const [id, season, episode] of [
      [MISFILED_EPISODE_1, 1, 1],
      [MISFILED_EPISODE_2, 1, 2],
    ]) {
      db.prepare(
        `INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, monitored, inserted_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, ?, ?)`,
      ).run(id!, MISFILED_SHOW, season!, episode!, `Episode ${episode}`, TS, TS);
    }
    for (const [id, item, rel, resolution, size, metadata] of files.slice(0, 7)) {
      db.prepare(
        `INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, resolution, codec, bitrate,
           size, metadata, analyzed_at, inserted_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'h264', 4000000, ?, ?, ?, ?, ?)`,
      ).run(id, item, LIBRARY, rel, resolution, size, metadata, TS, TS, TS);
    }
    for (const [id, episode, rel, resolution, size, metadata] of [
      [MISFILED_OWN, MISFILED_EPISODE_1, files[7][2], files[7][3], files[7][4], files[7][5]],
      [MISFILED_STRAY, MISFILED_EPISODE_2, files[8][2], files[8][3], files[8][4], files[8][5]],
    ] as const) {
      db.prepare(
        `INSERT INTO media_files (id, episode_id, library_path_id, relative_path, resolution, codec, bitrate,
           size, metadata, analyzed_at, inserted_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'h264', 4000000, ?, ?, ?, ?, ?)`,
      ).run(id, episode, LIBRARY, rel, resolution, size, metadata, TS, TS, TS);
    }
  });
});

test.afterAll(() => {
  const items = [MOVIE, STRAY_MOVIE, REFUSED_MOVIE, REFUSED_MOVIE_B];
  const placeholders = items.map(() => "?").join(", ");
  withDb((db) => {
    db.prepare(
      `DELETE FROM media_files WHERE media_item_id IN (${placeholders}) OR episode_id IN (?, ?)`,
    ).run(...items, MISFILED_EPISODE_1, MISFILED_EPISODE_2);
    db.prepare(`DELETE FROM media_items WHERE id IN (${placeholders}, ?)`).run(
      ...items,
      MISFILED_SHOW,
    );
    db.prepare("DELETE FROM episodes WHERE media_item_id = ?").run(MISFILED_SHOW);
    db.prepare("DELETE FROM library_paths WHERE id = ?").run(LIBRARY);
    db.prepare("DELETE FROM import_candidates WHERE library_path_id = ?").run(LIBRARY);
    db.prepare("DELETE FROM oban_jobs WHERE worker = 'Mydia.Jobs.RematchImportCandidates'").run();
    db.prepare(
      "DELETE FROM events WHERE type IN ('media_file.pruned', 'media_file.prune_undone', 'media_file.returned_to_review')",
    ).run();
  });
  if (root) {
    rmSync(root, { recursive: true, force: true });
  }
});

function dbRow<T = Record<string, unknown>>(
  sql: string,
  ...params: (string | number | null)[]
): T | undefined {
  const db = new DatabaseSync(process.env.MYDIA_E2E_DB!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    return db.prepare(sql).get(...params) as T | undefined;
  } finally {
    db.close();
  }
}

test("duplicates_trash_and_undo_a_redundant_copy", async ({ page }) => {
  await page.goto("/admin/duplicates");
  await expect(page).toHaveTitle("Configuration - Duplicates · Mydia");
  const group = page.locator(`#duplicates-group-${MOVIE}`);
  await expect(group.getByText("Duplicated Picture", { exact: true })).toBeVisible();
  await expect(group.getByText("Best copy")).toBeVisible();
  await expect(page.locator(`#duplicates-keep-${BEST}`)).toBeChecked();
  await expect(page.locator(`#duplicates-trash-${WORSE}`)).toBeChecked();
  await expect(group.getByText("1 to trash · 976.56 KB")).toBeVisible();

  // Keeping the copy leaves nothing to trash in the group; trashing it again re-marks it.
  await page.locator(`#duplicates-keep-${WORSE}`).click();
  await expect(group.getByText("Keeping all")).toBeVisible();
  await expect(page.locator(`#duplicates-group-trash-${MOVIE}`)).toBeDisabled();
  await page.locator(`#duplicates-trash-${WORSE}`).click();

  await page.locator(`#duplicates-group-trash-${MOVIE}`).click();
  const toast = page.locator("#duplicates-undo-toast");
  await expect(toast).toContainText("Trashed 1 file from Duplicated Picture (976.56 KB)");
  await expect(group).toHaveCount(0);
  expect(existsSync(join(root, `${FOLDER}/Duplicated.Picture.2020.720p.mkv`))).toBe(false);
  expect(existsSync(join(root, `${FOLDER}/Duplicated.Picture.2020.1080p.mkv`))).toBe(true);

  await page.locator("#duplicates-undo").click();
  await expect(toast).toHaveCount(0);
  await expect(group).toBeVisible();
  // The restored copy comes back set to Keep.
  await expect(page.locator(`#duplicates-keep-${WORSE}`)).toBeChecked();
  await expect(group.getByText("Keeping all")).toBeVisible();
  expect(existsSync(join(root, `${FOLDER}/Duplicated.Picture.2020.720p.mkv`))).toBe(true);
});

test("duplicates_scan_finds_a_misfiled_file", async ({ page }) => {
  await page.goto("/admin/duplicates");
  await page.getByRole("button", { name: "Scan for misfiled files" }).click();
  const item = page.locator(`#misfiled-item-${STRAY_MOVIE}`);
  await expect(item.getByText("Quiet Garden")).toBeVisible();
  await expect(item.getByText("1 file of 1 flagged")).toBeVisible();
  await expect(item.getByText("Nothing matches")).toBeVisible();
  await expect(page.locator(`#misfiled-suspect-${STRAY}`)).toHaveText("Doesn't match");
  await expect(page.locator(`#misfiled-item-${MOVIE}`)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Scan again" })).toBeVisible();
});

test("duplicates_send_refused_group_to_review", async ({ page }) => {
  await page.goto("/admin/duplicates");
  const row = page.locator(`#duplicates-refusal-${REFUSED_MOVIE}`);
  await expect(row.getByText("Zephyr Station", { exact: true })).toBeVisible();
  await expect(row.getByText("Different lengths")).toBeVisible();
  await expect(row.getByText("1 to Review")).toBeVisible();
  await expect(page.locator(`#duplicates-suspect-${REFUSED_STRAY}`)).toHaveText("Doesn't match");
  await expect(page.locator(`#duplicates-suspect-${REFUSED_OWN}`)).toHaveCount(0);
  await expect(page.locator(`#duplicates-leave-${REFUSED_OWN}`)).toBeChecked();
  await expect(page.locator(`#duplicates-review-${REFUSED_OWN}`)).toBeDisabled();
  await expect(page.locator(`#duplicates-review-${REFUSED_STRAY}`)).toBeChecked();
  await expect(page.locator(`#duplicates-review-group-${REFUSED_MOVIE}`)).toHaveAttribute(
    "title",
    "Send 1 file to Review",
  );
  await expect(page.locator("#duplicates-review-selected")).toBeEnabled();
  await expect(page.locator("#duplicates-review-selected")).toContainText("to Review");

  await page.locator(`#duplicates-review-group-${REFUSED_MOVIE}`).click();
  const toast = page.locator("#duplicates-undo-toast");
  await expect(toast).toContainText("Sent 1 file from Zephyr Station to Review");
  await expect(page.locator("#duplicates-open-review")).toBeVisible();
  await expect(page.locator("#duplicates-undo")).toHaveCount(0);
  await expect(row).toHaveCount(0);
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", REFUSED_STRAY)).toBeUndefined();
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", REFUSED_OWN)).toBeDefined();
  const candidate = dbRow<{ returned_at: string | null }>(
    "SELECT returned_at FROM import_candidates WHERE library_path_id = ? AND relative_path = ?",
    LIBRARY,
    REFUSED_STRAY_PATH,
  );
  expect(candidate?.returned_at).toBeTruthy();
});

test("duplicates_send_refused_items_from_modal_and_mark_flagged", async ({ page }) => {
  await page.goto("/admin/duplicates");
  const row = page.locator(`#duplicates-refusal-${REFUSED_MOVIE_B}`);
  await expect(row.getByText("Emberline", { exact: true })).toBeVisible();
  await expect(page.locator("#duplicates-review-reset")).toHaveCount(0);
  await expect(page.locator(`#duplicates-review-${REFUSED_B_STRAY}`)).toBeChecked();

  await page.locator(`#duplicates-leave-${REFUSED_B_STRAY}`).click();
  await expect(page.locator(`#duplicates-leave-${REFUSED_B_STRAY}`)).toBeChecked();
  await expect(page.locator("#duplicates-review-reset")).toBeVisible();
  await expect(page.locator("#duplicates-review-selected")).toBeDisabled();
  await expect(page.locator("#duplicates-review-selected")).toHaveText("Send 0 files to Review");
  await expect(page.locator(`#duplicates-review-group-${REFUSED_MOVIE_B}`)).toBeDisabled();

  await page.locator("#duplicates-review-reset").click();
  await expect(page.locator("#duplicates-review-reset")).toHaveCount(0);
  await expect(page.locator(`#duplicates-review-${REFUSED_B_STRAY}`)).toBeChecked();
  await expect(page.locator("#duplicates-review-selected")).toHaveText("Send 1 file to Review");

  await page.locator("#duplicates-review-selected").click();
  const modal = page.getByRole("dialog");
  await expect(modal.getByText("Send 1 file from 1 item to Review?")).toBeVisible();
  await expect(
    modal.getByText(
      "They stay on disk and wait in Review until someone matches them. Nothing is re-attached automatically.",
    ),
  ).toBeVisible();
  await page.locator("#duplicates-review-cancel").click();
  await expect(modal).toHaveCount(0);
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", REFUSED_B_STRAY)).toBeDefined();

  await page.locator("#duplicates-review-selected").click();
  await page.locator("#duplicates-review-confirm").click();
  await expect(page.locator("#duplicates-undo-toast")).toContainText(
    "Sent 1 file across 1 item to Review",
  );
  await expect(page.locator("#duplicates-open-review")).toBeVisible();
  await expect(row).toHaveCount(0);
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", REFUSED_B_STRAY)).toBeUndefined();
  const candidate = dbRow<{ returned_at: string | null }>(
    "SELECT returned_at FROM import_candidates WHERE library_path_id = ? AND relative_path = ?",
    LIBRARY,
    "Quillmoor (2032)/Quillmoor.2032.1080p.mkv",
  );
  expect(candidate?.returned_at).toBeTruthy();
});

test("duplicates_send_misfiled_item_to_review", async ({ page }) => {
  await page.goto("/admin/duplicates");
  await page.getByRole("button", { name: "Scan for misfiled files" }).click();
  const item = page.locator(`#misfiled-item-${MISFILED_SHOW}`);
  await expect(item.getByText("Harbor Lights")).toBeVisible();
  await expect(item.getByText("1 file of 2 flagged")).toBeVisible();
  await expect(page.locator(`#misfiled-suspect-${MISFILED_STRAY}`)).toHaveText("Doesn't match");
  await expect(page.locator(`#misfiled-review-${MISFILED_STRAY}`)).toBeChecked();
  await expect(page.locator(`#misfiled-send-item-${MISFILED_SHOW}`)).toBeEnabled();
  await expect(page.locator("#misfiled-send-all")).toBeEnabled();
  await expect(page.locator("#misfiled-send-all")).toContainText("to Review");

  await page.locator(`#misfiled-send-item-${MISFILED_SHOW}`).click();
  await expect(page.locator("#duplicates-undo-toast")).toContainText(
    "Sent 1 file from Misfiled to Review",
  );
  await expect(page.locator("#duplicates-open-review")).toBeVisible();
  await expect(item).toHaveCount(0);
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", MISFILED_STRAY)).toBeUndefined();
  expect(dbRow("SELECT id FROM media_files WHERE id = ?", MISFILED_OWN)).toBeDefined();
  const candidate = dbRow<{ returned_at: string | null }>(
    "SELECT returned_at FROM import_candidates WHERE library_path_id = ? AND relative_path = ?",
    LIBRARY,
    MISFILED_STRAY_PATH,
  );
  expect(candidate?.returned_at).toBeTruthy();
});
