import { expect, test } from "@playwright/test";

test("admin_manages_subtitle_providers", async ({ page }) => {
  const providerRow = (name: string) =>
    page.locator('[id^="subtitle-provider-row-"]').filter({ hasText: name });
  await page.goto("/admin/subtitle-providers");
  await expect(page.getByRole("heading", { level: 1, name: "Configuration" })).toBeVisible();
  await expect(page.locator("#subtitle-providers")).toBeVisible();
  // A fresh install lists the enabled built-ins.
  const relay = providerRow("Mydia Relay");
  await expect(relay.getByText("Default", { exact: true })).toBeVisible();
  await expect(relay.getByText("Priority: 30 · Quota: unknown · Circuit: available")).toBeVisible();
  await expect(providerRow("Gestdown")).toBeVisible();

  await page.getByRole("button", { name: "New" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("E2E SubDL");
  await dialog.getByLabel("Type").selectOption("subdl");
  await dialog.getByRole("button", { name: "Save Provider" }).click();
  await expect(dialog.getByRole("alert")).toContainText("SubDL requires an API key.");
  await dialog.getByLabel("API Key").fill("e2e-key");
  await dialog.getByLabel("Priority").fill("15");
  await dialog.getByRole("button", { name: "Save Provider" }).click();
  await expect(page.getByText("Subtitle provider saved successfully")).toBeVisible();

  const row = providerRow("E2E SubDL");
  await expect(row.getByText("Priority: 15 · Quota: unknown · Circuit: available")).toBeVisible();
  await row.getByRole("button", { name: "Test configuration" }).click();
  await expect(page.getByText("Provider configuration is valid")).toBeVisible();
  await row.getByRole("checkbox", { name: "Disable E2E SubDL" }).click();
  await expect(row.getByRole("checkbox", { name: "Enable E2E SubDL" })).not.toBeChecked();
  await expect(row.getByText("Disabled", { exact: true })).toBeVisible();

  // Editing a built-in stores it as a row, which can then be deleted.
  await relay.getByRole("button", { name: "Edit" }).click();
  // Elixir flashes this (an info flash on the page) as the form opens.
  await expect(
    page.getByText("Saving will create a database-managed configuration for this provider"),
  ).toBeVisible();
  await dialog.getByLabel("Priority").fill("31");
  await dialog.getByRole("button", { name: "Save Provider" }).click();
  await expect(page.getByText("Subtitle provider saved successfully")).toBeVisible();
  const stored = providerRow("Mydia Relay");
  await expect(
    stored.getByText("Priority: 31 · Quota: unknown · Circuit: available"),
  ).toBeVisible();
  await expect(stored.getByText("Default", { exact: true })).toHaveCount(0);

  // Leave the shared server as found.
  for (const name of ["Mydia Relay", "E2E SubDL"]) {
    page.once("dialog", (d) => void d.accept());
    await providerRow(name).getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("Subtitle provider deleted")).toBeVisible();
  }
  await expect(page.getByText("E2E SubDL")).toHaveCount(0);
  await expect(relay.getByText("Default", { exact: true })).toBeVisible();
});
