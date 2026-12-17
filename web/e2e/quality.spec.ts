import { expect, test } from "@playwright/test";

test("quality_profiles_page_creates_scores_and_deletes_profile", async ({ page }) => {
  await page.goto("/admin/quality");
  await expect(page.getByRole("heading", { name: "Quality Profiles" })).toBeVisible();
  await expect(page.locator("#quality-profiles")).toContainText("HD-1080p");
  await expect(page.locator("#default-quality-profile-select")).toBeVisible();

  // Create a profile through the modal.
  await page.locator("#quality-profile-new").click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await dialog.getByLabel("Name", { exact: true }).fill("E2E Profile");
  await dialog.getByRole("button", { name: "Save Profile" }).click();
  await expect(page.getByText("Quality profile saved successfully")).toBeVisible();
  const row = page.locator("#quality-profiles li").filter({ hasText: "E2E Profile" });
  await expect(row).toBeVisible();

  // Score a release against the defaults.
  await page.locator("#score-release-input").fill("Movie.2026.1080p.BluRay.x265-GRP");
  await page.locator("#score-release-submit").click();
  const scorer = page.locator("#release-scorer");
  await expect(scorer.getByText("BluRay", { exact: true })).toBeVisible();
  await expect(scorer.getByText("1080p", { exact: true })).toBeVisible();

  // Delete the profile again.
  await row.getByRole("button", { name: "Delete" }).click();
  const deleteDialog = page.getByRole("dialog");
  await deleteDialog.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Quality profile deleted successfully")).toBeVisible();
  await expect(page.locator("#quality-profiles li").filter({ hasText: "E2E Profile" })).toHaveCount(0);
});

test("custom_formats_page_creates_tests_and_deletes_format", async ({ page }) => {
  await page.goto("/admin/custom-formats");
  await expect(page.getByRole("heading", { name: "Custom Formats" })).toBeVisible();
  await expect(page.locator("#custom-format-row-lang-vff")).toContainText("VFF");

  // New operator format with a live pattern test.
  await page.locator("#custom-format-new").click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await dialog.getByLabel("Name", { exact: true }).fill("E2E Dual Audio");
  await dialog.getByLabel("Patterns (one per line)").fill("\\bDUAL\\b");
  await dialog.locator("#custom-format-test-input").fill("Film.2026.DUAL.1080p");
  await expect(dialog.locator(".custom-format-test-match")).toBeVisible();
  await dialog.getByRole("button", { name: "Add Format" }).click();
  await expect(page.getByText("Format saved")).toBeVisible();
  const row = page.locator("#custom-formats li").filter({ hasText: "E2E Dual Audio" });
  await expect(row).toBeVisible();

  // Built-in formats keep their fixed name when opened for editing.
  await page.locator("#custom-format-edit-lang-vff").click();
  const editDialog = page.getByRole("dialog");
  await expect(editDialog.getByLabel("Name", { exact: true })).toBeDisabled();
  await editDialog.getByRole("button", { name: "Cancel" }).click();

  // Delete the operator format again.
  await row.getByRole("button", { name: "Delete" }).click();
  const deleteDialog = page.getByRole("dialog");
  await deleteDialog.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Format deleted")).toBeVisible();
  await expect(page.locator("#custom-formats li").filter({ hasText: "E2E Dual Audio" })).toHaveCount(0);
});
