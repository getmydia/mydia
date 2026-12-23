import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const lib = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000c1",
  path: "/media/movies",
  name: "Films",
  display_name: "Films",
  type: "movies",
  monitored: true,
  read_only: false,
  from_env: false,
  default_for_movies: true,
  default_for_series: false,
  auto_import: false,
  auto_organize: false,
  auto_rename: false,
  write_nfo: false,
  category_paths: {},
  scan_interval: null,
  tv_metadata_source: "tvdb",
  ...over,
});

function base(paths: unknown[], extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/settings/library-paths": { body: paths },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("library_path_form_shows_server_errors", async () => {
  const calls = stubApi(
    base([], {
      "POST /api/v1/settings/library-paths": {
        status: 422,
        body: { error: { code: "invalid", message: "path directory does not exist" } },
      },
    }),
  );
  renderApp("/admin/library-paths");
  expect(
    await screen.findByText(
      "No library paths configured yet. Add a media directory to get started.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Path"), { target: { value: "/nope" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Library" }));
  expect(await within(dialog).findByText("directory does not exist")).toBeInTheDocument();
  expect(within(dialog).getByText("Please fix the validation errors")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toMatchObject({
    path: "/nope",
    type: "movies",
    scan_interval: null,
  });
  // The dialog stays open.
  expect(screen.getByRole("dialog")).toBeInTheDocument();
});

test("whole_sentence_errors_are_flashed_in_the_dialog", async () => {
  stubApi(
    base([lib()], {
      "PATCH /api/v1/settings/library-paths/00000000-0000-4000-8000-0000000000c1": {
        status: 422,
        body: {
          error: { code: "invalid", message: "Library type cannot serve as default for that kind" },
        },
      },
    }),
  );
  renderApp("/admin/library-paths");
  fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Save Changes" }));
  expect(
    await screen.findByText("Library type cannot serve as default for that kind"),
  ).toBeInTheDocument();
});

test("env_library_path_actions_disabled", async () => {
  stubApi(
    base([
      lib({
        id: "runtime::library_path::/env",
        path: "/env",
        name: null,
        display_name: "env",
        read_only: true,
      }),
    ]),
  );
  renderApp("/admin/library-paths");
  const edit = await screen.findByRole("button", { name: "Edit" });
  const del = screen.getByRole("button", { name: "Delete" });
  expect(edit).toBeDisabled();
  expect(del).toBeDisabled();
  expect(edit.closest("[data-tip]")).toHaveAttribute(
    "data-tip",
    "Cannot edit environment-configured libraries",
  );
  expect(del.closest("[data-tip]")).toHaveAttribute(
    "data-tip",
    "Cannot delete environment-configured libraries",
  );
  expect(screen.getByText("ENV")).toBeInTheDocument();
});

test("delete_asks_for_confirmation_then_deletes", async () => {
  let gone = false;
  const calls = stubApi(
    base([], {
      "GET /api/v1/settings/library-paths": () => ({ body: gone ? [] : [lib()] }),
      "DELETE /api/v1/settings/library-paths/00000000-0000-4000-8000-0000000000c1": () => {
        gone = true;
        return { status: 204 };
      },
    }),
  );
  renderApp("/admin/library-paths");
  expect(await screen.findByText("Films")).toBeInTheDocument();
  expect(screen.getByText("Default")).toBeInTheDocument();
  expect(screen.getByText("Monitored")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(screen.getByText("Delete library Films?")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(false);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Library path deleted successfully")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByText("Films")).not.toBeInTheDocument());
});

const PATH_ID = "00000000-0000-4000-8000-0000000000c1";
const PATHS = `/api/v1/library/paths/${PATH_ID}`;

/** The live event stream, with `emit` standing in for the server. */
function fakeEvents() {
  const listeners = new Map<string, (e: MessageEvent) => void>();
  vi.stubGlobal(
    "EventSource",
    class {
      addEventListener(topic: string, fn: (e: MessageEvent) => void) {
        listeners.set(topic, fn);
      }
      close() {}
    },
  );
  return (topic: string, payload: Record<string, unknown>) =>
    act(() =>
      listeners.get(topic)?.(
        new MessageEvent(topic, {
          data: JSON.stringify({ topic, payload: { library_path_id: PATH_ID, ...payload } }),
        }),
      ),
    );
}

test("organization_preview_flashes_what_would_move_and_a_run_shows_progress", async () => {
  const emit = fakeEvents();
  const calls = stubApi(
    base([lib({ auto_organize: true })], {
      [`GET ${PATHS}/reorganize/preview`]: [
        { body: { total: 0, moved: 0, skipped: 0, errors: 0 } },
        { body: { total: 5, moved: 2, skipped: 3, errors: 0 } },
      ],
      [`POST ${PATHS}/reorganize`]: { status: 202, body: { job_id: 1, conflict: false } },
    }),
  );
  renderApp("/admin/library-paths");
  const preview = await screen.findByRole("button", { name: "Preview Organization" });
  fireEvent.click(preview);
  expect(await screen.findByText("No files need reorganization")).toBeInTheDocument();
  fireEvent.click(preview);
  expect(
    await screen.findByText("Preview: 2 of 5 files would be moved to category folders"),
  ).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST")).toBe(false);

  fireEvent.click(screen.getByRole("button", { name: "Reorganize Files" }));
  expect(await screen.findByText("Reorganizing...")).toBeInTheDocument();
  expect(screen.getByText("Library reorganization started...")).toBeInTheDocument();
  await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
  emit("library.reorganize_completed", { total: 5, moved: 2, skipped: 3, errors: 0 });
  expect(screen.getByText("Reorganization complete: Moved 2 of 5 files")).toBeInTheDocument();
  expect(screen.queryByText("Reorganizing...")).not.toBeInTheDocument();
});

test("rename_shows_its_preview_then_its_progress", async () => {
  const emit = fakeEvents();
  const calls = stubApi(
    base([lib()], {
      [`GET ${PATHS}/rename/preview`]: {
        body: {
          total: 9,
          changed: 4,
          unchanged: 5,
          conflicts: [
            { file_id: "1", current_filename: "a.mkv", reason: "target_exists" },
            { file_id: "2", current_filename: "b.mkv", reason: "duplicate_target" },
          ],
          sample: [{ file_id: "3", current_filename: "raw.mkv", proposed_filename: "Neat.mkv" }],
        },
      },
      [`POST ${PATHS}/rename`]: { status: 202, body: { job_id: 1, conflict: false } },
    }),
  );
  renderApp("/admin/library-paths");
  const open = await screen.findByRole("button", { name: "Rename files" });
  expect(screen.queryByRole("button", { name: "Preview Organization" })).not.toBeInTheDocument();
  fireEvent.click(open);
  const confirm = await screen.findByRole("button", { name: "Rename 2 files" });
  expect(document.getElementById("bulk-rename-changed")).toHaveTextContent("2");
  expect(screen.getByText("(target file already exists)")).toBeInTheDocument();
  expect(screen.getByText("(another file would get the same name)")).toBeInTheDocument();
  expect(screen.getByText("raw.mkv")).toBeInTheDocument();
  expect(screen.getByText("Neat.mkv")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST")).toBe(false);

  fireEvent.click(confirm);
  expect(await screen.findByText("Renaming...")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  emit("library.rename_progress", { done: 3, total: 8 });
  expect(screen.getByText("Renaming 3/8")).toBeInTheDocument();
  emit("library.rename_completed", { renamed: 2, conflicts: 2, errors: 0 });
  expect(screen.getByText("Renamed 2 files, 2 conflicts, 0 errors")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Rename files" })).toBeInTheDocument();
  emit("library.rename_completed", { renamed: 0, conflicts: 0, errors: 0, error: "busy" });
  expect(document.getElementById("flash-error")).toHaveTextContent(
    "Rename skipped: a cleanup is running on this library",
  );
});

test("sidecar_cleanup_moves_exactly_the_previewed_files", async () => {
  const emit = fakeEvents();
  const files = ["/media/movies/Old/a.nfo", "/media/movies/Old/a.jpg"];
  const calls = stubApi(
    base([lib()], {
      [`GET ${PATHS}/sidecar-cleanup/preview`]: [
        {
          status: 422,
          body: {
            error: {
              code: "library_unavailable",
              message: "The library is unavailable. Check that its storage is reachable.",
            },
          },
        },
        {
          body: {
            count: 2,
            bytes: 2048,
            destination: "/media/movies/.mydia-trash",
            folders: [{ path: "/media/movies/Old", files }],
          },
        },
      ],
      [`POST ${PATHS}/sidecar-cleanup`]: { status: 202, body: { job_id: 1, conflict: false } },
    }),
  );
  renderApp("/admin/library-paths");
  const open = await screen.findByRole("button", { name: "Clean up orphaned sidecars" });
  fireEvent.click(open);
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "The library is unavailable. Check that its storage is reachable.",
  );
  expect(screen.getByRole("button", { name: "Move 0 files to trash" })).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

  fireEvent.click(open);
  expect(await screen.findByText(/2 files \(2(\.0)? KB\) will be moved to:/)).toBeInTheDocument();
  expect(screen.getByText("a.nfo")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Move 2 files to trash" }));
  expect(await screen.findByText("Cleaning up")).toBeInTheDocument();
  await waitFor(() =>
    expect(calls.find((c) => c.method === "POST")?.body).toEqual({ paths: files }),
  );
  emit("library.sidecar_cleanup_completed", { moved: 2, kept: 0, container: "/trash/x" });
  expect(screen.getByText("Moved 2 files to /trash/x")).toBeInTheDocument();
});

test("a_refused_or_failed_job_stops_the_spinner", async () => {
  const emit = fakeEvents();
  stubApi(
    base([lib()], {
      [`POST ${PATHS}/reclassify`]: [
        { status: 500, body: {} },
        { status: 202, body: {} },
      ],
    }),
  );
  renderApp("/admin/library-paths");
  fireEvent.click(await screen.findByRole("button", { name: "Re-classify All" }));
  expect(await screen.findByText("Failed to start reclassification")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Re-classify All" }));
  expect(await screen.findByText("Reclassifying...")).toBeInTheDocument();
  emit("library.reclassify_completed", { updated: 0, skipped: 0, error: "gone" });
  expect(document.getElementById("flash-error")).toHaveTextContent("An error occurred");
  expect(screen.queryByText("Reclassifying...")).not.toBeInTheDocument();
});
