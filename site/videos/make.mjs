#!/usr/bin/env node
// Makes the marketing videos. See README.md.
import { copyFileSync, existsSync, mkdirSync, readdirSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { launch, pool, run, work } from "./lib.mjs";
import { buildLibrary, fetchBinary } from "./library.mjs";
import { open } from "./recorder.mjs";
import { python, render } from "./render.mjs";
import player from "./scenes/player.mjs";
import server from "./scenes/server.mjs";

const USAGE = `Usage: node site/videos/make.mjs [all|library|record|render] [server|player] [options]

  all      everything, in order (the default); a library that exists is kept
  library  build the demo library again
  record   record the scenes, then nothing else
  render   edit the recordings into the videos

  --only <scenes>   with record: these scenes only, separated by commas
  --server <path>   use this mydia binary instead of the :master image's
  --image <tag>     use this image tag's binary (default: master)
  --work <dir>      where everything is kept (default: ~/.cache/mydia-videos)
  --out <dir>       copy the finished videos here`;

const SCENES = { server, player };
const started = Date.now();
const log = (text) => console.log(`${((Date.now() - started) / 60_000).toFixed(1).padStart(5)} min  ${text}`);
const fail = (text) => {
  console.error(text);
  process.exit(1);
};

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    only: { type: "string" },
    server: { type: "string" },
    image: { type: "string", default: "master" },
    work: { type: "string" },
    out: { type: "string" },
    help: { type: "boolean", short: "h" },
  },
});
const STEPS = ["all", "library", "record", "render"];
const step = STEPS.find((name) => positionals.includes(name)) ?? "all";
const unknown = positionals.find((name) => !STEPS.includes(name) && !SCENES[name]);
if (values.help || unknown) {
  fail(unknown ? `Unknown argument: ${unknown}\n\n${USAGE}` : USAGE);
}
const chosen = Object.keys(SCENES).filter((name) => positionals.includes(name));
const films = chosen.length > 0 ? chosen : Object.keys(SCENES);
if (values.work) {
  work.root = resolve(values.work);
}
for (const dir of ["bin", "run", "recordings"]) {
  mkdirSync(work.path(dir), { recursive: true });
}

async function preflight() {
  for (const tool of ["ffmpeg", "curl", "tar", "unzip"]) {
    await run("sh", ["-c", `command -v ${tool}`]).catch(() => fail(`${tool} is missing: see README.md`));
  }
  await python().catch(() => fail("Neither Python with numpy nor uv is there, for the music: see README.md"));
  const browser = await launch();
  const page = await browser.newPage();
  const plays = await page.evaluate(() => MediaSource.isTypeSupported('video/mp4; codecs="avc1.640028"'));
  await browser.close();
  if (!plays) {
    fail("This Chromium cannot play H.264, so the playback scene would stay black. Point MYDIA_E2E_CHROMIUM at one that can.");
  }
}

async function record(binary) {
  const all = Object.assign({}, ...films.map((film) => SCENES[film]));
  const names = values.only ? values.only.split(",") : Object.keys(all);
  const wrong = names.find((name) => !all[name]);
  if (wrong) {
    fail(`No scene "${wrong}". Scenes: ${Object.keys(all).join(", ")}`);
  }
  const failed = [];
  await pool(Math.max(1, Math.min(4, Math.floor(availableParallelism() / 2))), names.map((name) => async () => {
    const cleanup = [];
    try {
      try {
        await all[name]((url, options) => open(binary, name, cleanup, url, options));
      } finally {
        for (const close of cleanup) {
          await close();
        }
      }
      log(`recorded ${name}`);
    } catch (error) {
      failed.push(name);
      log(`${name} failed: ${error.message}`);
    }
  }));
  if (failed.length > 0) {
    fail(`Fix these scenes, then run: record --only ${failed.join(",")}`);
  }
}

await preflight();
const binary = step === "render" ? null : values.server ? resolve(values.server) : await fetchBinary(values.image);
if (binary) {
  log(`server: ${(await run(binary, ["--version"])).trim()}`);
}
if (step === "library" || (binary && !existsSync(work.path("library-ready")))) {
  await buildLibrary(binary);
  log("built the demo library");
}
if (step === "all" || step === "record") {
  await record(binary);
}
if (step === "all" || step === "render") {
  const missing = films.flatMap((film) => Object.keys(SCENES[film])).filter((name) => !existsSync(work.path("recordings", name, "meta.json")));
  if (missing.length > 0) {
    fail(`Not recorded yet: ${missing.join(", ")}`);
  }
  for (const film of films) {
    const { out, seconds } = await render(film, Object.keys(SCENES[film]), Math.max(1, Math.min(8, availableParallelism())));
    log(`${out} (${seconds.toFixed(1)} s)`);
  }
  if (values.out) {
    mkdirSync(values.out, { recursive: true });
    for (const file of readdirSync(work.path("out"))) {
      copyFileSync(work.path("out", file), join(values.out, file));
    }
  }
}
process.exit(0);
