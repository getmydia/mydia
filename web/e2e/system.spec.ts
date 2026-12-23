import { type APIRequestContext, expect, test } from "@playwright/test";
import { skipWelcome } from "./welcome";

// The Matrix, from e2e/fixtures/library.sql (loaded by the `seed` project).
const MATRIX = "00000000-0000-4000-8000-00000000e101";
const CSRF = { "x-mydia-csrf": "1" };

async function setMonitored(request: APIRequestContext, monitored: boolean) {
  const res = await request.patch(`/api/v1/library/items/${MATRIX}`, {
    headers: CSRF,
    data: { monitored },
  });
  expect(res.ok()).toBe(true);
}

const feedResponse = (page: import("@playwright/test").Page, query: RegExp) =>
  page.waitForResponse(
    (r) => r.url().includes("/api/v1/system/activity") && query.test(r.url()) && r.ok(),
  );

test("activity_lists_media_update", async ({ page }) => {
  const loaded = feedResponse(page, /offset=0/);
  await page.goto("/activity");
  await loaded;
  await expect(page.getByRole("heading", { name: "Activity Feed" })).toBeVisible();
  const feed = page.getByRole("list", { name: "Activity Feed" });
  const row = feed
    .getByRole("listitem")
    .filter({ hasText: "Updated: The Matrix, monitoring disabled (Monitoring)" });
  const before = await row.count();

  // Recorded through the API while the page is open: it arrives live, on top,
  // with no reload or refetch of the feed.
  let refetched = false;
  page.on("request", (r) => {
    if (r.url().includes("/api/v1/system/activity")) {
      refetched = true;
    }
  });
  await setMonitored(page.request, false);
  try {
    await expect(row).toHaveCount(before + 1);
    const top = feed.getByRole("listitem").first();
    await expect(top).toContainText("Updated: The Matrix, monitoring disabled (Monitoring)");
    // The detail page's monitoring toggle records Elixir's hard-coded actor
    // system/media_context, not the signed-in user.
    await expect(top).toContainText("System");
    await expect(top).toContainText("just now");
    expect(refetched).toBe(false);
    await top.getByText("View changes").click();
    await expect(
      top.getByRole("row", { name: "Monitoring monitored not monitored" }),
    ).toBeVisible();

    // Filters live in the URL and re-query the server.
    const group = page.getByRole("group", { name: "Category" });
    const errors = feedResponse(page, /category=errors/);
    await group.getByRole("button", { name: "Errors" }).click();
    await errors;
    await expect(page).toHaveURL(/[?&]category=errors/);
    await expect(group.getByRole("button", { name: "Errors" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await expect(row).toHaveCount(0);
    await group.getByRole("button", { name: "Media" }).click();
    await expect(page).toHaveURL(/[?&]category=media/);
    await page
      .getByRole("group", { name: "Time period" })
      .getByRole("button", { name: "Today" })
      .click();
    await expect(page).toHaveURL(/[?&]date=today/);
    await expect(row.first()).toBeVisible();
    await page.reload();
    await expect(row.first()).toBeVisible();
    await expect(group.getByRole("button", { name: "Media" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  } finally {
    await setMonitored(page.request, true);
  }
});

test("status_page_shows_database", async ({ page }) => {
  await page.goto("/admin/status");
  await expect(page.getByRole("heading", { level: 1, name: "System" })).toBeVisible();
  const db = page.locator("#status-database");
  await expect(db.getByText("Healthy")).toBeVisible();
  await expect(db.getByText("SQLite")).toBeVisible();
  await expect(db.getByText(process.env.MYDIA_E2E_DB!)).toBeVisible();
  await expect(db.getByText("Yes")).toBeVisible();
  await expect(db.getByText(/^\d+(\.\d+)? (B|KB|MB)$/)).toBeVisible();
  const system = page.locator("#status-system");
  await expect(system.getByText("Uptime")).toBeVisible();
  await expect(system.getByText(/^\d+(\.\d+)? (KB|MB|GB)$/)).toBeVisible();
  await expect(page.locator("#status-configuration").getByText("Library Paths")).toBeVisible();
});

test("admin_jobs_page_lists_jobs", async ({ page }) => {
  await page.goto("/admin/jobs");
  await expect(page.getByRole("heading", { level: 1, name: "Administration" })).toBeVisible();
  await expect(page.getByRole("heading", { name: /Scheduled Jobs/ })).toBeVisible();
  await expect(page.getByRole("heading", { name: /Job History/ })).toBeVisible();
});

test("admin_errors_page_renders", async ({ page }) => {
  await page.goto("/admin/errors");
  await expect(page.getByRole("heading", { level: 1, name: "Error Tracker" })).toBeVisible();
  await expect(page.getByText("No tracked errors")).toBeVisible();
});

test("changelog_page_lists_releases", async ({ page }) => {
  await page.goto("/changelog");
  await expect(page.getByRole("heading", { level: 1, name: "What's new" })).toBeVisible();
  await expect(page.locator("#changelog-entry-0-20-0")).toBeVisible();
});

test("non_admin_redirected_from_admin_pages", async ({ page, browser, baseURL }) => {
  const username = "status_viewer";
  const password = "status-viewer-password";
  const created = await page.request.post("/api/v1/accounts/users", {
    headers: CSRF,
    data: {
      username,
      email: `${username}@example.com`,
      role: "user",
      password_mode: "manual",
      password,
      password_confirmation: password,
    },
  });
  expect(created.ok()).toBe(true);

  const context = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } });
  try {
    const viewer = await context.newPage();
    await viewer.goto("/auth/login");
    await viewer.getByLabel("Username").fill(username);
    await viewer.getByLabel("Password").fill(password);
    await viewer.getByRole("button", { name: "Log In" }).click();
    await skipWelcome(viewer);

    for (const path of ["/admin/status", "/admin/users", "/admin/settings"]) {
      await viewer.goto(path);
      await expect(viewer).toHaveURL(/\/$/);
      await expect(viewer.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
    }
    expect((await viewer.request.get("/api/v1/system/status")).status()).toBe(403);

    // The activity feed is for every signed-in user.
    await viewer
      .getByRole("navigation", { name: "Sidebar" })
      .getByRole("link", { name: "Activity" })
      .click();
    await expect(viewer).toHaveURL(/\/activity$/);
    await expect(viewer.getByRole("heading", { name: "Activity Feed" })).toBeVisible();
  } finally {
    await context.close();
  }
});
