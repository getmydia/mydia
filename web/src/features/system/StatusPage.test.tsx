import { act, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function status(over: { database?: Record<string, unknown>; system?: Record<string, unknown> } = {}) {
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
      dev_mode: true,
      memory_used_bytes: 52_428_800,
      uptime_seconds: 3 * 3600 + 25 * 60 + 7,
      ...over.system,
    },
    counts: { download_clients: null, indexers: null },
  };
}

function base(replies: unknown[]) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/status": replies.map((body) => ({ body })),
    "GET /api/v1/settings/library-paths": { body: [{ id: "00000000-0000-4000-8000-0000000000c1" }] },
  } as Parameters<typeof stubApi>[0];
}

const section = (name: string) => screen.getByRole("region", { name });

test("status_renders_database_health", async () => {
  stubApi(base([status()]));
  renderApp("/admin/status");
  expect(await screen.findByRole("heading", { level: 1, name: "System" })).toBeInTheDocument();

  const db = await screen.findByRole("region", { name: "Database" });
  expect(within(db).getByText("Healthy")).toHaveClass("badge-success");
  expect(within(db).getByText("SQLite")).toBeInTheDocument();
  expect(within(db).getByText("/data/mydia.db")).toBeInTheDocument();
  expect(within(db).getByText("1.5 MB")).toBeInTheDocument();
  expect(within(db).getByText("Yes")).toHaveClass("badge-success");

  const sys = section("System");
  expect(within(sys).getByText("0.1.0")).toBeInTheDocument();
  expect(within(sys).getByText("dev")).toBeInTheDocument();
  expect(within(sys).getByText("50.0 MB")).toBeInTheDocument();
  expect(within(sys).getByText("3h 25m")).toBeInTheDocument();

  const config = section("Configuration");
  const stat = (title: string) => within(config).getByText(title).closest(".stat")!;
  expect(stat("Library Paths")).toHaveTextContent("1Configured");
  // Download clients and indexers arrive with their slices: not a count yet.
  expect(stat("Download Clients")).toHaveTextContent("—");
  expect(stat("Indexers")).toHaveTextContent("—");
});

test("status_shows_postgres_and_an_unhealthy_database", async () => {
  stubApi(
    base([
      status({
        database: { adapter: "postgres", path: null, exists: null, hostname: "db", port: 5432, database: "mydia", size_bytes: null, healthy: false },
        system: { dev_mode: false, memory_used_bytes: null },
      }),
    ]),
  );
  renderApp("/admin/status");
  const db = await screen.findByRole("region", { name: "Database" });
  expect(await within(db).findByText("Unhealthy")).toHaveClass("badge-error");
  expect(within(db).getByText("PostgreSQL")).toBeInTheDocument();
  expect(within(db).getByText("db:5432")).toBeInTheDocument();
  expect(within(db).getByText("mydia")).toBeInTheDocument();
  expect(within(db).getByText("Unknown")).toBeInTheDocument();
  expect(within(section("System")).queryByText("dev")).not.toBeInTheDocument();
  expect(within(section("System")).getByText("—")).toBeInTheDocument();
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
    "GET /api/v1/settings/library-paths": { status: 500, body: { error: { code: "internal", message: "boom" } } },
  });
  // Hold the status reply until the loading state has been seen.
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const stubbed = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: Request) => {
    if (new URL(input.url).pathname === "/api/v1/system/status") await gate;
    return stubbed(input);
  });
  renderApp("/admin/status");
  expect(await screen.findByLabelText("Loading...")).toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Database" })).not.toBeInTheDocument();
  release();
  const config = await screen.findByRole("region", { name: "Configuration" });
  const paths = within(config).getByText("Library Paths").closest<HTMLElement>(".stat")!;
  expect(await within(paths).findByText("An error occurred")).toBeInTheDocument();
  expect(paths).toHaveTextContent("—");
  expect(screen.queryByLabelText("Loading...")).not.toBeInTheDocument();
});

test("status_guards_a_missing_postgres_host", async () => {
  stubApi(base([status({ database: { adapter: "postgres", path: null, exists: null, hostname: null, port: 5432, database: "mydia" } })]));
  renderApp("/admin/status");
  const db = await screen.findByRole("region", { name: "Database" });
  expect(within(db).queryByText(":5432")).not.toBeInTheDocument();
  expect(within(db).getByText("—")).toBeInTheDocument();
});
