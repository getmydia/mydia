import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const D1 = "00000000-0000-4000-8000-0000000000d1";
const D2 = "00000000-0000-4000-8000-0000000000d2";
const D3 = "00000000-0000-4000-8000-0000000000d3";
const CLIENT_ID = "00000000-0000-4000-8000-0000000000c1";
const RUNTIME_CLIENT_ID = "runtime::download_client::env-client";
const MAPPING_ID = "00000000-0000-4000-8000-0000000000m1";
const RUNTIME_MAPPING_ID = "runtime::path_mapping::/seedbox";
const BLACKLIST_ID = "00000000-0000-4000-8000-0000000000b1";
const BLACKLIST_ID_2 = "00000000-0000-4000-8000-0000000000b2";

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 0, tv_shows: 0 } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

function download(over: Record<string, unknown> = {}) {
  return {
    id: D1,
    media_item_id: null,
    episode_id: null,
    title: "Dune.2024.1080p.BluRay",
    indexer: "Tracker",
    download_url: null,
    download_client: "qbit",
    download_client_id: "hash-1",
    metadata: { quality: "1080p", download_protocol: "torrent" },
    match_status: "matched",
    inserted_at: "2026-12-16T10:00:00Z",
    updated_at: "2026-12-16T10:05:00Z",
    status: "downloading",
    progress: 50,
    download_speed: 2 * 1024 * 1024,
    upload_speed: 1024,
    eta: 600,
    size: 4 * 1024 ** 3,
    downloaded: 2 * 1024 ** 3,
    uploaded: 1024,
    ratio: 0,
    live_uploaded: null,
    live_uploaded_at: null,
    uploaded_session_only: false,
    seeding_time: null,
    seeders: 12,
    leechers: 2,
    save_path: "/downloads/complete",
    files: null,
    file_progress: null,
    completed_at: null,
    client_completed_at: null,
    error_message: null,
    client_failure_category: null,
    client_error_detail: null,
    db_completed_at: null,
    imported_at: null,
    import_retry_count: null,
    import_last_error: null,
    import_failure_reason: null,
    import_reported_path: null,
    import_next_retry_at: null,
    import_failed_at: null,
    content_checked_at: null,
    path_mapping_suggestion: null,
    path_mapping_affected_count: null,
    last_progress_at: null,
    last_known_bytes: null,
    last_observed_at: null,
    stalled_since: null,
    in_client: true,
    client_config_state: null,
    adoptable_client: null,
    removal_requested_at: null,
    removal_kind: null,
    removal_delete_files: false,
    removal_error: null,
    status_as_of: null,
    ...over,
  };
}

test("downloads_page_lists_filters_pauses_resumes_cancels_and_clears", async () => {
  const active = download();
  const paused = download({
    id: D2,
    title: "Andor.S01E01.1080p",
    status: "paused",
    download_client: "transmission",
    progress: 20,
  });
  const imported = download({
    id: D3,
    title: "Arrival.2016.1080p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    completed_at: "2026-12-15T11:30:00Z",
    progress: 100,
    download_client: "qbit",
  });

  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [active, paused, imported] } },
      [`POST /api/v1/downloads/${D1}/pause`]: { body: { data: active } },
      [`POST /api/v1/downloads/${D2}/resume`]: { body: { data: { ...paused, status: "downloading" } } },
      [`POST /api/v1/downloads/${D1}/remove`]: { status: 202, body: { data: { ...active, removal_requested_at: "2026-12-16T10:10:00Z" } } },
      "POST /api/v1/downloads/clear-completed": { body: { cleared: 1 } },
    }),
  );

  renderApp("/downloads");

  expect(await screen.findByRole("heading", { name: "Downloads" })).toBeInTheDocument();
  expect(await screen.findByText("Dune.2024.1080p.BluRay")).toBeInTheDocument();
  expect(screen.getByText("Andor.S01E01.1080p")).toBeInTheDocument();
  expect(screen.queryByText("Arrival.2016.1080p")).not.toBeInTheDocument();
  expect(document.getElementById("downloads-stats")).toHaveTextContent("Active");
  expect(screen.getByText("50.0%")).toBeInTheDocument();
  await waitFor(() =>
    expect(calls.some((c) => c.method === "GET" && c.path.startsWith("/api/v1/downloads/"))).toBe(true),
  );
  expect(calls.find((c) => c.method === "GET" && c.path.startsWith("/api/v1/downloads/"))?.path).toBe(
    "/api/v1/downloads/?filter=all",
  );

  // Status filter narrows to paused rows; client filter narrows by client.
  fireEvent.click(document.getElementById("downloads-status-paused")!);
  await waitFor(() => expect(screen.queryByText("Dune.2024.1080p.BluRay")).not.toBeInTheDocument());
  expect(screen.getByText("Andor.S01E01.1080p")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
  expect(await screen.findByText("Dune.2024.1080p.BluRay")).toBeInTheDocument();

  fireEvent.change(screen.getByLabelText("Download client"), { target: { value: "transmission" } });
  expect(await screen.findByText("Andor.S01E01.1080p")).toBeInTheDocument();
  expect(screen.queryByText("Dune.2024.1080p.BluRay")).not.toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Download client"), { target: { value: "" } });

  fireEvent.change(screen.getByLabelText("Search downloads"), { target: { value: "Dune" } });
  await waitFor(() => expect(screen.queryByText("Andor.S01E01.1080p")).not.toBeInTheDocument());
  fireEvent.change(screen.getByLabelText("Search downloads"), { target: { value: "" } });

  // Pause and resume actions.
  const d1Row = document.getElementById(`download-${D1}`)!;
  fireEvent.click(within(d1Row).getByRole("button", { name: "Pause download" }));
  expect(await screen.findByText("Download paused")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D1}/pause`)).toBeTruthy();

  const d2Row = document.getElementById(`download-${D2}`)!;
  fireEvent.click(within(d2Row).getByRole("button", { name: "Resume download" }));
  expect(await screen.findByText("Download resumed")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D2}/resume`)).toBeTruthy();

  // Cancel opens confirmation and sends kind + delete_files.
  fireEvent.click(within(d1Row).getByRole("button", { name: "Cancel download" }));
  const removeDialog = await screen.findByRole("dialog");
  expect(within(removeDialog).getByText(/Cancel Dune\.2024\.1080p\.BluRay and remove it/)).toBeInTheDocument();
  expect(document.getElementById("remove-confirm-delete-files")).toBeChecked();
  fireEvent.click(within(removeDialog).getByRole("button", { name: "Cancel and delete files" }));
  expect(await screen.findByText("Cancelling the download")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D1}/remove`)?.body,
  ).toEqual({ kind: "cancel", delete_files: true });

  // Imported view and clear completed.
  fireEvent.click(document.getElementById("downloads-view-imported")!);
  expect(await screen.findByText("Arrival.2016.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-clear-completed")!);
  const clearDialog = await screen.findByRole("dialog");
  expect(within(clearDialog).getByText(/This clears 1 completed download/)).toBeInTheDocument();
  fireEvent.click(document.getElementById("clear-completed-delete-files")!);
  fireEvent.click(within(clearDialog).getByRole("button", { name: "Clear and Delete Files" }));
  expect(await screen.findByText("Clearing 1 completed download and deleting its files from disk")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/clear-completed")?.body).toEqual({
    delete_files: true,
  });
});

test("downloads_page_retries_rejects_retries_removal_dismisses_and_shows_detail", async () => {
  const importFailed = download({
    title: "Severance.S02E01.1080p",
    status: "seeding",
    progress: 100,
    import_failed_at: "2026-12-16T09:00:00Z",
    import_last_error: "Permission denied",
    import_failure_reason: "path_mapping_mismatch",
    import_reported_path: "/downloads/complete/severance.mkv",
    import_retry_count: 2,
    import_next_retry_at: "2026-12-16T12:00:00Z",
    path_mapping_suggestion: { remote_prefix: "/downloads", local_prefix: "/data" },
    removal_error: "Could not remove from client",
  });
  const failed = download({
    id: D2,
    title: "Bad.Release.2024",
    status: "failed",
    progress: 0,
    download_client: null,
    indexer: "Tracker",
    error_message: "Download failed in client",
    metadata: { quality: "2160p" },
  });

  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [importFailed, failed] } },
      [`POST /api/v1/downloads/${D1}/retry`]: { body: { data: importFailed } },
      [`POST /api/v1/downloads/${D1}/reject`]: { body: { data: importFailed } },
      [`POST /api/v1/downloads/${D1}/retry-removal`]: { status: 202, body: { data: importFailed } },
      [`DELETE /api/v1/downloads/${D2}`]: { status: 204 },
    }),
  );

  renderApp("/downloads");
  expect(await screen.findByText("Severance.S02E01.1080p")).toBeInTheDocument();
  expect(screen.getByText(/Import retrying: Permission denied/)).toBeInTheDocument();
  expect(screen.getByText(/Next retry:/)).toBeInTheDocument();
  expect(screen.getByText(/Attempt #2/)).toBeInTheDocument();
  expect(screen.getByText(/Couldn't remove from qbit: Could not remove from client/)).toBeInTheDocument();

  const row = document.getElementById(`download-${D1}`)!;
  fireEvent.click(within(row).getByRole("button", { name: "Retry import" }));
  expect(await screen.findByText("Import retry initiated")).toBeInTheDocument();
  expect(calls.find((c) => c.path === `/api/v1/downloads/${D1}/retry`)?.body).toEqual({ kind: "import" });

  fireEvent.click(within(row).getByRole("button", { name: "Retry" }));
  await waitFor(() => expect(screen.getByText("Download re-initiated")).toBeInTheDocument());
  expect(
    calls.filter((c) => c.path === `/api/v1/downloads/${D1}/retry`).at(-1)?.body,
  ).toEqual({ kind: "regrab" });

  fireEvent.click(within(row).getByRole("button", { name: "Retry removal" }));
  await waitFor(() =>
    expect(calls.some((c) => c.path === `/api/v1/downloads/${D1}/retry-removal`)).toBe(true),
  );

  fireEvent.click(within(row).getByRole("button", { name: "Reject release" }));
  const rejectDialog = await screen.findByRole("dialog");
  fireEvent.click(within(rejectDialog).getByRole("button", { name: "Reject release" }));
  expect(await screen.findByText("Release blacklisted. Mydia is removing it and will search again.")).toBeInTheDocument();
  expect(calls.find((c) => c.path === `/api/v1/downloads/${D1}/reject`)?.body).toEqual({});

  // Detail modal shows metadata and path mapping guidance.
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));
  const detail = await screen.findByRole("dialog");
  expect(within(detail).getByText("1080p")).toBeInTheDocument();
  expect(within(detail).getByText("/downloads/complete/severance.mkv")).toBeInTheDocument();
  expect(within(detail).getByRole("link", { name: "Add a path mapping" })).toHaveAttribute(
    "href",
    "/admin/path-mappings",
  );
  fireEvent.click(within(detail).getByRole("button", { name: "Close" }));

  // Failed rows appear in the All view and can be dismissed.
  fireEvent.click(document.getElementById("downloads-view-all")!);
  expect(await screen.findByText("Bad.Release.2024")).toBeInTheDocument();
  const failedRow = document.getElementById(`download-${D2}`)!;
  fireEvent.click(within(failedRow).getByRole("button", { name: "Dismiss" }));
  const dismissDialog = await screen.findByRole("dialog");
  fireEvent.click(within(dismissDialog).getByRole("button", { name: "Dismiss" }));
  expect(await screen.findByText("Download removed from history")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/${D2}`)).toBe(true);
});

test("downloads_page_empty_and_error_states", async () => {
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [] } } }));
  renderApp("/downloads");
  expect(await screen.findByText("Queue is empty")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-view-imported")!);
  expect(await screen.findByText("No imported downloads")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-view-all")!);
  expect(await screen.findByText("No downloads")).toBeInTheDocument();
  cleanup();

  vi.unstubAllGlobals();
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { status: 500, body: {} } }));
  renderApp("/downloads");
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to load downloads");
  expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
});

function clientSummary(over: Record<string, unknown> = {}) {
  return {
    id: CLIENT_ID,
    name: "qbit-main",
    type: "qbittorrent",
    enabled: true,
    priority: 1,
    host: "qbit.local",
    port: 8080,
    use_ssl: false,
    health: { status: "healthy", details: { version: "4.6.0" }, error: null, checked_at: "2026-12-16T10:00:00Z" },
    pending_download_count: 0,
    ...over,
  };
}

function clientView(over: Record<string, unknown> = {}) {
  return {
    id: CLIENT_ID,
    name: "qbit-main",
    type: "qbittorrent",
    enabled: true,
    priority: 1,
    host: "qbit.local",
    port: 8080,
    use_ssl: false,
    url_base: null,
    web_ui_url: null,
    username: null,
    has_password: false,
    has_api_key: false,
    category: null,
    categories: {},
    priority_profile: {},
    incomplete_grace_minutes: 60,
    download_directory: null,
    connection_settings: {},
    remove_completed: false,
    external_torrents: "auto",
    runtime: false,
    updated_at: "2026-12-16T10:00:00Z",
    health: { status: "healthy", details: { version: "4.6.0" }, error: null, checked_at: "2026-12-16T10:00:00Z" },
    ...over,
  };
}

test("admin_clients_tests_refreshes_toggles_edits_adds_and_deletes", async () => {
  const summaries = [
    clientSummary(),
    clientSummary({
      id: RUNTIME_CLIENT_ID,
      name: "env-client",
      type: "transmission",
      priority: 10,
      host: "env.local",
      port: 9091,
      health: { status: "unknown", details: {}, error: null, checked_at: null },
    }),
  ];
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { body: { data: summaries } },
      [`GET /api/v1/downloads/clients/${CLIENT_ID}`]: { body: { data: clientView() } },
      [`POST /api/v1/downloads/clients/${CLIENT_ID}/test`]: {
        body: { data: { status: "healthy", details: { version: "4.6.0" }, error: null, checked_at: null } },
      },
      "POST /api/v1/downloads/clients/refresh": { status: 202, body: { message: "Health check refresh initiated" } },
      [`PATCH /api/v1/downloads/clients/${CLIENT_ID}`]: (call: Call) => ({
        body: { data: clientView({ ...(call.body as Record<string, unknown>) }) },
      }),
      "POST /api/v1/downloads/clients": (call: Call) => ({
        status: 201,
        body: { data: clientView({ id: "new-id", ...(call.body as Record<string, unknown>) }) },
      }),
      [`DELETE /api/v1/downloads/clients/${CLIENT_ID}`]: { status: 204 },
    }),
  );

  renderApp("/admin/clients");
  expect(await screen.findByRole("heading", { name: "Download Clients" })).toBeInTheDocument();
  expect(await screen.findByText("qbit-main")).toBeInTheDocument();
  expect(screen.getByText("env-client")).toBeInTheDocument();
  expect(document.getElementById(`edit-download-client-${RUNTIME_CLIENT_ID}`)).toBeDisabled();
  expect(document.getElementById(`delete-download-client-${RUNTIME_CLIENT_ID}`)).toBeDisabled();
  expect(document.getElementById(`toggle-download-client-${RUNTIME_CLIENT_ID}`)).toBeDisabled();

  fireEvent.click(document.getElementById(`test-download-client-${CLIENT_ID}`)!);
  expect(await screen.findByText("Connection successful! Version: 4.6.0")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}/test`),
  ).toBe(true);

  fireEvent.click(document.getElementById("refresh-download-clients")!);
  expect(await screen.findByText("Health check refresh initiated")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients/refresh")).toBe(true);

  fireEvent.click(document.getElementById(`toggle-download-client-${CLIENT_ID}`)!);
  expect(await screen.findByText("Download client disabled")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "PATCH" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}`)?.body,
  ).toEqual({ enabled: false });

  // Edit loads the full client view and saves changes.
  fireEvent.click(document.getElementById(`edit-download-client-${CLIENT_ID}`)!);
  await waitFor(() =>
    expect(screen.getByLabelText("Name")).toHaveValue("qbit-main"),
  );
  const editDialog = screen.getByRole("dialog");
  fireEvent.change(within(editDialog).getByLabelText("Name"), { target: { value: "qbit-renamed" } });
  fireEvent.change(within(editDialog).getByLabelText("Priority"), { target: { value: "2" } });
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Download client saved successfully")).toBeInTheDocument();
  const updateBody = calls.filter((c) => c.method === "PATCH" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}`).at(-1)?.body;
  expect(updateBody).toMatchObject({
    name: "qbit-renamed",
    type: "qbittorrent",
    priority: 2,
    host: "qbit.local",
    port: 8080,
    enabled: true,
  });

  // Create a Transmission client with type-specific default port.
  fireEvent.click(document.getElementById("new-download-client")!);
  let dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "new-transmission" } });
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "transmission" } });
  await waitFor(() => expect(within(dialog).getByLabelText("Port")).toHaveValue(9091));
  fireEvent.change(within(dialog).getByLabelText("Host"), { target: { value: "nas.local" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Client" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients")).toBe(true),
  );
  const createBody = calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients")?.body;
  expect(createBody).toMatchObject({
    name: "new-transmission",
    type: "transmission",
    host: "nas.local",
    port: 9091,
    enabled: true,
    priority: 1,
  });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  // Delete confirmation warns how many downloads are still waiting.
  fireEvent.click(document.getElementById(`delete-download-client-${CLIENT_ID}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Delete 'qbit-main'?")).toBeInTheDocument();
  expect(
    within(dialog).getByText("No downloads are waiting on this client."),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete client" }));
  expect(await screen.findByText("Download client deleted successfully")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}`)).toBe(true);
});

test("admin_clients_delete_modal_reports_pending_downloads", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": {
        body: { data: [clientSummary({ pending_download_count: 3 })] },
      },
    }),
  );
  renderApp("/admin/clients");
  await screen.findByText("qbit-main");
  fireEvent.click(document.getElementById(`delete-download-client-${CLIENT_ID}`)!);
  const dialog = await screen.findByRole("dialog");
  expect(
    within(dialog).getByText(/3 downloads are still waiting on this client\./),
  ).toBeInTheDocument();
});

test("admin_clients_type_fields_validation_empty_and_error_states", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { body: { data: [] } },
    }),
  );
  renderApp("/admin/clients");
  expect(
    await screen.findByText("No download clients configured yet. Add qBittorrent or Transmission to get started."),
  ).toBeInTheDocument();

  fireEvent.click(document.getElementById("new-download-client")!);
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "blackhole" } });
  expect(within(dialog).getByLabelText("Watch Folder")).toBeInTheDocument();
  expect(within(dialog).getByLabelText("Completed Folder")).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "debrid" } });
  expect(within(dialog).getByLabelText("Provider")).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "transmission" } });

  fireEvent.click(within(dialog).getByRole("button", { name: "Add Client" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("name can't be blank");
  cleanup();

  vi.unstubAllGlobals();
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { status: 500, body: {} },
    }),
  );
  renderApp("/admin/clients");
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to load download clients");
  expect(calls.some((c) => c.method === "GET" && c.path === "/api/v1/downloads/clients")).toBe(true);
});

test("admin_clients_shows_server_validation_error", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { body: { data: [] } },
      "POST /api/v1/downloads/clients": {
        status: 422,
        body: { error: { code: "invalid", message: "name has already been taken" } },
      },
    }),
  );
  renderApp("/admin/clients");
  await screen.findByText(/No download clients configured yet/);
  fireEvent.click(document.getElementById("new-download-client")!);
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "dup" } });
  fireEvent.change(within(dialog).getByLabelText("Host"), { target: { value: "qbit.local" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Client" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("name has already been taken");
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients")).toBe(true);
});

function mapping(over: Record<string, unknown> = {}) {
  return {
    id: MAPPING_ID,
    remote_prefix: "/downloads",
    local_prefix: "/data",
    runtime: false,
    updated_by_id: null,
    inserted_at: "2026-12-16T10:00:00Z",
    updated_at: "2026-12-16T10:00:00Z",
    ...over,
  };
}

test("admin_path_mappings_lists_suggests_creates_edits_and_deletes", async () => {
  const dbMapping = mapping();
  const runtimeMapping = mapping({
    id: RUNTIME_MAPPING_ID,
    remote_prefix: "/seedbox",
    local_prefix: "/mnt/seedbox",
    runtime: true,
    inserted_at: null,
    updated_at: null,
  });
  const created = mapping({ id: "new-mapping", remote_prefix: "/seedbox/complete", local_prefix: "/data/complete" });
  const updated = mapping({ local_prefix: "/data/new" });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/path-mappings": { body: { data: [runtimeMapping, dbMapping] } },
      "GET /api/v1/downloads/path-mappings/suggestions": { body: { data: ["/seedbox/complete"] } },
      "POST /api/v1/downloads/path-mappings": { status: 201, body: { data: created } },
      [`PATCH /api/v1/downloads/path-mappings/${MAPPING_ID}`]: { body: { data: updated } },
      [`DELETE /api/v1/downloads/path-mappings/${MAPPING_ID}`]: { status: 204 },
    }),
  );

  renderApp("/admin/path-mappings");
  expect(await screen.findByRole("heading", { name: "Path Mappings" })).toBeInTheDocument();
  expect(await screen.findByText("/downloads")).toBeInTheDocument();
  expect(screen.getByText("/data")).toBeInTheDocument();
  expect(document.getElementById(`edit-path-mapping-${RUNTIME_MAPPING_ID}`)).toBeDisabled();
  expect(document.getElementById(`delete-path-mapping-${RUNTIME_MAPPING_ID}`)).toBeDisabled();

  // Add mapping loads suggestions from failed downloads.
  fireEvent.click(document.getElementById("new-path-mapping")!);
  let dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(document.querySelector('#remote-prefix-suggestions option[value="/seedbox/complete"]')).toBeTruthy(),
  );
  fireEvent.change(within(dialog).getByLabelText("Remote prefix"), { target: { value: "/seedbox/complete" } });
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), { target: { value: "/data/complete" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Mapping" }));
  expect(await screen.findByText("Path mapping saved")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/path-mappings")?.body).toEqual({
    remote_prefix: "/seedbox/complete",
    local_prefix: "/data/complete",
  });

  // Edit mapping.
  fireEvent.click(document.getElementById(`edit-path-mapping-${MAPPING_ID}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByLabelText("Remote prefix")).toHaveValue("/downloads");
  expect(within(dialog).getByLabelText("Local prefix")).toHaveValue("/data");
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), { target: { value: "/data/new" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "PATCH" && c.path === `/api/v1/downloads/path-mappings/${MAPPING_ID}`)?.body,
    ).toEqual({ remote_prefix: "/downloads", local_prefix: "/data/new" }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  // Delete mapping confirmation.
  fireEvent.click(document.getElementById(`delete-path-mapping-${MAPPING_ID}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Are you sure you want to delete this path mapping?")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Path mapping deleted")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/path-mappings/${MAPPING_ID}`),
  ).toBe(true);
});

test("admin_path_mappings_empty_error_and_validation", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/path-mappings": { body: { data: [] } },
    }),
  );
  renderApp("/admin/path-mappings");
  expect(await screen.findByText(/PATH_MAPPING_N_REMOTE/)).toBeInTheDocument();
  cleanup();

  vi.unstubAllGlobals();
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/path-mappings": { status: 500, body: {} },
    }),
  );
  renderApp("/admin/path-mappings");
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to load path mappings");
  cleanup();

  vi.unstubAllGlobals();
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/path-mappings": { body: { data: [] } },
      "GET /api/v1/downloads/path-mappings/suggestions": { body: { data: [] } },
      "POST /api/v1/downloads/path-mappings": {
        status: 409,
        body: { error: { code: "conflict", message: "remote_prefix has already been taken" } },
      },
    }),
  );
  renderApp("/admin/path-mappings");
  await screen.findByText(/No path mappings configured yet/);
  fireEvent.click(document.getElementById("new-path-mapping")!);
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Remote prefix"), { target: { value: "/existing/path" } });
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), { target: { value: "/local/path" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Mapping" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("remote_prefix has already been taken");
});

function blacklistRow(over: Record<string, unknown> = {}) {
  return {
    id: BLACKLIST_ID,
    indexer: "tracker",
    guid: "https://tracker.example/download?passkey=secret&id=1",
    title: "Dune.2024.1080p",
    failure_reason: "no_peers",
    expires_at: "2027-01-01T00:00:00Z",
    inserted_at: "2026-12-16T10:00:00Z",
    info_hash: null,
    fallback_guid: null,
    ...over,
  };
}

test("admin_release_blacklist_filters_adds_blocks_removes_and_cleans_up", async () => {
  const row1 = blacklistRow();
  const row2 = blacklistRow({
    id: BLACKLIST_ID_2,
    title: "Rejected.Release",
    indexer: "other",
    guid: "guid-2",
    failure_reason: "rejected_by_user",
    expires_at: null,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/release-blacklist": (call: Call) => {
        if (call.path.includes("failure_reason=no_peers")) {
          return { body: { data: [row1], total: 1, failure_reasons: ["no_peers", "rejected_by_user"] } };
        }
        return { body: { data: [row1, row2], total: 2, failure_reasons: ["no_peers", "rejected_by_user"] } };
      },
      "POST /api/v1/downloads/release-blacklist": {
        status: 201,
        body: { data: blacklistRow({ id: "new-blacklist", title: "Manual.Release" }) },
      },
      [`POST /api/v1/downloads/release-blacklist/${BLACKLIST_ID}/block-forever`]: {
        body: { data: { ...row1, expires_at: null } },
      },
      [`DELETE /api/v1/downloads/release-blacklist/${BLACKLIST_ID_2}`]: { status: 204 },
      "POST /api/v1/downloads/release-blacklist/cleanup": { body: { deleted: 3 } },
    }),
  );

  renderApp("/admin/release-blacklist");
  expect(await screen.findByRole("heading", { name: "Release Blacklist" })).toBeInTheDocument();
  expect(await screen.findByText("Dune.2024.1080p")).toBeInTheDocument();
  expect(screen.getByText("Rejected.Release")).toBeInTheDocument();
  const row1El = document.getElementById(`blacklist-row-${BLACKLIST_ID}`)!;
  const row2El = document.getElementById(`blacklist-row-${BLACKLIST_ID_2}`)!;
  expect(within(row1El).getByText("no peers")).toBeInTheDocument();
  expect(within(row2El).getByText("Rejected by user")).toBeInTheDocument();
  expect(within(row2El).getByText("forever")).toBeInTheDocument();
  expect(screen.queryByText(/passkey=secret/)).not.toBeInTheDocument();
  expect(screen.getByText(/passkey=REDACTED/)).toBeInTheDocument();
  expect(document.getElementById(`block-forever-${BLACKLIST_ID_2}`)).toBeNull();
  expect(document.getElementById(`block-forever-${BLACKLIST_ID}`)).toBeInTheDocument();

  // Filter refetches with failure_reason and can be cleared.
  fireEvent.change(screen.getByLabelText("Failure reason"), { target: { value: "no_peers" } });
  await waitFor(() =>
    expect(calls.some((c) => c.path.includes("/api/v1/downloads/release-blacklist?failure_reason=no_peers"))).toBe(true),
  );
  expect(await screen.findByText(/Showing 1 of 1 row/)).toBeInTheDocument();
  fireEvent.click(document.getElementById("clear-filter-btn")!);
  expect(await screen.findByText(/Showing 2 of 2 rows/)).toBeInTheDocument();

  // Add/block a release manually.
  fireEvent.click(document.getElementById("new-blacklist-entry")!);
  let dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Title"), { target: { value: "Manual.Release" } });
  fireEvent.change(within(dialog).getByLabelText("Indexer"), { target: { value: "manual" } });
  fireEvent.change(within(dialog).getByLabelText("GUID"), { target: { value: "manual-guid" } });
  fireEvent.change(within(dialog).getByLabelText("TTL (days)"), { target: { value: "7" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Block release" }));
  expect(await screen.findByText("Release added to blacklist")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/release-blacklist")?.body).toEqual({
    title: "Manual.Release",
    indexer: "manual",
    guid: "manual-guid",
    failure_reason: "rejected_by_user",
    ttl_days: 7,
  });

  // Block forever.
  fireEvent.click(document.getElementById(`block-forever-${BLACKLIST_ID}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Block this release forever?")).toBeInTheDocument();
  fireEvent.click(document.getElementById("block-forever-submit")!);
  expect(await screen.findByText("Release will be blocked forever.")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "POST" && c.path === `/api/v1/downloads/release-blacklist/${BLACKLIST_ID}/block-forever`),
  ).toBe(true);

  // Remove/unblock.
  fireEvent.click(document.getElementById(`remove-${BLACKLIST_ID_2}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Remove this release from the blacklist?")).toBeInTheDocument();
  fireEvent.click(document.getElementById("remove-blacklist-submit")!);
  expect(await screen.findByText("Release removed from blacklist.")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/release-blacklist/${BLACKLIST_ID_2}`),
  ).toBe(true);

  // Cleanup expired.
  fireEvent.click(document.getElementById("cleanup-blacklist")!);
  expect(await screen.findByText("Removed 3 expired blacklist rows")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/release-blacklist/cleanup")).toBe(true);
});

test("admin_release_blacklist_pagination_empty_and_error_states", async () => {
  const paged = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/release-blacklist": (call: Call) => {
        const offset = Number(new URLSearchParams(call.path.split("?")[1] ?? "").get("offset") ?? 0);
        return {
          body: {
            data: Array.from({ length: offset === 0 ? 25 : 5 }, (_, idx) =>
              blacklistRow({
                id: `00000000-0000-4000-8000-000000000${String(offset + idx).padStart(3, "0")}`,
                title: `Release ${offset + idx}`,
              }),
            ),
            total: 30,
            failure_reasons: ["no_peers"],
          },
        };
      },
    }),
  );
  renderApp("/admin/release-blacklist");
  expect(await screen.findByText("Page 1 of 2")).toBeInTheDocument();
  expect(document.getElementById("prev-page-btn")).toBeDisabled();
  fireEvent.click(document.getElementById("next-page-btn")!);
  expect(await screen.findByText("Page 2 of 2")).toBeInTheDocument();
  expect(document.getElementById("prev-page-btn")).not.toBeDisabled();
  expect(paged.some((c) => c.path.includes("offset=25"))).toBe(true);
  cleanup();

  vi.unstubAllGlobals();
  stubApi(baseRoutes({ "GET /api/v1/downloads/release-blacklist": { body: { data: [], total: 0, failure_reasons: [] } } }));
  renderApp("/admin/release-blacklist");
  expect(await screen.findByText("No releases are currently blacklisted.")).toBeInTheDocument();
  cleanup();

  vi.unstubAllGlobals();
  stubApi(baseRoutes({ "GET /api/v1/downloads/release-blacklist": { status: 500, body: {} } }));
  renderApp("/admin/release-blacklist");
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to load release blacklist");
});
