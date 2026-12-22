import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const KEY = {
  id: "00000000-0000-4000-8000-0000000000aa",
  name: "Home automation",
  key_prefix: "mydia_ak_abcd1234",
  permissions: ["admin"],
  state: "active",
  scope: "library",
  inserted_at: "2026-12-15T00:00:00Z",
  last_used_at: null,
  expires_at: null,
};
const PLAIN = "mydia_ak_abcd1234EFGHijklMNOPqrstUVWXyz01";

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/accounts/api-keys": { body: { keys: [], env_library_key: false } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("api_key_created_is_shown_once_then_masked", async () => {
  let created = false;
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/api-keys": () => ({
        body: { keys: created ? [KEY] : [], env_library_key: false },
      }),
      "POST /api/v1/accounts/api-keys": () => {
        created = true;
        return { status: 201, body: { key: KEY, plain_key: PLAIN } };
      },
    }),
  );
  const { queryClient } = renderApp("/admin/api-keys");
  expect(
    await screen.findByText("No API keys yet. Create one to use the Library API."),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Home automation" } });
  fireEvent.change(screen.getByLabelText("Expires"), { target: { value: "30" } });
  fireEvent.click(screen.getByRole("button", { name: "Create key" }));

  expect(await screen.findByDisplayValue(PLAIN)).toBeInTheDocument();
  expect(
    screen.getByText("Copy it now. It is shown only once and cannot be recovered."),
  ).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    name: "Home automation",
    expires_in_days: 30,
  });

  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(screen.queryByDisplayValue(PLAIN)).not.toBeInTheDocument());
  // Only the prefix is listed afterwards.
  expect(await screen.findByText("mydia_ak_abcd1234...")).toBeInTheDocument();
  expect(screen.queryByText(PLAIN)).not.toBeInTheDocument();
  expect(
    JSON.stringify(
      queryClient
        .getMutationCache()
        .getAll()
        .map((m) => m.state),
    ),
  ).not.toContain(PLAIN);
  expect(screen.getByText("Library API")).toBeInTheDocument();
  expect(screen.getByText("Active")).toBeInTheDocument();
});

test("never_expiry_sends_null", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/accounts/api-keys": { status: 201, body: { key: KEY, plain_key: PLAIN } },
    }),
  );
  renderApp("/admin/api-keys");
  fireEvent.click(await screen.findByRole("button", { name: "New" }));
  fireEvent.change(screen.getByLabelText("Name"), { target: { value: "k" } });
  fireEvent.click(screen.getByRole("button", { name: "Create key" }));
  await screen.findByDisplayValue(PLAIN);
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    name: "k",
    expires_in_days: null,
  });
});

test("env_key_note_is_shown", async () => {
  stubApi(base({ "GET /api/v1/accounts/api-keys": { body: { keys: [], env_library_key: true } } }));
  renderApp("/admin/api-keys");
  expect(
    await screen.findByText("Set by LIBRARY_API_KEY. Remove the variable and restart to revoke."),
  ).toBeInTheDocument();
});

test("revoke_and_delete_ask_for_confirmation", async () => {
  let revoked = false;
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/api-keys": () => ({
        body: { keys: [{ ...KEY, state: revoked ? "revoked" : "active" }], env_library_key: false },
      }),
      "POST /api/v1/accounts/api-keys/00000000-0000-4000-8000-0000000000aa/revoke": () => {
        revoked = true;
        return { body: { ...KEY, state: "revoked" } };
      },
      "DELETE /api/v1/accounts/api-keys/00000000-0000-4000-8000-0000000000aa": { status: 204 },
    }),
  );
  renderApp("/admin/api-keys");
  fireEvent.click(await screen.findByRole("button", { name: "Revoke" }));
  expect(screen.getByText("Revoke 'Home automation'?")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST")).toBe(false);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Revoke key" }));
  expect(await screen.findByText("Key revoked")).toBeInTheDocument();
  expect(await screen.findByText("Revoked")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Revoke" })).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(calls.some((c) => c.method === "DELETE")).toBe(false);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete key" }));
  expect(await screen.findByText("Key deleted")).toBeInTheDocument();
});
