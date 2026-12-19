import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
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
  mkdirSync(join(root, FOLDER));
  mkdirSync(join(root, "Unrelated Feature (1999)"));
  const files: [string, string, string, string, number][] = [
    [BEST, MOVIE, `${FOLDER}/Duplicated.Picture.2020.1080p.mkv`, "1080p", 2_000_000],
    [WORSE, MOVIE, `${FOLDER}/Duplicated.Picture.2020.720p.mkv`, "720p", 1_000_000],
    [
      STRAY,
      STRAY_MOVIE,
      "Unrelated Feature (1999)/Unrelated.Feature.1999.720p.mkv",
      "720p",
      1_000_000,
    ],
  ];
  for (const [, , rel] of files) {
    writeFileSync(join(root, rel), rel);
  }
  withDb((db) => {
    db.prepare(
      "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES (?, ?, 'movies', ?, ?)",
    ).run(LIBRARY, root, TS, TS);
    for (const [id, title] of [
      [MOVIE, "Duplicated Picture"],
      [STRAY_MOVIE, "Quiet Garden"],
    ]) {
      db.prepare(
        `INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at)
         VALUES (?, 'movie', ?, 2020, 1, ?, ?, ?)`,
      ).run(id!, title!, LIBRARY, TS, TS);
    }
    for (const [id, item, rel, resolution, size] of files) {
      db.prepare(
        `INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, resolution, codec, bitrate,
           size, metadata, analyzed_at, inserted_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'h264', 4000000, ?, '{"duration":1320}', ?, ?, ?)`,
      ).run(id, item, LIBRARY, rel, resolution, size, TS, TS, TS);
    }
  });
});

test.afterAll(() => {
  withDb((db) => {
    db.prepare("DELETE FROM media_files WHERE media_item_id IN (?, ?)").run(MOVIE, STRAY_MOVIE);
    db.prepare("DELETE FROM media_items WHERE id IN (?, ?)").run(MOVIE, STRAY_MOVIE);
    db.prepare("DELETE FROM library_paths WHERE id = ?").run(LIBRARY);
    db.prepare(
      "DELETE FROM events WHERE type IN ('media_file.pruned', 'media_file.prune_undone')",
    ).run();
  });
  if (root) {
    rmSync(root, { recursive: true, force: true });
  }
});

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
