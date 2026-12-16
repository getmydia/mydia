import { expect, test } from "@playwright/test";

// The seeded device comes from `seed.ts`; it is owned by the e2e admin.
const SEEDED_DEVICE = "00000000-0000-4000-8000-00000000d101";

test("generate_claim_code_and_revoke_device", async ({ page }) => {
  await page.goto("/devices");
  await expect(page.getByRole("heading", { level: 1, name: "Devices" })).toBeVisible();

  // Sealing the code runs Argon2, which is slow in a debug build.
  await page.getByRole("button", { name: /Pair a new device/ }).click({ timeout: 60_000 });
  const modal = page.getByRole("dialog", { name: "Pair a new device" });
  await expect(modal.getByTestId("pairing-qr")).toBeVisible({ timeout: 60_000 });
  await expect(modal.locator("#claim-code, #pairing-relay-warning")).toBeVisible();
  await expect(modal.locator("#claim-countdown")).toHaveText(/^[34]:\d\d$/);
  await page.keyboard.press("Escape");
  await expect(modal).toBeHidden();

  const row = page.locator(`#device-${SEEDED_DEVICE}`);
  await expect(row).toContainText("Seeded Phone");
  await row.getByRole("button", { name: /Revoke access/ }).click();
  await page.getByRole("dialog", { name: "Revoke Access?" }).getByRole("button", { name: "Revoke" }).click();
  await expect(page.getByText("Device revoked.")).toBeVisible();
  await expect(row.getByText("Revoked", { exact: true })).toBeVisible();
  await expect(row.getByRole("button", { name: /Revoke access/ })).toHaveCount(0);
});

test("admin_devices_redirects", async ({ page }) => {
  await page.goto("/admin/devices");
  await expect(page).toHaveURL(/\/devices$/);
  await expect(page.getByRole("heading", { level: 1, name: "Devices" })).toBeVisible();
});
