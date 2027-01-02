import { expect, test } from "@playwright/test";

// Runs first, on the empty e2e database (project `setup`); the `app` project
// reuses the admin session saved here.
test("first_admin_setup_and_login", async ({ page }) => {
  await page.goto("/");
  await expect(page).toHaveURL(/\/setup$/);
  await expect(page.getByRole("heading", { name: "Welcome to Mydia!" })).toBeVisible();

  // The form fits a phone.
  const desktop = page.viewportSize()!;
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
  await page.setViewportSize(desktop);

  await page.getByLabel("Username").fill("admin");
  await expect(page.getByLabel("Email")).toHaveCount(0);
  await page.getByLabel("Password", { exact: true }).fill("password123");
  await page.getByRole("button", { name: "Create Admin Account" }).click();

  // The new admin lands in the guided setup. The library and quality steps are
  // there because the instance has neither yet; other specs cover them, so both are skipped.
  await expect(page).toHaveURL(/\/welcome/);
  await expect(page.getByRole("heading", { name: "Choose your look" })).toBeVisible();
  await page.getByRole("button", { name: "Dark", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Add your library" })).toBeVisible();
  await page.getByRole("button", { name: "Skip", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: "How sharp should the picture be?" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Skip", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Make it yours" })).toBeVisible();
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { name: "Watch anywhere" })).toBeVisible();
  await page.getByRole("button", { name: "Finish" }).click();

  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("heading", { name: "Finish setting up" })).toBeVisible();
  const sidebar = page.getByRole("navigation", { name: "Sidebar" });
  await expect(sidebar.getByRole("link", { name: "Home" })).toBeVisible();

  await page.getByRole("button", { name: "Account menu" }).click();
  await page.getByRole("link", { name: "Log out" }).click();
  await expect(page).toHaveURL(/\/auth\/login\?next=%2F$/);

  await page.getByLabel("Username").fill("admin");
  await page.getByLabel("Password").fill("password123");
  await page.getByRole("button", { name: "Log In" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(sidebar.getByText("Admin", { exact: true })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Administration" })).toHaveAttribute(
    "href",
    "/admin/requests",
  );

  // Onboarding is over for this account, and the theme it chose was stored.
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");
  // The specs that share this admin start from the defaults.
  const restored = await page.request.patch("/api/v1/accounts/me/preferences", {
    headers: { "x-mydia-csrf": "1" },
    data: { theme: "system", setup_checklist_dismissed: true },
  });
  expect(restored.ok()).toBe(true);

  await page.context().storageState({ path: "e2e/.auth/admin.json" });
});
