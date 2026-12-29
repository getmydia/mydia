// Draws a film frame by frame, then adds the music and encodes the MP4.
import { mkdirSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { FPS, HERE, launch, readJson, REPO, run, WEBGL, work } from "./lib.mjs";

const ROOTS = {
  "/film/": join(HERE, "film"),
  "/fonts/": join(REPO, "site/public/fonts"),
  "/brand/": join(REPO, "design/brand"),
  "/glass.frag": join(REPO, "site/src/lib/glass.frag"),
};
const TYPES = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".jpg": "image/jpeg", ".woff2": "font/woff2" };

const serve = () =>
  new Promise((ready) => {
    const roots = { ...ROOTS, "/recordings/": work.path("recordings"), "/posters/": work.path("posters") };
    const server = createServer((request, response) => {
      const path = normalize(new URL(request.url, "http://x").pathname);
      const root = Object.keys(roots).find((prefix) => path.startsWith(prefix));
      try {
        const body = readFileSync(join(roots[root], path.slice(root.length)));
        response.writeHead(200, { "content-type": TYPES[extname(path)] ?? "text/plain" }).end(body);
      } catch {
        response.writeHead(404).end();
      }
    }).listen(0, "127.0.0.1", () => ready(server));
  });

/** The command that runs Python with numpy. */
export const python = () =>
  run("python3", ["-c", "import numpy"]).then(
    () => ["python3"],
    () => run("uv", ["--version"]).then(() => ["uv", "run", "--no-project", "--with", "numpy", "python"]),
  );

export async function render(film, workers) {
  const recordings = {};
  for (const name of readdirSync(work.path("recordings"))) {
    recordings[name] = readJson(work.path("recordings", name, "meta.json"));
  }
  const posters = readdirSync(work.path("posters")).sort();
  const frames = work.path("frames", film);
  rmSync(frames, { recursive: true, force: true });
  mkdirSync(frames, { recursive: true });
  mkdirSync(work.path("out"), { recursive: true });

  const server = await serve();
  let next = 0;
  let total = Number.POSITIVE_INFINITY;
  const worker = async () => {
    const browser = await launch(WEBGL);
    const page = await browser.newPage({ viewport: { width: 1920, height: 1080 } });
    let problem;
    page.on("pageerror", (error) => {
      problem = error;
    });
    await page.addInitScript((data) => Object.assign(window, data), { FILM: film, RECORDINGS: recordings, POSTERS: posters });
    await page.goto(`http://127.0.0.1:${server.address().port}/film/stage.html`);
    await page.waitForFunction(() => window.SECONDS, null, { timeout: 30_000 }).catch((error) => {
      throw problem ?? error;
    });
    total = Math.round(FPS * (await page.evaluate(() => window.SECONDS)));
    while (next < total) {
      const from = next;
      next += FPS;
      for (let i = from; i < Math.min(total, from + FPS); i++) {
        await page.evaluate((t) => window.seek(t), i / FPS);
        await page.screenshot({ path: `${frames}/${String(i).padStart(5, "0")}.jpg`, type: "jpeg", quality: 95 });
      }
    }
    await browser.close();
  };
  await Promise.all(Array.from({ length: workers }, worker));
  server.close();

  const seconds = total / FPS;
  const sound = work.path("frames", `${film}.wav`);
  const [command, ...args] = await python();
  await run(command, [...args, join(HERE, "music.py"), film, String(seconds), sound]);
  const out = work.path("out", `mydia-${film}.mp4`);
  await run("ffmpeg", [
    "-v", "error", "-y", "-framerate", String(FPS), "-i", `${frames}/%05d.jpg`, "-i", sound,
    "-c:v", "libx264", "-preset", "slow", "-crf", "20", "-pix_fmt", "yuv420p",
    "-vf", "scale=in_range=pc:out_range=tv:out_color_matrix=bt709",
    "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709",
    "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart", "-shortest", out,
  ]);
  // One picture every two seconds, to check the film without watching it.
  await run("ffmpeg", ["-v", "error", "-y", "-i", out, "-vf", `fps=1/2,scale=640:-1,tile=4x${Math.ceil(seconds / 8)}`, "-frames:v", "1", work.path("out", `mydia-${film}.png`)]);
  rmSync(frames, { recursive: true });
  rmSync(sound);
  return { out, seconds };
}
