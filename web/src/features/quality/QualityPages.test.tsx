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
      "POST /api/v1/quality/profiles": {
        status: 201,
        body: sampleProfile({ id: "00000000-0000-4000-8000-0000000000q2", name: "4K" }),
      },
    }),
  );

  renderQualityApp("/admin/quality/profiles");

  expect(await screen.findByRole("heading", { name: "Configuration" })).toBeInTheDocument();
  await waitFor(() =>
    expect(document.getElementById("quality-profiles")?.textContent).toContain("HD-1080p"),
  );

  // Change default profile
  fireEvent.change(document.getElementById("default-quality-profile-select")!, {
    target: { value: p1.id },
  });
  expect(await screen.findByText("Default quality profile updated")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "PUT" && c.path.includes("default_quality_profile_id"))?.body,
  ).toEqual({
    value: p1.id,
  });

  // Create a new profile
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "4K" } });
  // A cleared number is saved as its default, not as 0.
  for (const input of within(dialog).getAllByDisplayValue(/^(85|5)$/)) {
    fireEvent.change(input, { target: { value: "" } });
  }
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Profile" }));
  expect(await screen.findByText("Quality profile saved successfully")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === "/api/v1/quality/profiles")?.body,
  ).toMatchObject({ upgrade_until_score: 85, min_upgrade_margin: 5, grab_delay_hours: 0 });
});

test("the_profile_editor_can_drop_the_sdr_preference", async () => {
  const p1 = sampleProfile({ quality_standards: { hdr_formats: [] } });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/quality/profiles": { body: [p1] },
      [`PUT /api/v1/quality/profiles/${p1.id}`]: { body: p1 },
      [`PATCH /api/v1/quality/profiles/${p1.id}`]: { body: p1 },
    }),
  );
  renderQualityApp("/admin/quality/profiles");
  for (const expected of [[], null]) {
    fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const dialog = screen.getByRole("dialog");
    const sdr = within(dialog).getByRole("checkbox", { name: /^Prefer SDR/ });
    expect(sdr).toBeChecked();
    if (expected === null) {
      fireEvent.click(sdr);
    }
    fireEvent.click(within(dialog).getByRole("button", { name: /^Save/ }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls.filter((c) => /PUT|PATCH/.test(c.method)).at(-1)?.body).toMatchObject({
      quality_standards: { hdr_formats: expected },
    });
  }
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
        return {
          status: 409,
          body: {
            error: { code: "conflict", message: "Quality profile is in use by 2 media item(s)" },
          },
        };
      },
    }),
  );

  renderQualityApp("/admin/quality/profiles");
  await waitFor(() =>
    expect(document.getElementById("quality-profiles")?.textContent).toContain("HD-1080p"),
  );

  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
  expect(await within(dialog).findByRole("button", { name: "Delete Anyway" })).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete Anyway" }));

  expect(
    await screen.findByText("Quality profile deleted and unassigned from media items"),
  ).toBeInTheDocument();
  await waitFor(() => expect(document.getElementById("quality-profiles")).toBeNull());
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
  fireEvent.change(within(dialog).getByLabelText("Patterns (one per line)"), {
    target: { value: "\\bDUAL\\b" },
  });
  fireEvent.change(within(dialog).getByLabelText("Paste a release title"), {
    target: { value: "Film.2026.DUAL.1080p" },
  });
  await waitFor(() => expect(dialog.querySelector(".custom-format-test-match")).not.toBeNull());

  fireEvent.click(within(dialog).getByRole("button", { name: "Add Format" }));
  expect(await screen.findByText("Format saved")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === "/api/v1/quality/custom-formats")?.body,
  ).toMatchObject({
    name: "Dual Audio",
    patterns: ["\\bDUAL\\b"],
  });

  // Edit built-in: name input is disabled
  fireEvent.click(screen.getAllByRole("button", { name: "Edit" })[0]!);
  const editDialog = screen.getByRole("dialog");
  expect(within(editDialog).getByLabelText("Name")).toBeDisabled();
  // The first save's toast is still up, so wait for the dialog to close.
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Changes" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(screen.getByText("Format saved")).toBeInTheDocument();
});

test("quality_profiles_import_from_presets_and_from_a_url", async () => {
  const preset = (over: Record<string, unknown>) => ({
    id: "web-1080p",
    name: "WEB 1080p",
    category: "trash_guides",
    description: "Streaming releases in 1080p.",
    tags: ["web", "1080p", "tv", "movies", "balanced", "guide"],
    source: "TRaSH Guides",
    source_url: "https://guides.example/web",
    profile_data: {
      name: "WEB 1080p",
      quality_standards: {
        preferred_resolutions: ["1080p", "720p"],
        preferred_video_codecs: ["h265"],
      },
    },
    ...over,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/quality/presets": {
        body: [preset({}), preset({ id: "small", name: "Small files", category: "use_case" })],
      },
      "POST /api/v1/quality/presets/web-1080p/import": { status: 201, body: sampleProfile() },
      "POST /api/v1/quality/profiles/import": [
        { status: 422, body: { error: { code: "invalid", message: "Not a profile" } } },
        { status: 201, body: sampleProfile() },
      ],
    }),
  );
  renderQualityApp("/admin/quality/profiles");

  fireEvent.click(await screen.findByRole("button", { name: /Browse Presets/ }));
  const dialog = screen.getByRole("dialog", { name: "Browse Quality Profile Presets" });
  expect(await within(dialog).findByText("Small files")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "TRaSH Guides" }));
  expect(within(dialog).queryByText("Small files")).not.toBeInTheDocument();
  expect(within(dialog).getByText("+1")).toBeInTheDocument();
  expect(within(dialog).getByText("1080p, 720p")).toBeInTheDocument();
  expect(within(dialog).getByRole("link", { name: "Docs" })).toHaveAttribute(
    "href",
    "https://guides.example/web",
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Import preset" }));
  expect(await screen.findByText('Preset "WEB 1080p" imported successfully')).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Import" }));
  const url = screen.getByRole("dialog", { name: "Import Quality Profile" });
  fireEvent.change(within(url).getByLabelText("Profile URL"), {
    target: { value: "https://profiles.example/a.json" },
  });
  fireEvent.click(within(url).getByRole("button", { name: "Import" }));
  expect(await within(url).findByText("Not a profile")).toBeInTheDocument();
  fireEvent.click(within(url).getByRole("button", { name: "Import" }));
  expect(await screen.findByText("Profile imported successfully from URL")).toBeInTheDocument();
  expect(calls.filter((c) => c.path.endsWith("/profiles/import")).map((c) => c.body)).toEqual([
    { url: "https://profiles.example/a.json" },
    { url: "https://profiles.example/a.json" },
  ]);
});
