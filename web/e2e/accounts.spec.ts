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

  // Elixir's SegmentedControl: a group of buttons, one aria-pressed.
  const mode = page.getByRole("group", { name: "Theme", exact: true });
  await mode.getByRole("button", { name: "Dark", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "mydia-dark");

  // Both changes were stored on the server.
  await page.reload();
  await expect(page.getByLabel("Display Name")).toHaveValue("Ada");
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "dark");

  // Leave the shared e2e user as found.
  await mode.getByRole("button", { name: "System", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme-mode", "system");
});

test("admin_creates_user_and_user_can_log_in", async ({ page, browser, baseURL }) => {
  await page.goto("/admin/users");
  await page.getByRole("button", { name: "Create Local User" }).click();
  await page.getByLabel("Username").fill("alice");
  await page.getByLabel("Email").fill("alice@example.com");
  await page.getByRole("dialog").locator("select").selectOption("user");
  await page.getByRole("radio", { name: "Set Manually" }).click();
  await page.getByLabel("Password", { exact: true }).fill("alice-password-1");
  await page.getByLabel("Confirm Password").fill("alice-password-1");
  await page.getByRole("button", { name: "Create User" }).click();
  await expect(page.getByText("User created successfully.")).toBeVisible();
  await expect(page.getByRole("cell", { name: /alice@example\.com/ })).toBeVisible();

  // A new context has no session: alice signs in through the SPA's own form.
  const context = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } });
  try {
    const alice = await context.newPage();
    await alice.goto("/auth/login");
    await alice.getByLabel("Username").fill("alice");
    await alice.getByLabel("Password").fill("alice-password-1");
    await alice.getByRole("button", { name: "Log In" }).click();
    await expect(alice).toHaveURL(/\/$/);
    const sidebar = alice.getByRole("navigation", { name: "Sidebar" });
    await expect(sidebar.getByRole("link", { name: "Home" })).toBeVisible();
    await expect(sidebar.getByText("Admin", { exact: true })).toHaveCount(0);
    await expect(sidebar.getByRole("link", { name: "Users" })).toHaveCount(0);
  } finally {
    await context.close();
  }
});

test("admin_manages_api_keys", async ({ page, playwright, baseURL }) => {
  await page.goto("/admin/api-keys");
  await page.getByRole("button", { name: "New" }).click();
  await page.getByLabel("Name").fill("e2e key");
  await page.getByRole("button", { name: "Create key" }).click();
  await expect(
    page.getByText("Copy it now. It is shown only once and cannot be recovered."),
  ).toBeVisible();
  const key = await page.locator("#created-api-key").inputValue();
  expect(key).toMatch(/^mydia_ak_[A-Za-z0-9]{32}$/);
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByText(`${key.slice(0, 17)}...`)).toBeVisible();

  // No cookies: only the key authenticates.
  const anon = await playwright.request.newContext({
    baseURL,
    storageState: { cookies: [], origins: [] },
  });
  try {
    const ok = await anon.get("/api/v1/accounts/me", { headers: { "x-api-key": key } });
    expect(ok.status()).toBe(200);

    await page.getByRole("button", { name: "Revoke" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Revoke key" }).click();
    await expect(page.getByText("Key revoked")).toBeVisible();
    await expect(page.getByText("Revoked", { exact: true })).toBeVisible();

    const revoked = await anon.get("/api/v1/accounts/me", { headers: { "x-api-key": key } });
    expect(revoked.status()).toBe(401);
  } finally {
    await anon.dispose();
  }
});
