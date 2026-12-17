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

const page = (items = [job()]) => ({
  executing: [],
  has_more: false,
  items,
  total: items.length,
  queue_counts: [{ queue: "maintenance", state: "scheduled", count: 1 }],
  workers: [
    {
      worker: "Mydia.Jobs.UpdateCheck",
      available: 0,
      cancelled: 0,
      completed: 0,
      discarded: 0,
      executing: 0,
      retryable: 0,
      scheduled: 1,
      suspended: 0,
      total: 1,
    },
  ],
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/system/jobs": { body: page() },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_queue_stats_and_job_history", async () => {
  stubApi(base());
  renderApp("/admin/jobs");
  expect(await screen.findByRole("heading", { level: 1, name: "Background Jobs" })).toBeInTheDocument();
  expect(await screen.findByText("Queue Stats")).toBeInTheDocument();
  expect(screen.getByText("Workers")).toBeInTheDocument();
  const row = document.getElementById("job-7")!;
  expect(within(row).getByText("UpdateCheck")).toBeInTheDocument();
  expect(within(row).getByText("maintenance")).toBeInTheDocument();
  expect(within(row).getByText("scheduled")).toBeInTheDocument();
});

test("opens_details_and_retries_job", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/system/jobs/7": { body: job() },
      "POST /api/v1/system/jobs/7/retry": { body: job({ state: "available" }) },
    }),
  );
  renderApp("/admin/jobs");
  await screen.findByText("Queue Stats");
  const row = document.getElementById("job-7")!;
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));
  const dialog = await screen.findByRole("dialog", { name: "Job Details" });
  await waitFor(() => expect(within(dialog).getByText(/"spread": true/)).toBeInTheDocument());
  expect(calls.some((c) => c.method === "GET" && c.path === "/api/v1/system/jobs/7")).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Close" }));

  fireEvent.click(within(row).getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("Job queued for retry")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/system/jobs/7/retry")).toBe(true);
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
