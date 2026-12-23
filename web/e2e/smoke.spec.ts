import { expect, test } from "@playwright/test";

test("app_loads_and_reports_health", async ({ page }) => {
  // `/` is the Home page; the server's health is shown on /admin/status
  // (system.spec.ts), so here it is asserted through the API.
  await page.goto("/");
  await expect(page.getByRole("navigation", { name: "Sidebar" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
  const health = await page.request.get("/api/v1/health");
  expect(health.ok()).toBe(true);
  expect((await health.json()).status).toBe("ok");

  // A client-side route that does not exist is rendered by the SPA's own
  // NotFound page, not by a server 404.
  const response = await page.goto("/admin/no-such-page");
  expect(response?.status()).toBe(200);
  await expect(page.getByRole("heading", { name: "Page not found" })).toBeVisible();
});

test("mobile_dock_hides_while_the_drawer_is_open", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/");
  const dock = page.locator("#mobile-dock");
  await expect(dock).toBeVisible();

  await page.locator("#mobile-header label[for='main-drawer']").click();
  await expect(page.locator("#sidebar-user-menu")).toBeInViewport({ ratio: 1 });
  await expect(dock).toBeHidden();
  // A trial click fails when anything covers the account menu.
  await page.locator("#sidebar-user-menu").click({ trial: true });

  await page.locator(".drawer-overlay").click({ position: { x: 370, y: 400 } });
  await expect(dock).toBeVisible();
});

test("tapping_a_sidebar_link_closes_the_drawer", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/");
  const toggle = page.locator("#main-drawer");
  const open = page.locator("#mobile-header label[for='main-drawer']");
  const movies = page.getByRole("navigation", { name: "Sidebar" }).locator("a[href='/movies']");

  await open.click();
  await expect(toggle).toBeChecked();
  await movies.click();
  await expect(page).toHaveURL(/\/movies$/);
  await expect(toggle).not.toBeChecked();
  await expect(page.locator("#mobile-dock")).toBeVisible();

  // A link to the page already shown closes it too.
  await open.click();
  await expect(toggle).toBeChecked();
  await movies.click();
  await expect(toggle).not.toBeChecked();
});
