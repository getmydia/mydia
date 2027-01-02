import { expect, test } from "@playwright/test";

test("quality_profiles_page_creates_scores_and_deletes_profile", async ({ page }) => {
  await page.goto("/admin/quality/profiles");
  await expect(page.getByRole("heading", { level: 1, name: "Configuration" })).toBeVisible();
  await expect(page.locator("#quality-profiles")).toContainText("HD-1080p");
  await expect(page.locator("#default-quality-profile-select")).toBeVisible();

  // Create a profile through the modal.
  await page.locator("#quality-profile-new").click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await dialog.getByLabel("Name", { exact: true }).fill("E2E Profile");
  await dialog.getByRole("tab", { name: "Quality Standards" }).click();
  await dialog
    .getByRole("group", { name: "Preferred Resolutions" })
    .getByRole("checkbox", { name: "1080p" })
    .check();
  await dialog.getByRole("button", { name: "Save Profile" }).click();
  await expect(page.getByText("Quality profile saved successfully")).toBeVisible();
  const row = page.locator("#quality-profiles > div").filter({ hasText: "E2E Profile" });
  await expect(row).toBeVisible();

  // Delete the profile again.
  await row.getByRole("button", { name: "Delete" }).click();
  const deleteDialog = page.getByRole("dialog");
  await deleteDialog.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Quality profile deleted successfully")).toBeVisible();
  await expect(
    page.locator("#quality-profiles > div").filter({ hasText: "E2E Profile" }),
  ).toHaveCount(0);
});

test("custom_formats_page_creates_tests_and_deletes_format", async ({ page }) => {
  await page.goto("/admin/custom-formats");
  await expect(page.getByRole("heading", { level: 1, name: "Configuration" })).toBeVisible();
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
  const row = page.locator("#custom-formats > div").filter({ hasText: "E2E Dual Audio" });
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
  await expect(
    page.locator("#custom-formats > div").filter({ hasText: "E2E Dual Audio" }),
  ).toHaveCount(0);
});

test("quality_guide_turns_answers_into_the_default_profile", async ({ page }) => {
  const headers = { "x-mydia-csrf": "1" };
  const key = "/api/v1/settings/general/media.default_quality_profile_id";
  const profiles = async () =>
    (await (await page.request.get("/api/v1/quality/profiles")).json()) as {
      id: string;
      name: string;
      is_default: boolean;
      quality_standards: { target_resolution?: string };
    }[];
  const before = (await profiles()).find((profile) => profile.is_default);

  await page.goto("/admin/quality");
  await page.getByRole("button", { name: "Get started" }).click();
  const use = page.getByRole("button", { name: "Use this" });
  const heading = page.getByRole("heading", { level: 1 });
  await expect(heading.filter({ hasText: /library looks like|How sharp/ })).toBeVisible();
  if (await use.isVisible()) {
    await page.getByRole("button", { name: "Answer the questions myself" }).click();
  }
  await page.getByRole("radio", { name: "4K when available" }).check();
  for (const title of [
    "How much space may a movie take?",
    "Is x265 okay?",
    "Can your screens show HDR?",
    "What do you listen on?",
    "Should Mydia replace files with better ones?",
    "Here is what Mydia will do",
  ]) {
    await page.getByRole("button", { name: "Continue" }).click();
    await expect(heading.filter({ hasText: title })).toBeVisible();
  }
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Quality saved")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Your quality" })).toBeVisible();

  const made = (await profiles()).find((profile) => profile.is_default);
  expect(made).toMatchObject({
    name: "My quality",
    quality_standards: { target_resolution: "2160p" },
  });
  await page.getByRole("link", { name: /Advanced: quality profiles/ }).click();
  await expect(page.locator("#quality-profiles")).toContainText("My quality");

  // The other specs expect the default they started with.
  await page.request.put(key, { headers, data: { value: before?.id ?? "" } });
  await page.request.delete(`/api/v1/quality/profiles/${made?.id}?force=true`, { headers });
});
