import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const job = (over: Record<string, unknown> = {}) => ({
  id: 7,
  worker: "Mydia.Jobs.UpdateCheck",
  queue: "maintenance",
  state: "scheduled",
  args: { spread: true },
  meta: {},
  tags: [],
  errors: [],
  attempt: 0,
  max_attempts: 1,
  priority: 0,
  inserted_at: "2026-12-15T10:00:00Z",
  scheduled_at: "2026-12-15T10:00:00Z",
  attempted_at: null,
  attempted_by: [],
  cancelled_at: null,
  completed_at: null,
  discarded_at: null,
  ...over,
});

const page = (items = [job()]) => ({ items, has_more: false });

const scheduled = (over: Record<string, unknown> = {}) => ({
  worker: "Mydia.Jobs.UpdateCheck",
  worker_name: "Update Check",
  schedule: "0 */6 * * *",
  next_run: "2026-12-15T12:00:00Z",
  latest_job: null,
  stats: { success_rate: 0, completed_count: 0, total_executions: 0, avg_duration_ms: 0 },
  view_path: null,
  ...over,
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/jobs": { body: page() },
    "GET /api/v1/system/jobs/schedule": { body: { items: [scheduled()] } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_scheduled_jobs_and_job_history", async () => {
  stubApi(base());
  renderApp("/admin/jobs");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Administration" }),
  ).toBeInTheDocument();

  await waitFor(() =>
    expect(document.getElementById("cron-job-mydia-jobs-updatecheck")).not.toBeNull(),
  );
  const cronRow = document.getElementById("cron-job-mydia-jobs-updatecheck")!;
  expect(within(cronRow).getByText("Update Check")).toBeInTheDocument();
  expect(within(cronRow).getByText("0 */6 * * *")).toBeInTheDocument();
  expect(within(cronRow).getByText("Never")).toBeInTheDocument();
  expect(within(cronRow).getByText("pending")).toBeInTheDocument();

  const row = document.getElementById("job-7")!;
  expect(within(row).getByText("UpdateCheck")).toBeInTheDocument();
  expect(within(row).getByText("scheduled")).toBeInTheDocument();
});

test("triggers_a_scheduled_job_after_confirming", async () => {
  const calls = stubApi(base({ "POST /api/v1/system/jobs/trigger": { body: {} } }));
  renderApp("/admin/jobs");
  fireEvent.click(await screen.findByRole("button", { name: "Trigger now" }));
  const dialog = await screen.findByRole("dialog", { name: "Trigger Job" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Trigger Now" }));
  expect(
    await screen.findByText("Job triggered successfully and added to queue"),
  ).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === "/api/v1/system/jobs/trigger")!.body,
  ).toEqual({
    worker: "Mydia.Jobs.UpdateCheck",
  });
});

test("opens_job_details_with_its_arguments", async () => {
  stubApi(base());
  renderApp("/admin/jobs");
  await waitFor(() => expect(document.getElementById("job-7")).not.toBeNull());
  const row = document.getElementById("job-7")!;
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));
  const dialog = await screen.findByRole("dialog", { name: "Job Details" });
  expect(within(dialog).getByText(/"spread": true/)).toBeInTheDocument();
  fireEvent.click(within(dialog).getAllByRole("button", { name: "Close" }).at(-1)!);
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Job Details" })).toBeNull());
});

test("cancels_a_scheduled_job_after_confirming", async () => {
  vi.stubGlobal("confirm", () => true);
  const calls = stubApi(base({ "POST /api/v1/system/jobs/7/cancel": { body: {} } }));
  renderApp("/admin/jobs");
  await waitFor(() => expect(document.getElementById("job-7")).not.toBeNull());
  fireEvent.click(
    within(document.getElementById("job-7")!).getByRole("button", { name: "Cancel job" }),
  );
  expect(await screen.findByText("Job cancelled")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/jobs/7/cancel")).toBe(
    true,
  );
});

test("state_filter_requests_filtered_page", async () => {
  const calls = stubApi(base());
  renderApp("/admin/jobs");
  await waitFor(() => expect(document.getElementById("job-7")).not.toBeNull());
  fireEvent.change(screen.getByLabelText("Filter by Status"), { target: { value: "completed" } });
  await waitFor(() =>
    expect(calls.some((c) => c.method === "GET" && c.path.includes("state=completed"))).toBe(true),
  );
});
