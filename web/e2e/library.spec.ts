import { type APIRequestContext, expect, test } from "@playwright/test";

// Rows from e2e/fixtures/library.sql, loaded by the `seed` project.
const MATRIX = "00000000-0000-4000-8000-00000000e101";

const cards = (page: import("@playwright/test").Page) =>
  page.getByRole("list", { name: "Media items" }).getByRole("listitem");

test("browse_movies_search_sort_and_open_detail", async ({ page }) => {
  await page.goto("/movies");
  await expect(page.getByRole("heading", { name: "Movies" })).toBeVisible();
  await expect(cards(page)).toHaveCount(3);
  // Title order ignores the leading article: Akira, The Matrix, Zulu Dawn.
  await expect(cards(page).first()).toContainText("Akira");
  await expect(cards(page).nth(1)).toContainText("The Matrix");
  await expect(page.locator("#library-item-count")).toHaveText("3");
  await expect(page.locator("#library-total-size")).toHaveText("28.0 GB");

  // Search narrows the listing and is kept in the URL.
  await page.getByPlaceholder("Search media...").fill("akira");
  await expect(page).toHaveURL(/[?&]q=akira/);
  await expect(cards(page)).toHaveCount(1);
  await expect(cards(page).first()).toContainText("Akira");
  await page.getByPlaceholder("Search media...").fill("");
  await expect(cards(page)).toHaveCount(3);

  // Sorting is remembered: a bare /movies comes back sorted the same way.
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("year_desc");
  await expect(page).toHaveURL(/[?&]sort=year_desc/);
  await expect(cards(page).first()).toContainText("The Matrix");
  await expect(cards(page).last()).toContainText("Zulu Dawn");
  await page.goto("/movies");
  await expect(page).toHaveURL(/[?&]sort=year_desc/);
  await expect(cards(page).first()).toContainText("The Matrix");

  // Leave the shared admin's saved listing as found.
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("title_asc");
  await expect(page).not.toHaveURL(/sort=/);
  await expect(cards(page).first()).toContainText("Akira");

  await cards(page).nth(1).getByRole("link", { name: "The Matrix" }).click();
  await expect(page).toHaveURL(new RegExp(`/movies/${MATRIX}$`));
});

test("tv_listing_shows_episode_counts", async ({ page }) => {
  await page.goto("/tv");
  await expect(page.getByRole("heading", { name: "TV Shows" })).toBeVisible();
  await expect(cards(page)).toHaveCount(2);
  await expect(cards(page).filter({ hasText: "Severance" })).toContainText("2/2 episodes");
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("next_aired_asc");
  await expect(cards(page).first()).toContainText("Severance");
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("title_asc");
  await expect(cards(page).first()).toContainText("Breaking Bad");
});

/** A `user` account restricted to `categories`, created through the admin API if missing. */
async function restrictedUser(request: APIRequestContext, username: string, password: string, categories: string[]) {
  const headers = { "x-mydia-csrf": "1" };
  const created = await request.post("/api/v1/accounts/users", {
    headers,
    data: {
      username,
      email: `${username}@example.com`,
      role: "user",
      password_mode: "manual",
      password,
      password_confirmation: password,
    },
  });
  let id: string;
  if (created.ok()) {
    id = (await created.json()).user.id;
  } else {
    const list = await request.get(`/api/v1/accounts/users?q=${username}`);
    expect(list.ok()).toBe(true);
    id = ((await list.json()) as { id: string; username: string }[]).find((u) => u.username === username)!.id;
  }
  const restricted = await request.put(`/api/v1/accounts/users/${id}/restrictions`, {
    headers,
    data: { allowed_categories: categories, max_content_age: null },
  });
  expect(restricted.ok()).toBe(true);
}

test("restricted_user_sees_only_allowed_categories", async ({ page, browser, baseURL }) => {
  await restrictedUser(page.request, "movie_only", "movie-only-password", ["movie"]);

  const context = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } });
  try {
    const viewer = await context.newPage();
    await viewer.goto("/auth/login");
    await viewer.getByLabel("Username").fill("movie_only");
    await viewer.getByLabel("Password").fill("movie-only-password");
    await viewer.getByRole("button", { name: "Log In" }).click();
    await expect(viewer).toHaveURL(/\/$/);

    await viewer.goto("/movies");
    await expect(cards(viewer)).toHaveCount(1);
    await expect(cards(viewer).first()).toContainText("The Matrix");
    await expect(viewer.getByText("Akira")).toHaveCount(0);
    await expect(viewer.getByText("Zulu Dawn")).toHaveCount(0);
    await expect(viewer.locator("#library-item-count")).toHaveText("1");
  } finally {
    await context.close();
  }
});
