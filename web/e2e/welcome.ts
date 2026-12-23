import { expect, type Page } from "@playwright/test";

/** A new account's first sign-in opens the guided setup; leave it for Home. */
export async function skipWelcome(page: Page) {
  await expect(page).toHaveURL(/\/welcome/);
  await page.getByRole("button", { name: "Skip setup" }).click();
  await expect(page).toHaveURL(/\/$/);
}
