import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";
import { downloadsKeys, downloadsListQuery } from "./api";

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
    "GET /api/v1/downloads/unmatched": { body: unmatchedScan() },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

function unmatchedScan(over: Record<string, unknown> = {}) {
  return { torrents: [], failed_clients: [], scanned_at: "2026-12-16T10:00:00Z", ...over };
}

function torrent(over: Record<string, unknown> = {}) {
  return {
    id: "torrent-1",
    client: "qbit",
    title: "Lantern.Harbor.2019.1080p.WEB",
    parsed_title: "Lantern Harbor",
    status: "seeding",
    progress: 100,
    size: 1024,
    download_speed: 0,
    eta: null,
    ratio: 1,
    excluded_by_policy: false,
    suggestions: [],
    ...over,
  };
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
    stall_deadline_at: null,
    auto_reject_capped: false,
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
      [`POST /api/v1/downloads/${D2}/resume`]: {
        body: { data: { ...paused, status: "downloading" } },
      },
      [`POST /api/v1/downloads/${D1}/remove`]: {
        status: 202,
        body: { data: { ...active, removal_requested_at: "2026-12-16T10:10:00Z" } },
      },
      "POST /api/v1/downloads/clear-completed": { body: { cleared: 1, failed: 0 } },
    }),
  );

  renderApp("/downloads");

  expect(await screen.findByRole("heading", { name: "Downloads" })).toBeInTheDocument();
  expect(await screen.findByText("Dune.2024.1080p.BluRay")).toBeInTheDocument();
  expect(document.title).toBe("Downloads · Mydia");
  expect(screen.getByText("Andor.S01E01.1080p")).toBeInTheDocument();
  expect(screen.queryByText("Arrival.2016.1080p")).not.toBeInTheDocument();
  expect(document.getElementById("downloads-stats")).toHaveTextContent("Active");
  expect(screen.getByText("50.0%")).toBeInTheDocument();
  await waitFor(() =>
    expect(calls.some((c) => c.method === "GET" && c.path.startsWith("/api/v1/downloads/"))).toBe(
      true,
    ),
  );
  expect(
    calls.find((c) => c.method === "GET" && c.path.startsWith("/api/v1/downloads/"))?.path,
  ).toBe("/api/v1/downloads/?filter=current");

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
  expect(await screen.findByText("Andor.S01E01.1080p")).toBeInTheDocument();

  // Pause and resume actions.
  const d1Row = document.getElementById(`download-${D1}`)!;
  fireEvent.click(within(d1Row).getByRole("button", { name: "Pause download" }));
  expect(await screen.findByText("Download paused")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D1}/pause`),
  ).toBeTruthy();

  const d2Row = document.getElementById(`download-${D2}`)!;
  fireEvent.click(within(d2Row).getByRole("button", { name: "Resume download" }));
  expect(await screen.findByText("Download resumed")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D2}/resume`),
  ).toBeTruthy();

  // Cancel opens confirmation and sends kind + delete_files.
  fireEvent.click(within(d1Row).getByRole("button", { name: "Cancel download" }));
  const removeDialog = await screen.findByRole("dialog");
  expect(
    within(removeDialog).getByText(/Cancel Dune\.2024\.1080p\.BluRay and remove it/),
  ).toBeInTheDocument();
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
  expect(
    within(clearDialog).getByText(/This removes 1 completed download from its/),
  ).toBeInTheDocument();
  fireEvent.click(document.getElementById("clear-completed-delete-files")!);
  fireEvent.click(within(clearDialog).getByRole("button", { name: "Clear and Delete Files" }));
  expect(
    await screen.findByText(
      "Removed 1 completed download from its client and deleted its files from disk",
    ),
  ).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/clear-completed")?.body,
  ).toEqual({
    delete_files: true,
  });
});

test("imported_downloads_show_filter_and_pause_seeding", async () => {
  const imported = { imported_at: "2026-12-15T12:00:00Z", progress: 100 };
  const seeding = download({
    ...imported,
    title: "Seeding.2024",
    status: "seeding",
    imported_seeding: { paused: false, can_pause: true },
  });
  // rTorrent reports a stopped torrent as completed.
  const paused = download({
    ...imported,
    id: D2,
    title: "Paused.2024",
    status: "completed",
    imported_seeding: { paused: true, can_pause: true },
  });
  const guarded = download({
    ...imported,
    id: D3,
    title: "Guarded.2024",
    status: "seeding",
    imported_seeding: { paused: false, can_pause: false },
  });
  const gone = download({
    ...imported,
    id: "44444444-4444-4444-8444-444444444444",
    title: "Gone.2024",
    status: "imported",
    in_client: false,
    imported_seeding: null,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [seeding, paused, guarded, gone] } },
      [`POST /api/v1/downloads/${D1}/pause`]: { body: { data: seeding } },
      [`POST /api/v1/downloads/${D2}/resume`]: { body: { data: paused } },
    }),
  );
  renderApp("/downloads?view=imported");

  expect(await screen.findByText("Guarded.2024")).toBeInTheDocument();
  const row = (id: string) => document.getElementById(`download-${id}`)!;
  expect(document.getElementById(`download-status-${D1}`)).toHaveTextContent("Seeding");
  expect(document.getElementById(`download-status-${D2}`)).toHaveTextContent("Paused");
  // Gone from its client, so not listed.
  expect(screen.queryByText("Gone.2024")).not.toBeInTheDocument();
  // Pausing this one would have Remove After Import delete it.
  expect(within(row(D3)).queryByRole("button", { name: "Pause seeding" })).toBeNull();

  fireEvent.click(within(row(D1)).getByRole("button", { name: "Pause seeding" }));
  expect(await screen.findByText("Seeding paused")).toBeInTheDocument();
  fireEvent.click(within(row(D2)).getByRole("button", { name: "Resume seeding" }));
  expect(await screen.findByText("Seeding resumed")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "POST").map((c) => c.path)).toEqual([
    `/api/v1/downloads/${D1}/pause`,
    `/api/v1/downloads/${D2}/resume`,
  ]);

  fireEvent.click(document.getElementById("downloads-status-seeding")!);
  await waitFor(() => expect(screen.queryByText("Paused.2024")).not.toBeInTheDocument());
  expect(screen.queryByText("Gone.2024")).not.toBeInTheDocument();
  expect(screen.getByText("Seeding.2024")).toBeInTheDocument();
  expect(screen.getByText("Guarded.2024")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-status-paused")!);
  expect(await screen.findByText("Paused.2024")).toBeInTheDocument();
  expect(screen.queryByText("Seeding.2024")).not.toBeInTheDocument();
});

test("history_tab_lists_past_imports_by_day_searches_and_removes_one", async () => {
  const now = new Date();
  const ago = (days: number) => new Date(now.getTime() - days * 86_400_000).toISOString();
  const seeding = download({
    title: "Seeding.2024",
    media_title: "Glass Harbor",
    library_item_id: "item-1",
    status: "seeding",
    imported_at: now.toISOString(),
    imported_seeding: { paused: false, can_pause: true },
    client_config_state: "present",
  });
  const finished = download({
    id: D2,
    title: "Finished.2024",
    status: "imported",
    in_client: false,
    imported_at: ago(1),
    client_config_state: "present",
  });
  const silent = download({
    id: D3,
    title: "Silent.2024",
    status: "imported",
    in_client: null,
    imported_at: ago(400),
    client_config_state: "present",
  });
  const page = (data: unknown[], has_more: boolean) => ({
    body: { data, has_more, clients: ["qbit", "sab"] },
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [seeding] } },
      "GET /api/v1/downloads/history": [
        page([seeding, finished], true),
        page([silent], false),
        page([finished], false),
      ],
      [`DELETE /api/v1/downloads/${D2}`]: { status: 204 },
    }),
  );
  renderApp("/downloads?tab=history");

  expect(await screen.findByText("Finished.2024")).toBeInTheDocument();
  expect(screen.getByText("Today")).toBeInTheDocument();
  expect(screen.getByText("Yesterday")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Glass Harbor" })).toBeInTheDocument();
  const state = (id: string) => document.getElementById(`history-status-${id}`);
  expect(state(D1)).toHaveTextContent("Seeding");
  expect(state(D2)).toHaveTextContent("Finished");
  // The queue's figures say nothing about past imports.
  expect(document.getElementById("downloads-stats")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Load more" }));
  expect(await screen.findByText("Silent.2024")).toBeInTheDocument();
  expect(calls.map((c) => c.path)).toContain("/api/v1/downloads/history?offset=2");
  // Nobody knows where this one is, so it can neither be shown nor removed.
  expect(state(D3)).toHaveTextContent("Imported");
  expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
  expect(document.getElementById(`history-show-${D1}`)).not.toBeNull();
  expect(document.getElementById(`history-remove-${D1}`)).toBeNull();
  expect(document.getElementById(`history-show-${D2}`)).toBeNull();
  expect(document.getElementById(`history-remove-${D3}`)).toBeNull();

  fireEvent.change(screen.getByLabelText("Search downloads"), { target: { value: "finished" } });
  await waitFor(() =>
    expect(calls.map((c) => c.path)).toContain(
      "/api/v1/downloads/history?offset=0&search=finished",
    ),
  );
  await waitFor(() => expect(screen.queryByText("Silent.2024")).not.toBeInTheDocument());

  fireEvent.click(document.getElementById(`history-remove-${D2}`)!);
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("Download removed from history")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(true);
});

test("downloads_page_counts_imported_downloads_still_in_their_client", async () => {
  const imported = { imported_at: "2026-12-15T12:00:00Z", progress: 100, size: 2 * 1024 ** 3 };
  const seeding = download({
    ...imported,
    title: "Seeding.2024",
    status: "seeding",
    imported_seeding: { paused: false, can_pause: true },
  });
  const usenet = download({ ...imported, id: D2, title: "Usenet.2024", status: "completed" });
  const gone = download({
    ...imported,
    id: D3,
    title: "Gone.2024",
    status: "imported",
    in_client: false,
  });
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [seeding, usenet, gone] } } }));
  renderApp("/downloads");

  // Shown with an empty queue too, where nothing else hints at them.
  const badge = await screen.findByTitle("2 imported downloads are still in their client");
  expect(badge).toHaveTextContent(/^2$/);
  fireEvent.click(badge);
  expect(await screen.findByText("Seeding.2024")).toBeInTheDocument();
  expect(screen.getByText("Usenet.2024")).toBeInTheDocument();
  expect(screen.queryByText("Gone.2024")).not.toBeInTheDocument();
});

test("the_downloads_list_keeps_polling_while_imported_torrents_are_in_their_client", () => {
  const interval = (rows: ReturnType<typeof download>[]) => {
    const { refetchInterval } = downloadsListQuery("current");
    return (refetchInterval as unknown as (query: unknown) => number | false)({
      state: { data: rows },
    });
  };
  const imported = { status: "paused", imported_at: "2026-12-15T12:00:00Z" };
  const inClient = (paused: boolean) =>
    download({ ...imported, imported_seeding: { paused, can_pause: true } });
  expect(interval([inClient(true)])).toBe(15_000);
  expect(interval([inClient(false)])).toBe(15_000);
  expect(interval([download({ ...imported, imported_seeding: null })])).toBe(false);
  expect(interval([inClient(false), download()])).toBe(3000);
  // A client that did not answer may answer again; one that is gone will not.
  const unknown = { ...imported, status: "unknown", in_client: null };
  expect(interval([download({ ...unknown, client_config_state: "present" })])).toBe(15_000);
  expect(interval([download({ ...unknown, client_config_state: "removed" })])).toBe(false);
});

test("imported_view_names_the_clients_that_did_not_answer", async () => {
  const silent = download({
    title: "Unknown.2024",
    status: "unknown",
    imported_at: "2026-12-15T12:00:00Z",
    download_client: "qbit",
    in_client: null,
    client_config_state: "present",
  });
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [silent] } } }));
  renderApp("/downloads?view=imported");
  expect(
    await screen.findByText("Could not read qbit. This list may be incomplete."),
  ).toBeInTheDocument();
  expect(screen.queryByText("Unknown.2024")).not.toBeInTheDocument();
});

test("downloads_page_shows_import_problems_and_detail", async () => {
  const importRetrying = download({
    title: "Severance.S02E01.1080p",
    status: "seeding",
    progress: 100,
    import_failed_at: "2026-12-16T09:00:00Z",
    import_last_error: "Permission denied",
    import_failure_reason: "path_mapping_mismatch",
    import_reported_path: "/downloads/complete/severance.mkv",
    import_retry_count: 2,
    import_next_retry_at: "2099-12-16T12:00:00Z",
    path_mapping_suggestion: { remote_prefix: "/downloads", local_prefix: "/data" },
    media_title: "Severance",
    media_type: "tv_show",
    library_item_id: "00000000-0000-4000-8000-0000000000a1",
    episode_id: "00000000-0000-4000-8000-0000000000e1",
    episode_season: 2,
    episode_number: 1,
    episode_title: "Hello, Ms. Cobel",
  });

  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [importRetrying] } } }));

  renderApp("/downloads");
  const row = await waitFor(() => {
    const el = document.getElementById(`download-${D1}`);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  // The library title links to the item; the release title sits under it; the episode is spelled out.
  expect(within(row).getByRole("link", { name: "Severance" })).toHaveAttribute(
    "href",
    "/media/00000000-0000-4000-8000-0000000000a1",
  );
  expect(within(row).getByText("S02E01 - Hello, Ms. Cobel")).toBeInTheDocument();
  expect(within(row).getByText("Severance.S02E01.1080p")).toBeInTheDocument();
  expect(within(row).getByText(/Import retrying: Permission denied/)).toBeInTheDocument();
  expect(within(row).getByText(/Attempt #2/)).toBeInTheDocument();
  expect(within(row).getByText(/Next retry:/)).toBeInTheDocument();
  expect(within(row).getByTitle("Import retrying")).toHaveClass("status-warning");

  // Detail modal shows metadata and path mapping guidance.
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));
  const detail = await screen.findByRole("dialog");
  expect(within(detail).getByText("1080p")).toBeInTheDocument();
  expect(within(detail).getByText("/downloads/complete/severance.mkv")).toBeInTheDocument();
  expect(
    within(detail).getByRole("button", { name: "Apply mapping /downloads to /data and retry" }),
  ).toHaveAttribute("id", `drawer-apply-mapping-${D1}`);
  fireEvent.click(within(detail).getByRole("button", { name: "Close" }));
});

test("downloads_detail_drawer_shows_quality_placement_and_the_client_link", async () => {
  const imported = download({
    id: D3,
    title: "The.Glass.Harbor.2019.2160p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    media_title: "The Glass Harbor",
    metadata: {
      quality: {
        resolution: "2160p",
        source: "BluRay",
        codec: "x265",
        hdr_format: "hdr10",
        dolby_vision: true,
        proper: true,
      },
      import_placement: { method: "copy", reason: "link_refused" },
    },
  });
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [imported] } },
      "GET /api/v1/downloads/clients": {
        body: { data: [clientSummary({ name: "qbit", web_ui_url: "http://qbit.local:8080/" })] },
      },
    }),
  );
  renderApp("/downloads?view=imported");
  const quality = "2160p BluRay x265 Dolby Vision PROPER";
  const row = (await screen.findByText(quality)).closest("li") as HTMLElement;
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));

  const drawer = within(await screen.findByRole("dialog", { name: "The Glass Harbor" }));
  expect(drawer.getByText(quality)).toBeInTheDocument();
  expect(drawer.getByText("Copied instead of hardlinked")).toBeInTheDocument();
  expect(drawer.getByText(/on the same disk but reached/)).toBeInTheDocument();
  expect(await drawer.findByRole("link", { name: "Open in qbit" })).toHaveAttribute(
    "href",
    "http://qbit.local:8080/",
  );
  expect(drawer.getByRole("button", { name: "Clear completed download" })).toBeInTheDocument();
  expect(drawer.queryByRole("progressbar")).toBeNull();
  fireEvent.keyDown(window, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

test("downloads_path_mapping_issue_applies_the_suggestion_and_retries", async () => {
  const mismatch = download({
    id: D1,
    title: "Severance.S02E10.1080p",
    status: "seeding",
    import_failed_at: "2026-12-16T09:00:00Z",
    import_last_error:
      "Mydia can't access the download path: /downloads/complete/Severance.S02E10.",
    import_failure_reason: "path_mapping_mismatch",
    path_mapping_suggestion: {
      remote_prefix: "/downloads/complete",
      local_prefix: "/data/torrents/complete",
    },
    path_mapping_affected_count: 2,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [mismatch] } },
      "POST /api/v1/downloads/path-mappings/apply": {
        body: {
          data: mapping({
            id: MAPPING_ID,
            remote_prefix: "/downloads/complete",
            local_prefix: "/data/torrents/complete",
          }),
          retried: 2,
        },
      },
    }),
  );
  renderApp("/downloads?tab=issues");
  const apply = await waitFor(() => {
    const el = document.getElementById(`apply-mapping-${D1}`);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  // With a stored suggestion the issue row offers Apply mapping & retry, not plain Retry import.
  expect(apply).toHaveTextContent("Apply mapping & retry");
  expect(apply).toHaveAttribute(
    "aria-label",
    "Apply mapping /downloads/complete to /data/torrents/complete and retry",
  );
  expect(document.getElementById(`retry-import-${D1}`)).toBeNull();

  // The detail drawer shows the suggested prefixes, affected count and the same action.
  fireEvent.click(document.getElementById(`issue-open-${D1}`)!);
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Retries 2 downloads")).toBeInTheDocument();
  const drawerApply = within(dialog).getByRole("button", {
    name: "Apply mapping /downloads/complete to /data/torrents/complete and retry",
  });
  fireEvent.click(drawerApply);
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/downloads/path-mappings/apply")?.body).toEqual({
      remote_prefix: "/downloads/complete",
      local_prefix: "/data/torrents/complete",
    }),
  );
  expect(
    await screen.findByText("Mapping added. Retrying 2 affected downloads."),
  ).toBeInTheDocument();
});

test("downloads_path_mapping_issue_reports_duplicate_forbidden_and_validation_errors", async () => {
  const mismatch = download({
    id: D1,
    status: "seeding",
    import_failed_at: "2026-12-16T09:00:00Z",
    import_failure_reason: "path_mapping_mismatch",
    path_mapping_suggestion: {
      remote_prefix: "/downloads/complete",
      local_prefix: "/data/torrents/complete",
    },
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [mismatch] } },
      "POST /api/v1/downloads/path-mappings/apply": [
        {
          status: 409,
          body: { error: { code: "conflict", message: "remote_prefix has already been taken" } },
        },
        {
          status: 403,
          body: {
            error: "Forbidden",
            message: "You do not have permission to access this resource",
          },
        },
        {
          status: 422,
          body: { error: { code: "invalid", message: "remote_prefix can't be blank" } },
        },
      ],
    }),
  );
  renderApp("/downloads?tab=issues");
  await waitFor(() => expect(document.getElementById(`apply-mapping-${D1}`)).not.toBeNull());
  const apply = () => fireEvent.click(document.getElementById(`apply-mapping-${D1}`)!);

  apply();
  expect(
    await screen.findByText(
      "A mapping for this path already exists. Edit it on the Path Mappings page.",
    ),
  ).toBeInTheDocument();
  apply();
  expect(
    await screen.findByText("Admin access required to add a path mapping"),
  ).toBeInTheDocument();
  apply();
  expect(
    await screen.findByText("Couldn't add the mapping: remote_prefix can't be blank"),
  ).toBeInTheDocument();
  expect(calls.filter((c) => c.path === "/api/v1/downloads/path-mappings/apply")).toHaveLength(3);
});

test("downloads_page_rejects_a_stalled_release", async () => {
  const stalled = download({
    stalled_since: "2026-12-16T09:00:00Z",
    last_progress_at: "2026-12-16T08:00:00Z",
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [stalled] } },
      [`POST /api/v1/downloads/${D1}/reject`]: { body: { data: stalled } },
    }),
  );
  renderApp("/downloads");
  fireEvent.click(await screen.findByRole("button", { name: "Remove and find another" }));
  const rejectDialog = await screen.findByRole("dialog");
  fireEvent.click(within(rejectDialog).getByRole("button", { name: "Reject release" }));
  expect(
    await screen.findByText("Release blacklisted. Mydia is removing it and will search again."),
  ).toBeInTheDocument();
  expect(calls.find((c) => c.path === `/api/v1/downloads/${D1}/reject`)?.body).toEqual({});
});

test("downloads_stall_row_counts_down_and_can_wait_longer", async () => {
  const minute = 60_000;
  const ago = (minutes: number) => new Date(Date.now() - minutes * minute).toISOString();
  const stalled = download({
    stalled_since: ago(30),
    last_progress_at: ago(120.2),
    stall_deadline_at: new Date(Date.now() + 45.2 * minute).toISOString(),
  });
  const capped = download({
    id: D2,
    stalled_since: ago(60.2),
    auto_reject_capped: true,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [stalled, capped] } },
      [`POST /api/v1/downloads/${D1}/keep-waiting`]: { body: { data: stalled } },
    }),
  );
  renderApp("/downloads");
  expect(
    await screen.findByText(
      "No progress for 2h. If nothing changes in the next 45m, Mydia will remove it and search for a different release.",
    ),
  ).toBeInTheDocument();
  expect(document.getElementById(`stall-capped-${D2}`)).toHaveTextContent(
    "No progress for 1h. Mydia has stopped replacing stalled releases for this title. Cancelling will block this release.",
  );
  fireEvent.click(document.getElementById(`stall-keep-waiting-${D1}`)!);
  expect(
    await screen.findByText("Stall timer reset. Mydia will keep waiting on this download."),
  ).toBeInTheDocument();
  expect(calls.some((c) => c.path === `/api/v1/downloads/${D1}/keep-waiting`)).toBe(true);
});

test("downloads_unmatched_tab_lists_every_torrent_without_a_title", async () => {
  const scan = unmatchedScan({
    torrents: [
      torrent({ id: "torrent-2", client: "other", title: "field-notes.iso", status: "moving" }),
      torrent({
        id: "torrent-3",
        title: "archive.iso",
        excluded_by_policy: true,
        parsed_title: null,
      }),
      torrent({
        status: "downloading",
        progress: 42,
        suggestions: [{ media_item_id: REMATCH_MOVIE, title: "Lantern Harbour", confidence: 0.82 }],
      }),
    ],
    failed_clients: ["seedbox"],
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [] } },
      "GET /api/v1/downloads/unmatched": { body: scan },
      "POST /api/v1/downloads/unmatched/rescan": {
        body: { ...scan, torrents: scan.torrents.slice(1), failed_clients: [] },
      },
      "GET /api/v1/library/items": (call: Call) =>
        libraryOf(call, "movie", libraryRow({ title: "Lantern Harbor", year: 2019 })),
      "POST /api/v1/downloads/unmatched/torrent-1/adopt": {
        status: 201,
        body: { data: download() },
      },
    }),
  );
  renderApp("/downloads?tab=unmatched");
  const row = await waitFor(() => {
    const el = document.getElementById("unmatched-torrent-1");
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  expect(row).toHaveTextContent("Downloading");
  expect(row).toHaveTextContent("42.0%");
  expect(row).toHaveTextContent("Parsed: Lantern Harbor");
  // Torrents with a likely title come first, then the rest by name.
  const order = () =>
    [...document.getElementById("unmatched-torrents")!.children].map((child) => child.id);
  expect(order()).toEqual(["unmatched-torrent-1", "unmatched-torrent-3", "unmatched-torrent-2"]);
  expect(document.getElementById("unmatched-torrent-2")).toHaveTextContent("moving");
  expect(document.getElementById("unmatched-torrent-3")).toHaveTextContent(
    "Not adopted by client setting",
  );
  expect(document.getElementById("unmatched-remove-torrent-2")).not.toBeNull();
  expect(document.getElementById("unmatched-remove-torrent-3")).toBeNull();
  expect(
    screen.getByText("Could not read seedbox. This list may be incomplete."),
  ).toBeInTheDocument();
  const main = within(screen.getByRole("main"));
  expect(main.getByRole("link", { name: /^Unmatched\s*3$/ })).toBeInTheDocument();
  // None of them is an issue.
  expect(main.getByRole("link", { name: "Issues" })).toBeInTheDocument();

  // A client without a download of its own can be filtered by.
  fireEvent.change(screen.getByLabelText("Download client"), { target: { value: "other" } });
  await waitFor(() => expect(order()).toEqual(["unmatched-torrent-2"]));
  fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
  await waitFor(() => expect(order()).toHaveLength(3));

  fireEvent.click(document.getElementById("unmatched-rescan")!);
  expect(await screen.findByText("Rescanned download clients")).toBeInTheDocument();
  await waitFor(() => expect(document.getElementById("unmatched-torrent-2")).toBeNull());

  const matched = document.getElementById("unmatched-torrent-1")!;
  fireEvent.click(within(matched).getByRole("button", { name: "Match…" }));
  fireEvent.change(within(matched).getByLabelText("Search library..."), {
    target: { value: "Lantern" },
  });
  fireEvent.click(await within(matched).findByRole("button", { name: /Lantern Harbor(?!u)/ }));
  // Titles a sidebar section keeps out of Movies and TV can be matched too.
  const searches = calls.filter((c) => c.path.startsWith("/api/v1/library/items?"));
  expect(searches.length).toBeGreaterThan(0);
  expect(searches.every((c) => c.path.includes("include_claimed=true"))).toBe(true);
  expect(await screen.findByText("Download matched and import queued")).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/downloads/unmatched/torrent-1/adopt")?.body).toEqual(
    { media_item_id: REMATCH_MOVIE },
  );
});

test("downloads_unmatched_tab_offers_suggestions_and_removal", async () => {
  const waiting = torrent({
    suggestions: [{ media_item_id: REMATCH_MOVIE, title: "Lantern Harbour", confidence: 0.82 }],
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [] } },
      "GET /api/v1/downloads/unmatched": { body: unmatchedScan({ torrents: [waiting] }) },
      "POST /api/v1/downloads/unmatched/torrent-1/adopt": {
        status: 409,
        body: { error: { code: "conflict", message: "already_tracked" } },
      },
      "POST /api/v1/downloads/unmatched/torrent-1/remove": { status: 204 },
    }),
  );
  renderApp("/downloads?tab=unmatched");
  expect(await screen.findByText("Parsed: Lantern Harbor")).toBeInTheDocument();
  // A torrent has no download to retry or dismiss, so it cannot be selected.
  expect(document.getElementById("downloads-select")).toBeNull();

  fireEvent.click(document.getElementById("unmatched-match-torrent-1")!);
  const suggestion = document.getElementById(`adopt-torrent-1-${REMATCH_MOVIE}`)!;
  expect(suggestion).toHaveTextContent("Lantern Harbour82%");
  fireEvent.click(suggestion);
  expect(await screen.findByText("That torrent is already tracked")).toBeInTheDocument();

  fireEvent.click(document.getElementById("unmatched-remove-torrent-1")!);
  const dialog = await screen.findByRole("dialog", { name: "Remove from client" });
  // Nothing of it was imported, so its files are the only copy.
  expect(document.getElementById("remove-confirm-delete-files")).not.toBeChecked();
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("Removed from the download client")).toBeInTheDocument();
  expect(
    calls.find((c) => c.path === "/api/v1/downloads/unmatched/torrent-1/remove")?.body,
  ).toEqual({ delete_files: false });
});

test.each(["tab=external", "tab=issues&kind=needs_matching"])(
  "downloads_old_link_%s_opens_the_unmatched_tab",
  async (query) => {
    stubApi(
      baseRoutes({
        "GET /api/v1/downloads/": { body: { data: [] } },
        "GET /api/v1/downloads/unmatched": { body: unmatchedScan({ torrents: [torrent()] }) },
      }),
    );
    renderApp(`/downloads?${query}`);
    await waitFor(() => expect(document.getElementById("unmatched-torrent-1")).not.toBeNull());
    expect(document.getElementById("downloads-filter-chip-kind")).toBeNull();
  },
);

test("downloads_unmatched_tab_says_when_no_scan_ran_and_when_it_fails", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [] } },
      "GET /api/v1/downloads/unmatched": { body: unmatchedScan({ scanned_at: null }) },
    }),
  );
  renderApp("/downloads?tab=unmatched");
  expect(await screen.findByText("Not checked yet")).toBeInTheDocument();
  cleanup();

  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [] } },
      "GET /api/v1/downloads/unmatched": { status: 500, body: {} },
    }),
  );
  renderApp("/downloads?tab=unmatched");
  expect(await screen.findByText("Failed to load downloads")).toBeInTheDocument();
  expect(screen.queryByText("Nothing unmatched")).toBeNull();
});

const IMPORT_RUNNING =
  "This download is being imported right now. Try again when the import has finished.";
const REMATCH_RUNNING =
  "This download is being moved to its new match right now. Try again when that has finished.";

test("downloads_issue_matches_files_by_hand", async () => {
  const unresolved = download({
    title: "Quiet.Orbit.S01.1080p",
    status: "completed",
    import_failed_at: "2026-12-16T09:00:00Z",
    match_status: "unresolved_files",
    import_last_error: "2 files could not be matched",
  });
  const listing = {
    source: "snapshot",
    target: "tv_show",
    files: [
      {
        path: "/dl/quiet/one.mkv",
        name: "one.mkv",
        size: 2048,
        skip_reason: null,
        probe: { status: "media", detail: "h264" },
        parsed_season: 1,
        parsed_episode: 1,
        missing: false,
      },
      {
        path: "/dl/quiet/extra.mkv",
        name: "extra.mkv",
        size: 1024,
        skip_reason: null,
        probe: null,
        parsed_season: null,
        parsed_episode: null,
        missing: false,
      },
    ],
    episodes: [
      { id: "e1", season_number: 1, episode_number: 1, title: "Launch" },
      { id: "e2", season_number: 1, episode_number: 2, title: null },
    ],
  };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [unresolved] } },
      [`GET /api/v1/downloads/${D1}/match-files`]: [
        { status: 409, body: { error: { code: "conflict", message: "no_listing" } } },
        { body: listing },
      ],
      [`POST /api/v1/downloads/${D1}/match-files`]: [
        { status: 409, body: { error: { code: "conflict", message: "import_running" } } },
        { status: 202, body: { queued: 1 } },
      ],
    }),
  );
  renderApp("/downloads?tab=issues");
  const open = await waitFor(() => {
    const el = document.getElementById(`match-files-${D1}`);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  fireEvent.click(open);
  expect(
    await screen.findByText(
      "Mydia could not read this download's folder and has no recorded listing for it.",
    ),
  ).toBeInTheDocument();

  fireEvent.click(open);
  const dialog = await screen.findByRole("dialog", { name: "Match files" });
  expect(within(dialog).getByText(/recorded when the import failed/)).toBeInTheDocument();
  // The episode the file name spells out is chosen already; the other file is left out.
  expect(within(dialog).getByLabelText("one.mkv")).toHaveValue("e1");
  expect(within(dialog).getByLabelText("extra.mkv")).toHaveValue("");
  fireEvent.click(within(dialog).getByRole("button", { name: "Import selected" }));
  // The choice is kept when an import is running, so it can be sent again.
  expect(await within(dialog).findByText(IMPORT_RUNNING)).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Import selected" }));
  expect(await screen.findByText("Import queued for 1 file")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST" && c.path.endsWith("/match-files"))?.body).toEqual({
    files: [{ path: "/dl/quiet/one.mkv", episode_id: "e1" }],
  });
});

test("downloads_change_match_before_the_import_takes_a_show_or_a_new_title", async () => {
  const running = download({ title: "Quiet.Orbit.S01.1080p" });
  const show = { id: REMATCH_SHOW, title: "Quiet Orbit", year: 2021, category: "tv_show" };
  const found = {
    provider: "tvdb",
    provider_id: "77",
    media_type: "tv_show",
    title: "Quiet Orbit Returns",
    year: 2023,
    ignored: false,
    library_item_id: null,
  };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [running] } },
      "GET /api/v1/library/items": (call: Call) => libraryOf(call, "tv_show", libraryRow(show)),
      "GET /api/v1/metadata/discover": {
        body: {
          results: [found, { ...found, provider_id: "78", library_item_id: REMATCH_SHOW }],
        },
      },
      "POST /api/v1/library/add/tv-show": {
        status: 201,
        body: {
          created: true,
          media_item: { id: REMATCH_MOVIE, title: found.title, type: "tv_show" },
          user_errors: [],
        },
      },
      [`POST /api/v1/downloads/${D1}/match`]: { body: { data: running } },
    }),
  );
  renderApp("/downloads");
  const openDialog = async () => {
    fireEvent.click(
      await waitFor(() => {
        const el = document.getElementById(`row-change-match-${D1}`);
        expect(el).not.toBeNull();
        return el as HTMLElement;
      }),
    );
    return await screen.findByRole("dialog", { name: "Change match" });
  };

  let dialog = await openDialog();
  const pick = await within(dialog).findByRole("button", { name: "Pick episode" });
  expect(pick).toHaveAttribute("title", "Match a single episode instead of the whole show");
  fireEvent.click(document.getElementById(`match-dialog-result-${REMATCH_SHOW}`)!);
  expect(
    await screen.findByText("Match updated — the import will use the corrected match."),
  ).toBeInTheDocument();

  dialog = await openDialog();
  expect(await within(dialog).findByText("Not in your library")).toBeInTheDocument();
  expect(document.getElementById("match-dialog-add-78")).toBeNull();
  fireEvent.click(document.getElementById("match-dialog-add-77")!);
  await waitFor(() =>
    expect(
      calls.filter((c) => c.path === `/api/v1/downloads/${D1}/match`).map((c) => c.body),
    ).toEqual([
      { media_item_id: REMATCH_SHOW, episode_id: null },
      { media_item_id: REMATCH_MOVIE, episode_id: null },
    ]),
  );
});

const refused = (message: string) => ({
  status: 409,
  body: { error: { code: "conflict", message } },
});

test("downloads_retry_says_that_a_rematch_is_running", async () => {
  const failed = download({
    title: "Paper.Lanterns.2021.1080p",
    status: "completed",
    import_failed_at: "2026-12-16T09:00:00Z",
    import_last_error: "Permission denied",
  });
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [failed] } },
      [`POST /api/v1/downloads/${D1}/retry`]: refused("rematch_running"),
    }),
  );
  renderApp("/downloads?tab=issues");
  fireEvent.click(await screen.findByRole("button", { name: "Retry import" }));
  expect(await screen.findByText(REMATCH_RUNNING)).toBeInTheDocument();
});

test("downloads_change_match_says_that_an_import_is_running", async () => {
  const running = download({ title: "Quiet.Orbit.S01.1080p" });
  const show = { id: REMATCH_SHOW, title: "Quiet Orbit", year: 2021, category: "tv_show" };
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [running] } },
      "GET /api/v1/library/items": (call: Call) => libraryOf(call, "tv_show", libraryRow(show)),
      [`POST /api/v1/downloads/${D1}/match`]: refused("import_running"),
    }),
  );
  renderApp("/downloads");
  fireEvent.click(
    await waitFor(() => {
      const el = document.getElementById(`row-change-match-${D1}`);
      expect(el).not.toBeNull();
      return el as HTMLElement;
    }),
  );
  await screen.findByRole("dialog", { name: "Change match" });
  fireEvent.click(
    await waitFor(() => {
      const el = document.getElementById(`match-dialog-result-${REMATCH_SHOW}`);
      expect(el).not.toBeNull();
      return el as HTMLElement;
    }),
  );
  expect(await screen.findByText(IMPORT_RUNNING)).toBeInTheDocument();
});

const D4 = "00000000-0000-4000-8000-0000000000d4";
const D5 = "00000000-0000-4000-8000-0000000000d5";
const D6 = "00000000-0000-4000-8000-0000000000d6";

test("downloads_issues_tab_classifies_filters_and_resolves_issues", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  const removalFailed = download({
    id: D1,
    title: "Removal.Release.1080p",
    status: "seeding",
    removal_error: "Could not remove from client",
    updated_at: "2026-12-16T10:05:00Z",
  });
  const importFailed = download({
    id: D2,
    title: "Import.Release.1080p",
    status: "seeding",
    import_failed_at: "2026-12-16T09:00:00Z",
    import_last_error: "Permission denied",
    import_retry_count: 3,
    updated_at: "2026-12-16T10:04:00Z",
  });
  const downloadFailed = download({
    id: D3,
    title: "Failed.Release.1080p",
    status: "failed",
    error_message: "Download failed in client",
    updated_at: "2026-12-16T10:03:00Z",
  });
  const missing = download({
    id: D4,
    title: "Missing.Release.1080p",
    status: "missing",
    updated_at: "2026-12-16T10:02:00Z",
  });
  const unresolved = download({
    id: D5,
    title: "Unresolved.Release.1080p",
    status: "seeding",
    match_status: "unresolved_files",
    media_title: "Unresolved Movie",
    updated_at: "2026-12-16T10:01:00Z",
  });
  const orphan = download({
    id: D6,
    title: "Orphan.Release.1080p",
    status: "failed",
    download_client: "old-client",
    error_message: "Download client 'old-client' is no longer configured in Mydia.",
    import_failure_reason: "no_client",
    updated_at: "2026-12-16T10:00:00Z",
  });
  const healthy = download({
    id: "00000000-0000-4000-8000-0000000000d7",
    title: "Healthy.Release.1080p",
  });

  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": {
        body: {
          data: [removalFailed, importFailed, downloadFailed, missing, unresolved, orphan, healthy],
        },
      },
      "GET /api/v1/downloads/clients": {
        body: { data: [clientSummary({ name: "qbit", web_ui_url: "http://qbit.local:8080/" })] },
      },
      [`POST /api/v1/downloads/${D1}/retry-removal`]: {
        status: 202,
        body: { data: removalFailed },
      },
      [`POST /api/v1/downloads/${D2}/retry`]: { body: { data: importFailed } },
      [`POST /api/v1/downloads/${D3}/retry`]: { body: { data: downloadFailed } },
      [`DELETE /api/v1/downloads/${D4}`]: { status: 204 },
      "POST /api/v1/downloads/removed-clients/clear": { body: { cleared: 1 } },
    }),
  );

  renderApp("/downloads?tab=issues");
  expect(await screen.findByRole("link", { name: /Issues\s*6/ })).toHaveAttribute(
    "href",
    "/downloads?tab=issues",
  );
  const list = await waitFor(() => {
    const el = document.getElementById("issues-list");
    expect(el?.children.length).toBe(6);
    return el as HTMLElement;
  });

  // Kind chips with counts, in chip order; rows follow the same order.
  expect(screen.getByRole("radio", { name: "Unresolved files 1" })).toBeInTheDocument();
  expect(screen.getByRole("radio", { name: "Import failed 1" })).toBeInTheDocument();
  expect(screen.getByRole("radio", { name: "Download failed 2" })).toBeInTheDocument();
  expect(screen.getByRole("radio", { name: "Missing from client 1" })).toBeInTheDocument();
  expect(screen.getByRole("radio", { name: "Couldn't remove 1" })).toBeInTheDocument();
  expect(
    screen.getByText("Some files could not be imported: no episode matches them"),
  ).toBeInTheDocument();
  expect(within(list).getByText("Unresolved Movie")).toBeInTheDocument();
  expect(screen.getByText("Import failed: Permission denied")).toBeInTheDocument();
  expect(screen.getByText("Attempt #3")).toBeInTheDocument();
  expect(screen.getByText("Download failed: Download failed in client")).toBeInTheDocument();
  expect(screen.getByText("Removed from client")).toBeInTheDocument();
  expect(
    screen.getByText("Couldn't remove from qbit: Could not remove from client"),
  ).toBeInTheDocument();
  expect(
    Array.from(list.children).map((li) =>
      li.querySelector("[title][aria-label]")?.getAttribute("title"),
    ),
  ).toEqual([
    "Unresolved files",
    "Import failed",
    "Download failed",
    "Download failed",
    "Missing from client",
    "Couldn't remove",
  ]);

  // The orphaned rows of a client Mydia no longer tracks get a banner.
  expect(
    screen.getByText("1 download references 'old-client', which Mydia is no longer tracking"),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Clear them" }));
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/downloads/removed-clients/clear")?.body).toEqual({
      client: "old-client",
    }),
  );
  expect(confirm).toHaveBeenLastCalledWith(
    "Clear 1 download from 'old-client'? This removes the record from Mydia only.",
  );
  expect(
    await screen.findByText("Cleared 1 download referencing 'old-client'"),
  ).toBeInTheDocument();

  // Per-kind primary actions.
  fireEvent.click(screen.getByRole("button", { name: "Retry import" }));
  await waitFor(() =>
    expect(calls.find((c) => c.path === `/api/v1/downloads/${D2}/retry`)?.body).toEqual({
      kind: "import",
    }),
  );
  fireEvent.click(document.getElementById(`retry-download-${D3}`)!);
  await waitFor(() =>
    expect(calls.filter((c) => c.path === `/api/v1/downloads/${D3}/retry`).at(-1)?.body).toEqual({
      kind: "regrab",
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Retry removal" }));
  await waitFor(() =>
    expect(calls.some((c) => c.path === `/api/v1/downloads/${D1}/retry-removal`)).toBe(true),
  );
  fireEvent.click(document.getElementById(`dismiss-${D4}`)!);
  expect(confirm).toHaveBeenLastCalledWith("Dismiss this issue?");
  await waitFor(() =>
    expect(calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/${D4}`)).toBe(
      true,
    ),
  );

  // Filtering by kind narrows the list and shows a chip.
  fireEvent.click(screen.getByRole("radio", { name: "Import failed 1" }));
  await waitFor(() => expect(document.getElementById("issues-list")?.children.length).toBe(1));
  expect(document.getElementById("downloads-filter-chip-kind")).toHaveTextContent(
    "Kind: Import failed",
  );
  fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
  await waitFor(() => expect(document.getElementById("issues-list")?.children.length).toBe(6));
  confirm.mockRestore();
});

test("downloads_page_tabs_follow_the_query_and_the_unmatched_tab_is_empty", async () => {
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [download()] } } }));
  renderApp("/downloads");
  const main = await screen.findByRole("main");
  expect(await screen.findByText("Dune.2024.1080p.BluRay")).toBeInTheDocument();
  const issuesTab = within(main).getByRole("link", { name: "Issues" });
  expect(issuesTab).toHaveAttribute("href", "/downloads?tab=issues");
  expect(within(main).getByRole("link", { name: /^Downloads\s*1$/ })).toHaveAttribute(
    "aria-current",
    "page",
  );
  fireEvent.click(issuesTab);
  expect(await screen.findByText("No issues")).toBeInTheDocument();
  expect(screen.getByText("All downloads completed successfully")).toBeInTheDocument();
  fireEvent.click(within(main).getByRole("link", { name: "Unmatched" }));
  expect(await screen.findByText("Nothing unmatched")).toBeInTheDocument();
});

test("downloads_page_selection_mode_batches_a_delete", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": {
        body: { data: [download(), download({ id: D2, title: "Andor.S01E01.1080p" })] },
      },
      [`POST /api/v1/downloads/${D1}/remove`]: { status: 202, body: { data: download() } },
      [`POST /api/v1/downloads/${D2}/remove`]: {
        status: 202,
        body: { data: download({ id: D2 }) },
      },
    }),
  );
  renderApp("/downloads");
  expect(await screen.findByText("Dune.2024.1080p.BluRay")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  expect(await screen.findByText("2 selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-batch-delete")!);
  expect(confirm).toHaveBeenLastCalledWith(
    "Delete 2 selected downloads? Their files in the download client are deleted too.",
  );
  await waitFor(() => expect(calls.filter((c) => c.path.endsWith("/remove")).length).toBe(2));
  expect(calls.find((c) => c.path === `/api/v1/downloads/${D1}/remove`)?.body).toEqual({
    kind: "clear",
    delete_files: true,
  });
  confirm.mockRestore();
});

test("downloads_page_batch_delete_never_reaches_a_row_the_filters_hide", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": {
        body: {
          data: [
            download({ title: "Lantern.Harbor.2019.1080p" }),
            download({ id: D2, title: "Copper.Meridian.S01E01.1080p", download_client: "nzb" }),
            download({
              id: D3,
              title: "Quiet.Orchard.2021.1080p",
              status: "imported",
              imported_at: "2026-12-15T12:00:00Z",
            }),
          ],
        },
      },
      [`POST /api/v1/downloads/${D1}/remove`]: { status: 202, body: { data: download() } },
    }),
  );
  renderApp("/downloads");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  const bar = () => document.getElementById("downloads-batch-bar");
  const select = () => fireEvent.click(document.getElementById("downloads-select")!);

  // Another view, a search and another tab each drop the selection, and going back does not restore it.
  select();
  expect(await screen.findByText("2 selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-view-imported")!);
  expect(await screen.findByText("Quiet.Orchard.2021.1080p")).toBeInTheDocument();
  expect(bar()).toBeNull();
  fireEvent.click(document.getElementById("downloads-view-active")!);
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  expect(bar()).toBeNull();

  select();
  expect(await screen.findByText("2 selected")).toBeInTheDocument();
  fireEvent.click(within(await screen.findByRole("main")).getByRole("link", { name: "Issues" }));
  expect(await screen.findByText("No issues")).toBeInTheDocument();
  expect(bar()).toBeNull();
  fireEvent.click(screen.getByRole("link", { name: /^Downloads\s*2$/ }));
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  expect(bar()).toBeNull();

  select();
  expect(await screen.findByText("2 selected")).toBeInTheDocument();
  fireEvent.change(screen.getByRole("searchbox"), { target: { value: "lantern" } });
  await waitFor(() =>
    expect(screen.queryByText("Copper.Meridian.S01E01.1080p")).not.toBeInTheDocument(),
  );
  expect(bar()).toBeNull();

  select();
  expect(await screen.findByText("1 selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-batch-delete")!);
  expect(confirm).toHaveBeenLastCalledWith(
    "Delete 1 selected download? Its files in the download client are deleted too.",
  );
  expect(await screen.findByText("Removing 1 download")).toBeInTheDocument();
  expect(calls.filter((c) => c.path.endsWith("/remove")).map((c) => c.path)).toEqual([
    `/api/v1/downloads/${D1}/remove`,
  ]);
  confirm.mockRestore();
});

test("downloads_page_selection_drops_a_row_that_left_the_list", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  const rows = [
    download({ title: "Lantern.Harbor.2019.1080p" }),
    download({ id: D2, title: "Copper.Meridian.S01E01.1080p" }),
  ];
  const listing = { data: rows };
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: listing },
      [`POST /api/v1/downloads/${D1}/remove`]: { status: 202, body: { data: download() } },
    }),
  );
  renderApp("/downloads");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  expect(await screen.findByText("2 selected")).toBeInTheDocument();

  // The second download is imported meanwhile and leaves the Active view.
  listing.data = [
    rows[0]!,
    download({
      id: D2,
      title: "Copper.Meridian.S01E01.1080p",
      status: "imported",
      imported_at: "2026-12-16T12:00:00Z",
    }),
  ];
  fireEvent.click(document.getElementById("downloads-refresh")!);
  expect(await screen.findByText("1 selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-batch-delete")!);
  expect(await screen.findByText("Removing 1 download")).toBeInTheDocument();
  expect(calls.filter((c) => c.path.endsWith("/remove")).length).toBe(1);
  confirm.mockRestore();
});

test("downloads_page_batch_retry_skips_what_has_no_retry_and_reports_failures", async () => {
  const D4 = "00000000-0000-4000-8000-0000000000d4";
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": {
        body: {
          data: [
            download({
              title: "Lantern.Harbor.2019.1080p",
              status: "completed",
              import_failed_at: "2026-12-16T11:00:00Z",
              import_last_error: "Permission denied",
            }),
            download({ id: D2, title: "Copper.Meridian.S01E01.1080p", status: "failed" }),
            download({
              id: D3,
              title: "Quiet.Orchard.2021.1080p",
              status: "completed",
              match_status: "unresolved_files",
            }),
            download({ id: D4, title: "Paper.Comet.2020.1080p", status: "missing" }),
          ],
        },
      },
      [`POST /api/v1/downloads/${D1}/retry`]: { body: { data: download() } },
      [`POST /api/v1/downloads/${D2}/retry`]: {
        status: 422,
        body: { error: { code: "invalid", message: "no" } },
      },
    }),
  );
  renderApp("/downloads?tab=issues");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  expect(await screen.findByText("4 selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-batch-retry")!);

  const toast = await screen.findByText("Retried 1 issue, 1 failed, 2 skipped");
  expect(toast.closest("#flash-error")).not.toBeNull();
  const retries = calls.filter((c) => c.path.endsWith("/retry"));
  expect(retries.map((c) => [c.path, c.body])).toEqual([
    [`/api/v1/downloads/${D1}/retry`, { kind: "import" }],
    [`/api/v1/downloads/${D2}/retry`, { kind: "regrab" }],
  ]);
});

test("downloads_page_batch_retry_retries_an_import_failure_beside_unresolved_files", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": {
        body: {
          data: [
            download({
              title: "Lantern.Harbor.2019.1080p",
              status: "completed",
              match_status: "unresolved_files",
              import_failed_at: "2026-12-16T11:00:00Z",
            }),
          ],
        },
      },
      [`POST /api/v1/downloads/${D1}/retry`]: { body: { data: download() } },
    }),
  );
  renderApp("/downloads?tab=issues");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  fireEvent.click(await waitFor(() => document.getElementById("downloads-batch-retry")!));
  expect(await screen.findByText("Retried 1 issue")).toBeInTheDocument();
  expect(calls.find((c) => c.path.endsWith("/retry"))?.body).toEqual({ kind: "import" });
});

test("downloads_page_batch_delete_and_dismiss_report_failures_and_rows_already_gone", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  const gone = {
    status: 404,
    body: { error: { code: "not_found", message: "Download not found" } },
  };
  const failed = { status: "failed" };
  let data = [
    download({ title: "Lantern.Harbor.2019.1080p" }),
    download({ id: D2, title: "Copper.Meridian.S01E01.1080p" }),
  ];
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data } },
      [`POST /api/v1/downloads/${D1}/remove`]: gone,
      [`POST /api/v1/downloads/${D2}/remove`]: {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
    }),
  );
  renderApp("/downloads");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  fireEvent.click(await waitFor(() => document.getElementById("downloads-batch-delete")!));
  // A row already gone is what the user asked for; the other one failed.
  expect(await screen.findByText("Removing 1 download, 1 failed")).toBeInTheDocument();
  cleanup();
  vi.unstubAllGlobals();

  data = [
    download({ title: "Lantern.Harbor.2019.1080p", ...failed }),
    download({ id: D2, title: "Copper.Meridian.S01E01.1080p", ...failed }),
  ];
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data } },
      [`DELETE /api/v1/downloads/${D1}`]: { status: 204 },
      [`DELETE /api/v1/downloads/${D2}`]: gone,
    }),
  );
  renderApp("/downloads?tab=issues");
  expect(await screen.findByText("Lantern.Harbor.2019.1080p")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-select")!);
  fireEvent.click(await waitFor(() => document.getElementById("downloads-batch-dismiss")!));
  const toast = await screen.findByText("Dismissed 1 issue, 1 skipped");
  expect(toast.closest("#flash-info")).not.toBeNull();
  confirm.mockRestore();
});

test("downloads_page_empty_and_error_states", async () => {
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [] } } }));
  renderApp("/downloads");
  expect(await screen.findByText("Queue is empty")).toBeInTheDocument();
  fireEvent.click(document.getElementById("downloads-view-imported")!);
  expect(await screen.findByText("No imported downloads")).toBeInTheDocument();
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
    health: {
      status: "healthy",
      details: { version: "4.6.0" },
      error: null,
      checked_at: "2026-12-16T10:00:00Z",
    },
    pending_download_count: 0,
    runtime: false,
    category: null,
    categories: {},
    external_torrents: "auto",
    watch_folder: null,
    provider: null,
    remote_fetch_enabled: false,
    web_ui_url: null,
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
    health: {
      status: "healthy",
      details: { version: "4.6.0" },
      error: null,
      checked_at: "2026-12-16T10:00:00Z",
    },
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
      runtime: true,
      health: { status: "unknown", details: {}, error: null, checked_at: null },
    }),
  ];
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { body: { data: summaries } },
      [`GET /api/v1/downloads/clients/${CLIENT_ID}`]: { body: { data: clientView() } },
      [`POST /api/v1/downloads/clients/${CLIENT_ID}/test`]: {
        body: {
          data: { status: "healthy", details: { version: "4.6.0" }, error: null, checked_at: null },
        },
      },
      "GET /api/v1/downloads/built-in": {
        body: {
          data: { running: false, off_reason: "automatic", enable_locked: true, fields: [] },
        },
      },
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
  expect(await screen.findByRole("heading", { name: "Configuration" })).toBeInTheDocument();
  expect(document.title).toBe("Configuration - Download Clients · Mydia");
  expect(await screen.findByRole("link", { name: /^Clients\s*2$/ })).toHaveAttribute(
    "aria-current",
    "page",
  );
  expect(await screen.findByText("qbit-main")).toBeInTheDocument();
  expect(screen.getByText("env-client")).toBeInTheDocument();
  expect(document.getElementById(`edit-download-client-${RUNTIME_CLIENT_ID}`)).toBeDisabled();
  expect(document.getElementById(`delete-download-client-${RUNTIME_CLIENT_ID}`)).toBeDisabled();
  // The Elixir page has neither a refresh button nor an enable toggle.
  expect(document.getElementById("refresh-download-clients")).toBeNull();
  expect(document.getElementById(`toggle-download-client-${CLIENT_ID}`)).toBeNull();
  // The built-in client's panel; the environment locks `enabled`.
  expect(await screen.findByText("Built-in torrent client")).toBeInTheDocument();
  expect(document.getElementById("built-in-enable")).toBeNull();
  expect(document.getElementById("built-in-configure")).not.toBeNull();

  fireEvent.click(document.getElementById(`test-download-client-${CLIENT_ID}`)!);
  expect(await screen.findByText("Connection successful! Version: 4.6.0")).toBeInTheDocument();
  expect(
    calls.some(
      (c) => c.method === "POST" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}/test`,
    ),
  ).toBe(true);

  // Edit loads the full client view and saves changes.
  fireEvent.click(document.getElementById(`edit-download-client-${CLIENT_ID}`)!);
  await waitFor(() => expect(screen.getByLabelText("Name")).toHaveValue("qbit-main"));
  const editDialog = screen.getByRole("dialog");
  fireEvent.change(within(editDialog).getByLabelText("Name"), {
    target: { value: "qbit-renamed" },
  });
  fireEvent.change(within(editDialog).getByLabelText("Priority"), { target: { value: "2" } });
  fireEvent.click(within(editDialog).getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Download client saved successfully")).toBeInTheDocument();
  const updateBody = calls
    .filter((c) => c.method === "PATCH" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}`)
    .at(-1)?.body;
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
  fireEvent.change(within(dialog).getByLabelText("Name"), {
    target: { value: "new-transmission" },
  });
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "transmission" } });
  await waitFor(() => expect(within(dialog).getByLabelText("Port")).toHaveValue(9091));
  fireEvent.change(within(dialog).getByLabelText("Host"), { target: { value: "nas.local" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Client" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients")).toBe(
      true,
    ),
  );
  const createBody = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/downloads/clients",
  )?.body;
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
  expect(within(dialog).getByText("No downloads are waiting on this client.")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete client" }));
  expect(await screen.findByText("Download client deleted successfully")).toBeInTheDocument();
  expect(
    calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/downloads/clients/${CLIENT_ID}`),
  ).toBe(true);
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
    await screen.findByText(
      "No download clients configured yet. Add qBittorrent or Transmission to get started.",
    ),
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
  expect(calls.some((c) => c.method === "GET" && c.path === "/api/v1/downloads/clients")).toBe(
    true,
  );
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
  expect(calls.some((c) => c.method === "POST" && c.path === "/api/v1/downloads/clients")).toBe(
    true,
  );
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
  const created = mapping({
    id: "new-mapping",
    remote_prefix: "/seedbox/complete",
    local_prefix: "/data/complete",
  });
  const updated = mapping({ local_prefix: "/data/new" });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/path-mappings": { body: { data: [runtimeMapping, dbMapping] } },
      "GET /api/v1/downloads/path-mappings/suggestions": { body: { data: ["/seedbox/complete"] } },
      "GET /api/v1/downloads/path-mappings/directories": (call: Call) => ({
        body: {
          data:
            new URL(call.path, "http://x").searchParams.get("path") === "/data/c"
              ? ["/data/complete"]
              : ["/data"],
        },
      }),
      "POST /api/v1/downloads/path-mappings": { status: 201, body: { data: created } },
      [`PATCH /api/v1/downloads/path-mappings/${MAPPING_ID}`]: { body: { data: updated } },
      [`DELETE /api/v1/downloads/path-mappings/${MAPPING_ID}`]: { status: 204 },
    }),
  );

  renderApp("/admin/path-mappings");
  expect(await screen.findByRole("heading", { name: "Configuration" })).toBeInTheDocument();
  expect(document.title).toBe("Configuration - Path Mappings · Mydia");
  // The active tab carries the row count (0 is shown too, as in Elixir).
  expect(await screen.findByRole("link", { name: /^Path Mappings\s*2$/ })).toHaveAttribute(
    "aria-current",
    "page",
  );
  expect(await screen.findByText("/downloads")).toBeInTheDocument();
  expect(screen.getByText("/data")).toBeInTheDocument();
  expect(document.getElementById(`edit-path-mapping-${RUNTIME_MAPPING_ID}`)).toBeDisabled();
  expect(document.getElementById(`delete-path-mapping-${RUNTIME_MAPPING_ID}`)).toBeDisabled();

  // Add mapping loads suggestions from failed downloads.
  fireEvent.click(document.getElementById("new-path-mapping")!);
  let dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(
      document.querySelector('#remote-prefix-suggestions option[value="/seedbox/complete"]'),
    ).toBeTruthy(),
  );
  fireEvent.change(within(dialog).getByLabelText("Remote prefix"), {
    target: { value: "/seedbox/complete" },
  });
  expect(document.querySelector('#local-prefix-suggestions option[value="/data"]')).toBeTruthy();
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), { target: { value: "/data/c" } });
  await waitFor(() =>
    expect(
      document.querySelector('#local-prefix-suggestions option[value="/data/complete"]'),
    ).toBeTruthy(),
  );
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), {
    target: { value: "/data/complete" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Mapping" }));
  expect(await screen.findByText("Path mapping saved")).toBeInTheDocument();
  expect(
    calls.find((c) => c.method === "POST" && c.path === "/api/v1/downloads/path-mappings")?.body,
  ).toEqual({
    remote_prefix: "/seedbox/complete",
    local_prefix: "/data/complete",
  });

  // Edit mapping.
  fireEvent.click(document.getElementById(`edit-path-mapping-${MAPPING_ID}`)!);
  dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByLabelText("Remote prefix")).toHaveValue("/downloads");
  expect(within(dialog).getByLabelText("Local prefix")).toHaveValue("/data");
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), {
    target: { value: "/data/new" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  await waitFor(() =>
    expect(
      calls.find(
        (c) => c.method === "PATCH" && c.path === `/api/v1/downloads/path-mappings/${MAPPING_ID}`,
      )?.body,
    ).toEqual({ remote_prefix: "/downloads", local_prefix: "/data/new" }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  // Delete asks the browser to confirm, as Elixir's `data-confirm` does.
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  fireEvent.click(document.getElementById(`delete-path-mapping-${MAPPING_ID}`)!);
  expect(confirm).toHaveBeenCalledWith("Are you sure you want to delete this path mapping?");
  expect(await screen.findByText("Path mapping deleted")).toBeInTheDocument();
  confirm.mockRestore();
  expect(
    calls.some(
      (c) => c.method === "DELETE" && c.path === `/api/v1/downloads/path-mappings/${MAPPING_ID}`,
    ),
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
  fireEvent.change(within(dialog).getByLabelText("Remote prefix"), {
    target: { value: "/existing/path" },
  });
  fireEvent.change(within(dialog).getByLabelText("Local prefix"), {
    target: { value: "/local/path" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Mapping" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent(
    "Remote prefix: has already been taken",
  );
});

function blacklistRow(over: Record<string, unknown> = {}) {
  return {
    id: BLACKLIST_ID,
    indexer: "tracker",
    guid: "https://tracker.example/download?passkey=secret&id=1",
    redacted_guid: "https://tracker.example/download?passkey=%5BREDACTED%5D&id=1",
    title: "Dune.2024.1080p",
    failure_reason: "no_peers",
    expires_at: "2027-01-01T00:00:00Z",
    inserted_at: "2026-12-16T10:00:00Z",
    info_hash: null,
    fallback_guid: null,
    ...over,
  };
}

test("admin_release_blacklist_filters_blocks_and_removes", async () => {
  const row1 = blacklistRow();
  const row2 = blacklistRow({
    id: BLACKLIST_ID_2,
    title: "Rejected.Release",
    indexer: "other",
    guid: "guid-2",
    redacted_guid: "guid-2",
    failure_reason: "rejected_by_user",
    expires_at: null,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/release-blacklist": (call: Call) => {
        if (call.path.includes("failure_reason=no_peers")) {
          return {
            body: { data: [row1], total: 1, failure_reasons: ["no_peers", "rejected_by_user"] },
          };
        }
        return {
          body: { data: [row1, row2], total: 2, failure_reasons: ["no_peers", "rejected_by_user"] },
        };
      },
      [`POST /api/v1/downloads/release-blacklist/${BLACKLIST_ID}/block-forever`]: {
        body: { data: { ...row1, expires_at: null } },
      },
      [`DELETE /api/v1/downloads/release-blacklist/${BLACKLIST_ID_2}`]: { status: 204 },
    }),
  );

  renderApp("/admin/release-blacklist");
  expect(await screen.findByRole("heading", { name: "Administration" })).toBeInTheDocument();
  expect(document.title).toBe("Release Blacklist · Mydia");
  expect(await screen.findByText("Dune.2024.1080p")).toBeInTheDocument();
  expect(screen.getByText("Rejected.Release")).toBeInTheDocument();
  const row1El = document.getElementById(`blacklist-row-${BLACKLIST_ID}`)!;
  const row2El = document.getElementById(`blacklist-row-${BLACKLIST_ID_2}`)!;
  expect(within(row1El).getByText("no peers")).toBeInTheDocument();
  expect(within(row2El).getByText("rejected by user")).toBeInTheDocument();
  expect(within(row2El).getByText("forever")).toBeInTheDocument();
  expect(screen.queryByText(/passkey=secret/)).not.toBeInTheDocument();
  expect(screen.getByText(/passkey=%5BREDACTED%5D/)).toBeInTheDocument();
  expect(document.getElementById(`block-forever-${BLACKLIST_ID_2}`)).toBeNull();
  expect(document.getElementById(`block-forever-${BLACKLIST_ID}`)).toBeInTheDocument();

  // Filter refetches with failure_reason and can be cleared.
  fireEvent.change(screen.getByLabelText("Failure reason"), { target: { value: "no_peers" } });
  await waitFor(() =>
    expect(
      calls.some((c) =>
        c.path.includes("/api/v1/downloads/release-blacklist?failure_reason=no_peers"),
      ),
    ).toBe(true),
  );
  expect(await screen.findByText(/Showing 1 of 1 row/)).toBeInTheDocument();
  fireEvent.click(document.getElementById("clear-filter-btn")!);
  expect(await screen.findByText(/Showing 2 of 2 rows/)).toBeInTheDocument();

  // Block forever and remove ask the browser to confirm.
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  fireEvent.click(document.getElementById(`block-forever-${BLACKLIST_ID}`)!);
  expect(confirm).toHaveBeenLastCalledWith("Block this release forever?");
  expect(await screen.findByText("Release will be blocked forever.")).toBeInTheDocument();
  expect(
    calls.some(
      (c) =>
        c.method === "POST" &&
        c.path === `/api/v1/downloads/release-blacklist/${BLACKLIST_ID}/block-forever`,
    ),
  ).toBe(true);

  fireEvent.click(document.getElementById(`remove-${BLACKLIST_ID_2}`)!);
  expect(confirm).toHaveBeenLastCalledWith("Remove this release from the blacklist?");
  expect(await screen.findByText("Release removed from blacklist.")).toBeInTheDocument();
  expect(
    calls.some(
      (c) =>
        c.method === "DELETE" && c.path === `/api/v1/downloads/release-blacklist/${BLACKLIST_ID_2}`,
    ),
  ).toBe(true);
  confirm.mockRestore();

  // The Elixir page has no cleanup button and no manual create form.
  expect(document.getElementById("cleanup-blacklist")).toBeNull();
  expect(document.getElementById("new-blacklist-entry")).toBeNull();
});

test("admin_release_blacklist_pagination_empty_and_error_states", async () => {
  const paged = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/release-blacklist": (call: Call) => {
        const offset = Number(
          new URLSearchParams(call.path.split("?")[1] ?? "").get("offset") ?? 0,
        );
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
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/release-blacklist": {
        body: { data: [], total: 0, failure_reasons: [] },
      },
    }),
  );
  renderApp("/admin/release-blacklist");
  expect(await screen.findByText("No releases are currently blacklisted.")).toBeInTheDocument();
  cleanup();

  vi.unstubAllGlobals();
  stubApi(baseRoutes({ "GET /api/v1/downloads/release-blacklist": { status: 500, body: {} } }));
  renderApp("/admin/release-blacklist");
  expect(await screen.findByRole("alert")).toHaveTextContent("Failed to load release blacklist");
});

const REMATCH_MOVIE = "00000000-0000-4000-8000-00000000b101";
const REMATCH_SHOW = "00000000-0000-4000-8000-00000000b102";
const REMATCH_EPISODE = "00000000-0000-4000-8000-00000000e101";

function libraryRow(over: Record<string, unknown> = {}) {
  return {
    id: REMATCH_MOVIE,
    title: "Arrival",
    original_title: null,
    year: 2016,
    category: "movie",
    category_override: false,
    content_rating: null,
    monitored: true,
    poster_path: null,
    resolutions: [],
    status: { state: "missing", monitored: true },
    total_size: 0,
    added_at: "2026-01-01T00:00:00Z",
    episode_count: null,
    show_status: null,
    last_air_date: null,
    next_air_date: null,
    ...over,
  };
}

function libraryPage(rows: unknown[]) {
  return {
    rows,
    total: rows.length,
    total_size: 0,
    letter_offsets: {},
    description_match_start: null,
  };
}

/** One title in the library, answered only for its own type. */
function libraryOf(call: Call, type: string, row: unknown) {
  const asked = new URLSearchParams(call.path.split("?")[1] ?? "").get("type");
  return { body: libraryPage(asked === type ? [row] : []) };
}

test("downloads_change_match_from_detail_enqueues_a_movie_rematch", async () => {
  const imported = download({
    id: D3,
    title: "Arrival.2016.1080p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    match_status: null,
    rematch_eligible: true,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [imported] } },
      "GET /api/v1/library/items": (call: Call) => libraryOf(call, "movie", libraryRow()),
      [`POST /api/v1/downloads/${D3}/rematch`]: {
        body: { data: { download_id: D3, status: "enqueued" } },
      },
    }),
  );
  const { queryClient } = renderApp("/downloads?view=imported");
  await screen.findByText("Arrival.2016.1080p");
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");

  const row = document.getElementById(`download-${D3}`)!;
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));
  await screen.findByRole("dialog");
  const change = document.getElementById(`drawer-rematch-${D3}`)!;
  expect(change).toHaveAccessibleName("Re-match to the correct title");
  fireEvent.click(change);

  const dialog = await screen.findByRole("dialog", { name: "Re-match download" });
  const queryInput = within(dialog).getByLabelText("Search your library or add a new title...");
  expect(queryInput).toHaveValue("Arrival");
  expect(within(dialog).getByRole("checkbox", { name: "Movie" })).toBeChecked();

  await waitFor(() =>
    expect(calls.some((c) => c.path.startsWith("/api/v1/library/items?"))).toBe(true),
  );
  const searches = calls
    .filter((c) => c.path.startsWith("/api/v1/library/items?"))
    .map((c) => new URLSearchParams(c.path.split("?")[1] ?? ""));
  expect(searches.map((params) => params.get("type")).sort()).toEqual(["movie", "tv_show"]);
  expect(searches.map((params) => params.get("q"))).toEqual(["Arrival", "Arrival"]);

  fireEvent.click(await within(dialog).findByRole("button", { name: /Arrival/ }));
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D3}/rematch`)?.body,
    ).toEqual({
      media_item_id: REMATCH_MOVIE,
      episode_id: null,
    }),
  );
  expect(
    await screen.findByText("Re-match queued — the file will be moved and relinked."),
  ).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).toBeNull();
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: downloadsKeys.lists() }));
  await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["library"] }));
});

test("downloads_change_match_from_row_picks_a_show_episode_and_reports_unchanged", async () => {
  const imported = download({
    id: D3,
    title: "Severance.S02E01.1080p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    match_status: null,
    rematch_eligible: true,
  });
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [imported] } },
      "GET /api/v1/library/items": (call: Call) =>
        libraryOf(
          call,
          "tv_show",
          libraryRow({ id: REMATCH_SHOW, title: "Severance", year: 2022, category: "tv_show" }),
        ),
      [`GET /api/v1/library/items/${REMATCH_SHOW}`]: {
        body: {
          id: REMATCH_SHOW,
          title: "Severance",
          type: "tv_show",
          seasons: [
            {
              season_number: 2,
              available: 0,
              total: 1,
              size: 0,
              episodes: [
                {
                  id: REMATCH_EPISODE,
                  season_number: 2,
                  episode_number: 1,
                  title: "Hello, Ms. Cobel",
                  monitored: true,
                  status: "missing",
                  files: [],
                  air_date: null,
                  overview: null,
                  still_path: null,
                },
              ],
            },
          ],
        },
      },
      [`POST /api/v1/downloads/${D3}/rematch`]: {
        body: { data: { download_id: D3, status: "unchanged" } },
      },
    }),
  );
  renderApp("/downloads?view=imported");
  await screen.findByText("Severance.S02E01.1080p");
  const row = document.getElementById(`download-${D3}`)!;
  fireEvent.click(within(row).getByRole("button", { name: "Re-match to the correct title" }));

  const dialog = await screen.findByRole("dialog", { name: "Re-match download" });
  expect(within(dialog).getByLabelText("Search your library or add a new title...")).toHaveValue(
    "Severance",
  );
  expect(within(dialog).getByRole("checkbox", { name: "TV" })).toBeChecked();

  await waitFor(() =>
    expect(calls.some((c) => c.path.startsWith("/api/v1/library/items?"))).toBe(true),
  );
  const searches = calls
    .filter((c) => c.path.startsWith("/api/v1/library/items?"))
    .map((c) => new URLSearchParams(c.path.split("?")[1] ?? ""));
  expect(searches.map((params) => params.get("type")).sort()).toEqual(["movie", "tv_show"]);
  expect(searches.map((params) => params.get("q"))).toEqual(["Severance", "Severance"]);

  fireEvent.click(await within(dialog).findByRole("button", { name: /Severance/ }));
  await waitFor(() =>
    expect(
      calls.some((c) => c.method === "GET" && c.path === `/api/v1/library/items/${REMATCH_SHOW}`),
    ).toBe(true),
  );
  expect(await within(dialog).findByText("Choose the episode for Severance:")).toBeInTheDocument();
  expect(
    within(dialog).getByText("This download imported one file, so it maps to a single episode."),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: /S02E01 - Hello, Ms. Cobel/ }));
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === `/api/v1/downloads/${D3}/rematch`)?.body,
    ).toEqual({
      media_item_id: REMATCH_SHOW,
      episode_id: REMATCH_EPISODE,
    }),
  );
  expect(await screen.findByText("Already matched to that title.")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("downloads_change_match_reports_refusals_with_elixir_messages", async () => {
  const imported = download({
    id: D3,
    title: "Arrival.2016.1080p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    match_status: null,
    rematch_eligible: true,
  });
  stubApi(
    baseRoutes({
      "GET /api/v1/downloads/": { body: { data: [imported] } },
      "GET /api/v1/library/items": (call: Call) => libraryOf(call, "movie", libraryRow()),
      [`POST /api/v1/downloads/${D3}/rematch`]: {
        status: 422,
        body: { error: { code: "invalid", message: "multiple_files" } },
      },
    }),
  );
  renderApp("/downloads?view=imported");
  await screen.findByText("Arrival.2016.1080p");
  fireEvent.click(document.getElementById(`row-rematch-${D3}`)!);
  const dialog = await screen.findByRole("dialog", { name: "Re-match download" });
  fireEvent.click(await within(dialog).findByRole("button", { name: /Arrival/ }));
  expect(
    await screen.findByText(
      "This download has multiple files; per-file re-match isn't supported yet.",
    ),
  ).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("downloads_change_match_is_hidden_unless_rematch_eligible", async () => {
  const notEligible = download({
    id: D3,
    title: "Arrival.2016.1080p",
    status: "imported",
    imported_at: "2026-12-15T12:00:00Z",
    match_status: null,
    rematch_eligible: false,
  });
  stubApi(baseRoutes({ "GET /api/v1/downloads/": { body: { data: [notEligible] } } }));
  renderApp("/downloads?view=imported");
  await screen.findByText("Arrival.2016.1080p");
  expect(document.getElementById(`row-rematch-${D3}`)).toBeNull();
  fireEvent.click(document.getElementById(`download-details-${D3}`)!);
  const detail = await screen.findByRole("dialog");
  expect(document.getElementById(`drawer-rematch-${D3}`)).toBeNull();
  expect(within(detail).queryByRole("button", { name: "Change match" })).toBeNull();
});

test("client_form_keeps_the_legacy_category_tests_and_saves_the_seedbox", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/downloads/clients": { body: { data: [clientSummary()] } },
      [`GET /api/v1/downloads/clients/${CLIENT_ID}`]: {
        body: { data: clientView({ category: "media", categories: {} }) },
      },
      "POST /api/v1/downloads/clients/test": {
        body: {
          data: { status: "healthy", checked_at: null, details: { version: "5.0" }, error: null },
        },
      },
      "POST /api/v1/downloads/clients/test-seedbox": { body: { ok: false, error: "no route" } },
      [`PATCH /api/v1/downloads/clients/${CLIENT_ID}`]: { body: { data: clientView() } },
    }),
  );
  renderApp("/admin/clients");
  fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
  expect(await screen.findByLabelText("Movies")).toHaveValue("media");
  const dialog = screen.getByRole("dialog", { name: "Edit Download Client" });
  expect(within(dialog).getByText(/legacy single category media/)).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Stalled timeout (minutes)"), {
    target: { value: "30" },
  });
  expect(
    within(dialog).getByText(/Flagged as stalled after 30m without progress/),
  ).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Test Connection" }));
  expect(await screen.findByText("Connection successful! Version: 5.0")).toBeInTheDocument();

  // The directory's help text follows the seedbox toggle.
  const directory = within(dialog).getByLabelText("Download Directory");
  expect(directory).toHaveAccessibleDescription(/does not change where the client saves files/);
  fireEvent.click(
    within(dialog).getByLabelText("Pull completed torrents from this client's host over SFTP"),
  );
  expect(directory).toHaveAccessibleDescription(/files it fetches from the seedbox/);
  fireEvent.change(within(dialog).getByLabelText("SFTP Host"), {
    target: { value: "box.example" },
  });
  fireEvent.change(within(dialog).getByLabelText("SFTP Username"), { target: { value: "me" } });
  fireEvent.change(within(dialog).getByLabelText("SFTP Password"), { target: { value: "pw" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Test SFTP Connection" }));
  expect(await screen.findByText("SFTP connection failed: no route")).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
  expect(calls.find((c) => c.method === "PATCH")?.body).toMatchObject({
    categories: { movie: "media", tv: "media", music: "media" },
    connection_settings: {
      remote_fetch: {
        enabled: true,
        host: "box.example",
        port: "22",
        username: "me",
        auth_method: "password",
        password: "pw",
      },
    },
  });
});
