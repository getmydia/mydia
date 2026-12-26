import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  createMemoryHistory,
  createRootRouteWithContext,
  createRoute,
  createRouter,
  RouterProvider,
} from "@tanstack/react-router";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { requireAuth } from "../../app/auth";
import { Root } from "../../app/Root";
import { Shell } from "../../app/Shell";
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

const duneDetails = {
  backdrop_path: "/b.jpg",
  cast: [{ name: "Zendaya", character: "Chani", profile_path: null, tmdb_person_id: 505710 }],
  crew: [],
  genres: ["Science Fiction"],
  media_type: "movie",
  origin_country: [],
  provider: "tmdb",
  provider_id: "693134",
  recommended_tmdb_ids: [],
  production_companies: [],
  production_countries: [],
  spoken_languages: [],
  schema_version: 1,
  title: "Dune: Part Two",
  overview: "Paul unites with the Fremen.",
  runtime: 167,
  videos: [{ key: "abc", name: "Trailer", site: "YouTube", type: "Trailer" }],
  year: 2024,
  vote_average: 8.1,
};

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/requests/me": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("my_requests_lists_opens_details_and_filters", async () => {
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

  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/metadata/details/tmdb%3A693134": { body: duneDetails },
      "GET /api/v1/requests/me": (call: Call) => {
        if (call.path.includes("status=approved")) {
          return { body: [approvedReq] };
        }
        return { body: [pendingReq, approvedReq] };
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
  // Elixir's page only links out to Discover to request something; it has no create form or cancel.
  expect(screen.getAllByRole("link", { name: "Request Movie" })[0]).toHaveAttribute(
    "href",
    "/discover?type=movie",
  );
  expect(screen.getAllByRole("link", { name: "Request Series" })[0]).toHaveAttribute(
    "href",
    "/discover?type=tv_show",
  );
  expect(screen.queryByRole("button", { name: "New Request" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Cancel Request" })).not.toBeInTheDocument();

  // Open detail modal for Dune: Part Two
  fireEvent.click(screen.getByRole("button", { name: "Dune: Part Two" }));
  const detailDialog = await screen.findByRole("dialog", { name: "Dune: Part Two" });
  expect(await within(detailDialog).findByText("Paul unites with the Fremen.")).toBeInTheDocument();
  expect(within(detailDialog).getByText("Chani")).toBeInTheDocument();
  expect(within(detailDialog).queryByRole("button", { name: "Approve" })).not.toBeInTheDocument();
  expect(
    within(detailDialog).queryByRole("button", { name: "Add to Library" }),
  ).not.toBeInTheDocument();
  fireEvent.click(within(detailDialog).getByText("Close"));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  // Filter by status
  fireEvent.click(screen.getByRole("tab", { name: "Approved" }));
  await waitFor(() =>
    expect(calls.some((c) => c.path === "/api/v1/requests/me?status=approved")).toBe(true),
  );
});

test("admin_requests_filters_approves_and_rejects", async () => {
  const r1 = sampleRequest();
  const r2 = sampleRequest({
    id: "00000000-0000-4000-8000-0000000000r2",
    title: "Severance",
    media_type: "tv_show",
    tmdb_id: null,
    tvdb_id: 371980,
    requester_id: "00000000-0000-4000-8000-0000000000u2",
    requester: {
      id: "00000000-0000-4000-8000-0000000000u2",
      username: "bob",
      display_name: "Bob",
      email: "bob@example.com",
    },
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
            {
              user_id: sampleUser.id,
              user: sampleUser,
              total: 3,
              pending: 1,
              approved: 2,
              rejected: 0,
            },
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

  expect(await screen.findByRole("heading", { name: /Administration/ })).toBeInTheDocument();
  expect(await screen.findByText("Dune: Part Two")).toBeInTheDocument();
  expect(screen.getByText("Severance")).toBeInTheDocument();
  expect(screen.getByText("Alice")).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Approved" }));
  await waitFor(() => expect(calls.some((c) => c.path.includes("status=approved"))).toBe(true));
  fireEvent.click(screen.getByRole("button", { name: "Pending" }));

  // Approve r1
  const r1Row = document.getElementById(`request-${r1.id}`)!;
  fireEvent.click(within(r1Row).getByRole("button", { name: "Approve" }));
  const approveDialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(approveDialog).getByLabelText(/^Library/)).toHaveValue(
      "00000000-0000-4000-8000-00000000lp01",
    ),
  );
  fireEvent.change(within(approveDialog).getByLabelText("Admin Notes (Optional)"), {
    target: { value: "Enjoy!" },
  });
  expect(
    within(approveDialog).queryByRole("combobox", { name: "Season Monitoring" }),
  ).not.toBeInTheDocument();
  fireEvent.click(within(approveDialog).getByRole("button", { name: "Approve & Add to Library" }));
  expect(
    await screen.findByText("Request approved! Dune: Part Two has been added to the library."),
  ).toBeInTheDocument();
  expect(calls.find((c) => c.path.includes("/approve"))?.body).toMatchObject({
    admin_notes: "Enjoy!",
    library_path_id: "00000000-0000-4000-8000-00000000lp01",
    quality_profile_id: "00000000-0000-4000-8000-00000000qp01",
    monitored: true,
    search_on_add: true,
  });
  expect(calls.find((c) => c.path.includes("/approve"))?.body).not.toHaveProperty(
    "season_monitoring",
  );

  // Reject r2
  const r2Row = document.getElementById(`request-${r2.id}`)!;
  fireEvent.click(within(r2Row).getByRole("button", { name: "Reject" }));
  const rejectDialog = await screen.findByRole("dialog");
  fireEvent.change(within(rejectDialog).getByLabelText(/Rejection Reason/), {
    target: { value: "Duplicate" },
  });
  fireEvent.click(within(rejectDialog).getByRole("button", { name: "Reject Request" }));
  expect(await screen.findByText("Request rejected successfully.")).toBeInTheDocument();
  expect(calls.find((c) => c.path.includes("/reject"))?.body).toEqual({
    rejection_reason: "Duplicate",
    admin_notes: null,
  });
});

/** Opens the approve dialog of a requested show, with these preferences and instance settings. */
async function openApproveShow(
  preferences: Record<string, unknown>,
  settings: Record<string, unknown> = {},
) {
  const show = sampleRequest({ title: "Severance", media_type: "tv_show" });
  const me = user("admin");
  const library = (id: string, name: string | null, path: string) => ({
    id,
    name,
    path,
    type: "series",
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/accounts/me": {
        body: { ...me, preferences: { ...me.preferences, ...preferences } },
      },
      "GET /api/v1/requests": { body: [show] },
      "GET /api/v1/settings/general": {
        body: {
          categories: [
            {
              name: "Media",
              rows: Object.entries(settings).map(([key, value]) => ({ key, value })),
            },
          ],
          invalid: [],
        },
      },
      "GET /api/v1/settings/library-paths": {
        body: [
          library("lp1", "Shows", "/data/shows"),
          library("lp2", null, "/data/unnamed"),
          library("lp3", "Anime", "/data/anime"),
          library("lp4", "Anime", "/data/anime2"),
        ],
      },
      "GET /api/v1/quality/profiles": {
        body: [
          { id: "qp1", name: "HD", is_default: true },
          { id: "qp2", name: "UHD", is_default: false },
        ],
      },
      [`POST /api/v1/requests/${show.id}/approve`]: { body: { ...show, status: "approved" } },
    }),
  );
  renderRequestsApp("/admin/requests");
  fireEvent.click(await screen.findByRole("button", { name: "Approve" }));
  const dialog = within(await screen.findByRole("dialog"));
  const submit = dialog.getByRole("button", { name: "Approve & Add to Library" });
  await waitFor(() => expect(submit).toBeEnabled());
  await waitFor(() => expect(dialog.getByLabelText("Quality Profile")).not.toHaveValue(""));
  return { calls, dialog, submit };
}

test("approve_dialog_starts_from_the_admins_add_defaults", async () => {
  const { calls, dialog, submit } = await openApproveShow(
    {
      add_monitored: false,
      add_search_on_add: false,
      add_season_monitoring: "all",
      add_quality_profile_id: "qp2",
    },
    {
      "media.monitor_by_default": true,
      "media.auto_search_on_add": true,
      "media.default_season_monitoring": "none",
    },
  );
  expect(dialog.getByRole("checkbox", { name: /Monitor this series/ })).not.toBeChecked();
  expect(dialog.getByRole("checkbox", { name: "Search on Add" })).not.toBeChecked();
  expect(dialog.getByLabelText("Season Monitoring")).toHaveValue("all");
  expect(dialog.getByLabelText("Quality Profile")).toHaveValue("qp2");
  // A choice made here wins over the preference.
  fireEvent.click(dialog.getByRole("checkbox", { name: "Search on Add" }));
  fireEvent.click(submit);
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("/approve"))?.body).toMatchObject({
      monitored: false,
      search_on_add: true,
      season_monitoring: "all",
      quality_profile_id: "qp2",
    }),
  );
});

test("approve_dialog_falls_back_to_the_instance_defaults", async () => {
  const { dialog } = await openApproveShow(
    { add_monitored: null },
    {
      "media.monitor_by_default": false,
      "media.auto_search_on_add": false,
      "media.default_season_monitoring": "future",
    },
  );
  expect(dialog.getByRole("checkbox", { name: /Monitor this series/ })).not.toBeChecked();
  expect(dialog.getByRole("checkbox", { name: "Search on Add" })).not.toBeChecked();
  expect(dialog.getByLabelText("Season Monitoring")).toHaveValue("future");
});

test("approve_dialog_lists_libraries_by_name", async () => {
  const { dialog } = await openApproveShow({});
  const labels = within(dialog.getByLabelText(/^Library/))
    .getAllByRole("option")
    .map((o) => o.textContent);
  expect(labels).toEqual([
    "Select a library...",
    "Shows",
    "/data/unnamed",
    "Anime (/data/anime)",
    "Anime (/data/anime2)",
  ]);
});

test("admin_request_details_open_the_full_title_popup", async () => {
  const movie = sampleRequest();
  const show = sampleRequest({
    id: "00000000-0000-4000-8000-0000000000r2",
    title: "Severance",
    media_type: "tv_show",
    tmdb_id: null,
    tvdb_id: 371980,
    status: "approved",
    media_item_id: "00000000-0000-4000-8000-00000000m001",
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/accounts/me": { body: user("admin") },
      "GET /api/v1/requests": { body: [movie, show] },
      "GET /api/v1/settings/library-paths": { body: [] },
      "GET /api/v1/quality/profiles": { body: [] },
      "GET /api/v1/metadata/details/tmdb%3A693134": { body: duneDetails },
      "GET /api/v1/metadata/details/tvdb%3A371980": {
        body: {
          ...duneDetails,
          media_type: "tv_show",
          title: "Severance",
          overview: "Work and life, split.",
        },
      },
    }),
  );
  renderRequestsApp("/admin/requests");

  fireEvent.click(await screen.findByRole("button", { name: "Dune: Part Two" }));
  let popup = await screen.findByRole("dialog", { name: "Dune: Part Two" });
  expect(await within(popup).findByText("Paul unites with the Fremen.")).toBeInTheDocument();
  expect(within(popup).getByText("Trailer")).toBeInTheDocument();
  expect(within(popup).getByText("Science Fiction")).toBeInTheDocument();
  // Adding from here would skip the approval form.
  expect(within(popup).queryByRole("button", { name: "Add to Library" })).not.toBeInTheDocument();

  // Reject and Approve hand over to their forms.
  fireEvent.click(within(popup).getByRole("button", { name: "Reject" }));
  const reject = await screen.findByRole("dialog");
  expect(within(reject).getByLabelText(/Rejection Reason/)).toBeInTheDocument();
  fireEvent.click(within(reject).getByRole("button", { name: "Cancel" }));
  fireEvent.click(screen.getByRole("button", { name: "Dune: Part Two" }));
  popup = await screen.findByRole("dialog", { name: "Dune: Part Two" });
  fireEvent.click(within(popup).getByRole("button", { name: "Approve" }));
  const approve = await screen.findByRole("dialog");
  expect(
    within(approve).getByRole("button", { name: "Approve & Add to Library" }),
  ).toBeInTheDocument();
  fireEvent.click(within(approve).getByRole("button", { name: "Cancel" }));

  // A TVDB request looks its show up on TVDB, and a decided one only links to the library.
  fireEvent.click(screen.getByRole("button", { name: "Severance" }));
  popup = await screen.findByRole("dialog", { name: "Severance" });
  expect(await within(popup).findByText("Work and life, split.")).toBeInTheDocument();
  expect(calls.some((c) => c.path === "/api/v1/metadata/details/tvdb%3A371980?type=tv_show")).toBe(
    true,
  );
  expect(within(popup).getByRole("link", { name: "View in Library" })).toHaveAttribute(
    "href",
    "/media/00000000-0000-4000-8000-00000000m001",
  );
  expect(within(popup).queryByRole("button", { name: "Approve" })).not.toBeInTheDocument();
});

test("admin_approve_modal_prefers_admin_library_path_preference", async () => {
  const r1 = sampleRequest();
  const admin = user("admin");
  const adminWithPref = {
    ...admin,
    preferences: {
      ...admin.preferences,
      add_movie_library_path_id: "00000000-0000-4000-8000-00000000lp02",
    },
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
    if (!el) {
      throw new Error("request row not rendered");
    }
    return el;
  });
  fireEvent.click(within(row).getByRole("button", { name: "Approve" }));
  const dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByLabelText(/^Library/)).toHaveValue(
      "00000000-0000-4000-8000-00000000lp02",
    ),
  );
});

test("admin_approve_modal_sends_season_monitoring_and_search_on_add", async () => {
  const r1 = sampleRequest({
    title: "Severance",
    media_type: "tv_show",
    tmdb_id: null,
    tvdb_id: 371980,
  });
  const admin = user("admin");
  const adminWithPrefs = {
    ...admin,
    preferences: {
      ...admin.preferences,
      add_season_monitoring: "future",
      add_search_on_add: false,
    },
  };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/accounts/me": { body: adminWithPrefs },
      "GET /api/v1/requests": { body: [r1] },
      "GET /api/v1/requests/stats": {
        body: { total: 1, pending: 1, approved: 0, rejected: 0, users: [] },
      },
      "GET /api/v1/settings/library-paths": {
        body: [
          {
            id: "00000000-0000-4000-8000-00000000lp01",
            name: "Shows",
            path: "/shows",
            type: "series",
            default_for_series: true,
          },
        ],
      },
      "GET /api/v1/quality/profiles": {
        body: [{ id: "00000000-0000-4000-8000-00000000qp01", name: "HD-1080p", is_default: true }],
      },
      "POST /api/v1/requests/00000000-0000-4000-8000-0000000000r1/approve": {
        body: { ...r1, status: "approved" },
      },
    }),
  );

  renderRequestsApp("/admin/requests");
  const row = await waitFor(() => {
    const el = document.getElementById(`request-${r1.id}`);
    if (!el) {
      throw new Error("request row not rendered");
    }
    return el;
  });
  fireEvent.click(within(row).getByRole("button", { name: "Approve" }));
  const dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByLabelText(/^Library/)).toHaveValue(
      "00000000-0000-4000-8000-00000000lp01",
    ),
  );

  const seasonMonitoring = within(dialog).getByRole("combobox", { name: "Season Monitoring" });
  expect(seasonMonitoring).toHaveValue("future");
  expect(within(dialog).getByRole("option", { name: "Monitor First Season Only" })).toHaveValue(
    "first",
  );
  const searchOnAdd = within(dialog).getByRole("checkbox", { name: "Search on Add" });
  expect(searchOnAdd).not.toBeChecked();
  expect(
    within(dialog).getByText("Trigger an immediate search for this media after adding"),
  ).toBeInTheDocument();

  fireEvent.change(seasonMonitoring, { target: { value: "first" } });
  fireEvent.click(searchOnAdd);
  fireEvent.click(within(dialog).getByRole("button", { name: "Approve & Add to Library" }));

  expect(
    await screen.findByText("Request approved! Severance has been added to the library."),
  ).toBeInTheDocument();
  expect(calls.find((c) => c.path.includes("/approve"))?.body).toMatchObject({
    library_path_id: "00000000-0000-4000-8000-00000000lp01",
    quality_profile_id: "00000000-0000-4000-8000-00000000qp01",
    monitored: true,
    season_monitoring: "first",
    search_on_add: true,
  });
});

test("admin_requests_requires_admin_role", async () => {
  stubApi(baseRoutes({ "GET /api/v1/accounts/me": { body: user("user") } }));
  renderRequestsApp("/admin/requests");
  expect(await screen.findByText("Redirected Home")).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: /Administration/ })).not.toBeInTheDocument();
});
