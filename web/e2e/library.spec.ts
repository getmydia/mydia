import { type APIRequestContext, expect, test } from "@playwright/test";
import { skipWelcome } from "./welcome";

// Rows from e2e/fixtures/library.sql, loaded by the `seed` project.
const MATRIX = "00000000-0000-4000-8000-00000000e101";

const cards = (page: import("@playwright/test").Page) =>
  page.getByRole("list", { name: "Media items" }).getByRole("listitem");

test("browse_movies_search_sort_and_open_detail", async ({ page }) => {
  await page.goto("/movies");
  await expect(page.getByRole("heading", { name: "Movies" })).toBeVisible();
  await expect(cards(page)).toHaveCount(3);
  // Title order ignores the leading article: Akira, The Matrix, Zulu Dawn.
  await expect(cards(page).first()).toContainText("Akira");
  await expect(cards(page).nth(1)).toContainText("The Matrix");
  await expect(page.locator("#library-item-count")).toHaveText("3");
  // The seed gives matrix.mp4 (a real 80 KB file) a size of 8 GB; FileAnalysis
  // (cron every minute) writes back the real size, so the total depends on
  // whether it has run yet.
  await expect(page.locator("#library-total-size")).toHaveText(/^(28\.0|20\.0) GB$/);

  // Search narrows the listing and is kept in the URL.
  await page.getByPlaceholder("Search media...").fill("akira");
  await expect(page).toHaveURL(/[?&]q=akira/);
  await expect(cards(page)).toHaveCount(1);
  await expect(cards(page).first()).toContainText("Akira");
  await page.getByPlaceholder("Search media...").fill("");
  await expect(cards(page)).toHaveCount(3);

  // Sorting is remembered: a bare /movies comes back sorted the same way.
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("year_desc");
  await expect(page).toHaveURL(/[?&]sort=year_desc/);
  await expect(cards(page).first()).toContainText("The Matrix");
  await expect(cards(page).last()).toContainText("Zulu Dawn");
  await page.goto("/movies");
  await expect(page).toHaveURL(/[?&]sort=year_desc/);
  await expect(cards(page).first()).toContainText("The Matrix");

  // Leave the shared admin's saved listing as found.
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("title_asc");
  await expect(page).not.toHaveURL(/sort=/);
  await expect(cards(page).first()).toContainText("Akira");

  await cards(page).nth(1).getByRole("link", { name: "The Matrix" }).click();
  await expect(page).toHaveURL(new RegExp(`/movies/${MATRIX}$`));
});

test("search_finds_titles_kept_on_a_section", async ({ page }) => {
  const headers = { "x-mydia-csrf": "1" };
  const created = await page.request.post("/api/v1/collections/sections", {
    headers,
    data: { preset: "anime" },
  });
  expect(created.ok()).toBe(true);
  const { id } = await created.json();
  try {
    await page.goto("/movies");
    // The Anime section keeps Akira out of Movies.
    await expect(cards(page)).toHaveCount(2);
    await page.getByPlaceholder("Search media...").fill("akira");
    await expect(page.getByText('No results for "akira" in Movies.')).toBeVisible();
    const other = page.getByRole("region", { name: "Also in your library" });
    await expect(other.getByRole("list", { name: "Anime" }).getByRole("listitem")).toHaveCount(1);
    await other.getByRole("link", { name: "See all matches in Anime" }).click();
    await expect(page).toHaveURL(new RegExp(`/sections/${id}\\?q=akira$`));
    await expect(cards(page)).toHaveCount(1);
    await expect(cards(page).first()).toContainText("Akira");
  } finally {
    await page.request.delete(`/api/v1/collections/${id}`, { headers });
  }
});

test("listing_search_keeps_its_width_beside_the_filters", async ({ page }) => {
  for (const path of ["/movies?quality=1080p", "/tv?quality=1080p"]) {
    await page.goto(path);
    const search = page.getByPlaceholder("Search media...");
    await expect(page.getByRole("button", { name: "Clear filters" })).toBeVisible();
    // The narrowest rows beside the page: the first width with the sidebar open, and without it.
    for (const width of [1024, 768]) {
      await page.setViewportSize({ width, height: 800 });
      await expect.poll(async () => (await search.boundingBox())?.width).toBeGreaterThan(250);
    }
  }
});

test("tv_listing_shows_episode_counts", async ({ page }) => {
  await page.goto("/tv");
  await expect(page.getByRole("heading", { name: "TV Shows" })).toBeVisible();
  await expect(cards(page)).toHaveCount(2);
  await expect(cards(page).filter({ hasText: "Severance" })).toContainText("2/2 episodes");
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("next_aired_asc");
  await expect(cards(page).first()).toContainText("Severance");
  await page.getByRole("combobox", { name: "Sort by" }).selectOption("title_asc");
  await expect(cards(page).first()).toContainText("Breaking Bad");
});

/** A `user` account restricted to `categories`, created through the admin API if missing. */
async function restrictedUser(
  request: APIRequestContext,
  username: string,
  password: string,
  categories: string[],
) {
  const headers = { "x-mydia-csrf": "1" };
  const created = await request.post("/api/v1/accounts/users", {
    headers,
    data: {
      username,
      email: `${username}@example.com`,
      role: "user",
      password_mode: "manual",
      password,
      password_confirmation: password,
    },
  });
  let id: string;
  if (created.ok()) {
    id = (await created.json()).user.id;
  } else {
    const list = await request.get(`/api/v1/accounts/users?q=${username}`);
    expect(list.ok()).toBe(true);
    id = ((await list.json()) as { id: string; username: string }[]).find(
      (u) => u.username === username,
    )!.id;
  }
  const restricted = await request.put(`/api/v1/accounts/users/${id}/restrictions`, {
    headers,
    data: { allowed_categories: categories, max_content_age: null },
  });
  expect(restricted.ok()).toBe(true);
}

test("restricted_user_sees_only_allowed_categories", async ({ page, browser, baseURL }) => {
  await restrictedUser(page.request, "movie_only", "movie-only-password", ["movie"]);

  const context = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } });
  try {
    const viewer = await context.newPage();
    await viewer.goto("/auth/login");
    await viewer.getByLabel("Username").fill("movie_only");
    await viewer.getByLabel("Password").fill("movie-only-password");
    await viewer.getByRole("button", { name: "Log In" }).click();
    await skipWelcome(viewer);

    await viewer.goto("/movies");
    await expect(cards(viewer)).toHaveCount(1);
    await expect(cards(viewer).first()).toContainText("The Matrix");
    await expect(viewer.getByText("Akira")).toHaveCount(0);
    await expect(viewer.getByText("Zulu Dawn")).toHaveCount(0);
    await expect(viewer.locator("#library-item-count")).toHaveText("1");
  } finally {
    await context.close();
  }
});

const BREAKING_BAD = "00000000-0000-4000-8000-00000000e201";

test("media_detail_renders_show_seasons_and_movie_alias", async ({ page }) => {
  await page.goto(`/tv/${BREAKING_BAD}`);
  await expect(page.getByRole("heading", { level: 1, name: "Breaking Bad" })).toBeVisible();
  await expect(page.getByText("A chemistry teacher turns to crime.")).toBeVisible();
  // Seasons newest first; the one holding the episode to play next starts
  // open (no history here, so the pilot in season 1), not the newest.
  const seasons = page.getByRole("button", { name: /^S\d/ });
  await expect(seasons).toHaveCount(2);
  await expect(seasons.first()).toContainText("S2");
  await expect(seasons.last()).toHaveAttribute("aria-expanded", "true");
  await expect(seasons.first()).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("link", { name: "Start Watching" })).toBeVisible();
  await expect(page.getByText("Pilot")).toBeVisible();
  await expect(page.getByText("Seven Thirty-Seven")).toHaveCount(0);
  await seasons.first().click();
  await expect(page.getByText("Seven Thirty-Seven")).toBeVisible();

  // The same page answers on every alias, whatever the type.
  await page.goto(`/media/${MATRIX}`);
  await expect(page.getByRole("heading", { level: 1, name: "The Matrix" })).toBeVisible();
  await expect(page.getByText("8.2/10")).toBeVisible();
  await page.goto("/movies/00000000-0000-4000-8000-0000000000ff");
  await expect(page.getByRole("heading", { name: "Page not found" })).toBeVisible();
});

const PILOT = "00000000-0000-4000-8000-00000000e311";

/** Puts Breaking Bad and its pilot back to monitored, as the fixture has them. */
async function restoreBreakingBad(request: APIRequestContext) {
  const headers = { "x-mydia-csrf": "1" };
  const item = await request.patch(`/api/v1/library/items/${BREAKING_BAD}`, {
    headers,
    data: { monitored: true },
  });
  expect(item.ok()).toBe(true);
  const episode = await request.patch(`/api/v1/library/episodes/${PILOT}`, {
    headers,
    data: { monitored: true },
  });
  expect(episode.ok()).toBe(true);
}

test("toggle_episode_monitoring_and_see_activity", async ({ page }) => {
  try {
    await page.goto(`/tv/${BREAKING_BAD}`);
    const toggle = page.locator("#media-monitor-toggle");
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(toggle).toHaveText("Monitored");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveText("Not Monitored");
    // Season 1 holds the next episode to play, so it is already open.
    const pilot = page.locator("li[id^=episode-]").filter({ hasText: "Pilot" });
    await pilot.getByRole("button", { name: "Stop monitoring" }).click();
    await expect(pilot.getByRole("button", { name: "Start monitoring" })).toBeVisible();
    // The activity row is stored asynchronously: reload until the feed has it.
    await expect(async () => {
      await page.goto("/activity");
      await expect(
        page.getByText("Updated: Breaking Bad, monitoring disabled (Monitoring)").first(),
      ).toBeVisible({
        timeout: 2_000,
      });
    }).toPass({ timeout: 15_000 });
  } finally {
    // Leave the shared fixture as found, whatever failed above.
    await restoreBreakingBad(page.request);
  }
});

test("toggle_episode_monitoring_round_trip", async ({ page }) => {
  try {
    await page.goto(`/tv/${BREAKING_BAD}`);
    // Season 1 holds the next episode to play, so it is already open.
    const pilot = page.locator("li[id^=episode-]").filter({ hasText: "Pilot" });
    await pilot.getByRole("button", { name: "Stop monitoring" }).click();
    await expect(pilot.getByRole("button", { name: "Start monitoring" })).toBeVisible();
    await page.reload();
    await expect(pilot.getByRole("button", { name: "Start monitoring" })).toBeVisible();
    await pilot.getByRole("button", { name: "Start monitoring" }).click();
    await expect(pilot.getByRole("button", { name: "Stop monitoring" })).toBeVisible();
  } finally {
    await restoreBreakingBad(page.request);
  }
});

test("show_page_smart_space_override_and_season_keep", async ({ page }) => {
  const headers = { "x-mydia-csrf": "1" };
  try {
    await page.goto(`/tv/${BREAKING_BAD}`);
    await expect(page.getByRole("heading", { level: 1, name: "Breaking Bad" })).toBeVisible();
    await page.locator("#episode-monitoring-menu").click();
    await expect(page.locator("#smart-space-menu")).toContainText("Smart Space:");
    await page.locator("#smart-space-menu").click();

    const modal = page.getByRole("dialog", { name: "Smart Space" });
    await expect(modal).toBeVisible();
    await expect(
      modal.getByText(
        "Move this show's watched seasons or episodes to the trash after a grace period.",
      ),
    ).toBeVisible();
    await modal.getByLabel("For this show").selectOption("custom");
    await expect(page.locator("#smart-space-custom-fields")).toBeVisible();
    await modal.getByLabel("Clean up").selectOption("season");
    await modal.getByLabel("Days to wait after the last viewer finishes").fill("3");
    await modal.getByRole("button", { name: "Save" }).click();
    await expect(page.getByText("Smart Space setting saved")).toBeVisible();
    await expect(modal).toHaveCount(0);
    await expect(page.locator("#season-1-keep")).toBeVisible();

    await page.locator("#episode-monitoring-menu").click();
    await expect(page.locator("#smart-space-menu")).toContainText(
      "Smart Space: Custom (season, 3 days)",
    );
    await page.locator("#episode-monitoring-menu").click();

    await page.locator("#season-1-keep").click();
    await expect(page.locator("#season-1-keep")).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator("#season-1-keep")).toHaveAttribute("aria-label", "Stop keeping");
    await page.reload();
    await expect(page.locator("#season-1-keep")).toHaveAttribute("aria-pressed", "true");
    await page.locator("#season-1-keep").click();
    await expect(page.locator("#season-1-keep")).toHaveAttribute("aria-pressed", "false");

    await page.locator("#episode-monitoring-menu").click();
    await page.locator("#smart-space-menu").click();
    const inherited = page.getByRole("dialog", { name: "Smart Space" });
    await inherited.getByLabel("For this show").selectOption("inherit");
    await inherited.getByRole("button", { name: "Save" }).click();
    await expect(page.getByText("Smart Space setting saved")).toBeVisible();
    await page.locator("#episode-monitoring-menu").click();
    await expect(page.locator("#smart-space-menu")).toContainText("Smart Space: Inherit");
  } finally {
    await page.request.put(`/api/v1/collections/smart-space/shows/${BREAKING_BAD}/override`, {
      headers,
      data: { mode: "inherit" },
    });
    const state = await page.request.get(`/api/v1/collections/smart-space/shows/${BREAKING_BAD}`);
    if (state.ok()) {
      const body = (await state.json()) as { keeps?: { id: string }[] };
      for (const keep of body.keeps ?? []) {
        await page.request.delete(`/api/v1/collections/smart-space/keeps/${keep.id}`, { headers });
      }
    }
  }
});

test("readonly_show_page_lists_disabled_smart_space_entry", async ({ page, browser, baseURL }) => {
  const headers = { "x-mydia-csrf": "1" };
  // A rerun against the same database finds the account already there and
  // gets a validation error here; the sign-in below is the real check.
  await page.request.post("/api/v1/accounts/users", {
    headers,
    data: {
      username: "show_reader",
      email: "show_reader@example.com",
      role: "readonly",
      password_mode: "manual",
      password: "show-reader-password",
      password_confirmation: "show-reader-password",
    },
  });

  const context = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } });
  try {
    const viewer = await context.newPage();
    await viewer.goto("/auth/login");
    await viewer.getByLabel("Username").fill("show_reader");
    await viewer.getByLabel("Password").fill("show-reader-password");
    await viewer.getByRole("button", { name: "Log In" }).click();
    await skipWelcome(viewer);

    await viewer.goto(`/tv/${BREAKING_BAD}`);
    await expect(viewer.getByRole("heading", { level: 1, name: "Breaking Bad" })).toBeVisible();
    await viewer.locator("#episode-monitoring-menu").click();
    const entry = viewer.locator("#smart-space-menu");
    await expect(entry).toContainText("Smart Space: Inherit");
    await expect(entry).toBeDisabled();
    await expect(viewer.locator("#episode-monitoring-menu-preset-all")).toHaveCount(0);
    await expect(viewer.locator("#monitor-new-seasons-toggle")).toHaveCount(0);
  } finally {
    await context.close();
  }
});

const SEVERANCE = "00000000-0000-4000-8000-00000000e202";

test("calendar_shows_upcoming_episode", async ({ page }) => {
  await page.goto("/calendar");
  await expect(page.getByRole("heading", { name: "Calendar" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Agenda" })).toHaveAttribute("aria-current", "page");
  // The fixture's Severance episode airs in 7 days, inside the 14-day agenda.
  const item = page.locator("#calendar-agenda").getByRole("link", { name: /Severance/ });
  await expect(item).toHaveCount(1);
  await expect(item).toContainText("S02E01 - Hello, Ms. Cobel");
  await expect(item).toHaveAttribute("data-status", "upcoming");
  await expect(item).toContainText("Upcoming");

  // The week and month views keep the date and filters in the URL.
  await page.getByRole("link", { name: "Month" }).click();
  await expect(page).toHaveURL(/[?&]view=month/);
  await expect(page.locator("#calendar-month")).toBeVisible();
  await page.getByRole("combobox", { name: "Filter by media type" }).selectOption("movie");
  await expect(page).toHaveURL(/[?&]type=movie/);
  await expect(page).toHaveURL(/[?&]view=month/);
  await page.goto("/calendar?type=movie");
  await expect(page.getByText("Nothing scheduled")).toBeVisible();

  await page.goto("/calendar");
  await item.click();
  await expect(page).toHaveURL(new RegExp(`/tv/${SEVERANCE}$`));
});

test("home_shows_recently_added", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
  // The fixture's files arrived in the last 4 days; Severance's two episodes are the newest.
  // Elixir's dashboard rail: a titled block (#recently-added-rail) of poster cards.
  const rail = page.locator("#recently-added-rail");
  await expect(rail.getByRole("heading", { name: "Recently Added", exact: true })).toBeVisible();
  const cards = rail.locator('[id^="recently-added-rail-item-"]');
  await expect(cards).toHaveCount(4);
  await expect(cards.first()).toContainText("Severance");
  await expect(cards.first()).toContainText("2 new episodes");
  await expect(cards.filter({ hasText: "Breaking Bad" })).toContainText("1 new episode");
  await expect(cards.filter({ hasText: "Akira" })).not.toContainText("new episode");
  await expect(page.locator("#stat-tile-movies")).toContainText("3");
  await expect(page.locator("#stat-tile-tv-shows")).toContainText("3 episodes");

  // Elixir's card: a poster link to /media/:id, the title beneath it.
  await expect(cards.first().getByRole("heading", { name: "Severance" })).toBeVisible();
  await cards.first().getByRole("link").click();
  await expect(page).toHaveURL(new RegExp(`/media/${SEVERANCE}$`));
  await expect(page.getByRole("heading", { level: 1, name: "Severance" })).toBeVisible();
});

test("home_sections_reorder_by_dragging_their_handles", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "Edit Home" }).click();
  const rows = page.locator("#edit-home-visible > [data-key]");
  const order = () =>
    rows.evaluateAll((els) => els.map((el) => el.getAttribute("data-key") as string));
  await expect(rows.nth(3)).toBeVisible();
  const before = await order();
  const drag = async (from: number, to: number) => {
    const handle = await rows.nth(from).getByRole("button").boundingBox();
    const target = await rows.nth(to).getByRole("button").boundingBox();
    if (!handle || !target) {
      throw new Error("a handle is not on screen");
    }
    const x = handle.x + handle.width / 2;
    await page.mouse.move(x, handle.y + handle.height / 2);
    await page.mouse.down();
    await page.mouse.move(x, target.y + target.height / 2, { steps: 8 });
    const saved = page.waitForResponse(
      (r) => r.url().endsWith("/accounts/me/preferences") && r.request().method() === "PATCH",
    );
    await page.mouse.up();
    expect((await saved).ok()).toBe(true);
  };

  try {
    await drag(0, 2);
    const down = [before[1], before[2], before[0], ...before.slice(3)];
    await expect.poll(order).toEqual(down);
    await drag(3, 1);
    const up = [down[0], down[3], down[1], down[2], ...down.slice(4)];
    await expect.poll(order).toEqual(up);

    // The order is the account's: it survives a reload, on the page as well as in the dialog.
    await page.reload();
    const widgets = page.locator("#home-widgets > [id^='home-widget-']");
    await expect(widgets.first()).toHaveAttribute("id", `home-widget-${up[0]}`);
    await page.getByRole("button", { name: "Edit Home" }).click();
    await expect.poll(order).toEqual(up);
  } finally {
    // The admin is shared with the other specs, so put the layout back.
    const restored = await page.request.patch("/api/v1/accounts/me/preferences", {
      headers: { "x-mydia-csrf": "1" },
      data: { home_widgets: before },
    });
    expect(restored.ok()).toBe(true);
  }
});
