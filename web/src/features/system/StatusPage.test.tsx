import { act, screen, waitFor, within } from "@testing-library/react";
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

function base(replies: unknown[]) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/status": replies.map((body) => ({ body })),
    "GET /api/v1/settings/library-paths": {
      body: [{ id: "00000000-0000-4000-8000-0000000000c1" }],
    },
    "GET /api/v1/downloads/clients": { body: { data: [{ id: "c1" }, { id: "c2" }] } },
    "GET /api/v1/indexers/": { body: { data: [] } },
  } as Parameters<typeof stubApi>[0];
}

const section = (id: string) => document.getElementById(`status-${id}`)!;

test("status_renders_database_health", async () => {
  stubApi(base([status()]));
  renderApp("/admin/status");
  expect(await screen.findByRole("heading", { level: 1, name: "System" })).toBeInTheDocument();

  await screen.findByText("Healthy");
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
