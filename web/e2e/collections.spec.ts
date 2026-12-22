import { expect, type Page, test } from "@playwright/test";

// Rows from e2e/fixtures/library.sql, loaded by the `seed` project. Every
// test makes its own uniquely named collection, so the order does not matter.
const unique = (name: string) => `${name} ${Date.now().toString(36)}`;

// Library listings (the movies page, a pinned section) keep the "Media items" list.
const items = (page: Page) => page.getByRole("list", { name: "Media items" }).getByRole("listitem");
// A collection page's grid is Elixir's `#collection-items`.
const collectionItems = (page: Page) => page.locator("#collection-items > div");
const collectionCard = (page: Page, name: string) =>
  page.locator("#collections-grid > div").filter({ hasText: name });

async function createCollection(page: Page, name: string) {
  await page.goto("/collections");
  await page.getByRole("button", { name: "New Collection" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByPlaceholder("My Collection").fill(name);
  return dialog;
}

test("create_manual_collection_and_add_items", async ({ page }) => {
  const name = unique("Weekend");
  const dialog = await createCollection(page, name);
  await dialog.getByRole("button", { name: "Create Collection" }).click();
  await expect(page).toHaveURL(/\/collections\/[0-9a-f-]{36}$/);
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
  await expect(page.getByText("Collection created successfully")).toBeVisible();
  await expect(page.getByText("No items yet")).toBeVisible();

  // Add Akira through the search dialog.
  await page.getByRole("button", { name: "Add Items" }).first().click();
  const add = page.getByRole("dialog");
  await add.getByPlaceholder("Search movies or TV shows...").fill("akira");
  await add.getByRole("button", { name: /Akira/ }).click();
  await expect(page.getByText("Item added to collection")).toBeVisible();
  await expect(add.getByRole("button", { name: /Akira/ })).toHaveAttribute("aria-pressed", "true");
  await add.getByRole("button", { name: "Done" }).click();
  await expect(collectionItems(page)).toHaveCount(1);
  await expect(collectionItems(page).first()).toContainText("Akira");

  // The collection is listed on /collections with its count.
  await page.getByRole("link", { name: "Collections" }).first().click();
  await expect(page).toHaveURL(/\/collections$/);
  const card = collectionCard(page, name);
  await expect(card).toContainText("1 item");
  await card.locator("a").first().click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
});

test("create_smart_collection_with_rules_editor", async ({ page }) => {
  const name = unique("Before 1990");
  const dialog = await createCollection(page, name);
  await dialog.getByRole("radio", { name: /Smart/ }).check();
  const row = dialog.locator(".space-y-2 > div").first();
  await row.getByRole("combobox").nth(0).selectOption("year");
  await row.getByRole("combobox").nth(1).selectOption("lt");
  await row.getByRole("spinbutton").fill("1990");
  await dialog.getByRole("button", { name: "Create Collection" }).click();

  // Akira (1988) and Zulu Dawn (1979).
  await expect(page).toHaveURL(/\/collections\/[0-9a-f-]{36}$/);
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
  await expect(collectionItems(page)).toHaveCount(2);
  await expect(collectionItems(page).filter({ hasText: "Akira" })).toHaveCount(1);
  await expect(collectionItems(page).filter({ hasText: "Zulu Dawn" })).toHaveCount(1);
  await expect(page.locator("#collection-item-count")).toHaveText("2 items");

  // Editing the rules narrows it.
  await page.getByRole("button", { name: "Edit Rules" }).click();
  const edit = page.getByRole("dialog");
  await edit.locator(".space-y-2 > div").first().getByRole("spinbutton").fill("1985");
  await edit.getByRole("button", { name: "Save Changes" }).click();
  await expect(page.getByText("Collection updated")).toBeVisible();
  await expect(collectionItems(page)).toHaveCount(1);
  await expect(collectionItems(page).first()).toContainText("Zulu Dawn");
});

test("add_section_from_presets_and_see_it_in_sidebar", async ({ page }) => {
  await page.goto("/");
  const sidebar = page.getByRole("navigation", { name: "Sidebar" });
  await sidebar.getByRole("link", { name: "Add section" }).click();
  await expect(page).toHaveURL(/\/sections\/new$/);
  await expect(page.getByRole("heading", { name: "Add a section" })).toBeVisible();
  // Documentaries stays in Movies and TV, so other specs' listings are untouched.
  await page.getByRole("button", { name: /Documentaries/ }).click();

  await expect(page).toHaveURL(/\/sections\/[0-9a-f-]{36}$/);
  const id = page.url().split("/").pop()!;
  await expect(page.locator("#section-heading")).toHaveText("Documentaries");
  await expect(page.getByText("No media found")).toBeVisible();
  const link = sidebar.locator(`#nav-section-${id}`);
  await expect(link).toContainText("Documentaries");
  await expect(link).toHaveAttribute("aria-current", "page");

  // The owner's settings rename it; removing it from the sidebar leaves for /tv.
  await page.getByRole("button", { name: "Section settings" }).click();
  const settings = page.getByRole("dialog");
  // The preset is not exclusive.
  await expect(
    settings.getByRole("checkbox", { name: "Keep these out of Movies and TV" }),
  ).not.toBeChecked();
  await settings.locator("input[type=text]").fill("Docs");
  await settings.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Section updated")).toBeVisible();
  await expect(page.locator("#section-heading")).toHaveText("Docs");
  await expect(link).toContainText("Docs");

  await page.getByRole("button", { name: "Section settings" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Remove from sidebar" }).click();
  await expect(page).toHaveURL(/\/tv$/);
  await expect(page.getByText("Section removed from the sidebar")).toBeVisible();
  await expect(link).toHaveCount(0);
});

test("pin_smart_collection_as_section", async ({ page }) => {
  const name = unique("Shows");
  const dialog = await createCollection(page, name);
  await dialog.getByRole("radio", { name: /Smart/ }).check();
  const row = dialog.locator(".space-y-2 > div").first();
  await row.getByRole("combobox").nth(0).selectOption("type");
  await row.getByRole("combobox").nth(2).selectOption("tv_show");
  await dialog.getByRole("button", { name: "Create Collection" }).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();

  await page.getByRole("button", { name: "Pin to sidebar" }).click();
  await expect(page).toHaveURL(/\/sections\/[0-9a-f-]{36}$/);
  await expect(page.getByText("Pinned to sidebar")).toBeVisible();
  await expect(page.locator("#section-heading")).toHaveText(name);
  await expect(items(page)).toHaveCount(2);
  const sidebar = page.getByRole("navigation", { name: "Sidebar" });
  await expect(sidebar.getByRole("link", { name: new RegExp(name) })).toContainText("2");

  // Unpin again from the collection page.
  const id = page.url().split("/").pop()!;
  await page.goto(`/collections/${id}`);
  await page.getByRole("button", { name: "Unpin from sidebar" }).click();
  await expect(page.getByText("Removed from sidebar")).toBeVisible();
  await expect(sidebar.getByRole("link", { name: new RegExp(name) })).toHaveCount(0);
});

test("add_movies_selection_to_a_collection", async ({ page }) => {
  const name = unique("Picks");
  const dialog = await createCollection(page, name);
  await dialog.getByRole("button", { name: "Create Collection" }).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();

  await page.goto("/movies");
  await expect(items(page)).toHaveCount(3);
  await page.getByRole("button", { name: /^Select$/ }).click();
  await items(page).filter({ hasText: "The Matrix" }).getByRole("checkbox").check();
  await page.getByRole("button", { name: "Add to Collection" }).click();
  const add = page.getByRole("dialog");
  await expect(add.getByText("1 item selected")).toBeVisible();
  await add.getByRole("button", { name: new RegExp(name) }).click();
  await expect(page.getByText(`Added 1 item to ${name}`)).toBeVisible();

  await page.goto("/collections");
  await collectionCard(page, name).locator("a").first().click();
  await expect(collectionItems(page)).toHaveCount(1);
  await expect(collectionItems(page).first()).toContainText("The Matrix");
});

test("admin_smart_space_page_loads", async ({ page }) => {
  await page.goto("/admin/smart-space");
  await expect(page.getByRole("heading", { name: "Administration" })).toBeVisible();
  await expect(
    page.locator("#admin-page-tabs").getByRole("link", { name: /Smart Space/ }),
  ).toBeVisible();
  await expect(page.locator("#smart-space-summary")).toContainText("Due in the next 30 days");
  // The seed has no watched TV: nothing is due (or Smart Space is off).
  await expect(page.locator("#smart-space-empty")).toBeVisible();
  await page.locator("#smart-space-tab-kept").click();
  await expect(page).toHaveURL(/[?&]tab=kept/);
  await expect(page.locator("#smart-space-keeps-empty")).toBeVisible();
});
