import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, test } from "@playwright/test";

const LIBRARY = "00000000-0000-4000-8000-00000000f601";
const ONE = "00000000-0000-4000-8000-00000000f401";
const TWO = "00000000-0000-4000-8000-00000000f402";
const FILM_ONE = "00000000-0000-4000-8000-00000000f101";
const FILM_TWO = "00000000-0000-4000-8000-00000000f102";
const TS = "2026-08-18T21:01:36Z";

/** Runs `fn` on the e2e server's SQLite database, waiting out its locks. */
function withDb(fn: (db: DatabaseSync) => void) {
  const db = new DatabaseSync(process.env.MYDIA_E2E_DB!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    fn(db);
  } finally {
    db.close();
  }
}

test("admin_restores_and_purges_trashed_files", async ({ page }) => {
  const dir = mkdtempSync(join(tmpdir(), "mydia-e2e-trash-"));
  const trashedAt = new Date().toISOString().replace(/\.\d+Z$/, "Z");
  withDb((db) => {
    db.prepare("INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES (?, ?, 'movies', ?, ?)").run(
      LIBRARY,
      dir,
      TS,
      TS,
    );
    const film = db.prepare(
      "INSERT INTO media_items (id, type, title, library_path_id, inserted_at, updated_at) VALUES (?, 'movie', ?, ?, ?, ?)",
    );
    film.run(FILM_ONE, "E2E Trash One", LIBRARY, TS, TS);
    film.run(FILM_TWO, "E2E Trash Two", LIBRARY, TS, TS);
    const file = db.prepare(
      `INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, trashed_at, trashed_reason, metadata, inserted_at, updated_at)
       VALUES (?, ?, ?, ?, 1048576, ?, ?, '{"trashed_missing":true}', ?, ?)`,
    );
    file.run(ONE, FILM_ONE, LIBRARY, "e2e/trash-one.mkv", trashedAt, "pruned", TS, TS);
    file.run(TWO, FILM_TWO, LIBRARY, "e2e/trash-two.mkv", trashedAt, "manual", TS, TS);
  });
  try {
    await page.goto("/admin/trash");
    // The heading is the hub ("Administration"); the page is its active tab.
    await expect(page.getByRole("heading", { name: "Administration", level: 1 })).toBeVisible();
    await expect(page.locator('#admin-tab-trash[aria-current="page"]')).toBeVisible();
    await expect(page.getByText("Files are permanently deleted after 30 days.")).toBeVisible();
    const one = page.locator(`#trash-row-${ONE}`);
    const two = page.locator(`#trash-row-${TWO}`);
    await expect(one.getByText("E2E Trash One")).toBeVisible();
    await expect(one.getByText("Pruned")).toBeVisible();
    await expect(two.getByText("Manual")).toBeVisible();
    await expect(one.getByText("1.0 MB · Trashed today · Purges in 30 days")).toBeVisible();

    // The reason filter narrows the list.
    await page.getByRole("button", { name: "Pruned (1)" }).click();
    await expect(two).toHaveCount(0);
    await expect(one).toBeVisible();
    await page.getByRole("button", { name: "All", exact: true }).click();
    await expect(two).toBeVisible();

    await one.getByRole("button", { name: "Restore" }).click();
    await expect(page.getByText("Restored E2E Trash One.")).toBeVisible();
    await expect(one).toHaveCount(0);

    page.once("dialog", (d) => void d.accept());
    await two.getByRole("button", { name: "Delete permanently" }).click();
    await expect(page.getByText("Deleted E2E Trash Two permanently.")).toBeVisible();
    await expect(two).toHaveCount(0);
  } finally {
    withDb((db) => {
      db.prepare("DELETE FROM media_files WHERE id IN (?, ?)").run(ONE, TWO);
      db.prepare("DELETE FROM media_items WHERE id IN (?, ?)").run(FILM_ONE, FILM_TWO);
      db.prepare("DELETE FROM library_paths WHERE id = ?").run(LIBRARY);
    });
    rmSync(dir, { recursive: true, force: true });
  }
});
