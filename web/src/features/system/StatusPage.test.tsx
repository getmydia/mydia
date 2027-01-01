import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function status(
  over: { database?: Record<string, unknown>; system?: Record<string, unknown> } = {},
) {
  return {
    database: {
      adapter: "sqlite",
      path: "/data/mydia.db",
      exists: true,
      size_bytes: 1_572_864,
      healthy: true,
      ...over.database,
    },
    system: {
      app_version: "0.1.0",
      runtime_version: "rustc 1.97.0",
      available_update: null,
      dev_mode: true,
      memory_used_bytes: 52_428_800,
      uptime_seconds: 3 * 3600 + 25 * 60 + 7,
      ...over.system,
    },
  };
}

function toolsStatus(over: Record<string, unknown> = {}) {
  return {
    auto_provision: true,
    tools_dir: "/data/tools",
    tools: [
      {
        name: "ffmpeg",
        version: "9.1",
        source: "setting",
        state: "ready",
        path: "/usr/bin/ffmpeg",
        error: null,
      },
      { name: "ffprobe", version: "9.1", source: null, state: "missing", path: null, error: null },
      {
        name: "fpcalc",
        version: "1.6.2",
        source: null,
        state: "unsupported",
        path: null,
        error: null,
      },
    ],
    ...over,
  };
}

function updateStatus(over: Record<string, unknown> = {}) {
  return { unsupported: null, state: "idle", error: null, ...over };
}

const NEWER = status({ system: { available_update: { version: "1.1.0", url: null } } });

function base(replies: unknown[], extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/status": replies.map((body) => ({ body })),
    "GET /api/v1/settings/library-paths": {
      body: [{ id: "00000000-0000-4000-8000-0000000000c1" }],
    },
    "GET /api/v1/downloads/clients": { body: { data: [{ id: "c1" }, { id: "c2" }] } },
    "GET /api/v1/indexers/": { body: { data: [] } },
    "GET /api/v1/system/tools": { body: toolsStatus() },
    "GET /api/v1/system/update": { body: updateStatus({ unsupported: "managed" }) },
    "GET /api/v1/library/upgrades/health": { body: { stuck_upgrades: 0 } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const section = (id: string) => document.getElementById(`status-${id}`)!;

test("status_renders_database_health", async () => {
  stubApi(base([status()]));
  renderApp("/admin/status");
  expect(await screen.findByRole("heading", { level: 1, name: "System" })).toBeInTheDocument();

  await screen.findByText("Healthy");
  expect(document.getElementById("stuck-upgrades-alert")).toBeNull();
  const db = section("database");
  expect(within(db).getByText("Healthy")).toHaveClass("badge-success");
  expect(within(db).getByText("SQLite")).toBeInTheDocument();
  expect(within(db).getByText("/data/mydia.db")).toBeInTheDocument();
  expect(within(db).getByText("1.5 MB")).toBeInTheDocument();
  expect(within(db).getByText("Yes")).toHaveClass("badge-success");

  const sys = section("system");
  expect(within(sys).getByRole("link", { name: "0.1.0" })).toHaveAttribute("href", "/changelog");
  expect(within(sys).getByText("dev")).toBeInTheDocument();
  // The runtime stat names Rust and its compiler, where Elixir shows its own version.
  expect(within(sys).getByText("1.97.0")).toBeInTheDocument();
  expect(within(sys).getByText("50.0 MB")).toBeInTheDocument();
  expect(within(sys).getByText("3h 25m")).toBeInTheDocument();

  const config = section("configuration");
  const stat = (title: string) => within(config).getByText(title).closest(".stat")!;
  await waitFor(() => expect(stat("Download Clients")).toHaveTextContent("2Configured"));
  expect(stat("Library Paths")).toHaveTextContent("1Configured");
  expect(stat("Indexers")).toHaveTextContent("0No indexers configured");
});

test("status_warns_about_stuck_upgrades", async () => {
  stubApi(
    base([status()], {
      "GET /api/v1/library/upgrades/health": { body: { stuck_upgrades: 2 } },
    }),
  );
  renderApp("/admin/status");
  const title = await screen.findByText("2 files are stuck mid-upgrade");
  const alert = title.closest<HTMLElement>("#stuck-upgrades-alert")!;
  expect(alert).toHaveTextContent("Look for failed UpgradeFinalize jobs.");
  expect(within(alert).getByRole("link", { name: "View jobs" })).toHaveAttribute(
    "href",
    "/admin/jobs",
  );
});

test("status_shows_postgres_and_an_unhealthy_database", async () => {
  stubApi(
    base([
      status({
        database: {
          adapter: "postgres",
          path: null,
          exists: null,
          hostname: "db",
          port: 5432,
          database: "mydia",
          size_bytes: null,
          healthy: false,
        },
        system: { dev_mode: false, memory_used_bytes: null },
      }),
    ]),
  );
  renderApp("/admin/status");
  await screen.findByText("Unhealthy");
  const db = section("database");
  expect(within(db).getByText("Unhealthy")).toHaveClass("badge-error");
  expect(within(db).getByText("PostgreSQL")).toBeInTheDocument();
  expect(within(db).getByText("db:5432")).toBeInTheDocument();
  expect(within(db).getByText("mydia")).toBeInTheDocument();
  expect(within(db).getByText("Unknown")).toBeInTheDocument();
  expect(within(section("system")).queryByText("dev")).not.toBeInTheDocument();
  expect(within(section("system")).getByText("—")).toBeInTheDocument();
});

test("status_refreshes_every_five_seconds", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  stubApi(base([status(), status({ system: { uptime_seconds: 2 * 86400 + 5 * 3600 } })]));
  renderApp("/admin/status");
  expect(await screen.findByText("3h 25m")).toBeInTheDocument();
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  expect(await screen.findByText("2d 5h")).toBeInTheDocument();
});

test("status_shows_loading_then_flags_a_failed_path_count", async () => {
  stubApi({
    ...base([status()]),
    "GET /api/v1/settings/library-paths": {
      status: 500,
      body: { error: { code: "internal", message: "boom" } },
    },
  });
  // Hold the status reply until the loading state has been seen.
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const stubbed = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: Request) => {
    if (new URL(input.url).pathname === "/api/v1/system/status") {
      await gate;
    }
    return stubbed(input);
  });
  renderApp("/admin/status");
  expect(await screen.findByLabelText("Loading...")).toBeInTheDocument();
  expect(document.getElementById("status-database")).toBeNull();
  release();
  await screen.findByText("Healthy");
  const paths = within(section("configuration"))
    .getByText("Library Paths")
    .closest<HTMLElement>(".stat")!;
  // A failed count reads as a dash, not as zero.
  expect(paths).toHaveTextContent("—");
  expect(screen.queryByLabelText("Loading...")).not.toBeInTheDocument();
});

test("status_guards_a_missing_postgres_host", async () => {
  stubApi(
    base([
      status({
        database: {
          adapter: "postgres",
          path: null,
          exists: null,
          hostname: null,
          port: 5432,
          database: "mydia",
        },
      }),
    ]),
  );
  renderApp("/admin/status");
  await screen.findByText("PostgreSQL");
  const db = section("database");
  expect(db).not.toHaveTextContent("null");
});

test("status_renders_media_tools_states_source_and_paths", async () => {
  stubApi(base([status()]));
  renderApp("/admin/status");
  expect(await screen.findByRole("heading", { name: "Media tools" })).toBeInTheDocument();
  const tools = section("tools");
  const summary = document.getElementById("status-tools-summary") as HTMLElement;
  expect(summary).toHaveTextContent("Tools directory");
  expect(summary).toHaveTextContent("/data/tools");
  expect(summary).toHaveTextContent("Enabled");

  const ffmpegRow = within(tools).getByText("ffmpeg").closest<HTMLElement>("[id]") as HTMLElement;
  expect(ffmpegRow.id).toBe("status-tool-ffmpeg");
  expect(within(ffmpegRow).getByText("Ready")).toHaveClass("badge-success");
  expect(within(ffmpegRow).getByText("Setting")).toBeInTheDocument();
  expect(within(ffmpegRow).getByText("Version 9.1")).toBeInTheDocument();
  expect(within(ffmpegRow).getByText("/usr/bin/ffmpeg")).toBeInTheDocument();

  const ffprobeRow = document.getElementById("status-tool-ffprobe") as HTMLElement;
  expect(within(ffprobeRow).getByText("Missing")).toHaveClass("badge-warning");
  expect(within(ffprobeRow).queryByText("/usr/bin/ffmpeg")).not.toBeInTheDocument();

  const fpcalcRow = document.getElementById("status-tool-fpcalc") as HTMLElement;
  expect(within(fpcalcRow).getByText("Unsupported")).toHaveClass("badge-ghost");
});

test("status_media_tools_shows_failures_and_disabled_auto_provision", async () => {
  stubApi(
    base([status()], {
      "GET /api/v1/system/tools": {
        body: toolsStatus({
          auto_provision: false,
          tools: [
            { name: "ffmpeg", version: "9.1", source: null, state: "downloading" },
            {
              name: "ffprobe",
              version: "9.1",
              source: null,
              state: "failed",
              error: "SHA-256 mismatch for ffprobe 9.1",
            },
            {
              name: "fpcalc",
              version: "1.6.2",
              source: "provisioned",
              state: "ready",
              path: "/data/tools/fpcalc",
            },
          ],
        }),
      },
    }),
  );
  renderApp("/admin/status");
  expect(await screen.findByText("SHA-256 mismatch for ffprobe 9.1")).toBeInTheDocument();
  const summary = document.getElementById("status-tools-summary") as HTMLElement;
  expect(summary).toHaveTextContent("Disabled");

  const ffmpegRow = document.getElementById("status-tool-ffmpeg") as HTMLElement;
  expect(within(ffmpegRow).getByText("Downloading")).toHaveClass("badge-info");
  const ffprobeRow = document.getElementById("status-tool-ffprobe") as HTMLElement;
  expect(within(ffprobeRow).getByText("Failed")).toHaveClass("badge-error");
  expect(within(ffprobeRow).getByText("SHA-256 mismatch for ffprobe 9.1")).toBeInTheDocument();
  const fpcalcRow = document.getElementById("status-tool-fpcalc") as HTMLElement;
  expect(within(fpcalcRow).getByText("Provisioned")).toBeInTheDocument();
  expect(within(fpcalcRow).getByText("/data/tools/fpcalc")).toBeInTheDocument();
});

test("status_media_tools_retry_posts_and_refreshes", async () => {
  let retried = false;
  let releaseRetry: () => void = () => {};
  const retryGate = new Promise<void>((resolve) => {
    releaseRetry = resolve;
  });
  const calls = stubApi(
    base([status()], {
      "GET /api/v1/system/tools": () => ({
        body: retried
          ? toolsStatus({
              tools: [
                {
                  name: "ffmpeg",
                  version: "9.1",
                  source: "setting",
                  state: "ready",
                  path: "/usr/bin/ffmpeg",
                },
                {
                  name: "ffprobe",
                  version: "9.1",
                  source: null,
                  state: "downloading",
                },
                {
                  name: "fpcalc",
                  version: "1.6.2",
                  source: null,
                  state: "missing",
                },
              ],
            })
          : toolsStatus(),
      }),
      "POST /api/v1/system/tools/retry": () => {
        retried = true;
        return { body: toolsStatus() };
      },
    }),
  );
  const stubbed = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: Request) => {
    if (new URL(input.url).pathname === "/api/v1/system/tools/retry") {
      await retryGate;
    }
    return stubbed(input);
  });
  renderApp("/admin/status");
  const tools = await waitFor(() => {
    const el = document.getElementById("status-tools");
    if (!el) {
      throw new Error("no media tools section");
    }
    return el;
  });
  const retry = within(tools).getByRole("button", { name: "Retry" });
  expect(retry).toBeEnabled();
  fireEvent.click(retry);
  await waitFor(() => expect(retry).toBeDisabled());
  releaseRetry();
  expect(await screen.findByText("Downloading")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/tools/retry")).toBe(
    true,
  );
  await waitFor(() =>
    expect(
      calls.filter((c) => c.method === "GET" && c.path === "/api/v1/system/tools").length,
    ).toBeGreaterThanOrEqual(2),
  );
});

test("status_installs_an_available_update", async () => {
  const calls = stubApi(
    base([NEWER], {
      "GET /api/v1/system/update": { body: updateStatus() },
      "POST /api/v1/system/update": { body: updateStatus({ state: "installing" }) },
    }),
  );
  renderApp("/admin/status");
  await screen.findByText("Mydia 1.1.0 is available");
  fireEvent.click(screen.getByRole("button", { name: "Update and Restart" }));
  await screen.findByText(/Downloading and installing the new version/);
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/update")).toBe(true);
});

test("status_shows_why_an_update_failed", async () => {
  stubApi(
    base([NEWER], {
      "GET /api/v1/system/update": {
        body: updateStatus({ state: "failed", error: "download failed: HTTP 500" }),
      },
    }),
  );
  renderApp("/admin/status");
  await screen.findByText("Mydia 1.1.0 could not be installed");
  const notice = document.getElementById("status-update")!;
  expect(notice).toHaveTextContent("download failed: HTTP 500");
  expect(within(notice).getByRole("button", { name: "Retry" })).toBeInTheDocument();
});

test("status_offers_no_button_where_something_else_updates_mydia", async () => {
  stubApi(base([NEWER]));
  renderApp("/admin/status");
  await screen.findByText("1.1.0 available");
  expect(document.getElementById("status-update")).toBeNull();
});
