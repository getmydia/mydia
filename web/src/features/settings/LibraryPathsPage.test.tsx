import { fireEvent, screen, waitFor, within } from "@testing-library/react";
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
