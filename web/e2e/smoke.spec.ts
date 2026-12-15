import { expect, test } from "@playwright/test";

test("app_loads_and_reports_health", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("navigation", { name: "Sidebar" })).toBeVisible();

  // A client-side route that does not exist is rendered by the SPA's own
  // NotFound page, not by a server 404.
  const response = await page.goto("/admin/indexers");
  expect(response?.status()).toBe(200);
  await expect(page.getByRole("heading", { name: "Page not found" })).toBeVisible();
});
