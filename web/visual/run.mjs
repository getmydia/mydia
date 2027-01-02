import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "@playwright/test";
import { captureScreen, fillAndSubmitLogin, resolvePath, VIEWPORTS } from "./capture.mjs";
import { screens as catalogScreens } from "./catalog.mjs";
import { diffImages, diffModels, failureSummary, modelFailures, writeReport } from "./compare.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const WEB_DIR = path.resolve(HERE, "..");

function parseArgs(argv) {
  const out = { _: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg.startsWith("--")) {
      const key = arg.slice(2);
      const next = argv[i + 1];
      if (next !== undefined && !next.startsWith("--")) {
        out[key] = next;
        i += 1;
      } else {
        out[key] = true;
      }
    } else {
      out._.push(arg);
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const bool = (value) => value === true || value === "true" || value === "1";
const str = (value) => (typeof value === "string" ? value : undefined);

const defaults = {
  auth: "admin",
  seed: "full",
  states: [],
  viewports: ["desktop", "phone"],
  themes: ["mydia-dark"],
};

const allScreens = catalogScreens.map((screen) => ({ ...defaults, ...screen }));
const filters = { slice: str(args.slice), screen: str(args.screen) };

function screenMatches(screen) {
  if (screen.exclude) {
    return false;
  }
  if (filters.slice && screen.slice !== filters.slice) {
    return false;
  }
  if (filters.screen && screen.id !== filters.screen) {
    return false;
  }
  return true;
}

const matchingScreens = allScreens.filter(screenMatches);

if (bool(args["list-seeds"])) {
  const seeds = [...new Set(matchingScreens.map((screen) => screen.seed))].sort();
  process.stdout.write(JSON.stringify(seeds));
  process.exit(0);
}

if (bool(args["list-screens"])) {
  console.log(
    JSON.stringify(
      matchingScreens.map((screen) => {
        const stateNames = ["default", ...(screen.states || []).map((state) => state.name)];
        return {
          id: screen.id,
          slice: screen.slice,
          seed: screen.seed,
          parityPage: screen.parityPage || null,
          states: stateNames,
        };
      }),
      null,
      2,
    ),
  );
  process.exit(0);
}

const seed = str(args.seed) || "full";
const selectedScreens = matchingScreens.filter((screen) => screen.seed === seed);

const items = [];
for (const screen of selectedScreens) {
  const states = [{ name: "default", steps: [] }, ...(screen.states || [])];
  for (const state of states) {
    for (const viewport of screen.viewports) {
      if (state.viewports && !state.viewports.includes(viewport)) {
        continue;
      }
      for (const theme of screen.themes) {
        const slug = `${screen.id}__${state.name}__${viewport}__${theme}`.replace(
          /[^A-Za-z0-9_.-]+/g,
          "_",
        );
        items.push({ screen, state, viewport, theme, seed, slug });
      }
    }
  }
}

const baselineDir = path.resolve(
  str(args["baseline-dir"]) || path.join(os.homedir(), ".cache", "mydia-rs-ui", "baselines"),
);
const baselineConfig = {
  elixirCommit: str(args["elixir-commit"]) || "unknown",
  seedRevision: str(args["seed-revision"]) || "",
  assetsRevision: str(args["assets-revision"]) || "",
  browserVersion:
    str(args["browser-version"]) || process.env.MYDIA_NIX_PLAYWRIGHT_VERSION || "playwright-1.64",
};

function baselineKey(item) {
  const material = {
    elixirCommit: baselineConfig.elixirCommit,
    seedRevision: baselineConfig.seedRevision,
    assetsRevision: baselineConfig.assetsRevision,
    browserVersion: baselineConfig.browserVersion,
    seed: item.seed,
    screen: {
      id: item.screen.id,
      path: item.screen.path,
      parityPage: item.screen.parityPage || null,
      auth: item.screen.auth,
      masks: item.screen.masks || [],
    },
    state: {
      name: item.state.name,
      query: item.state.query || null,
      steps: item.state.steps || [],
    },
    viewportName: item.viewport,
    viewportSize: VIEWPORTS[item.viewport],
    theme: item.theme,
  };
  return crypto.createHash("sha256").update(JSON.stringify(material)).digest("hex").slice(0, 32);
}

function baselineFiles(key) {
  const dir = path.join(baselineDir, key);
  return {
    dir,
    viewport: path.join(dir, "elixir-viewport.png"),
    full: path.join(dir, "elixir-full.png"),
    model: path.join(dir, "model.json"),
  };
}

function baselineComplete(key) {
  const files = baselineFiles(key);
  return fs.existsSync(files.viewport) && fs.existsSync(files.full) && fs.existsSync(files.model);
}

const checkBaseline = bool(args["check-baseline"]);
if (checkBaseline) {
  const expected = items.map((item) => ({ item, key: baselineKey(item) }));
  const missing = expected.filter(({ key }) => !baselineComplete(key)).map(({ item }) => item.slug);
  console.log(JSON.stringify({ total: items.length, missing }));
  process.exit(missing.length > 0 ? 1 : 0);
}

if (items.length === 0) {
  console.log(`no catalog items selected for seed "${seed}"`);
  process.exit(0);
}

const spaUrl = str(args["spa-url"]);
const elixirUrl = str(args["elixir-url"]) || null;
if (!spaUrl) {
  console.error("--spa-url is required");
  process.exit(2);
}

const idsPath = str(args.ids);
const seedData = idsPath ? JSON.parse(fs.readFileSync(idsPath, "utf8")) : {};
const ids = seedData.ids || {};
const credentials = seedData.credentials || {};

const runId = str(args["run-id"]) || `${new Date().toISOString().replace(/[:.]/g, "-")}-${seed}`;
const outDir = path.resolve(str(args["out-dir"]) || path.join(WEB_DIR, "visual", "out", runId));
const writeBaseline = bool(args["write-baseline"]) || bool(args["refresh-baselines"]);
fs.mkdirSync(outDir, { recursive: true });

function readBaseline(baseKey, slug) {
  const files = baselineFiles(baseKey);
  if (!fs.existsSync(files.viewport) || !fs.existsSync(files.full) || !fs.existsSync(files.model)) {
    return {
      side: "elixir",
      errors: [`missing Elixir baseline for ${slug} (${files.dir})`],
      screenshots: {},
      model: null,
    };
  }
  const dir = path.join(outDir, "elixir");
  fs.mkdirSync(dir, { recursive: true });
  const viewport = path.join(dir, `${slug}-viewport.png`);
  const full = path.join(dir, `${slug}-full.png`);
  fs.copyFileSync(files.viewport, viewport);
  fs.copyFileSync(files.full, full);
  const model = JSON.parse(fs.readFileSync(files.model, "utf8"));
  return { side: "elixir", errors: [], screenshots: { viewport, full }, model };
}

const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.MYDIA_E2E_CHROMIUM || process.env.CHROME_PATH || undefined,
});

const authCache = new Map();

async function storageStateFor(side, baseUrl, auth) {
  if (!auth || auth === "none") {
    return undefined;
  }
  const cacheKey = `${side}|${baseUrl}|${auth}`;
  if (authCache.has(cacheKey)) {
    return authCache.get(cacheKey);
  }
  const creds = credentials[auth];
  if (!creds) {
    throw new Error(`no seed credentials for auth "${auth}"`);
  }
  const context = await browser.newContext({
    viewport: VIEWPORTS.desktop,
    deviceScaleFactor: 1,
    colorScheme: "dark",
    locale: "en-US",
    timezoneId: "UTC",
  });
  const page = await context.newPage();
  try {
    await fillAndSubmitLogin(page, baseUrl, creds);
    await page.waitForTimeout(300);
    const state = await context.storageState();
    authCache.set(cacheKey, state);
    return state;
  } finally {
    await context.close().catch(() => {});
  }
}

const results = [];

try {
  for (const item of items) {
    const { screen, state, viewport, theme, slug } = item;
    const key = baselineKey(item);
    const result = {
      slug,
    };

    let resolvedPath;
    let spaPath;
    try {
      resolvedPath = resolvePath(screen.path, ids);
      spaPath = resolvePath(screen.spaPath ?? screen.path, ids);
    } catch (error) {
      result.status = "error";
      result.failures = [String(error?.message ?? error)];
      results.push(result);
      continue;
    }

    let elixirResult;
    try {
      if (elixirUrl) {
        const storageState = await storageStateFor("elixir", elixirUrl, screen.auth);
        elixirResult = await captureScreen({
          browser,
          baseUrl: elixirUrl,
          storageState,
          side: "elixir",
          screen,
          state,
          viewportName: viewport,
          theme,
          resolvedPath,
          slug,
          outDir,
        });
      } else {
        elixirResult = readBaseline(key, slug);
      }
    } catch (error) {
      elixirResult = {
        side: "elixir",
        errors: [String(error?.message ?? error)],
        screenshots: {},
        model: null,
      };
    }

    if (writeBaseline && elixirUrl && elixirResult.errors.length === 0 && elixirResult.model) {
      const files = baselineFiles(key);
      fs.mkdirSync(files.dir, { recursive: true });
      fs.copyFileSync(elixirResult.screenshots.viewport, files.viewport);
      fs.copyFileSync(elixirResult.screenshots.full, files.full);
      fs.writeFileSync(files.model, JSON.stringify(elixirResult.model, null, 2));
      fs.writeFileSync(
        path.join(files.dir, "meta.json"),
        JSON.stringify(
          {
            key,
            screenId: screen.id,
            state: state.name,
            viewport,
            theme,
            seed,
            generatedAt: new Date().toISOString(),
          },
          null,
          2,
        ),
      );
    }

    let spaResult;
    try {
      const storageState = await storageStateFor("spa", spaUrl, screen.auth);
      spaResult = await captureScreen({
        browser,
        baseUrl: spaUrl,
        storageState,
        side: "spa",
        screen,
        state,
        viewportName: viewport,
        theme,
        resolvedPath: spaPath,
        slug,
        outDir,
      });
    } catch (error) {
      spaResult = {
        side: "spa",
        errors: [String(error?.message ?? error)],
        screenshots: {},
        model: null,
      };
    }

    Object.assign(result, {
      screenId: screen.id,
      parityPage: screen.parityPage || null,
      slice: screen.slice,
      state: state.name,
      viewport,
      theme,
      seed,
      status: "error",
      failures: [],
      errors: [],
      screenshotPaths: { elixir: elixirResult.screenshots, spa: spaResult.screenshots },
      diffPaths: {},
      imageDiffs: null,
      modelDiff: null,
    });

    if (elixirResult.errors.length > 0) {
      result.errors.push(...elixirResult.errors.map((e) => `elixir: ${e}`));
    }
    if (spaResult.errors.length > 0) {
      result.errors.push(...spaResult.errors.map((e) => `spa: ${e}`));
    }

    if (result.errors.length === 0) {
      const diffDir = path.join(outDir, "diff");
      fs.mkdirSync(diffDir, { recursive: true });
      const viewportDiffPath = path.join(diffDir, `${slug}-viewport.png`);
      const fullDiffPath = path.join(diffDir, `${slug}-full.png`);
      const viewportDiff = diffImages(
        elixirResult.screenshots.viewport,
        spaResult.screenshots.viewport,
        viewportDiffPath,
      );
      const fullDiff = diffImages(
        elixirResult.screenshots.full,
        spaResult.screenshots.full,
        fullDiffPath,
      );
      const modelDiff = diffModels(elixirResult.model, spaResult.model);
      const failures = [
        ...failureSummary("viewport", viewportDiff),
        ...failureSummary("full", fullDiff),
        ...modelFailures(modelDiff),
      ];
      result.imageDiffs = { viewport: viewportDiff, full: fullDiff };
      result.modelDiff = modelDiff;
      result.diffPaths = { viewport: viewportDiffPath, full: fullDiffPath };
      result.failures = failures;
      result.status = failures.length === 0 ? "identical" : "gap";
    } else {
      result.status = "error";
      result.failures = result.errors.slice();
    }

    results.push(result);
    console.error(`${result.status}: ${slug}`);
  }
} finally {
  await browser.close().catch(() => {});
}

const meta = { runId, seed };
const summary = writeReport({ outDir, results, meta });
console.log(
  JSON.stringify({
    runId,
    seed,
    total: summary.total,
    passed: summary.passed,
    failed: summary.failed,
    report: path.join(outDir, "report.md"),
  }),
);
process.exit(summary.failed > 0 ? 1 : 0);
