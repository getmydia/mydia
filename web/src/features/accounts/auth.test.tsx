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

const ASSERTION = {
  id: "cred-1",
  rawId: new ArrayBuffer(4),
  type: "public-key",
  response: {
    authenticatorData: new ArrayBuffer(4),
    clientDataJSON: new ArrayBuffer(4),
    signature: new ArrayBuffer(4),
    userHandle: null,
  },
};

function enablePasskeyBrowser(get: () => Promise<unknown>) {
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { get } });
  Object.defineProperty(window, "isSecureContext", { configurable: true, value: true });
  Object.defineProperty(window, "PublicKeyCredential", { configurable: true, value: class {} });
  return () => {
    Object.defineProperty(navigator, "credentials", { configurable: true, value: undefined });
    Object.defineProperty(window, "isSecureContext", { configurable: true, value: false });
    Reflect.deleteProperty(window, "PublicKeyCredential");
  };
}

test("login_with_a_passkey_signs_in", async () => {
  const get = vi.fn(async () => ASSERTION);
  const restore = enablePasskeyBrowser(get);
  try {
    const calls = stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": { body: user() },
      "POST /auth/passkey/options": {
        body: {
          publicKey: {
            challenge: "AAAA",
            rpId: "localhost",
            allowCredentials: [],
            userVerification: "required",
          },
        },
      },
      "POST /auth/passkey/login": { body: { redirect: "/" } },
      "GET /api/v1/health": HEALTH,
    });
    const { router } = renderApp("/auth/login?next=%2Fcalendar");
    await screen.findByRole("heading", { name: "Sign In" });
    fireEvent.click(await screen.findByRole("button", { name: "Sign in with a passkey" }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/calendar"));
    expect(get).toHaveBeenCalled();
    expect(calls.some((c) => c.method === "POST" && c.path === "/auth/passkey/options")).toBe(true);
    const verify = calls.find((c) => c.path === "/auth/passkey/login");
    expect(verify?.body).toMatchObject({
      credential: {
        id: "cred-1",
        type: "public-key",
        response: {
          authenticatorData: "AAAAAA",
          clientDataJSON: "AAAAAA",
          signature: "AAAAAA",
          userHandle: null,
        },
      },
    });
  } finally {
    restore();
  }
});

test("login_with_a_passkey_shows_the_server_error", async () => {
  const restore = enablePasskeyBrowser(async () => ASSERTION);
  try {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
      "POST /auth/passkey/options": {
        body: { publicKey: { challenge: "AAAA", rpId: "localhost", allowCredentials: [] } },
      },
      "POST /auth/passkey/login": {
        status: 401,
        body: { error: "Passkey not recognised" },
      },
    });
    renderApp("/auth/login");
    await screen.findByRole("heading", { name: "Sign In" });
    fireEvent.click(await screen.findByRole("button", { name: "Sign in with a passkey" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Passkey not recognised");
  } finally {
    restore();
  }
});

test("login_with_a_passkey_reports_a_cancelled_ceremony", async () => {
  const cancelled = Object.assign(new Error("cancelled"), { name: "NotAllowedError" });
  const restore = enablePasskeyBrowser(async () => {
    throw cancelled;
  });
  try {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
      "POST /auth/passkey/options": {
        body: { publicKey: { challenge: "AAAA", rpId: "localhost", allowCredentials: [] } },
      },
    });
    renderApp("/auth/login");
    await screen.findByRole("heading", { name: "Sign In" });
    fireEvent.click(await screen.findByRole("button", { name: "Sign in with a passkey" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The passkey request was cancelled or timed out.",
    );
  } finally {
    restore();
  }
});

test("totp_page_completes_a_pending_sign_in_with_a_passkey", async () => {
  const get = vi.fn(async () => ASSERTION);
  const restore = enablePasskeyBrowser(get);
  try {
    const calls = stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": { body: user() },
      "POST /auth/login/totp/passkey-options": {
        body: {
          publicKey: {
            challenge: "AAAA",
            allowCredentials: [{ id: "AAAA", type: "public-key" }],
            userVerification: "preferred",
          },
        },
      },
      "POST /auth/login/totp/passkey": { body: { redirect: "/" } },
      "GET /api/v1/health": HEALTH,
    });
    const { router } = renderApp("/auth/login/totp");
    fireEvent.click(await screen.findByRole("button", { name: "Use a passkey" }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    expect(get).toHaveBeenCalled();
    const options = calls.find((c) => c.path === "/auth/login/totp/passkey-options");
    expect(options).toBeDefined();
    const verify = calls.find((c) => c.path === "/auth/login/totp/passkey");
    expect(verify?.body).toMatchObject({
      credential: { id: "cred-1", response: { signature: "AAAAAA" } },
    });
    expect(calls.some((c) => c.path === "/api/v1/accounts/session/totp")).toBe(false);
  } finally {
    restore();
  }
});

test("totp_page_passkey_failure_shows_the_server_error", async () => {
  const restore = enablePasskeyBrowser(async () => ASSERTION);
  try {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
      "POST /auth/login/totp/passkey-options": {
        body: { publicKey: { challenge: "AAAA", allowCredentials: [], userVerification: "preferred" } },
      },
      "POST /auth/login/totp/passkey": {
        status: 429,
        body: { error: "Too many login attempts. Please try again later." },
      },
    });
    renderApp("/auth/login/totp");
    fireEvent.click(await screen.findByRole("button", { name: "Use a passkey" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Too many login attempts. Please try again later.",
    );
  } finally {
    restore();
  }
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
