import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, UNAUTHORIZED, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const HEALTH = { body: { status: "ok", version: "0.1.0" } };

function fillLogin(username: string, password: string) {
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: username } });
  fireEvent.change(screen.getByLabelText("Password"), { target: { value: password } });
  fireEvent.click(screen.getByRole("button", { name: "Log In" }));
}

test("login_posts_credentials_and_navigates", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": [UNAUTHORIZED, { body: user() }],
    "POST /api/v1/accounts/session": { body: { totp_required: false, user: user() } },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/auth/login?next=%2Fcalendar%3Fview%3Dweek");

  await screen.findByRole("heading", { name: "Sign In" });
  fillLogin("admin", "password123");

  await waitFor(() => expect(router.state.location.pathname).toBe("/calendar"));
  expect(router.state.location.search).toEqual({ view: "week" });
  const post = calls.find((c) => c.method === "POST");
  expect(post?.path).toBe("/api/v1/accounts/session");
  expect(post?.body).toEqual({ username: "admin", password: "password123" });
});

test("login_ignores_offsite_next", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": [UNAUTHORIZED, { body: user() }],
    "POST /api/v1/accounts/session": { body: { totp_required: false, user: user() } },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/auth/login?next=%2F%2Fevil.example%2F");
  await screen.findByRole("heading", { name: "Sign In" });
  fillLogin("admin", "password123");
  await waitFor(() => expect(router.state.location.href).toBe("/"));
});

test("login_shows_invalid_message", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "POST /api/v1/accounts/session": {
      status: 401,
      body: { error: { code: "invalid_credentials", message: "Invalid username or password" } },
    },
  });
  const { router } = renderApp("/auth/login");
  await screen.findByRole("heading", { name: "Sign In" });
  fillLogin("admin", "wrong");

  expect(await screen.findByRole("alert")).toHaveTextContent("Invalid username or password");
  expect(router.state.location.pathname).toBe("/auth/login");
});

test("login_shows_error_query_message", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
  });
  renderApp("/auth/login?error=rate_limited");
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "Too many login attempts. Please try again later.",
  );
});

test("totp_page_shows_error_from_form_redirect", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
  });
  renderApp("/auth/login/totp?error=invalid_code");
  expect(await screen.findByRole("alert")).toHaveTextContent("Invalid code");
});

test("login_goes_to_totp_step", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": [UNAUTHORIZED, UNAUTHORIZED, { body: user() }],
    "POST /api/v1/accounts/session": { body: { totp_required: true, user: null } },
    "POST /api/v1/accounts/session/totp": [
      { status: 401, body: { error: { code: "invalid_code", message: "Invalid code" } } },
      { body: { user: user() } },
    ],
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/auth/login");
  await screen.findByRole("heading", { name: "Sign In" });
  fillLogin("admin", "password123");

  await waitFor(() => expect(router.state.location.pathname).toBe("/auth/login/totp"));
  const code = await screen.findByLabelText("Authentication code");
  fireEvent.change(code, { target: { value: "000000" } });
  fireEvent.click(screen.getByRole("button", { name: "Verify" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("Invalid code");

  fireEvent.change(code, { target: { value: "123456" } });
  fireEvent.click(screen.getByRole("button", { name: "Verify" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  const totp = calls.filter((c) => c.path === "/api/v1/accounts/session/totp");
  expect(totp.map((c) => c.body)).toEqual([{ code: "000000" }, { code: "123456" }]);
});

test("anonymous_is_sent_to_login", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
  });
  const { router } = renderApp("/?tab=x");
  await waitFor(() => expect(router.state.location.pathname).toBe("/auth/login"));
  expect(router.state.location.search).toEqual({ next: "/?tab=x" });
});

test("anonymous_on_empty_instance_goes_to_setup", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, needs_setup: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
  });
  const { router } = renderApp("/");
  await waitFor(() => expect(router.state.location.pathname).toBe("/setup"));
  expect(await screen.findByRole("heading", { name: "Welcome to Mydia!" })).toBeInTheDocument();
});

test("setup_random_password_shown_once", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, needs_setup: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "POST /api/v1/accounts/setup": {
      status: 201,
      body: { user: user(), generated_password: "Gen3rated-Passw0rd-xyzAB" },
    },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/setup");
  await screen.findByRole("heading", { name: "Welcome to Mydia!" });

  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "admin" } });
  fireEvent.change(screen.getByLabelText("Email"), { target: { value: "admin@example.com" } });
  fireEvent.click(screen.getByLabelText("Generate random password"));
  expect(screen.queryByLabelText("Password")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Create Admin Account" }));

  const shown = await screen.findByDisplayValue("Gen3rated-Passw0rd-xyzAB");
  expect(shown).toHaveAttribute("readonly");
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    username: "admin",
    email: "admin@example.com",
    display_name: null,
    password_mode: "random",
  });

  fireEvent.click(screen.getByRole("button", { name: "Continue to Mydia" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(screen.queryByDisplayValue("Gen3rated-Passw0rd-xyzAB")).not.toBeInTheDocument();
});

test("setup_custom_password_lands_home", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, needs_setup: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "POST /api/v1/accounts/setup": { status: 201, body: { user: user(), generated_password: null } },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/setup");
  await screen.findByRole("heading", { name: "Welcome to Mydia!" });
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "admin" } });
  fireEvent.change(screen.getByLabelText("Email"), { target: { value: "admin@example.com" } });
  fireEvent.change(screen.getByLabelText("Display Name (Optional)"), { target: { value: "Ada" } });
  fireEvent.change(screen.getByLabelText("Password"), { target: { value: "password123" } });
  fireEvent.click(screen.getByRole("button", { name: "Create Admin Account" }));

  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    username: "admin",
    email: "admin@example.com",
    display_name: "Ada",
    password_mode: "custom",
    password: "password123",
  });
});
