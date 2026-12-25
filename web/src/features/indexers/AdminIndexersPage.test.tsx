import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const INDEXER_ID = "00000000-0000-4000-8000-0000000000a1";
const RULE_ID = "00000000-0000-4000-8000-0000000000b1";
const DEF_ID = "00000000-0000-4000-8000-0000000000c1";
const DEF2_ID = "00000000-0000-4000-8000-0000000000c2";

function listItem(over: Record<string, unknown> = {}) {
  return {
    id: INDEXER_ID,
    name: "Main Prowlarr",
    type: "prowlarr",
    enabled: true,
    priority: 1,
    base_url: "http://prowlarr:9696",
    rate_limit: null,
    health: { status: "healthy", checked_at: null, details: {}, error: null },
    rate_limit_stats: { requests_last_minute: 0, window_start: 0, current_time: 0 },
    consecutive_failures: 0,
    ...over,
  };
}

function detail(over: Record<string, unknown> = {}) {
  return {
    id: INDEXER_ID,
    name: "Existing",
    type: "prowlarr",
    enabled: true,
    priority: 1,
    base_url: "http://prowlarr:9696",
    api_key: "***",
    indexer_ids: ["1"],
    categories: [],
    rate_limit: null,
    connection_settings: {},
    health: { status: "healthy", checked_at: null, details: {}, error: null },
    rate_limit_stats: { requests_last_minute: 0, window_start: 0, current_time: 0 },
    consecutive_failures: 0,
    ...over,
  };
}

function definition(over: Record<string, unknown> = {}) {
  return {
    id: DEF_ID,
    indexer_id: "api-fake",
    name: "ApiFake",
    description: "API test",
    language: "en-US",
    type: "private",
    encoding: "UTF-8",
    links: { default: "http://tracker/" },
    active_link: "http://tracker/",
    link_status: null,
    capabilities: {},
    schema_version: "v11",
    enabled: true,
    in_library: true,
    config: { username: "old" },
    health_status: "healthy",
    last_health_check_at: null,
    last_successful_query_at: null,
    consecutive_failures: 0,
    flaresolverr_required: false,
    verified_engines: [],
    flaresolverr_enabled: false,
    last_synced_at: null,
    inserted_at: "2027-01-01T00:00:00Z",
    updated_at: "2027-01-01T00:00:00Z",
    ...over,
  };
}

function trackerRow(over: Record<string, unknown> = {}) {
  return {
    key: "fakenzb",
    tracker: "FakeNZB",
    reported: { private: false },
    effective: { private: true, minimum_ratio: 1, minimum_seed_time: 259200 },
    rule: null,
    last_seen_at: null,
    stale: false,
    ...over,
  };
}

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/indexers/": { body: { data: [] } },
    "GET /api/v1/indexers/cardigann/definitions": { body: [] },
    "GET /api/v1/indexers/trackers": { body: [] },
    "GET /api/v1/indexers/flaresolverr": {
      body: {
        enabled: false,
        url: null,
        configured: false,
        env: false,
        status: "disabled",
        version: null,
        error: null,
      },
    },
    "GET /api/v1/indexers/cardigann/engine": {
      body: {
        enabled: true,
        locked: false,
        desired: "builtin",
        active: "builtin",
        cache_bytes: null,
        transition: null,
      },
    },
    "GET /api/v1/indexers/search/stats": { body: {} },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const callsTo = (calls: Call[], method: string, path: string) =>
  calls.filter((call) => call.method === method && call.path === path);

test("admin_indexers_lists_health_and_runs_test", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": {
        body: {
          data: [
            listItem({
              id: "idx-healthy",
              name: "Main Prowlarr",
              type: "prowlarr",
              base_url: "http://prowlarr:9696",
              health: {
                status: "healthy",
                checked_at: null,
                details: { version: "1.2.3" },
                error: null,
              },
            }),
            listItem({
              id: "idx-bad",
              name: "Backup Newznab",
              type: "newznab",
              health: {
                status: "unhealthy",
                checked_at: null,
                details: {},
                error: "Connection refused",
              },
              consecutive_failures: 3,
            }),
          ],
        },
      },
      "POST /api/v1/indexers/idx-healthy/test": [
        {
          body: {
            data: {
              status: "healthy",
              checked_at: null,
              details: { version: "2.0.0" },
              error: null,
            },
          },
        },
        {
          body: { data: { status: "unhealthy", checked_at: null, details: {}, error: "Bad key" } },
        },
      ],
    }),
  );

  renderApp("/admin/indexers");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Configuration" }),
  ).toBeInTheDocument();

  const healthyRow = () => document.getElementById("indexer-idx-healthy")!;
  await waitFor(() => expect(screen.getByText("Main Prowlarr")).toBeInTheDocument());
  expect(within(healthyRow()).getByText("Prowlarr")).toBeInTheDocument();
  expect(within(healthyRow()).getByText("Enabled")).toBeInTheDocument();
  expect(within(healthyRow()).getByText("Healthy")).toHaveClass("badge-success");
  expect(within(healthyRow()).getByText("http://prowlarr:9696")).toBeInTheDocument();

  const badRow = document.getElementById("indexer-idx-bad")!;
  expect(within(badRow).getByText("Unhealthy")).toHaveClass("badge-error");

  fireEvent.click(within(healthyRow()).getByRole("button", { name: "Test Connection" }));
  expect(
    await screen.findByText("Indexer connection successful! Version: 2.0.0"),
  ).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/idx-healthy/test")).toHaveLength(1);

  fireEvent.click(within(healthyRow()).getByRole("button", { name: "Test Connection" }));
  expect(await screen.findByText("Indexer connection failed: Bad key")).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/idx-healthy/test")).toHaveLength(2);
});

test("admin_indexers_edits_flaresolverr_and_tests_the_form_url", async () => {
  const row = (key: string, value: unknown, source = "default") => ({
    key,
    value,
    source,
    kind: "string",
    label: key,
    editable: true,
    secret: false,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/settings/general/flaresolverr.enabled": {
        body: row("flaresolverr.enabled", false),
      },
      "GET /api/v1/settings/general/flaresolverr.url": { body: row("flaresolverr.url", null) },
      "GET /api/v1/settings/general/flaresolverr.timeout": {
        body: row("flaresolverr.timeout", 60000),
      },
      "GET /api/v1/settings/general/flaresolverr.max_timeout": {
        body: row("flaresolverr.max_timeout", 120000, "environment_variable"),
      },
      "POST /api/v1/indexers/flaresolverr/test": {
        body: { status: "healthy", version: "3.3.21", error: null },
      },
      "PUT /api/v1/settings/general/flaresolverr.enabled": {
        body: row("flaresolverr.enabled", true, "database"),
      },
      "PUT /api/v1/settings/general/flaresolverr.url": {
        body: row("flaresolverr.url", "http://fs:8191", "database"),
      },
    }),
  );

  renderApp("/admin/indexers");
  fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
  const dialog = await screen.findByRole("dialog", { name: "FlareSolverr" });
  await waitFor(() => expect(within(dialog).getByLabelText("Timeout (ms)")).toHaveValue(60000));
  expect(within(dialog).getByLabelText("Max Timeout (ms)")).toBeDisabled();
  fireEvent.click(within(dialog).getByLabelText("Enabled"));
  fireEvent.change(within(dialog).getByLabelText("Timeout (ms)"), { target: { value: "0" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await within(dialog).findByText("can't be blank")).toBeInTheDocument();
  expect(within(dialog).getByText("must be greater than 0")).toBeInTheDocument();
  expect(calls.filter((call) => call.method === "PUT")).toHaveLength(0);
  fireEvent.change(within(dialog).getByLabelText("Timeout (ms)"), { target: { value: "60000" } });
  fireEvent.change(within(dialog).getByLabelText("URL"), { target: { value: "http://fs:8191" } });

  fireEvent.click(within(dialog).getByRole("button", { name: "Test" }));
  expect(
    await screen.findByText("FlareSolverr connection successful! Version: 3.3.21"),
  ).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/flaresolverr/test")[0]!.body).toEqual({
    url: "http://fs:8191",
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("FlareSolverr settings saved")).toBeInTheDocument();
  expect(callsTo(calls, "PUT", "/api/v1/settings/general/flaresolverr.enabled")[0]!.body).toEqual({
    value: "true",
  });
  expect(callsTo(calls, "PUT", "/api/v1/settings/general/flaresolverr.url")[0]!.body).toEqual({
    value: "http://fs:8191",
  });
  expect(callsTo(calls, "PUT", "/api/v1/settings/general/flaresolverr.max_timeout")).toHaveLength(
    0,
  );
});

test("admin_indexers_creates_edits_and_deletes_configs", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": {
        body: { data: [listItem({ id: INDEXER_ID, name: "Existing" })] },
      },
      [`GET /api/v1/indexers/${INDEXER_ID}`]: { body: { data: detail() } },
      [`GET /api/v1/indexers/prowlarr/${INDEXER_ID}/indexers`]: {
        body: [
          { id: 1, name: "TorrentLeech", enabled: true, protocol: "torrent" },
          { id: 2, name: "Usenet", enabled: false, protocol: "usenet" },
        ],
      },
      "POST /api/v1/indexers/": {
        status: 201,
        body: {
          id: "new-id",
          name: "Newznab Indexer",
          type: "newznab",
          enabled: true,
          priority: 2,
          runtime: false,
        },
      },
      [`PATCH /api/v1/indexers/${INDEXER_ID}`]: {
        body: {
          id: INDEXER_ID,
          name: "Existing",
          type: "prowlarr",
          enabled: true,
          priority: 5,
          runtime: false,
        },
      },
      [`DELETE /api/v1/indexers/${INDEXER_ID}`]: { status: 204 },
    }),
  );

  renderApp("/admin/indexers");
  await screen.findByText("Existing");

  fireEvent.click(screen.getByRole("button", { name: /Connect to Prowlarr\/Jackett/ }));
  const createDialog = screen.getByRole("dialog", { name: "Add Indexer" });
  fireEvent.change(within(createDialog).getByLabelText("Name"), {
    target: { value: "Newznab Indexer" },
  });
  fireEvent.change(within(createDialog).getByLabelText("Type"), { target: { value: "newznab" } });
  fireEvent.change(within(createDialog).getByLabelText("Priority"), { target: { value: "2" } });
  fireEvent.change(within(createDialog).getByLabelText("Base URL"), {
    target: { value: "http://nzb:8080" },
  });
  fireEvent.change(within(createDialog).getByLabelText("API Key"), { target: { value: "secret" } });
  fireEvent.change(within(createDialog).getByLabelText("Categories"), {
    target: { value: "2000, 5000" },
  });
  fireEvent.change(within(createDialog).getByLabelText("Timeout (ms)"), {
    target: { value: "15000" },
  });
  fireEvent.change(within(createDialog).getByLabelText("Rate limit"), { target: { value: "10" } });
  fireEvent.change(within(createDialog).getByLabelText("API Path"), {
    target: { value: "/custom" },
  });
  fireEvent.change(within(createDialog).getByLabelText("Min post age (minutes)"), {
    target: { value: "5" },
  });
  fireEvent.click(within(createDialog).getByRole("button", { name: "Save Indexer" }));
  expect(await screen.findByText("Indexer saved successfully")).toBeInTheDocument();

  const createCalls = callsTo(calls, "POST", "/api/v1/indexers/");
  expect(createCalls).toHaveLength(1);
  expect(createCalls[0]!.body).toEqual({
    name: "Newznab Indexer",
    type: "newznab",
    enabled: true,
    priority: 2,
    base_url: "http://nzb:8080",
    api_key: "secret",
    categories: ["2000", "5000"],
    rate_limit: 10,
    connection_settings: { api_path: "/custom", timeout: 15000 },
    min_post_age_minutes: 5,
  });

  const row = document.getElementById(`indexer-${INDEXER_ID}`)!;
  fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
  const editDialog = await screen.findByRole("dialog", { name: "Edit Indexer" });
  await within(editDialog).findByText("TorrentLeech");
  const torrentLeech = within(editDialog).getByRole("checkbox", { name: /TorrentLeech/ });
  expect(torrentLeech).toBeChecked();
  fireEvent.click(within(editDialog).getByRole("checkbox", { name: /Usenet/ }));
  fireEvent.change(within(editDialog).getByLabelText("Priority"), { target: { value: "5" } });
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Indexer" }));
  await waitFor(() => {
    expect(callsTo(calls, "PATCH", `/api/v1/indexers/${INDEXER_ID}`)).toHaveLength(1);
  });
  const patchBody = callsTo(calls, "PATCH", `/api/v1/indexers/${INDEXER_ID}`)[0]!.body as Record<
    string,
    unknown
  >;
  expect(patchBody).toMatchObject({
    name: "Existing",
    type: "prowlarr",
    priority: 5,
    base_url: "http://prowlarr:9696",
    categories: [],
    connection_settings: {},
  });
  expect(patchBody.indexer_ids).toEqual(expect.arrayContaining(["1", "2"]));

  const updatedRow = document.getElementById(`indexer-${INDEXER_ID}`)!;
  fireEvent.click(within(updatedRow).getByRole("button", { name: "Delete" }));
  const confirm = screen.getByRole("dialog", {
    name: "Are you sure you want to delete this indexer?",
  });
  fireEvent.click(within(confirm).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Indexer deleted successfully")).toBeInTheDocument();
  expect(callsTo(calls, "DELETE", `/api/v1/indexers/${INDEXER_ID}`)).toHaveLength(1);
});

test("admin_indexers_tests_unsaved_config_before_saving", async () => {
  const calls = stubApi(
    baseRoutes({
      "POST /api/v1/indexers/test": {
        body: {
          data: { status: "healthy", details: { version: "9.9.9" }, error: null, checked_at: null },
        },
      },
    }),
  );
  renderApp("/admin/indexers");
  fireEvent.click(await screen.findByRole("button", { name: /Connect to Prowlarr\/Jackett/ }));
  const dialog = screen.getByRole("dialog", { name: "Add Indexer" });
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Unsaved" } });
  fireEvent.change(within(dialog).getByLabelText("Base URL"), {
    target: { value: "http://unsaved:9696" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Test Connection" }));
  expect(await screen.findByText("Connection successful! Version: 9.9.9")).toBeInTheDocument();
  const testCalls = callsTo(calls, "POST", "/api/v1/indexers/test");
  expect(testCalls).toHaveLength(1);
  expect(testCalls[0]!.body).toMatchObject({
    name: "Unsaved",
    type: "prowlarr",
    base_url: "http://unsaved:9696",
  });
  expect(callsTo(calls, "POST", "/api/v1/indexers/")).toHaveLength(0);
});

test("admin_indexers_shows_empty_and_error_states", async () => {
  stubApi(baseRoutes());
  renderApp("/admin/indexers");
  expect(
    await screen.findByText(
      "No indexers configured yet. Add a Prowlarr/Jackett connection or browse the indexer library to get started.",
    ),
  ).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Add Indexer" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: /Tracker terms/ })).toBeInTheDocument();
  expect(await screen.findByText("No trackers seen in search results yet.")).toBeInTheDocument();
});

test("admin_indexers_reports_load_errors", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
      "GET /api/v1/indexers/cardigann/definitions": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
      "GET /api/v1/indexers/trackers": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
    }),
  );
  renderApp("/admin/indexers");
  expect(await screen.findAllByText("An error occurred")).not.toHaveLength(0);
});

test("admin_indexers_tracker_rules_crud_and_summaries", async () => {
  const rule = {
    id: RULE_ID,
    tracker: "OtherTracker",
    seed_ratio: 1.5,
    seed_time: 120,
    private: true,
    grab_limit: 5,
    query_limit: 50,
    runtime: false,
    inserted_at: null,
    updated_at: null,
  };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/trackers": {
        body: [
          trackerRow({
            key: "fakenzb",
            tracker: "FakeNZB",
            effective: { private: true, minimum_ratio: 1, minimum_seed_time: 259200 },
            rule: null,
            stale: false,
          }),
          trackerRow({
            key: "othertracker",
            tracker: "OtherTracker",
            effective: { private: true, minimum_ratio: 1.5, minimum_seed_time: 7200 },
            rule,
            stale: true,
          }),
        ],
      },
      "POST /api/v1/indexers/tracker-rules": {
        status: 201,
        body: {
          ...rule,
          id: "new-rule",
          tracker: "NewTracker",
          seed_ratio: 2,
          seed_time: 60,
          private: false,
          grab_limit: 1,
          query_limit: 2,
        },
      },
      [`PATCH /api/v1/indexers/tracker-rules/${RULE_ID}`]: {
        body: { ...rule, seed_ratio: 2, private: false, grab_limit: 5, query_limit: 50 },
      },
      [`DELETE /api/v1/indexers/tracker-rules/${RULE_ID}`]: { status: 204 },
    }),
  );

  renderApp("/admin/indexers");
  expect(await screen.findByRole("heading", { name: /Tracker terms/ })).toBeInTheDocument();
  await screen.findByText("FakeNZB");
  const fakeRow = document.getElementById("tracker-fakenzb")!;
  expect(within(fakeRow).getByText("Private · Ratio 1.0 · Seed 3d")).toBeInTheDocument();
  const otherRow = document.getElementById("tracker-othertracker")!;
  expect(within(otherRow).getByText("Private · Ratio 1.5 · Seed 2h")).toBeInTheDocument();
  expect(within(otherRow).getByText("· 5 grabs/day · 50 searches/day")).toBeInTheDocument();
  expect(within(otherRow).getByText("Stale")).toBeInTheDocument();
  expect(
    within(otherRow).getByText(
      "This override matched no search result or grab in 30 days. The tracker may have been renamed in Prowlarr or Jackett.",
    ),
  ).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Add override" }));
  const addDialog = screen.getByRole("dialog", { name: "Add Tracker Override" });
  fireEvent.change(within(addDialog).getByLabelText("Tracker"), {
    target: { value: "NewTracker" },
  });
  fireEvent.change(within(addDialog).getByLabelText("Minimum ratio"), { target: { value: "2" } });
  fireEvent.change(within(addDialog).getByLabelText("Minimum seed time (minutes)"), {
    target: { value: "60" },
  });
  fireEvent.change(within(addDialog).getByLabelText("Private tracker"), {
    target: { value: "false" },
  });
  fireEvent.change(within(addDialog).getByLabelText("Grabs per day"), { target: { value: "1" } });
  fireEvent.change(within(addDialog).getByLabelText("Searches per day"), {
    target: { value: "2" },
  });
  fireEvent.click(within(addDialog).getByRole("button", { name: "Save Override" }));
  expect(await screen.findByText("Tracker override saved")).toBeInTheDocument();
  const createCall = callsTo(calls, "POST", "/api/v1/indexers/tracker-rules")[0]!;
  expect(createCall.body).toEqual({
    tracker: "NewTracker",
    seed_ratio: 2,
    seed_time: 60,
    private: false,
    grab_limit: 1,
    query_limit: 2,
  });

  fireEvent.click(within(otherRow).getByRole("button", { name: "Edit override" }));
  const editDialog = screen.getByRole("dialog", { name: "Edit Tracker Override" });
  expect(within(editDialog).getByLabelText("Tracker")).toHaveValue("OtherTracker");
  fireEvent.change(within(editDialog).getByLabelText("Minimum ratio"), { target: { value: "2" } });
  fireEvent.change(within(editDialog).getByLabelText("Private tracker"), {
    target: { value: "false" },
  });
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Override" }));
  await waitFor(() => {
    expect(callsTo(calls, "PATCH", `/api/v1/indexers/tracker-rules/${RULE_ID}`)).toHaveLength(1);
  });
  expect(callsTo(calls, "PATCH", `/api/v1/indexers/tracker-rules/${RULE_ID}`)[0]!.body).toEqual({
    tracker: "OtherTracker",
    seed_ratio: 2,
    seed_time: 120,
    private: false,
    grab_limit: 5,
    query_limit: 50,
  });

  fireEvent.click(within(otherRow).getByRole("button", { name: "Remove override" }));
  const removeDialog = screen.getByRole("dialog", {
    name: "Remove the override for this tracker?",
  });
  fireEvent.click(within(removeDialog).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("Tracker override removed")).toBeInTheDocument();
  expect(callsTo(calls, "DELETE", `/api/v1/indexers/tracker-rules/${RULE_ID}`)).toHaveLength(1);
});

test("admin_indexers_cardigann_library_config_and_browser", async () => {
  const libraryDef = definition();
  const publicDef = definition({
    id: DEF2_ID,
    indexer_id: "public-one",
    name: "PublicOne",
    description: "Public tracker",
    type: "public",
    in_library: false,
    enabled: false,
    health_status: "unknown",
    config: null,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/cardigann/definitions": { body: [libraryDef, publicDef] },
      "GET /api/v1/indexers/flaresolverr": {
        body: {
          enabled: true,
          url: "http://fs:8191",
          configured: true,
          env: false,
          status: "healthy",
          version: "3.3.21",
          error: null,
        },
      },
      [`POST /api/v1/indexers/cardigann/definitions/${DEF_ID}/test`]: {
        body: {
          success: true,
          status: "healthy",
          message: "Connection successful",
          response_time_ms: 120,
          error: null,
          network_ms: 100,
        },
      },
      [`POST /api/v1/indexers/cardigann/definitions/${DEF_ID}/disable`]: {
        body: { ...libraryDef, enabled: false },
      },
      [`PUT /api/v1/indexers/cardigann/definitions/${DEF_ID}/flaresolverr`]: {
        body: { ...libraryDef, flaresolverr_enabled: true },
      },
      [`GET /api/v1/indexers/cardigann/definitions/${DEF_ID}/settings`]: { body: [] },
      [`PUT /api/v1/indexers/cardigann/definitions/${DEF_ID}/config`]: {
        body: { ...libraryDef, config: { username: "old", password: "secret" } },
      },
      [`POST /api/v1/indexers/cardigann/definitions/${DEF_ID}/remove`]: {
        body: { ...libraryDef, in_library: false, enabled: false },
      },
      "POST /api/v1/indexers/cardigann/sync": {
        body: { fetched: 10, created: 5, updated: 2, failed: 1, skipped: 2 },
      },
      [`POST /api/v1/indexers/cardigann/definitions/${DEF2_ID}/add`]: {
        body: { ...publicDef, in_library: true, enabled: true },
      },
    }),
  );

  renderApp("/admin/indexers");
  expect(await screen.findByRole("heading", { name: /Library Indexers/ })).toBeInTheDocument();
  const libraryRow = () => document.getElementById(`library-indexer-${DEF_ID}`)!;
  await waitFor(() => expect(screen.getByText("ApiFake")).toBeInTheDocument());
  expect(within(libraryRow()).getByText("Private")).toBeInTheDocument();
  expect(within(libraryRow()).getByText("Healthy")).toBeInTheDocument();

  fireEvent.click(within(libraryRow()).getByRole("button", { name: "Test" }));
  expect(await screen.findByText("Connection successful (120ms)")).toBeInTheDocument();
  expect(
    callsTo(calls, "POST", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/test`),
  ).toHaveLength(1);

  fireEvent.click(within(libraryRow()).getByRole("checkbox", { name: "Disable ApiFake" }));
  expect(await screen.findByText("ApiFake disabled")).toBeInTheDocument();
  expect(
    callsTo(calls, "POST", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/disable`),
  ).toHaveLength(1);

  fireEvent.click(
    within(libraryRow()).getByRole("checkbox", {
      name: "Enable Cloudflare bypass for ApiFake",
    }),
  );
  expect(await screen.findByText("FlareSolverr enabled for ApiFake")).toBeInTheDocument();
  expect(
    callsTo(calls, "PUT", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/flaresolverr`)[0]!.body,
  ).toEqual({ enabled: true });

  fireEvent.click(within(libraryRow()).getByRole("button", { name: "Configure" }));
  const configDialog = screen.getByRole("dialog", { name: "Configure ApiFake" });
  expect(await within(configDialog).findByLabelText("Username")).toHaveValue("old");
  fireEvent.change(within(configDialog).getByLabelText("Password"), {
    target: { value: "secret" },
  });
  fireEvent.click(within(configDialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Configuration saved for ApiFake")).toBeInTheDocument();
  expect(
    callsTo(calls, "PUT", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/config`)[0]!.body,
  ).toEqual({ config: { username: "old", password: "secret" } });

  fireEvent.click(within(libraryRow()).getByRole("button", { name: "Remove" }));
  const removeDialog = screen.getByRole("dialog", {
    name: "Remove ApiFake? Its settings are kept if you add it again.",
  });
  fireEvent.click(within(removeDialog).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("ApiFake removed")).toBeInTheDocument();
  expect(
    callsTo(calls, "POST", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/remove`),
  ).toHaveLength(1);

  fireEvent.click(screen.getByRole("button", { name: /Browse Indexer Library/ }));
  const browser = screen.getByRole("dialog", { name: "Indexer Library" });
  expect(within(browser).getByText("PublicOne")).toBeInTheDocument();
  fireEvent.click(within(browser).getByRole("button", { name: "Sync Library" }));
  expect(
    await screen.findByText("Sync completed: 5 created, 2 updated, 1 failed"),
  ).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/cardigann/sync")).toHaveLength(1);

  fireEvent.click(within(browser).getByRole("checkbox", { name: "Add PublicOne" }));
  await waitFor(() => {
    expect(
      callsTo(calls, "POST", `/api/v1/indexers/cardigann/definitions/${DEF2_ID}/add`),
    ).toHaveLength(1);
  });
});

test("a_paused_prowlarr_indexer_is_named_and_can_be_retested", async () => {
  const hours = (n: number) => new Date(Date.now() + n * 3_600_000 + 60_000).toISOString();
  const amber = { id: 4, name: "Amber Tracker", disabled_till: hours(3) };
  const birch = { id: 5, name: "Birch Tracker", disabled_till: hours(50) };
  const withPaused = (paused: unknown[]) => ({
    body: {
      data: [
        listItem({
          health: {
            status: "healthy",
            checked_at: null,
            details: { paused_indexers: paused },
            error: null,
          },
        }),
      ],
    },
  });
  stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": [
        withPaused([amber, birch, { id: 6, name: "Lapsed", disabled_till: hours(-2) }]),
        withPaused([birch]),
      ],
      [`POST /api/v1/indexers/${INDEXER_ID}/retest-paused`]: {
        body: {
          outcomes: [
            { indexer: amber, status: "ok" },
            { indexer: birch, status: "error", error: "timed out" },
          ],
          paused: [birch],
        },
      },
    }),
  );
  renderApp("/admin/indexers");
  expect(
    await screen.findByText(
      "2 indexers paused by Prowlarr: Amber Tracker (3h left), Birch Tracker (2d left)",
    ),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Retest" }));
  expect(
    await screen.findByText("Amber Tracker recovered. Birch Tracker still failing: timed out"),
  ).toBeInTheDocument();
  expect(
    await screen.findByText("1 indexer paused by Prowlarr: Birch Tracker (2d left)"),
  ).toBeInTheDocument();
});

test("admin_indexers_library_config_shows_the_definitions_settings", async () => {
  const setting = (over: Record<string, unknown>) => ({
    label: null,
    default: null,
    options: [],
    ...over,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/cardigann/definitions": {
        body: [definition({ config: { sort: "7", freeleech: true, legacy: "kept" } })],
      },
      [`GET /api/v1/indexers/cardigann/definitions/${DEF_ID}/settings`]: {
        body: [
          setting({ name: "cookie", type: "text", label: "Cookie" }),
          setting({ name: "info_cookie", type: "info_cookie" }),
          setting({ name: "rss_key", type: "password" }),
          setting({ name: "freeleech", type: "checkbox", label: "Freeleech only" }),
          setting({
            name: "sort",
            type: "select",
            label: "Sort requested from site",
            default: "4",
            options: [
              { value: "4", label: "created" },
              { value: "7", label: "seeders" },
            ],
          }),
          setting({ name: "note", type: "info", label: "Account", default: "Log in monthly." }),
        ],
      },
      [`PUT /api/v1/indexers/cardigann/definitions/${DEF_ID}/config`]: { body: definition() },
    }),
  );

  renderApp("/admin/indexers");
  await screen.findByText("ApiFake");
  const row = document.getElementById(`library-indexer-${DEF_ID}`)!;
  fireEvent.click(within(row).getByRole("button", { name: "Configure" }));
  const dialog = within(screen.getByRole("dialog", { name: "Configure ApiFake" }));
  fireEvent.change(await dialog.findByLabelText("Cookie"), { target: { value: "uid=1" } });
  expect(dialog.getByText(/Paste the Cookie request header/)).toBeInTheDocument();
  expect(dialog.getByLabelText("Rss Key")).toHaveAttribute("type", "password");
  expect(dialog.getByLabelText("Sort requested from site")).toHaveValue("7");
  expect(dialog.getByText("Log in monthly.")).toBeInTheDocument();
  expect(dialog.queryByText("Info Cookie")).not.toBeInTheDocument();
  expect(dialog.queryByLabelText("Username")).not.toBeInTheDocument();
  fireEvent.click(dialog.getByLabelText("Freeleech only"));
  fireEvent.click(dialog.getByRole("button", { name: "Save" }));

  expect(await screen.findByText("Configuration saved for ApiFake")).toBeInTheDocument();
  expect(
    callsTo(calls, "PUT", `/api/v1/indexers/cardigann/definitions/${DEF_ID}/config`)[0]!.body,
  ).toEqual({
    config: { sort: "7", freeleech: false, legacy: "kept", cookie: "uid=1", rss_key: "" },
  });
});

test("admin_indexers_logs_in_to_a_tracker_that_asks_for_a_captcha", async () => {
  const challenge = (id: string) => ({
    body: {
      status: "needs_input",
      challenge: { id, fields: ["captcha", "2facode"], image: `data:image/png;base64,${id}` },
      error: null,
    },
  });
  const login = `/api/v1/indexers/cardigann/definitions/${DEF_ID}/login`;
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/cardigann/definitions": [
        { body: [definition({ health_status: "needs_login" })] },
        { body: [definition()] },
      ],
      [`POST ${login}`]: [challenge("Zmlyc3Q="), challenge("c2Vjb25k")],
      [`POST ${login}/answers`]: [
        { body: { status: "failed", challenge: null, error: "Login failed: Bad code" } },
        { body: { status: "logged_in", challenge: null, error: null } },
      ],
    }),
  );
  renderApp("/admin/indexers");
  fireEvent.click(await screen.findByRole("button", { name: "Log in" }));
  const dialog = within(await screen.findByRole("dialog", { name: "Log in to ApiFake" }));
  expect(dialog.getByAltText("Captcha")).toHaveAttribute("src", "data:image/png;base64,Zmlyc3Q=");

  const answer = (captcha: string, code: string) => {
    fireEvent.change(dialog.getByLabelText("Text in the image"), { target: { value: captcha } });
    fireEvent.change(dialog.getByLabelText("Two-factor code"), { target: { value: code } });
    fireEvent.click(dialog.getByRole("button", { name: "Log in" }));
  };
  answer("0000", "111111");
  expect(await dialog.findByText("Login failed: Bad code")).toBeInTheDocument();
  await waitFor(() =>
    expect(dialog.getByAltText("Captcha")).toHaveAttribute("src", "data:image/png;base64,c2Vjb25k"),
  );
  expect(dialog.getByLabelText("Text in the image")).toHaveValue("");

  answer("1234", "222222");
  expect(await screen.findByText("Logged in to ApiFake")).toBeInTheDocument();
  expect(callsTo(calls, "POST", `${login}/answers`).map((call) => call.body)).toEqual([
    { challenge_id: "Zmlyc3Q=", answers: { captcha: "0000", "2facode": "111111" } },
    { challenge_id: "c2Vjb25k", answers: { captcha: "1234", "2facode": "222222" } },
  ]);
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Log in" })).not.toBeInTheDocument(),
  );
});

test("admin_indexers_reports_the_flaresolverr_row_test", async () => {
  const summary = { enabled: false, configured: true, env: false, status: "disabled" };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/flaresolverr": { body: { ...summary, url: "http://fs:8191" } },
      "POST /api/v1/indexers/flaresolverr/test": [
        { body: { status: "healthy", version: "3.3.21", error: null } },
        { body: { status: "unhealthy", version: null, error: "connection refused" } },
      ],
    }),
  );
  renderApp("/admin/indexers");
  await screen.findByText("http://fs:8191");
  const button = () => document.getElementById("flaresolverr-row-test")!;
  fireEvent.click(button());
  expect(
    await screen.findByText("FlareSolverr connection successful! Version: 3.3.21"),
  ).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/flaresolverr/test")[0]!.body).toEqual({
    url: "http://fs:8191",
  });
  fireEvent.click(button());
  const failure = await screen.findByText("FlareSolverr test failed: connection refused");
  expect(failure.closest("#flash-group")).toBeInTheDocument();
});

test("admin_indexers_asks_for_a_flaresolverr_url_before_testing", async () => {
  const calls = stubApi(baseRoutes());
  renderApp("/admin/indexers");
  await waitFor(() => expect(document.getElementById("flaresolverr-row-test")).not.toBeNull());
  fireEvent.click(document.getElementById("flaresolverr-row-test")!);
  expect(
    await screen.findByText("No FlareSolverr URL configured. Click Edit to set one."),
  ).toBeInTheDocument();
  expect(callsTo(calls, "POST", "/api/v1/indexers/flaresolverr/test")).toHaveLength(0);
});

test("admin_indexers_reopened_form_starts_from_the_saved_values", async () => {
  const saved = { id: INDEXER_ID, name: "Existing", type: "newznab", enabled: true, priority: 1 };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": {
        body: { data: [listItem({ id: INDEXER_ID, name: "Existing" })] },
      },
      [`GET /api/v1/indexers/${INDEXER_ID}`]: [
        { body: { data: detail({ type: "newznab", min_post_age_minutes: null }) } },
        { body: { data: detail({ type: "newznab", min_post_age_minutes: 5 }) } },
      ],
      [`PATCH /api/v1/indexers/${INDEXER_ID}`]: { body: { ...saved, runtime: false } },
    }),
  );
  renderApp("/admin/indexers");
  await screen.findByText("Existing");
  const edit = async () => {
    const row = document.getElementById(`indexer-${INDEXER_ID}`)!;
    fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
    return screen.findByLabelText("Min post age (minutes)");
  };
  fireEvent.change(await edit(), { target: { value: "5" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Indexer" }));
  await waitFor(() => {
    expect(callsTo(calls, "PATCH", `/api/v1/indexers/${INDEXER_ID}`)).toHaveLength(1);
  });
  await waitFor(() => {
    expect(screen.queryByRole("dialog", { name: "Edit Indexer" })).toBeNull();
  });
  expect(await edit()).toHaveValue(5);
});
