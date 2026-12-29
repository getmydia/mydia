// The recordings behind the player video, from the web player at /player.
//
// The player draws on a canvas, so nothing can be found by its text: these are
// positions in a 1440 x 810 window. When its layout changes, take a screenshot
// (`s.still("name")`) and correct them here.
import { FPS, sleep } from "../lib.mjs";

const AT = {
  home: [52, 157],
  shows: [52, 308],
  settings: [52, 752],
  heroMoreInfo: [585, 345], // the hero is the title watched last (library.json)
  resume: [1350, 333], // on that title's page
  resumeDialog: [720, 456],
  shogun: [576, 540], // in the TV Shows grid
  phoneMoreInfo: [195, 443],
  themes: { booth: [536, 280], oled: [696, 280], slate: [856, 280] }, // settings, scrolled to the end
};
const PHONE = { viewport: { width: 390, height: 844 }, scale: 2.5 };

export default {
  async player_home(open) {
    const s = await open("/player", { player: true, warm: 11_000, cursor: [760, 650] });
    await s.page.mouse.move(760, 650);
    await sleep(500);
    await s.freeze();
    await s.run(1.1);
    await s.wheel(560, 2.4);
    await s.run(0.9);
    await s.end();
  },

  async player_show(open) {
    const s = await open("/player", { player: true, warm: 9000, cursor: [300, 320] });
    await s.page.mouse.click(...AT.shows);
    await sleep(6000);
    await s.page.mouse.move(700, 60);
    await sleep(800);
    await s.freeze();
    await s.run(0.5);
    await s.move(...AT.shogun, 0.8);
    await s.run(0.15);
    await s.click();
    await s.run(0.4);
    await sleep(3500);
    await s.run(1.2);
    await s.wheel(820, 2.1);
    await s.run(0.8);
    await s.end();
  },

  // Real playback, but stepped: the video never plays on its own, it is moved
  // to the next film frame. The player is kept from noticing the seeks.
  async player_playback(open) {
    const start = 215.02; // one 4.5 second shot of Sintel
    const filmRate = 24;
    const s = await open("/player", { player: true, warm: 9000 });
    await s.page.mouse.click(...AT.heroMoreInfo);
    await sleep(4500);
    await s.page.mouse.click(...AT.resume);
    await sleep(3500);
    await s.page.mouse.click(...AT.resumeDialog);
    await sleep(6000);
    const found = await s.page.evaluate(() => {
      const find = (root) => {
        for (const element of root.querySelectorAll("*")) {
          const video = element.tagName === "VIDEO" ? element : element.shadowRoot && find(element.shadowRoot);
          if (video) {
            return video;
          }
        }
      };
      const video = find(document);
      if (!video) {
        return false;
      }
      window.__video = video;
      video.playbackRate = 0;
      for (const name of ["seeking", "seeked", "waiting", "stalled", "ratechange", "pause"]) {
        window.addEventListener(name, (event) => event.target === video && event.stopImmediatePropagation(), true);
      }
      return true;
    });
    if (!found) {
      throw new Error("Playback did not start: check the positions in scenes/player.mjs");
    }
    const seek = async (time) => {
      await s.page.evaluate((to) => {
        window.__video.currentTime = to;
      }, time);
      for (let i = 0; i < 1000; i++) {
        if (await s.page.evaluate(() => !window.__video.seeking && window.__video.readyState >= 2)) {
          return;
        }
        await sleep(5);
      }
      throw new Error(`The video did not reach ${time} s`);
    };
    await s.page.mouse.move(720, 520);
    await seek(start);
    await s.freeze();
    let shown = -1;
    const step = async () => {
      const frame = Math.floor((s.frames * filmRate) / FPS);
      if (frame !== shown) {
        shown = frame;
        await seek(start + frame / filmRate);
      }
    };
    await s.run(0.7, step);
    await s.run(0.3, async (t) => {
      await step();
      await s.page.mouse.move(720 + 20 * t, 520 + 20 * t); // shows the controls
    });
    await s.run(3.5, step);
    await s.end();
  },

  async player_phone(open) {
    const s = await open("/player", { player: true, warm: 10_000, ...PHONE });
    await s.page.mouse.move(195, 600);
    await sleep(400);
    await s.still("home");
    await s.freeze();
    await s.run(0.8);
    await s.wheel(620, 2.4);
    await s.run(0.6);
    await s.end();
  },

  async player_phone_title(open) {
    const s = await open("/player", { player: true, warm: 10_000, ...PHONE });
    const home = await s.still("home");
    await s.page.mouse.click(...AT.phoneMoreInfo);
    await sleep(5000);
    const title = await s.still("title");
    if (title.equals(home)) {
      throw new Error("The title's page did not open: check the positions in scenes/player.mjs");
    }
    await s.end();
  },

  async player_tablet(open) {
    const s = await open("/player", { player: true, warm: 10_000, viewport: { width: 1112, height: 834 }, scale: 1.8 });
    await s.still("home");
    await s.end();
  },

  async player_themes(open) {
    const s = await open("/player", { player: true, warm: 9000 });
    const seen = new Set();
    for (const [name, position] of Object.entries(AT.themes)) {
      await s.page.mouse.click(...AT.settings);
      await sleep(2500);
      await s.page.mouse.move(900, 500);
      // The list only knows its full length once it has been scrolled.
      for (let i = 0; i < 3; i++) {
        await s.page.mouse.wheel(0, 900);
        await sleep(700);
      }
      await s.page.mouse.click(...position);
      await sleep(1500);
      await s.page.mouse.click(...AT.home);
      await sleep(3500);
      seen.add((await s.still(name)).toString("base64"));
    }
    if (seen.size < Object.keys(AT.themes).length) {
      throw new Error("The theme did not change: check the positions in scenes/player.mjs");
    }
    await s.end();
  },
};
