import { expect, type Page } from "@playwright/test";

/**
 * After a sign-in: a new account gets the guided setup, which this leaves for
 * Home. An account an earlier attempt made has been through it already.
 */
export async function skipWelcome(page: Page) {
  const skip = page.getByRole("button", { name: "Skip setup" });
  await expect(skip.or(page.getByRole("heading", { name: "Welcome to Mydia" }))).toBeVisible();
  if (await skip.isVisible()) {
    await skip.click();
  }
  await expect(page).toHaveURL(/\/$/);
}
