import { expect, test } from "@playwright/test";

// The Matrix and its file come from e2e/fixtures/library.sql; `seed.ts`
// synthesizes the file (a 6 s mp4) into a temp library path.
const MATRIX = "00000000-0000-4000-8000-00000000e101";

test("play_movie_direct_and_record_progress", async ({ page }) => {
  await page.goto(`/movies/${MATRIX}`);
  await expect(page.getByRole("heading", { level: 1, name: "The Matrix" })).toBeVisible();
  await page.getByRole("link", { name: "Play Movie" }).click();
  await expect(page).toHaveURL(new RegExp(`/play/movie/${MATRIX}$`));

  // The file is H.264 and AAC in mp4, which this browser plays as is.
  const video = page.locator("video#video-player");
  await expect(page.getByText("Direct Play", { exact: true })).toBeVisible();
  await expect(video).toHaveAttribute("src", new RegExp(`/api/v1/stream/movie/${MATRIX}\\?strategy=DIRECT_PLAY$`));
  await page.waitForFunction(() => {
    const v = document.querySelector<HTMLVideoElement>("video#video-player");
    return !!v && v.currentTime > 1;
  });

  // Leaving the page saves where it got to; the listing's card shows the bar.
  await page.getByRole("link", { name: /^Movies/ }).first().click();
  await expect(page).toHaveURL(/\/movies/);
  const card = page.locator(`#grid-item-${MATRIX}`);
  await expect(card.getByTestId("progress-bar")).toBeVisible();
  await expect(card).toContainText("Continue");
});
