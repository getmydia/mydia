import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  RouterProvider,
  createMemoryHistory,
  createRootRouteWithContext,
  createRoute,
  createRouter,
} from "@tanstack/react-router";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { Root } from "../../app/Root";
import { Shell } from "../../app/Shell";
import { requireAuth } from "../../app/auth";
import { BOOTSTRAP, type Call, stubApi, user } from "../../test/app";
import { requestsRoutes } from "./routes";

afterEach(() => vi.unstubAllGlobals());

function renderRequestsApp(path: string) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const rootRoute = createRootRouteWithContext<{ queryClient: QueryClient }>()({ component: Root });
  const authed = createRoute({
    getParentRoute: () => rootRoute,
    id: "authed",
    beforeLoad: requireAuth(),
    component: Shell,
  });
  const home = createRoute({
    getParentRoute: () => authed,
    path: "/",
    component: () => <div>Redirected Home</div>,
  });
  const routeTree = rootRoute.addChildren([authed.addChildren([...requestsRoutes(authed), home])]);
  const router = createRouter({
    routeTree,
    context: { queryClient },
    history: createMemoryHistory({ initialEntries: [path] }),
  });
  render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { router, queryClient };
}

const sampleUser = {
  id: "00000000-0000-4000-8000-0000000000u1",
  username: "alice",
  email: "alice@example.com",
  display_name: "Alice",
};

const sampleRequest = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000r1",
  media_type: "movie",
  title: "Dune: Part Two",
  original_title: null,
  year: 2024,
  tmdb_id: 693134,
  tvdb_id: null,
  imdb_id: null,
  poster_path: null,
  poster_url: null,
  status: "pending",
  requester_id: sampleUser.id,
  requester: sampleUser,
  approved_by_id: null,
  approved_by: null,
  approved_at: null,
  rejected_at: null,
  rejection_reason: null,
  requester_notes: "Please add 4K",
  admin_notes: null,
  media_item_id: null,
  inserted_at: "2026-12-15T10:00:00Z",
  updated_at: "2026-12-15T10:00:00Z",
  ...over,
});

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/requests/me": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("my_requests_lists_filters_submits_and_cancels", async () => {
  const pendingReq = sampleRequest();
  const approvedReq = sampleRequest({
    id: "00000000-0000-4000-8000-0000000000r2",
    title: "Andor",
    media_type: "tv_show",
    year: 2022,
    tmdb_id: null,
    tvdb_id: 393199,
    status: "approved",
    approved_at: "2026-12-15T12:00:00Z",
    admin_notes: "Added!",
    media_item_id: "00000000-0000-4000-8000-00000000m001",
    requester_notes: null,
  });
  const createdReq = sampleRequest({
    id: "00000000-0000-4000-8000-0000000000r3",
    title: "Arrival",
    year: 2016,
    tmdb_id: 329865,
  });

  let cancelled = false;
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/requests/me": (call: Call) => {
        if (call.path.includes("status=approved")) return { body: [approvedReq] };
        if (call.path.includes("media_type=tv_show")) return { body: [approvedReq] };
        return { body: cancelled ? [approvedReq] : [pendingReq, approvedReq] };
      },
      "POST /api/v1/requests": { status: 201, body: createdReq },
      "DELETE /api/v1/requests/00000000-0000-4000-8000-0000000000r1": () => {
        cancelled = true;
        return { status: 204 };
      },
    }),
  );

  renderRequestsApp("/requests");

  expect(await screen.findByRole("heading", { name: "My Requests" })).toBeInTheDocument();
  expect(await screen.findByText("Dune: Part Two")).toBeInTheDocument();
  expect(screen.getByText("Andor")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "View in Library" })).toHaveAttribute(
    "href",
    "/media/00000000-0000-4000-8000-00000000m001",
  );

  // Open detail modal for Dune: Part Two
  fireEvent.click(screen.getByRole("button", { name: "Dune: Part Two" }));
  const detailDialog = await screen.findByRole("dialog");
  expect(within(detailDialog).getByText("TMDB: 693134")).toBeInTheDocument();
  fireEvent.click(within(detailDialog).getByRole("button", { name: "Close" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  // Submit a new request
  fireEvent.click(screen.getByRole("button", { name: "New Request" }));
  const createDialog = screen.getByRole("dialog");
  fireEvent.change(within(createDialog).getByLabelText("Title"), { target: { value: "Arrival" } });
  fireEvent.change(within(createDialog).getByLabelText("Year"), { target: { value: "2016" } });
  fireEvent.change(within(createDialog).getByLabelText("TMDB ID (Optional)"), { target: { value: "329865" } });
  fireEvent.click(within(createDialog).getByRole("button", { name: "Submit Request" }));
  expect(await screen.findByText("Request submitted for Arrival")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/requests")?.body).toMatchObject({
    title: "Arrival",
    media_type: "movie",
    year: 2016,
    tmdb_id: 329865,
  });

  // Cancel pending request
  const duneCard = document.getElementById("request-00000000-0000-4000-8000-0000000000r1")!;
  fireEvent.click(within(duneCard).getByRole("button", { name: "Cancel Request" }));
  const cancelDialog = screen.getByRole("dialog");
  fireEvent.click(within(cancelDialog).getByRole("button", { name: "Confirm Cancel" }));
  expect(await screen.findByText("Request cancelled")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByText("Dune: Part Two")).not.toBeInTheDocument());

  // Filter by status and media type
  fireEvent.click(screen.getByRole("tab", { name: "Approved" }));
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/requests/me?status=approved")).toBe(true));

  fireEvent.change(screen.getByLabelText("Filter by media type"), { target: { value: "tv_show" } });
  await waitFor(() =>
    expect(calls.some((c) => c.path === "/api/v1/requests/me?status=approved&media_type=tv_show")).toBe(true),
  );
});

test("admin_requests_displays_stats_filters_approves_and_rejects", async () => {
  const r1 = sampleRequest();
  const r2 = sampleRequest({
    id: "00000000-0000-4000-8000-0000000000r2",
    title: "Severance",
    media_type: "tv_show",
    tmdb_id: null,
    tvdb_id: 371980,
    requester_id: "00000000-0000-4000-8000-0000000000u2",
    requester: { id: "00000000-0000-4000-8000-0000000000u2", username: "bob", display_name: "Bob", email: "bob@example.com" },
  });

  const resolvedIds = new Set<string>();
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/accounts/me": { body: user("admin") },
      "GET /api/v1/requests": (call: Call) => {
        const list = [r1, r2].filter((r) => !resolvedIds.has(r.id));
        if (call.path.includes("requester_id=")) {
          return { body: list.filter((r) => call.path.includes(r.requester_id)) };
        }
        return { body: list };
      },
      "GET /api/v1/requests/stats": {
        body: {
          total: 5,
          pending: 2,
          approved: 2,
          rejected: 1,
          users: [
            { user_id: sampleUser.id, user: sampleUser, total: 3, pending: 1, approved: 2, rejected: 0 },
            {
              user_id: "00000000-0000-4000-8000-0000000000u2",
              user: r2.requester,
              total: 2,
              pending: 1,
              approved: 0,
              rejected: 1,
            },
          ],
        },
      },
      "GET /api/v1/settings/library-paths": {
        body: [
          {
            id: "00000000-0000-4000-8000-00000000lp01",
            name: "Movies",
            path: "/movies",
            type: "movies",
            is_default: true,
          },
        ],
      },
      "GET /api/v1/quality/profiles": {
        body: [
          {
            id: "00000000-0000-4000-8000-00000000qp01",
            name: "HD-1080p",
            is_default: true,
          },
        ],
      },
      "POST /api/v1/requests/00000000-0000-4000-8000-0000000000r1/approve": () => {
        resolvedIds.add(r1.id);
        return { body: { ...r1, status: "approved" } };
      },
      "POST /api/v1/requests/00000000-0000-4000-8000-0000000000r2/reject": () => {
        resolvedIds.add(r2.id);
        return { body: { ...r2, status: "rejected", rejection_reason: "Duplicate" } };
      },
    }),
  );

  renderRequestsApp("/admin/requests");

  expect(await screen.findByRole("heading", { name: "Manage Requests" })).toBeInTheDocument();
  expect(await screen.findByText("Dune: Part Two")).toBeInTheDocument();
  expect(screen.getByText("Severance")).toBeInTheDocument();

  // Stats section shows user stats
  expect(screen.getByText("Requests by User")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: /Alice/ }));
  await waitFor(() => expect(screen.queryByText("Severance")).not.toBeInTheDocument());
  fireEvent.click(screen.getByRole("button", { name: "All Users" }));
  expect(await screen.findByText("Severance")).toBeInTheDocument();

  // Approve r1
  const r1Row = document.getElementById(`request-${r1.id}`)!;
  fireEvent.click(within(r1Row).getByRole("button", { name: "Approve" }));
  const approveDialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(approveDialog).getByLabelText("Library Path")).toHaveValue("00000000-0000-4000-8000-00000000lp01"),
  );
  fireEvent.change(within(approveDialog).getByLabelText("Admin Notes (Optional)"), {
    target: { value: "Enjoy!" },
  });
  fireEvent.click(within(approveDialog).getByRole("button", { name: "Approve & Add to Library" }));
  expect(await screen.findByText("Request approved! Dune: Part Two has been added to the library.")).toBeInTheDocument();
  expect(calls.find((c) => c.path.includes("/approve"))?.body).toMatchObject({
    admin_notes: "Enjoy!",
    library_path_id: "00000000-0000-4000-8000-00000000lp01",
    quality_profile_id: "00000000-0000-4000-8000-00000000qp01",
    monitored: true,
  });

  // Reject r2
  const r2Row = document.getElementById(`request-${r2.id}`)!;
  fireEvent.click(within(r2Row).getByRole("button", { name: "Reject" }));
  const rejectDialog = await screen.findByRole("dialog");
  fireEvent.change(within(rejectDialog).getByLabelText(/Rejection Reason/), { target: { value: "Duplicate" } });
  fireEvent.click(within(rejectDialog).getByRole("button", { name: "Reject Request" }));
  expect(await screen.findByText("Request rejected successfully.")).toBeInTheDocument();
  expect(calls.find((c) => c.path.includes("/reject"))?.body).toEqual({
    rejection_reason: "Duplicate",
    admin_notes: null,
  });
});

test("admin_approve_modal_prefers_admin_library_path_preference", async () => {
  const r1 = sampleRequest();
  const admin = user("admin");
  const adminWithPref = {
    ...admin,
    preferences: { ...admin.preferences, add_movie_library_path_id: "00000000-0000-4000-8000-00000000lp02" },
  };
  stubApi(
    baseRoutes({
      "GET /api/v1/accounts/me": { body: adminWithPref },
      "GET /api/v1/requests": { body: [r1] },
      "GET /api/v1/requests/stats": {
        body: { total: 1, pending: 1, approved: 0, rejected: 0, users: [] },
      },
      "GET /api/v1/settings/library-paths": {
        body: [
          {
            id: "00000000-0000-4000-8000-00000000lp01",
            name: "Default Movies",
            path: "/movies",
            type: "movies",
            default_for_movies: true,
          },
          {
            id: "00000000-0000-4000-8000-00000000lp02",
            name: "Preferred Movies",
            path: "/movies2",
            type: "movies",
            default_for_movies: false,
          },
          {
            id: "00000000-0000-4000-8000-00000000lp03",
            name: "Series",
            path: "/series",
            type: "series",
            default_for_series: true,
          },
        ],
      },
    }),
  );

  renderRequestsApp("/admin/requests");
  const row = await waitFor(() => {
    const el = document.getElementById(`request-${r1.id}`);
    if (!el) throw new Error("request row not rendered");
    return el;
  });
  fireEvent.click(within(row).getByRole("button", { name: "Approve" }));
  const dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByLabelText("Library Path")).toHaveValue(
      "00000000-0000-4000-8000-00000000lp02",
    ),
  );
});

test("admin_requests_requires_admin_role", async () => {
  stubApi(baseRoutes({ "GET /api/v1/accounts/me": { body: user("user") } }));
  renderRequestsApp("/admin/requests");
  expect(await screen.findByText("Redirected Home")).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Manage Requests" })).not.toBeInTheDocument();
});
