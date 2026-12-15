import { expect, test } from "@playwright/test";

test("profile_updates_display_name_and_theme", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Account menu" }).click();
  await page.getByRole("link", { name: "Profile" }).click();
  await expect(page).toHaveURL(/\/profile$/);
  await expect(page.getByRole("heading", { name: "Profile & Preferences" })).toBeVisible();

  await page.getByLabel("Display Name").fill("Ada");
  await page.getByRole("button", { name: "Save Changes" }).click();
  await expect(page.getByText("Profile updated successfully")).toBeVisible();

  const mode = page.getByRole("radiogroup", { name: "Theme" });
  await mode.locator("label", { hasText: /^Dark$/ }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "mydia-dark");

  // Both changes were stored on the server.
  await page.reload();
  await expect(page.getByLabel("Display Name")).toHaveValue("Ada");
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");

  // Leave the shared e2e user as found.
  await mode.locator("label", { hasText: /^System$/ }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "system");
});
