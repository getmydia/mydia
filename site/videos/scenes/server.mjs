// The recordings behind the server video. Each records the web UI in one take.
import { LIBRARY, readJson, sleep, work } from "../lib.mjs";

export default {
  async import(open) {
    const s = await open("/import", { snapshot: "empty", cursor: [900, 500] });
    const button = await s.centre(s.page.getByRole("button", { name: "Start scan" }));
    await s.freeze();
    await s.run(0.5);
    await s.move(...button, 0.7);
    await s.run(0.15);
    await s.click();
    const summary = s.page.getByText("Imported automatically");
    for (let i = 0; !(await summary.count()); i++) {
      if (i > 600) {
        throw new Error("The import did not finish");
      }
      await s.run(0.1);
    }
    s.mark("done");
    await s.run(1.9);
    await s.scroll(0, 360, 1.8);
    await s.run(1);
    await s.end();
  },

  async home(open) {
    const s = await open("/");
    // The plugin suggestion above the carousels.
    await s.page.getByRole("button", { name: /dismiss|close/i }).first().click({ timeout: 3000 }).catch(() => {});
    await sleep(800);
    await s.freeze();
    await s.run(1.4);
    await s.scroll(0, 760, 2.2);
    for (const arrow of await s.page.getByRole("button", { name: "Next", exact: true }).all()) {
      const box = await arrow.boundingBox();
      if (box && box.y > 150 && box.y < 780) {
        await s.move(box.x + box.width / 2, box.y + box.height / 2, 0.7);
        await s.click();
        await s.run(1.1);
        break;
      }
    }
    await s.run(0.4);
    await s.end();
  },

  async movies(open) {
    const s = await open("/movies", { cursor: [900, 400] });
    // Scroll through once so that every poster is loaded.
    for (let y = 0; y < 2000; y += 300) {
      await s.page.evaluate((top) => window.scrollTo(0, top), y);
      await sleep(300);
    }
    await s.page.evaluate(() => window.scrollTo(0, 0));
    await sleep(1500);
    await s.freeze();
    await s.run(0.7);
    await s.scroll(0, 735, 2.4);
    await s.run(0.2);
    const [x, y] = await s.centre(s.page.getByText("Project Hail Mary", { exact: true }).first());
    await s.move(x, y - 130, 0.7); // the poster above the title
    await s.run(0.6);
    await s.end();
  },

  async show(open) {
    const s = await open(`/media/${readJson(work.path("ids.json")).Severance}`);
    await s.freeze();
    await s.run(1.2);
    await s.scroll(0, 430, 2.6);
    await s.run(1.2);
    await s.end();
  },

  async add(open) {
    const { query, title } = LIBRARY.add;
    const s = await open("/discover");
    const input = s.page.getByPlaceholder("Search for a movie");
    const [x, y] = await s.centre(input);
    await s.freeze();
    await s.run(0.3);
    await s.move(x - 120, y, 0.6);
    await s.click();
    for (const letter of query) {
      await s.page.keyboard.type(letter);
      await s.run(0.07);
    }
    await s.page.keyboard.press("Enter");
    s.mark("search");
    await s.run(0.3);
    await s.page.getByText(`Results for "${query}"`).waitFor();
    await sleep(3000); // posters
    await s.run(1);
    // The buttons have no title in their name: take the one under the title.
    const [titleX, titleY] = await s.centre(s.page.getByText(title, { exact: true }).first());
    let target;
    for (const button of await s.page.getByRole("button", { name: /^\s*Add/ }).all()) {
      const box = await button.boundingBox();
      if (box && box.y > titleY && box.y < titleY + 160 && Math.abs(box.x + 90 - titleX) < 120 && box.x < titleX + 20 && box.x + 200 > titleX) {
        target = [box.x + box.width / 2, box.y + box.height / 2];
        break;
      }
    }
    if (!target) {
      throw new Error(`No Add button for "${title}": is it already in the library?`);
    }
    await s.move(...target, 0.8);
    await s.run(0.2);
    await s.click();
    await s.run(0.3);
    await s.page.getByText(`${title} has been added`).waitFor();
    await sleep(1500);
    await s.run(2.2);
    await s.end();
  },

  async calendar(open) {
    const s = await open("/calendar", { snapshot: "calendar", cursor: [900, 400] });
    await s.page.getByText("Show two more weeks").click();
    await s.page.getByLabel("Monitored only").first().click({ force: true });
    await sleep(3000);
    await s.freeze();
    await s.run(0.8);
    await s.scroll(0, 520, 3);
    await s.run(0.6);
    await s.end();
  },

  async themes(open) {
    const s = await open("/movies", { warm: 12_000 });
    for (const theme of ["mydia-dark", "dracula", "nord", "sunset", "mydia-light"]) {
      await s.page.evaluate((name) => {
        document.documentElement.dataset.theme = name;
      }, theme);
      await sleep(500);
      await s.still(theme);
    }
    await s.end();
  },
};
