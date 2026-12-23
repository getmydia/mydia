import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const ADMIN = {
  ...user(),
  restrictions: {},
  passkey_count: 0,
};
const BOB = {
  ...ADMIN,
  id: "00000000-0000-4000-8000-000000000002",
  username: "bob",
  email: "bob@example.com",
  role: "user",
  has_totp: true,
  restrictions: { allowed_categories: [], max_content_age: null },
};

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/accounts/users": { body: [ADMIN, BOB] },
    "GET /api/v1/requests/stats": {
      body: {
        approved: 2,
        pending: 1,
        rejected: 0,
        total: 3,
        users: [
          {
            user_id: "00000000-0000-4000-8000-000000000001",
            approved: 2,
            pending: 1,
            rejected: 0,
            total: 3,
          },
          {
            user_id: "00000000-0000-4000-8000-000000000002",
            approved: 2,
            pending: 1,
            rejected: 0,
            total: 3,
          },
        ],
      },
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("lists_users_with_badges", async () => {
  stubApi(base());
  renderApp("/admin/users");
  const row = (await screen.findByText("bob@example.com")).closest("tr")!;
  expect(within(row).getByText("2FA")).toBeInTheDocument();
  expect(within(row).getByText("User", { selector: "span.badge" })).toBeInTheDocument();
  expect(within(row).getByText("Never")).toBeInTheDocument();
  await waitFor(() => expect(within(row).getByText("3")).toBeInTheDocument());
});

test("users_without_an_email_have_no_email_line", async () => {
  stubApi(base({ "GET /api/v1/accounts/users": { body: [ADMIN, { ...BOB, email: null }] } }));
  renderApp("/admin/users");
  expect((await screen.findByText("bob")).parentElement?.children).toHaveLength(1);
  expect(
    screen.getByText("admin@example.com", { selector: "td *" }).parentElement?.children,
  ).toHaveLength(2);
});

test("create_user_shows_generated_password_once", async () => {
  let created = false;
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/users": () => ({ body: created ? [ADMIN, BOB] : [ADMIN] }),
      "POST /api/v1/accounts/users": () => {
        created = true;
        return { status: 201, body: { user: BOB, generated_password: "Gen3rated-Pass" } };
      },
    }),
  );
  const { queryClient } = renderApp("/admin/users");
  fireEvent.click(await screen.findByRole("button", { name: "Create Local User" }));
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "bob" } });
  expect(screen.queryByLabelText("Email")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Create User" }));

  expect(await screen.findByText("Gen3rated-Pass")).toBeInTheDocument();
  expect(
    screen.getByText("Save the password below - it won't be shown again."),
  ).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST");
  expect(post?.body).toEqual({ username: "bob", role: "guest", password_mode: "auto" });

  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(screen.queryByText("Gen3rated-Pass")).not.toBeInTheDocument());
  expect(
    JSON.stringify(
      queryClient
        .getMutationCache()
        .getAll()
        .map((m) => m.state),
    ),
  ).not.toContain("Gen3rated-Pass");
  expect(await screen.findByText("bob@example.com")).toBeInTheDocument();

  // Opening the modal again shows a fresh form, not the old password.
  fireEvent.click(screen.getByRole("button", { name: "Create Local User" }));
  expect(screen.getByLabelText("Username")).toHaveValue("");
  expect(screen.queryByText("Gen3rated-Pass")).not.toBeInTheDocument();
});

test("create_user_manual_mode_sends_password", async () => {
  const calls = stubApi(
    base({ "POST /api/v1/accounts/users": { status: 201, body: { user: BOB } } }),
  );
  renderApp("/admin/users");
  fireEvent.click(await screen.findByRole("button", { name: "Create Local User" }));
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "bob" } });
  expect(screen.queryByLabelText("Email")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("radio", { name: "Set Manually" }));
  fireEvent.change(screen.getByLabelText("Password"), { target: { value: "hunter22hunter" } });
  fireEvent.change(screen.getByLabelText("Confirm Password"), {
    target: { value: "hunter22hunter" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Create User" }));
  expect(await screen.findByText("User created successfully.")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toMatchObject({
    password_mode: "manual",
    password: "hunter22hunter",
    password_confirmation: "hunter22hunter",
  });
});

test("role_filter_updates_url", async () => {
  const calls = stubApi(base());
  const { router } = renderApp("/admin/users");
  fireEvent.change(await screen.findByLabelText("Filter by role"), { target: { value: "admin" } });
  await waitFor(() => expect(router.state.location.search).toMatchObject({ role: "admin" }));
  await waitFor(() =>
    expect(
      calls.some(
        (c) => c.method === "GET" && c.path.includes("/users?") && c.path.includes("role=admin"),
      ),
    ).toBe(true),
  );
});

test("search_updates_url", async () => {
  const calls = stubApi(base());
  const { router } = renderApp("/admin/users");
  fireEvent.change(await screen.findByLabelText("Search users"), { target: { value: "bo" } });
  await waitFor(() => expect(router.state.location.search).toMatchObject({ q: "bo" }));
  await waitFor(() => expect(calls.some((c) => c.path.includes("q=bo"))).toBe(true));
});

test("search_then_role_within_debounce_keeps_both", async () => {
  stubApi(base());
  const { router } = renderApp("/admin/users");
  fireEvent.change(await screen.findByLabelText("Search users"), { target: { value: "bo" } });
  fireEvent.change(screen.getByLabelText("Filter by role"), { target: { value: "admin" } });
  await waitFor(() =>
    expect(router.state.location.search).toMatchObject({ q: "bo", role: "admin" }),
  );
  expect(screen.getByLabelText("Search users")).toHaveValue("bo");
});

test("back_navigation_updates_search_input", async () => {
  stubApi(base());
  const { router } = renderApp("/admin/users?q=al");
  expect(await screen.findByLabelText("Search users")).toHaveValue("al");
  fireEvent.change(screen.getByLabelText("Search users"), { target: { value: "bob" } });
  await waitFor(() => expect(router.state.location.search).toMatchObject({ q: "bob" }));
  await router.navigate({ to: "/admin/users", search: { q: "zed" } as never });
  await waitFor(() => expect(screen.getByLabelText("Search users")).toHaveValue("zed"));
  router.history.back();
  await waitFor(() => expect(screen.getByLabelText("Search users")).toHaveValue("bob"));
});

test("last_admin_role_select_is_disabled_with_hint", async () => {
  stubApi(base());
  renderApp("/admin/users");
  const main = await screen.findByRole("main");
  const row = (await within(main).findByText("admin@example.com")).closest("tr")!;
  fireEvent.click(within(row).getByRole("button", { name: "Edit role" }));
  expect(screen.getByLabelText("Role", { selector: "select" })).toBeDisabled();
  expect(
    screen.getByText("This is the only admin. Promote another user to admin first."),
  ).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Update Role" })).toBeDisabled();
});

test("cannot_delete_self_and_delete_asks_for_confirmation", async () => {
  let deleted = false;
  const calls = stubApi(
    base({
      "DELETE /api/v1/accounts/users/00000000-0000-4000-8000-000000000002": () => {
        deleted = true;
        return { status: 204 };
      },
      "GET /api/v1/accounts/users": () => ({ body: deleted ? [ADMIN] : [ADMIN, BOB] }),
    }),
  );
  renderApp("/admin/users");
  const main = await screen.findByRole("main");
  const adminRow = (await within(main).findByText("admin@example.com")).closest("tr")!;
  expect(within(adminRow).queryByRole("button", { name: "Delete user" })).not.toBeInTheDocument();
  const row = within(main).getByText("bob@example.com").closest("tr")!;
  fireEvent.click(within(row).getByRole("button", { name: "Delete user" }));
  expect(screen.getByText("Are you sure you want to delete bob?")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(false);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete User" }));
  expect(await screen.findByText("User deleted successfully.")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByText("bob@example.com")).not.toBeInTheDocument());
});

test("library_access_saves_categories_and_age", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/library/unrated/count": { body: { count: 41 } },
      "PUT /api/v1/accounts/users/00000000-0000-4000-8000-000000000002/restrictions": {
        body: { allowed_categories: ["movie"], max_content_age: 12 },
      },
    }),
  );
  renderApp("/admin/users");
  const main = await screen.findByRole("main");
  const adminRow = (await within(main).findByText("admin@example.com")).closest("tr")!;
  expect(
    within(adminRow).queryByRole("button", { name: "Library access" }),
  ).not.toBeInTheDocument();
  const row = within(main).getByText("bob@example.com").closest("tr")!;
  fireEvent.click(within(row).getByRole("button", { name: "Library access" }));
  expect(
    await screen.findByText(/41 of your library items currently have none/),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Movies" }));
  fireEvent.change(screen.getByLabelText("Maximum age rating"), { target: { value: "12" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Access updated")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({
    allowed_categories: ["movie"],
    max_content_age: 12,
  });
});

test("reset_two_factor_asks_for_confirmation", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/accounts/users/00000000-0000-4000-8000-000000000002/reset-2fa": { status: 204 },
    }),
  );
  renderApp("/admin/users");
  const row = (await screen.findByText("bob@example.com")).closest("tr")!;
  fireEvent.click(within(row).getByRole("button", { name: "Reset two-factor authentication" }));
  expect(calls.some((c) => c.method === "POST")).toBe(false);
  fireEvent.click(
    within(screen.getByRole("dialog")).getByRole("button", {
      name: "Reset two-factor authentication",
    }),
  );
  expect(await screen.findByText("Two-factor authentication turned off.")).toBeInTheDocument();
});

test("escape_closes_modal", async () => {
  stubApi(base());
  renderApp("/admin/users");
  fireEvent.click(await screen.findByRole("button", { name: "Create Local User" }));
  fireEvent.keyDown(document, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

test("reset_password_auto_shows_new_password", async () => {
  stubApi(
    base({
      "POST /api/v1/accounts/users/00000000-0000-4000-8000-000000000002/password": {
        body: { generated_password: "N3w-Generated" },
      },
    }),
  );
  const { queryClient } = renderApp("/admin/users");
  const row = (await screen.findByText("bob@example.com")).closest("tr")!;
  fireEvent.click(within(row).getByRole("button", { name: "Reset password" }));
  fireEvent.click(
    within(screen.getByRole("dialog")).getByRole("button", { name: "Reset Password" }),
  );
  expect(await screen.findByText("N3w-Generated")).toBeInTheDocument();
  expect(screen.getByText("Password reset successfully!")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(
    JSON.stringify(
      queryClient
        .getMutationCache()
        .getAll()
        .map((m) => m.state),
    ),
  ).not.toContain("N3w-Generated");
});
