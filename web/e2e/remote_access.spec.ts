import { expect, test } from "@playwright/test";

// The seeded device comes from `seed.ts`; it is owned by the e2e admin.
const SEEDED_DEVICE = "00000000-0000-4000-8000-00000000d101";

// The e2e server runs with ENABLE_REMOTE_ACCESS=false (no p2p node, no
// network), so pairing is off; the pairing modal is covered by Vitest.
test("pairing_off_notice_and_revoke_device", async ({ page }) => {
  await page.goto("/devices");
  await expect(page.getByRole("heading", { level: 1, name: "Devices" })).toBeVisible();

  const notice = page.locator("#pairing-disabled-notice");
  await expect(notice).toContainText("Remote access is turned off on this server.");
  await expect(notice.getByRole("link", { name: "Turn it on" })).toHaveAttribute(
    "href",
    "/admin/remote-access",
  );
  await expect(page.locator("#pair-device-button")).toHaveCount(0);

  const row = page.locator(`#device-${SEEDED_DEVICE}`);
  await expect(row).toContainText("Seeded Phone");
  await row.getByRole("button", { name: /Revoke access/ }).click();
  await page
    .getByRole("dialog", { name: "Revoke Access?" })
    .getByRole("button", { name: "Revoke" })
    .click();
  await expect(page.getByText("Device revoked.")).toBeVisible();
  await expect(row.getByText("Revoked", { exact: true })).toBeVisible();
  await expect(row.getByRole("button", { name: /Revoke access/ })).toHaveCount(0);
});

test("devices_show_platform_icon_and_web_player_tile", async ({ page }) => {
  await page.goto("/devices");
  const row = page.locator(`#device-${SEEDED_DEVICE}`);
  await expect(row).toContainText("Seeded Phone");
  await expect(row.locator('[data-icon="hero-device-phone-mobile"]')).toHaveCount(1);
  const web = page.locator("#download-web");
  await expect(web).toHaveAttribute("href", "/player");
  await expect(web).toContainText("Play in this browser");
});

test("admin_devices_redirects", async ({ page }) => {
  await page.goto("/admin/devices");
  await expect(page).toHaveURL(/\/devices$/);
  await expect(page.getByRole("heading", { level: 1, name: "Devices" })).toBeVisible();
});
