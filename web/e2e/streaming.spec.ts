import { expect, test } from "@playwright/test";

// The Matrix and its file come from e2e/fixtures/library.sql; `seed.ts`
// synthesizes the file (a 6 s mp4) into a temp library path.
const MATRIX = "00000000-0000-4000-8000-00000000e101";
const MATRIX_FILE = "00000000-0000-4000-8000-00000000e401";

test("play_movie_direct_and_record_progress", async ({ page }) => {
  await page.goto(`/movies/${MATRIX}`);
  await expect(page.getByRole("heading", { level: 1, name: "The Matrix" })).toBeVisible();
  // The page plays in the Flutter web player, which this build does not carry;
  // the server's own player page is opened directly.
  await expect(page.getByRole("link", { name: "Play Movie" })).toHaveAttribute(
    "href",
    `/player/#/player/movie/${MATRIX}?title=The+Matrix&fileId=${MATRIX_FILE}`,
  );
  await page.goto(`/play/movie/${MATRIX}`);

  // The file is H.264 and AAC in mp4, which this browser plays as is.
  const video = page.locator(`video#video-movie-${MATRIX}`);
  await expect(page.getByText("Direct", { exact: true })).toBeVisible();
  await expect(video).toHaveAttribute(
    "src",
    new RegExp(`/api/v1/stream/movie/${MATRIX}\\?strategy=DIRECT_PLAY$`),
  );
  await page.waitForFunction((id) => {
    const v = document.querySelector<HTMLVideoElement>(`video#video-movie-${id}`);
    return !!v && v.currentTime > 1;
  }, MATRIX);

  // Leaving the page saves where it got to; the listing's card shows the bar.
  await page.locator(`a[href="/media/${MATRIX}"]`).click();
  await page
    .getByRole("link", { name: /^Movies/ })
    .first()
    .click();
  await expect(page).toHaveURL(/\/movies/);
  const card = page.locator(`#grid-item-${MATRIX}`);
  await expect(card.getByTestId("progress-bar")).toBeVisible();
  await expect(card).toContainText("Continue");
});

test("dashboard_shows_active_hls_session", async ({ page }) => {
  // Direct-play sessions are listed too and linger until they go idle, so the
  // session an earlier test left behind counts: compare against the count
  // before the HLS session starts.
  const listed = async () =>
    (
      (await (await page.request.get("/api/v1/streaming/dashboard")).json()) as {
        sessions: unknown[];
      }
    ).sessions.length;
  const before = await listed();

  const started = await page.request.post("/api/v1/hls/start", {
    headers: { "x-mydia-csrf": "1" },
    data: { media_file_id: MATRIX_FILE },
  });
  expect(started.ok()).toBe(true);

  expect(await listed()).toBe(before + 1);

  await page.goto("/admin/dashboard");
  const kpi = page.locator("#kpi-active-streams");
  const now = page.locator("#now-playing");
  await expect(now.getByText("The Matrix").first()).toBeVisible();
  await expect(kpi).toContainText(new RegExp(`Active streams\\s*${before + 1}\\b`));
});
