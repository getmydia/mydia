import { DatabaseSync } from "node:sqlite";
import { expect, test } from "@playwright/test";

// The Matrix, from e2e/fixtures/library.sql (loaded by the `seed` project).
const MATRIX = "00000000-0000-4000-8000-00000000e101";

// The fake relay (e2e/fake-relay.mjs) answers recorded TMDB fixtures, where
// The Matrix is TMDB 603: give the library's Matrix that id so the page marks
// it as owned.
test.beforeAll(() => {
  const db = new DatabaseSync(process.env.MYDIA_E2E_DB!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    db.prepare("UPDATE media_items SET tmdb_id = 603 WHERE id = ?").run(MATRIX);
  } finally {
    db.close();
  }
});

test("discover_lists_trending_and_marks_owned_titles", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("navigation", { name: "Sidebar" }).getByRole("link", { name: "Discover", exact: true }).click();
  await expect(page).toHaveURL(/\/discover$/);
  await expect(page.getByRole("heading", { level: 1, name: "Discover" })).toBeVisible();
  const grid = page.getByRole("list", { name: "Discover" });
  const matrix = grid.getByRole("listitem", { name: "The Matrix" });
  await expect(matrix).toBeVisible();
  await matrix.getByRole("link", { name: "Go to Movie" }).click();
  await expect(page).toHaveURL(new RegExp(`/movies/${MATRIX}$`));
});

test("discover_ignores_a_title_and_brings_it_back", async ({ page }) => {
  await page.goto("/discover");
  const grid = page.getByRole("list", { name: "Discover" });
  const inception = grid.getByRole("listitem", { name: "Inception" });
  await inception.getByRole("button", { name: "Ignore", exact: true }).click();
  await expect(page.getByRole("status")).toContainText("Ignored Inception");
  await expect(inception).toHaveCount(0);
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(inception.getByRole("button", { name: "Ignore", exact: true })).toBeVisible();
});

test("discover_filters_and_searches", async ({ page }) => {
  await page.goto("/discover");
  await page.getByRole("tab", { name: "Custom" }).click();
  await page.getByRole("combobox", { name: "All Genres" }).selectOption({ label: "Action" });
  await expect(page).toHaveURL(/category=discover/);
  await expect(page).toHaveURL(/genre=28/);
  await expect(page.getByRole("list", { name: "Discover" }).getByRole("listitem").first()).toBeVisible();

  await page.getByRole("button", { name: "TV Shows" }).click();
  await page.getByRole("textbox", { name: "Search for a show to add" }).fill("breaking bad");
  await page.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByText('Results for "breaking bad"')).toBeVisible();
  await expect(page.getByRole("list", { name: "Discover" }).getByRole("listitem", { name: "Breaking Bad" })).toBeVisible();
});
