import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const ID = "00000000-0000-4000-8000-0000000000b1";
const backend = (over: Record<string, unknown> = {}) => ({
  id: ID,
  name: "minio",
  endpoint: "http://minio:9000",
  region: "us-east-1",
  bucket: "media",
  access_key_id: "AK",
  path_style: true,
  runtime: false,
  ...over,
});

function base(list: unknown[], extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/library/storage-backends": { body: list },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("storage_backend_form_shows_field_errors", async () => {
  const calls = stubApi(
    base([], {
      "POST /api/v1/library/storage-backends": {
        status: 422,
        body: {
          error: { code: "invalid", message: "invalid storage backend" },
          errors: {
            name: ["use letters, digits, dot, dash or underscore"],
            bucket: ["can't be blank"],
          },
        },
      },
    }),
  );
  renderApp("/admin/storage-backends");
  expect(
    await screen.findByText(
      "No storage backends yet. Add one to keep a library in an S3-compatible bucket.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Add storage backend" }));
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "bad name" } });
  fireEvent.change(within(dialog).getByLabelText("Secret access key"), {
    target: { value: "s3cr3t" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(
    await within(dialog).findByText("use letters, digits, dot, dash or underscore"),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("can't be blank")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toMatchObject({
    name: "bad name",
    endpoint: null,
    secret_access_key: "s3cr3t",
    path_style: true,
  });
});

test("storage_backend_test_and_runtime_rows", async () => {
  stubApi(
    base(
      [
        backend(),
        backend({
          id: "runtime::storage_backend::aws",
          name: "aws",
          endpoint: null,
          region: "eu-west-1",
          runtime: true,
        }),
      ],
      {
        [`POST /api/v1/library/storage-backends/${ID}/test`]: [
          { body: { name: "minio", ok: true, error: null } },
          { body: { name: "minio", ok: false, error: "access denied for bucket media" } },
        ],
      },
    ),
  );
  renderApp("/admin/storage-backends");
  expect(await screen.findByText("AWS (eu-west-1) / media")).toBeInTheDocument();
  expect(document.getElementById("edit-storage-backend-aws")).toBeDisabled();
  expect(document.getElementById("delete-storage-backend-aws")).toBeDisabled();
  fireEvent.click(document.getElementById("test-storage-backend-minio")!);
  expect(await screen.findByText("minio: connected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("test-storage-backend-minio")!);
  expect(await screen.findByText("minio: access denied for bucket media")).toBeInTheDocument();
});

test("storage_backend_delete_in_use_is_flashed", async () => {
  stubApi(
    base([backend()], {
      [`DELETE /api/v1/library/storage-backends/${ID}`]: {
        status: 409,
        body: {
          error: {
            code: "conflict",
            message: "it is still used by 1 library path(s); remove or move them first",
          },
        },
      },
    }),
  );
  renderApp("/admin/storage-backends");
  await screen.findByText("minio");
  fireEvent.click(document.getElementById("delete-storage-backend-minio")!);
  expect(screen.getByText("Delete storage backend minio?")).toBeInTheDocument();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete" }));
  await waitFor(() =>
    expect(
      screen.getByText(
        "Cannot delete storage backend minio: it is still used by 1 library path(s); remove or move them first",
      ),
    ).toBeInTheDocument(),
  );
});
