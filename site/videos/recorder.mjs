// Records the real UI one frame at a time. The page's clock is stopped and
// moved by one frame between screenshots, so a recording is smooth however
// slow the machine is.
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { FPS, launch, sleep, startServer, WEBGL, work } from "./lib.mjs";

export const DESKTOP = { width: 1440, height: 810 };
export const ease = (t) => (t < 0.5 ? 4 * t ** 3 : 1 - (-2 * t + 2) ** 3 / 2);
const STEP = 1000 / FPS;

/**
 * Opens `url` for the scene `name` on its own copy of `snapshot`.
 *
 * Options: `player` for the Flutter player (it draws on a canvas), `viewport`
 * and `scale`, `warm` milliseconds to load before recording, and `cursor`, where
 * the pointer starts. What must be closed afterwards, also when the scene fails,
 * is added to `cleanup`.
 */
export async function open(binary, name, cleanup, url, options = {}) {
  const { snapshot = "imported", player = false, viewport = DESKTOP, warm = 7000, cursor = [900, 560] } = options;
  const server = await startServer(binary, name, snapshot);
  cleanup.push(() => server.stop());
  // The player shows its server's host name, so it is served as "mydia".
  const origin = `http://mydia:${server.port}`;
  const browser = await launch([
    ...(player ? WEBGL : []),
    "--host-resolver-rules=MAP mydia 127.0.0.1",
    `--unsafely-treat-insecure-origin-as-secure=${origin}`,
  ]);
  cleanup.unshift(() => browser.close());
  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: options.scale ?? (player ? 1.5 : 2),
    colorScheme: "dark",
    locale: "en-US",
  });
  await context.addCookies([{ name: "mydia_session", value: server.cookie(), domain: "mydia", path: "/", httpOnly: true }]);
  const page = await context.newPage();
  await page.goto(origin + url);
  await sleep(warm);

  const dir = work.path("recordings", name);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const devtools = await context.newCDPSession(page);
  const cursors = [];
  const clicks = [];
  const marks = {};
  let [x, y] = cursor;

  const scene = {
    page,
    get frames() {
      return cursors.length;
    },
    /** Stops the page's clock; from here on time moves only in `frame`. */
    freeze: async () => {
      await page.clock.install({ time: Date.now() });
      await page.clock.pauseAt(Date.now() + 50);
    },
    frame: async (before) => {
      await before?.();
      await page.clock.runFor(STEP);
      if (!player) {
        // CSS transitions and animations do not follow the page's clock.
        await page.evaluate((step) => {
          for (const animation of document.getAnimations()) {
            if (animation.playState !== "paused") {
              animation.pause();
            }
            const next = (Number(animation.currentTime) || 0) + step;
            if (next >= animation.effect.getComputedTiming().endTime) {
              animation.finish();
            } else {
              animation.currentTime = next;
            }
          }
        }, STEP);
      }
      const shot = await devtools.send("Page.captureScreenshot", { format: "jpeg", quality: 90, optimizeForSpeed: true });
      writeFileSync(`${dir}/${String(cursors.length).padStart(5, "0")}.jpg`, Buffer.from(shot.data, "base64"));
      cursors.push([x, y]);
    },
    /** Records `seconds`, calling `each` with the progress from 0 to 1. */
    run: async (seconds, each) => {
      const count = Math.round(seconds * FPS);
      for (let i = 1; i <= count; i++) {
        await scene.frame(each && (() => each(i / count)));
      }
    },
    move: async (toX, toY, seconds) => {
      const [fromX, fromY] = [x, y];
      const lift = Math.min(40, Math.hypot(toX - x, toY - y) * 0.08);
      await scene.run(seconds, async (t) => {
        const k = ease(t);
        x = fromX + (toX - fromX) * k;
        y = fromY + (toY - fromY) * k - Math.sin(k * Math.PI) * lift;
        await page.mouse.move(x, y);
      });
    },
    click: async () => {
      clicks.push(cursors.length);
      await page.mouse.down();
      await scene.run(0.08);
      await page.mouse.up();
    },
    /** Scrolls the page (web UI) from one offset to another. */
    scroll: (from, to, seconds) =>
      scene.run(seconds, (t) => page.evaluate((top) => window.scrollTo(0, top), from + (to - from) * ease(t))),
    /** Scrolls the player, which only knows the mouse wheel. */
    wheel: async (distance, seconds) => {
      let last = 0;
      await scene.run(seconds, async (t) => {
        const now = distance * ease(t);
        await page.mouse.wheel(0, now - last);
        last = now;
      });
    },
    /** Remembers this frame, for the edit (`META.<scene>.marks`). */
    mark: (key) => {
      marks[key] = cursors.length;
    },
    centre: async (locator) => {
      const box = await locator.boundingBox();
      return [box.x + box.width / 2, box.y + box.height / 2];
    },
    /** A still picture, for scenes that show one instead of a recording. */
    still: (key) => page.screenshot({ path: `${dir}/${key}.jpg`, type: "jpeg", quality: 93 }),
    /** Marks the recording as complete. */
    end: () => {
      writeFileSync(`${dir}/meta.json`, JSON.stringify({ n: cursors.length, cursors, clicks, marks }));
    },
  };
  return scene;
}
