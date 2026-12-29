import { mkdtempSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { defineConfig } from "@playwright/test";

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.listen(0, "127.0.0.1", () => {
      const address = srv.address();
      srv.close(() =>
        typeof address === "object" && address
          ? resolve(address.port)
          : reject(new Error("no port")),
      );
    });
  });
}

// Config is loaded in the main process and again in every worker: pick the
// port and DB once and hand them down through the environment.
if (!process.env.MYDIA_E2E_PORT) {
  process.env.MYDIA_E2E_PORT = String(await freePort());
  process.env.MYDIA_E2E_RELAY_PORT = String(await freePort());
  process.env.MYDIA_E2E_DB = join(mkdtempSync(join(tmpdir(), "mydia-e2e-")), "mydia.db");
}
const port = process.env.MYDIA_E2E_PORT;
const relayPort = process.env.MYDIA_E2E_RELAY_PORT;

export default defineConfig({
  testDir: "./e2e",
  // On a pull request Playwright would fetch the base commit from GitHub, for a
  // diff only its HTML report shows.
  captureGitInfo: { commit: false, diff: false },
  // One server and one database: `setup` creates the admin, `seed` loads the
  // library fixture into MYDIA_E2E_DB, then `app` runs signed in as the
  // admin, one test at a time.
  workers: 1,
  projects: [
    { name: "setup", testMatch: /setup\.spec\.ts/ },
    { name: "seed", testMatch: /seed\.ts/, dependencies: ["setup"] },
    {
      name: "app",
      testIgnore: /setup\.spec\.ts/,
      dependencies: ["seed"],
      use: { storageState: "e2e/.auth/admin.json" },
    },
  ],
  // JUnit is parity evidence: `parity check --junit web/test-results/junit.xml`.
  reporter: [["list"], ["junit", { outputFile: "test-results/junit.xml" }]],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    launchOptions: {
      // Escape hatch for hosts where the downloaded browser cannot run (NixOS).
      executablePath: process.env.MYDIA_E2E_CHROMIUM || undefined,
      // The pages show posters from TMDB and TVDB: the browser finds no host but
      // this machine, so a run never asks them.
      args: ["--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"],
    },
  },
  webServer: [
    {
      // The metadata relay, answering recorded TMDB/TVDB fixtures.
      command: `node e2e/fake-relay.mjs ${relayPort}`,
      url: `http://127.0.0.1:${relayPort}/configuration`,
      reuseExistingServer: false,
    },
    {
      // Serves the built `web/dist` embedded in the binary: run `pnpm build` first.
      command: "cargo run -q -p mydia-server -- serve",
      cwd: "..",
      url: `http://127.0.0.1:${port}/api/v1/health`,
      timeout: 300_000,
      reuseExistingServer: false,
      env: {
        PORT: port,
        HOST: "127.0.0.1",
        DATABASE_PATH: process.env.MYDIA_E2E_DB ?? "",
        JWT_SECRET_KEY: "e2e-secret-key-that-is-at-least-32-chars",
        SECRET_KEY: "e2e-secret-key-base-that-is-sixty-four-characters-long-012345678",
        // Server state (the p2p keypair, the relay cache) goes to the temp dir,
        // never `priv/data` under the repo, and no p2p node reaches the network.
        MYDIA_DATA_DIR: dirname(process.env.MYDIA_E2E_DB ?? tmpdir()),
        ENABLE_REMOTE_ACCESS: "false",
        METADATA_RELAY_URL: `http://127.0.0.1:${relayPort}`,
        // On a machine without fpcalc the server would download it from GitHub.
        MYDIA_TOOLS_AUTO_PROVISION: "false",
      },
    },
  ],
});
