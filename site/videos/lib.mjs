// Shared helpers: paths, processes and a demo server per caller.
import { execFile, spawn } from "node:child_process";
import { cpSync, mkdirSync, openSync, readFileSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

export const HERE = import.meta.dirname;
export const REPO = resolve(HERE, "../..");
export const FPS = 60;
export const LIBRARY = JSON.parse(readFileSync(join(HERE, "library.json"), "utf8"));

export const work = {
  root: join(process.env.XDG_CACHE_HOME || join(homedir(), ".cache"), "mydia-videos"),
  path: (...parts) => join(work.root, ...parts),
};

const exec = promisify(execFile);
export const run = async (command, args) =>
  (await exec(command, args, { maxBuffer: 256 * 1024 * 1024 })).stdout;
export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
export const readJson = (file) => JSON.parse(readFileSync(file, "utf8"));

/** Runs `jobs` (functions returning promises), at most `limit` at a time. */
export async function pool(limit, jobs) {
  const queue = [...jobs];
  const worker = async () => {
    for (let job = queue.shift(); job; job = queue.shift()) {
      await job();
    }
  };
  await Promise.all(Array.from({ length: limit }, worker));
}

// The dev shell's browser matches web/'s Playwright; a cloud session has a
// global Playwright with its own browser instead.
export const chromium = (() => {
  const require = createRequire(join(REPO, "web/package.json"));
  try {
    return require("playwright").chromium;
  } catch {
    return require("@playwright/test").chromium;
  }
})();
export const launch = (args = []) =>
  chromium.launch({ args, executablePath: process.env.MYDIA_E2E_CHROMIUM || undefined });
// Software WebGL, so a machine without a GPU renders the same frames.
export const WEBGL = ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"];

const freePort = () =>
  new Promise((done) => {
    const probe = createServer().listen(0, "127.0.0.1", () => {
      const { port } = probe.address();
      probe.close(() => done(port));
    });
  });

export const ACCOUNT = { username: "demo", password: "demo-password-1" };
const servers = new Set();
process.on("exit", () => {
  for (const child of servers) {
    child.kill("SIGKILL");
  }
});

/**
 * Starts Mydia on a private copy of `snapshot` (or an empty data directory), so
 * scenes can record at the same time without seeing each other's changes.
 */
export async function startServer(binary, name, snapshot) {
  const dir = work.path("run", name);
  rmSync(dir, { recursive: true, force: true });
  if (snapshot) {
    cpSync(work.path("snapshots", snapshot), dir, { recursive: true });
  } else {
    mkdirSync(dir, { recursive: true });
  }
  const port = await freePort();
  const log = openSync(work.path("run", `${name}.log`), "w");
  const child = spawn(binary, ["serve"], {
    cwd: dir,
    stdio: ["ignore", log, log],
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      ...Object.fromEntries(
        ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "SSL_CERT_FILE", "METADATA_RELAY_URL"]
          .filter((key) => process.env[key])
          .map((key) => [key, process.env[key]]),
      ),
      PORT: String(port),
      HTTPS_PORT: String(await freePort()),
      LISTEN_ADDRESS: "127.0.0.1",
      DATABASE_PATH: join(dir, "mydia.db"),
      MYDIA_DATA_DIR: dir,
      MYDIA_GENERATED_DIR: join(dir, "generated"),
      ENABLE_REMOTE_ACCESS: "false",
      SKIP_BACKUPS: "true",
      SECRET_KEY: "demo-secret-key-that-is-long-enough-0123456789",
      JWT_SECRET_KEY: "demo-jwt-secret-key-that-is-long-enough-012345",
    },
  });
  servers.add(child);
  const gone = new Promise((done) => child.once("exit", done));
  const origin = `http://127.0.0.1:${port}`;
  let cookie = "";
  const api = async (path, body, method = body ? "POST" : "GET") => {
    const response = await fetch(`${origin}/api/v1${path}`, {
      method,
      headers: { "content-type": "application/json", "x-mydia-csrf": "1", cookie },
      body: body && JSON.stringify(body),
    });
    const text = await response.text();
    if (!response.ok) {
      throw new Error(`${method} ${path}: ${response.status} ${text.slice(0, 300)}`);
    }
    const set = response.headers.getSetCookie().find((c) => c.startsWith("mydia_session="));
    cookie = set ? set.split(";")[0] : cookie;
    return text ? JSON.parse(text) : null;
  };
  for (let tries = 0; ; tries++) {
    const up = await fetch(`${origin}/api/v1/health`).then((r) => r.ok, () => false);
    if (up) {
      break;
    }
    if (tries > 240 || child.exitCode !== null) {
      throw new Error(`Mydia did not start: see ${work.path("run", `${name}.log`)}`);
    }
    await sleep(250);
  }
  const server = {
    port,
    api,
    signIn: () => api("/accounts/session", ACCOUNT),
    cookie: () => cookie.slice("mydia_session=".length),
    stop: async (saveAs) => {
      const crashed = child.exitCode !== null || child.signalCode !== null;
      child.kill("SIGTERM");
      await gone;
      servers.delete(child);
      if (crashed) {
        throw new Error(`Mydia stopped by itself: see ${work.path("run", `${name}.log`)}`);
      }
      if (saveAs) {
        rmSync(work.path("snapshots", saveAs), { recursive: true, force: true });
        cpSync(dir, work.path("snapshots", saveAs), { recursive: true });
      }
      rmSync(dir, { recursive: true, force: true });
    },
  };
  if (snapshot) {
    await server.signIn();
  }
  return server;
}

