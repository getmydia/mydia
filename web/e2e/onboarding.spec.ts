import { type Browser, expect, type Page, test } from "@playwright/test";

const DESKTOP = { width: 1280, height: 800 };
const PHONE = { width: 390, height: 844 };

/** Creates the account as the admin and opens its first sign-in at `viewport`. */
async function firstSignIn(
  admin: Page,
  browser: Browser,
  options: { username: string; role: string; viewport: typeof DESKTOP; baseURL?: string },
) {
  const { username, role, viewport, baseURL } = options;
  const password = `${username}-password`;
  const created = await admin.request.post("/api/v1/accounts/users", {
    headers: { "x-mydia-csrf": "1" },
    data: {
      username,
      role,
      password_mode: "manual",
      password,
      password_confirmation: password,
    },
  });
  expect(created.ok()).toBe(true);

  const context = await browser.newContext({
    baseURL,
    viewport,
    storageState: { cookies: [], origins: [] },
  });
  const page = await context.newPage();
  await page.goto("/auth/login");
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Log In" }).click();
  await expect(page).toHaveURL(/\/welcome/);
  return { context, page };
}

/** The step is open, and nothing makes the page scroll sideways. */
async function expectStep(page: Page, title: string, progress: string) {
  await expect(page.getByRole("heading", { level: 1, name: title })).toBeVisible();
  await expect(page.getByText(progress, { exact: true })).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  );
  expect(overflow, `${title} overflows sideways`).toBeLessThanOrEqual(0);
}

const next = (page: Page) => page.getByRole("button", { name: "Continue" }).click();

async function guestOnboarding(page: Page) {
  // Three steps: libraries are an admin's to add.
  await expectStep(page, "Choose your look", "Step 1 of 3");
  await next(page);

  await expectStep(page, "Make it yours", "Step 2 of 3");
  await expect(page.getByText(/An admin approves it/)).toBeVisible();
  await expect(page).toHaveURL(/step=home/);
  await page.reload();
  await expectStep(page, "Make it yours", "Step 2 of 3");
  await page.getByLabel("Country", { exact: true }).selectOption("CA");
  await next(page);

  await expectStep(page, "Watch anywhere", "Step 3 of 3");
  await page.getByRole("button", { name: "Finish" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();

  // Done for good: the next visit goes straight to Home, with the choices kept.
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
  await expect(page).toHaveURL(/\/$/);
  const me = await (await page.request.get("/api/v1/accounts/me")).json();
  expect(me.preferences).toMatchObject({ onboarding: "done", discover_home_country: "CA" });
  expect(me.preferences.home_widgets).toContain("regional");
}

test("guest_onboarding_desktop", async ({ page, browser, baseURL }) => {
  const guest = await firstSignIn(page, browser, {
    username: "guest_desktop",
    role: "guest",
    viewport: DESKTOP,
    baseURL,
  });
  try {
    await guestOnboarding(guest.page);
  } finally {
    await guest.context.close();
  }
});

test("guest_onboarding_phone", async ({ page, browser, baseURL }) => {
  const guest = await firstSignIn(page, browser, {
    username: "guest_phone",
    role: "guest",
    viewport: PHONE,
    baseURL,
  });
  try {
    await guestOnboarding(guest.page);
  } finally {
    await guest.context.close();
  }
});

test("admin_onboarding_phone", async ({ page, browser, baseURL }) => {
  const admin = await firstSignIn(page, browser, {
    username: "admin_phone",
    role: "admin",
    viewport: PHONE,
    baseURL,
  });
  try {
    // The seeded instance has libraries, so the second admin is not asked for one.
    await expectStep(admin.page, "Choose your look", "Step 1 of 4");
    await next(admin.page);
    // The quality step has pages of its own: one question at a time. It opens
    // with a suggestion when other specs made the server analyze enough files.
    const first = admin.page.getByRole("heading", { level: 1, name: "How sharp" });
    const ownAnswers = admin.page.getByRole("button", { name: "Answer the questions myself" });
    await expect(first.or(ownAnswers)).toBeVisible();
    if (await ownAnswers.isVisible()) {
      await ownAnswers.click();
    }
    await expectStep(admin.page, "How sharp should the picture be?", "Step 2 of 4");
    await next(admin.page);
    await expectStep(admin.page, "How much space may a movie take?", "Step 2 of 4");
    await admin.page.getByRole("button", { name: "Skip", exact: true }).click();
    await expectStep(admin.page, "Make it yours", "Step 3 of 4");
    await expect(admin.page.getByText(/An admin approves it/)).toHaveCount(0);
    await next(admin.page);
    await expectStep(admin.page, "Watch anywhere", "Step 4 of 4");
    await admin.page.getByRole("button", { name: "Finish" }).click();
    await expect(admin.page).toHaveURL(/\/$/);
    await expect(admin.page.getByRole("heading", { name: "Welcome to Mydia" })).toBeVisible();
  } finally {
    await admin.context.close();
  }
});
