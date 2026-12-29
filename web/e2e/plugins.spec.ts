import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, type Page, test } from "@playwright/test";

const HERE = dirname(fileURLToPath(import.meta.url));
const PAGE_WASM = join(
  HERE,
  "..",
  "..",
  "crates/features/plugins/tests/fixtures/page_fixture.wasm",
);

const manifest = (slug: string, name: string, over: Record<string, unknown> = {}) => ({
  slug,
  name,
  version: "1.0.0",
  description: "Playwright e2e fixture plugin.",
  author: "Mydia",
  capabilities: { "events:subscribe": ["media_item.added"], "surfaces:page": true },
  page: { title: name, icon: "hero-film" },
  ...over,
});

function pageWasmBase64(): string {
  return readFileSync(PAGE_WASM).toString("base64");
}

async function removePlugin(page: Page, slug: string) {
  await page.request.delete(`/api/v1/plugins/${slug}`, {
    headers: { "x-mydia-csrf": "1" },
  });
}

/** The plugins page reads the store as it opens; no test may reach the real one. */
test.beforeEach(({ page }) =>
  page.route("**/api/v1/plugins/store", (route) =>
    route.fulfill({
      json: { catalog: [], status: "empty", error: null, source_count: 1, failed_count: 0 },
    }),
  ),
);

async function installFromFile(page: Page, content: ReturnType<typeof manifest>) {
  await page.locator("#sideload-plugin").click();
  const modal = page.getByRole("dialog", { name: "Install from file" });
  await modal.locator("#sideload-manifest").fill(JSON.stringify(content));
  await modal.locator("#sideload-wasm").setInputFiles(PAGE_WASM);
  await modal.getByLabel("Approve the declared capabilities now").check();
  await modal.getByRole("button", { name: "Install", exact: true }).click();
  await expect(page.getByText(`Installed ${content.slug}.`)).toBeVisible();
}

test("admin_plugins_page_sideloads_lists_logs_and_removes_plugin", async ({ page }) => {
  const slug = "e2e-admin";
  await page.goto("/admin/plugins");
  await expect(page.getByRole("heading", { name: "Plugins", exact: true, level: 1 })).toBeVisible();
  // The three plugins Elixir ships in priv/plugins are bundled and listed from the first boot.
  for (const bundled of ["plex", "simkl_sync", "webhook-notifier"]) {
    await expect(page.locator(`#plugin-row-${bundled}`)).toBeVisible();
    await expect(page.locator(`#origin-badge-${bundled}`)).toHaveText("Bundled");
  }

  await installFromFile(page, manifest(slug, "E2E Admin"));

  const row = page.locator(`#plugin-row-${slug}`);
  await expect(row).toBeVisible();
  await expect(row.getByText("E2E Admin", { exact: true })).toBeVisible();
  await expect(row.getByText("v1.0.0")).toBeVisible();
  await expect(row.getByText("Sideloaded", { exact: true })).toBeVisible();

  await row.getByRole("button", { name: "More actions" }).click();
  await page.locator(`#logs-${slug}`).click();
  const logsModal = page.getByRole("dialog", { name: `E2E Admin logs` });
  await expect(logsModal).toBeVisible();
  await expect(logsModal.locator("#plugin-logs-empty")).toBeVisible();
  await page.locator("#close-plugin-logs").click();
  await expect(logsModal).toHaveCount(0);

  await row.getByRole("button", { name: "More actions" }).click();
  await page.locator(`#remove-${slug}`).click();
  const removeModal = page.getByRole("dialog", { name: "Remove plugin" });
  await removeModal.getByRole("button", { name: "Remove" }).click();
  await expect(page.locator(`#plugin-row-${slug}`)).toHaveCount(0);
});

test("plugin_with_a_required_setting_is_set_up_from_its_section", async ({ page }) => {
  const slug = "e2e-setup";
  await page.goto("/admin/plugins");
  try {
    await installFromFile(
      page,
      manifest(slug, "E2E Setup", {
        settings_schema: [{ key: "note", label: "Note", type: "string", required: true }],
      }),
    );
    const waiting = page.locator(`#plugins-ready #plugin-row-${slug}`);
    await waiting.getByRole("button", { name: "Set up" }).click();
    const settings = page.getByRole("dialog", { name: "E2E Setup settings" });
    await settings.getByRole("button", { name: "Save settings" }).click();
    await expect(settings.getByText("Fill this in to continue.")).toBeVisible();
    await settings.getByLabel(/^Note/).fill("hello");
    await settings.getByRole("button", { name: "Save settings" }).click();

    const ready = page.getByRole("dialog", { name: "E2E Setup is ready" });
    await expect(ready.getByRole("link", { name: "Open E2E Setup" })).toHaveAttribute(
      "href",
      `/plugins/${slug}`,
    );
    await ready.getByRole("button", { name: "Close", exact: true }).last().click();
    await expect(page.locator(`#plugins-installed #plugin-row-${slug}`)).toBeVisible();
    await expect(waiting).toHaveCount(0);
  } finally {
    await removePlugin(page, slug);
  }
});

for (const width of [1280, 390]) {
  test(`plugins_are_reachable_from_the_sidebar_at_${width}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.goto("/");
    await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
    if (width < 1024) {
      await page.locator("#mobile-header label[for='main-drawer']").click();
    }
    await page.locator("#admin-nav-plugins").click();
    await expect(page).toHaveURL(/\/admin\/plugins$/);
    await expect(page.getByRole("heading", { name: "Plugins", exact: true })).toBeVisible();
  });
}

test("plugin_pages_integrations_and_activity_render_for_signed_in_user", async ({ page }) => {
  const slug = "e2e-nav";
  const response = await page.request.post("/api/v1/plugins/sideload", {
    headers: { "x-mydia-csrf": "1" },
    data: {
      manifest: manifest(slug, "E2E Nav"),
      wasm_base64: pageWasmBase64(),
      approve: true,
    },
  });
  expect(response.ok()).toBeTruthy();

  try {
    await page.goto(`/plugins/${slug}`);
    await expect(page.getByRole("heading", { name: "E2E Nav" })).toBeVisible();
    const iframe = page.locator('iframe[id^="plugin-frame-"]');
    await expect(iframe).toBeVisible();
    await expect(iframe).toHaveAttribute("sandbox", "allow-scripts allow-forms");
    await expect(iframe).toHaveAttribute("referrerpolicy", "no-referrer");
    await expect(page.locator("#plugin-activity-link")).toHaveAttribute(
      "href",
      `/plugins/${slug}/activity`,
    );

    await page.locator("#plugin-activity-link").click();
    await expect(page.getByRole("heading", { name: "Activity", level: 1 })).toBeVisible();
    await expect(page.locator("#journal-empty")).toBeVisible();
    await expect(page.locator("#activity-back")).toHaveAttribute("href", `/plugins/${slug}`);

    await page.goto("/integrations");
    await expect(
      page.getByRole("heading", { name: "Integrations", exact: true, level: 1 }),
    ).toBeVisible();
    await expect(
      page.getByText("Connect external services to sync your watch history."),
    ).toBeVisible();
    // The bundled Simkl Sync plugin declares a device-flow connection.
    await expect(
      page.locator("#plugin-conn-simkl_sync").getByRole("heading", { name: "Simkl Sync" }),
    ).toBeVisible();
    await expect(page.locator("#plugin-conn-connect-simkl_sync")).toHaveText("Connect Simkl Sync");
  } finally {
    await removePlugin(page, slug);
  }
});
