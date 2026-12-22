import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";

test("settings_shows_proxy_vpn_smart_space_and_themes", async ({ page }) => {
  await page.goto("/admin/settings");
  // Elixir's section titles; "Themes" carries its row count as a badge.
  for (const heading of [
    /^Themes(\s+\d+)?$/,
    "Outbound proxy",
    "Built-in VPN",
    "Smart Space",
    "Language",
  ]) {
    await expect(
      page.getByRole("heading", { name: heading, exact: typeof heading === "string" }),
    ).toBeVisible();
  }
  await expect(page.getByText("metadata.language")).toBeVisible();
});

test("admin_toggles_a_setting", async ({ page }) => {
  await page.goto("/admin/settings");
  // The page heading is the hub ("System"), the page is its active tab.
  await expect(page.getByRole("heading", { name: "System", level: 1 })).toBeVisible();
  await expect(page.locator('#admin-tab-settings[aria-current="page"]')).toBeVisible();
  // Elixir's row: the title and key label the row, the toggle is labelled by its On/Off text.
  const setting = page.locator("#setting-feedback-enabled");
  await expect(setting.getByText("Show Send feedback button")).toBeVisible();
  const toggle = setting.getByRole("checkbox");
  await expect(toggle).toBeChecked();

  await toggle.click();
  await expect(page.getByText("Setting updated successfully")).toBeVisible();
  await expect(toggle).not.toBeChecked();

  // The value was stored on the server.
  await page.reload();
  await expect(setting.getByRole("checkbox")).not.toBeChecked();

  // Leave the shared server as found.
  await setting.getByRole("checkbox").click();
  await expect(setting.getByRole("checkbox")).toBeChecked();
});

test("admin_manages_library_paths", async ({ page }) => {
  const dir = mkdtempSync(join(tmpdir(), "mydia-e2e-lib-"));
  try {
    await page.goto("/admin/library-paths");
    await page.getByRole("button", { name: "New" }).click();
    const dialog = page.getByRole("dialog");

    // A missing directory is refused next to the field.
    await dialog.getByLabel("Path", { exact: true }).fill(join(dir, "missing"));
    await dialog.getByRole("button", { name: "Add Library" }).click();
    await expect(dialog.getByText("directory does not exist")).toBeVisible();

    await dialog.getByLabel("Path", { exact: true }).fill(dir);
    await dialog.getByLabel("Name", { exact: true }).fill("E2E Films");
    await dialog.getByRole("button", { name: "Add Library" }).click();
    await expect(page.getByText("Library path saved successfully")).toBeVisible();
    // Elixir's admin_row: a div (#library-paths > div), not a list item.
    const rows = page.locator("#library-paths > div");
    const row = rows.filter({ hasText: "E2E Films" });
    await expect(row).toBeVisible();
    await expect(row.getByText(dir)).toBeVisible();

    await row.getByRole("button", { name: "Edit" }).click();
    await dialog.getByLabel("Name", { exact: true }).fill("E2E Cinema");
    await dialog.getByLabel("Default library for movies").check();
    await dialog.getByRole("button", { name: "Save Changes" }).click();
    const renamed = rows.filter({ hasText: "E2E Cinema" });
    await expect(renamed).toBeVisible();
    await expect(renamed.getByText("Default", { exact: true })).toBeVisible();

    await renamed.getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("Delete library E2E Cinema?")).toBeVisible();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("Library path deleted successfully")).toBeVisible();
    await expect(page.getByText("E2E Cinema")).toHaveCount(0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
