import { expect, test } from "@playwright/test";

test("admin_manages_storage_backends", async ({ page }) => {
  await page.goto("/admin/storage-backends");
  // The heading is the hub ("Configuration"); the page is its active tab.
  await expect(page.getByRole("heading", { name: "Configuration", level: 1 })).toBeVisible();
  await expect(page.locator('#admin-tab-storage_backends[aria-current="page"]')).toBeVisible();
  await page.getByRole("button", { name: "Add storage backend" }).click();
  const dialog = page.getByRole("dialog");

  // Changeset errors sit next to their fields.
  await dialog.getByLabel("Name", { exact: true }).fill("bad name");
  await dialog.getByLabel("Endpoint", { exact: true }).fill("ftp://nowhere");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByText("use letters, digits, dot, dash or underscore")).toBeVisible();
  await expect(dialog.getByText("must be http(s)://host[:port]")).toBeVisible();

  // Nothing listens on the discard port, so the connection test fails fast.
  await dialog.getByLabel("Name", { exact: true }).fill("e2e-minio");
  await dialog.getByLabel("Endpoint", { exact: true }).fill("http://127.0.0.1:9");
  await dialog.getByLabel("Bucket", { exact: true }).fill("media");
  await dialog.getByLabel("Access key ID", { exact: true }).fill("AKIDEXAMPLE");
  await dialog.getByLabel("Secret access key", { exact: true }).fill("e2e-secret");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Storage backend e2e-minio saved")).toBeVisible();
  // Elixir's admin_row: a div (#storage-backends > div), not a list item.
  const rows = page.locator("#storage-backends > div");
  const row = rows.filter({ hasText: "e2e-minio" });
  await expect(row.getByText("http://127.0.0.1:9 / media")).toBeVisible();

  await row.getByRole("button", { name: "Test connection" }).click();
  await expect(page.getByText(/^e2e-minio: /)).toBeVisible({ timeout: 60_000 });
  await expect(page.getByText("e2e-minio: connected")).toHaveCount(0);

  // The secret is never sent back: editing leaves it blank, and blank keeps it.
  await row.getByRole("button", { name: "Edit" }).click();
  await expect(dialog.getByLabel("Secret access key", { exact: true })).toHaveValue("");
  await dialog.getByLabel("Bucket", { exact: true }).fill("films");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(row.getByText("http://127.0.0.1:9 / films")).toBeVisible();

  await row.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Delete storage backend e2e-minio?")).toBeVisible();
  await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Storage backend e2e-minio deleted")).toBeVisible();
  await expect(rows.filter({ hasText: "e2e-minio" })).toHaveCount(0);
});
