import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "@playwright/test";

test("settings_shows_proxy_vpn_smart_space_and_themes", async ({ page }) => {
  await page.goto("/admin/settings");
  for (const heading of ["Themes", "Proxy", "VPN", "Smart Space", "Language"]) {
    await expect(page.getByRole("heading", { name: heading, exact: true })).toBeVisible();
  }
  await expect(page.getByText("metadata.language")).toBeVisible();
});

test("admin_toggles_a_setting", async ({ page }) => {
  await page.goto("/admin/settings");
  await expect(page.getByRole("heading", { name: "Configuration" })).toBeVisible();
  const toggle = page.getByRole("checkbox", { name: "Show Send feedback button" });
  await expect(toggle).toBeChecked();

  await toggle.click();
  await expect(page.getByText("Setting updated successfully")).toBeVisible();
  await expect(toggle).not.toBeChecked();

  // The value was stored on the server.
  await page.reload();
  await expect(page.getByRole("checkbox", { name: "Show Send feedback button" })).not.toBeChecked();

  // Leave the shared server as found.
  await page.getByRole("checkbox", { name: "Show Send feedback button" }).click();
  await expect(page.getByRole("checkbox", { name: "Show Send feedback button" })).toBeChecked();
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
    const row = page.getByRole("listitem").filter({ hasText: "E2E Films" });
    await expect(row).toBeVisible();
    await expect(row.getByText(dir)).toBeVisible();

    await row.getByRole("button", { name: "Edit" }).click();
    await dialog.getByLabel("Name", { exact: true }).fill("E2E Cinema");
    await dialog.getByLabel("Default library for movies").check();
    await dialog.getByRole("button", { name: "Save Changes" }).click();
    const renamed = page.getByRole("listitem").filter({ hasText: "E2E Cinema" });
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
