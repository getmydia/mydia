import { expect, test } from "@playwright/test";

test("app_loads_and_reports_health", async ({ page }) => {
  // `/` is the Home page now; the health read-out moves to /admin/status
  // (Task 25), so health is asserted through the API the page used.
  await page.goto("/");
  await expect(page.getByRole("navigation", { name: "Sidebar" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
  const health = await page.request.get("/api/v1/health");
  expect(health.ok()).toBe(true);
  expect((await health.json()).status).toBe("ok");

  // A client-side route that does not exist is rendered by the SPA's own
  // NotFound page, not by a server 404.
  const response = await page.goto("/admin/indexers");
  expect(response?.status()).toBe(200);
  await expect(page.getByRole("heading", { name: "Page not found" })).toBeVisible();
});
