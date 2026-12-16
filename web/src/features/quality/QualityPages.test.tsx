import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider, createMemoryHistory, createRootRouteWithContext, createRoute, createRouter } from "@tanstack/react-router";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { Root } from "../../app/Root";
import { Shell } from "../../app/Shell";
import { requireAuth } from "../../app/auth";
import { BOOTSTRAP, type Call, stubApi, user } from "../../test/app";
import { qualityRoutes } from "./routes";

afterEach(() => vi.unstubAllGlobals());

function renderQualityApp(path: string) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const rootRoute = createRootRouteWithContext<{ queryClient: QueryClient }>()({ component: Root });
  const authed = createRoute({
    getParentRoute: () => rootRoute,
    id: "authed",
    beforeLoad: requireAuth(),
    component: Shell,
  });
  const routeTree = rootRoute.addChildren([authed.addChildren(qualityRoutes(authed))]);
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
}

const sampleProfile = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000q1",
  name: "HD-1080p",
  description: "1080p profile",
  upgrades_allowed: true,
  upgrade_until_score: 85,
  min_upgrade_margin: 5,
  grab_delay_hours: 0,
  is_system: false,
  version: 1,
  source_url: null,
  last_synced_at: null,
  quality_standards: {
    preferred_resolutions: ["1080p"],
    preferred_video_codecs: ["h265", "h264"],
    excluded_sources: ["CAM"],
  },
  custom_format_scores: [],
  is_default: false,
  inserted_at: "2026-12-16T00:00:00Z",
  updated_at: "2026-12-16T00:00:00Z",
  ...over,
});

const sampleFormat = (over: Record<string, unknown> = {}) => ({
  id: null,
  slug: "lang-vff",
  name: "VFF",
  description: "France French dub.",
  patterns: ["\\bVFF\\b"],
  builtin: true,
  overridden: false,
  ...over,
});

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/library/counts": { body: { movies: 0, tv_shows: 0 } },
    "GET /api/v1/quality/profiles": { body: [] },
    "GET /api/v1/quality/custom-formats": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("quality_profiles_page_creates_sets_default_and_scores_release", async () => {
  const p1 = sampleProfile();
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/quality/profiles": [
        { body: [p1] },
        { body: [sampleProfile({ is_default: true })] },
      ],
      "GET /api/v1/quality/custom-formats": { body: [sampleFormat()] },
      "PUT /api/v1/settings/general/media.default_quality_profile_id": {
        body: { key: "media.default_quality_profile_id", value: p1.id },
      },
      "POST /api/v1/quality/profiles": { status: 201, body: sampleProfile({ id: "00000000-0000-4000-8000-0000000000q2", name: "4K" }) },
      "POST /api/v1/quality/score": {
        body: {
          release_name: "Movie.2026.1080p.BluRay.x265-GRP",
          parsed: {
            resolution: "1080p",
            source: "BluRay",
            codec: "x265",
            audio: null,
            hdr_format: null,
            dolby_vision: false,
            proper: false,
            repack: false,
            effective_resolution: "1080p",
            trash_score: 1400,
            is_cam_tier: false,
          },
          quality_score: { score: 88.5, breakdown: {}, violations: [] },
          custom_formats: { score: 0, reject: false, matched: [], matched_details: [] },
          limit_violation: null,
          rejected: false,
        },
      },
    }),
  );

  renderQualityApp("/admin/quality");

  expect(await screen.findByRole("heading", { name: "Quality Profiles" })).toBeInTheDocument();
  await waitFor(() => expect(document.getElementById("quality-profiles")?.textContent).toContain("HD-1080p"));

  // Change default profile
  fireEvent.change(screen.getByLabelText("Default Quality Profile"), { target: { value: p1.id } });
  expect(await screen.findByText("Default quality profile updated")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT" && c.path.includes("default_quality_profile_id"))?.body).toEqual({
    value: p1.id,
  });

  // Create a new profile
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "4K" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Profile" }));
  expect(await screen.findByText("Quality profile saved successfully")).toBeInTheDocument();

  // Score release
  fireEvent.change(screen.getByPlaceholderText("Movie.2026.1080p.BluRay.x265-GRP"), {
    target: { value: "Movie.2026.1080p.BluRay.x265-GRP" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Score" }));
  expect(await screen.findByText("Score: 88.5")).toBeInTheDocument();
});

test("quality_profile_delete_handles_in_use_confirmation", async () => {
  const p1 = sampleProfile();
  let deleted = false;
  stubApi(
    baseRoutes({
      "GET /api/v1/quality/profiles": () => ({ body: deleted ? [] : [p1] }),
      "DELETE /api/v1/quality/profiles/00000000-0000-4000-8000-0000000000q1": (call: Call) => {
        if (call.path.includes("force=true")) {
          deleted = true;
          return { status: 204 };
        }
        return { status: 409, body: { error: { code: "conflict", message: "Quality profile is in use by 2 media item(s)" } } };
      },
    }),
  );

  renderQualityApp("/admin/quality");
  await waitFor(() => expect(document.getElementById("quality-profiles")?.textContent).toContain("HD-1080p"));

  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
  expect(await within(dialog).findByRole("button", { name: "Delete Anyway" })).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Anyway" }));

  expect(await screen.findByText("Quality profile deleted and unassigned from media items")).toBeInTheDocument();
  await waitFor(() => expect(document.getElementById("quality-profiles")?.textContent).not.toContain("HD-1080p"));
});

test("custom_formats_page_creates_tests_patterns_and_overrides_builtin", async () => {
  const builtin = sampleFormat();
  const custom = sampleFormat({
    id: "00000000-0000-4000-8000-0000000000f1",
    slug: "dual-audio",
    name: "Dual Audio",
    patterns: ["\\bDUAL\\b"],
    builtin: false,
    overridden: false,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/quality/custom-formats": [{ body: [builtin] }, { body: [builtin, custom] }],
      "POST /api/v1/quality/custom-formats": { status: 201, body: custom },
      "POST /api/v1/quality/score": {
        body: {
          release_name: "Film.2026.DUAL.1080p",
          parsed: {
            resolution: "1080p",
            source: null,
            codec: null,
            audio: null,
            hdr_format: null,
            dolby_vision: false,
            proper: false,
            repack: false,
            effective_resolution: "1080p",
            trash_score: 800,
            is_cam_tier: false,
          },
          quality_score: null,
          custom_formats: { score: 0, reject: false, matched: [], matched_details: [] },
          limit_violation: null,
          rejected: false,
          pattern_results: [{ pattern: "\\bDUAL\\b", status: "match" }],
        },
      },
      "PATCH /api/v1/quality/custom-formats/lang-vff": {
        body: { ...builtin, id: "00000000-0000-4000-8000-0000000000f2", overridden: true },
      },
    }),
  );

  renderQualityApp("/admin/custom-formats");
  expect(await screen.findByText("VFF")).toBeInTheDocument();
  expect(screen.getByText("Built-in")).toBeInTheDocument();

  // Create operator format and test pattern live
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Dual Audio" } });
  fireEvent.change(within(dialog).getByLabelText("Patterns (one per line)"), { target: { value: "\\bDUAL\\b" } });
  fireEvent.change(within(dialog).getByLabelText("Paste a release title"), {
    target: { value: "Film.2026.DUAL.1080p" },
  });
  expect(await within(dialog).findByText("Match")).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Add Format" }));
  expect(await screen.findByText("Format saved")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/quality/custom-formats")?.body).toMatchObject({
    name: "Dual Audio",
    patterns: ["\\bDUAL\\b"],
  });

  // Edit built-in: name input is disabled
  fireEvent.click(screen.getAllByRole("button", { name: "Edit" })[0]!);
  const editDialog = screen.getByRole("dialog");
  expect(within(editDialog).getByLabelText("Name")).toBeDisabled();
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Format saved")).toBeInTheDocument();
});
