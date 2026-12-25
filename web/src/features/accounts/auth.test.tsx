import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, UNAUTHORIZED, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const PASSKEY_BOOTSTRAP = { ...BOOTSTRAP, passkeys_available: true };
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

test.each([
  ["oidc_not_configured", "OIDC authentication is not configured."],
  ["oidc_unavailable", "The identity provider did not respond in time. Please try again."],
  ["oidc_invalid_state", "Authentication failed: Cross-Site Request Forgery attack (csrf_attack)"],
  ["oidc_missing_code", "Authentication failed: Query string does not contain field 'code' (code)"],
  ["oidc_invalid_subject", "Authentication failed: Invalid subject (sub)"],
  ["oidc_token_failed", "Authentication failed. Please try again."],
  [
    "oidc_email_taken",
    "An account with this email already exists. Sign in with your password, then link SSO from your profile.",
  ],
  ["oidc_identity_taken", "This SSO account is already linked to another Mydia account."],
  ["oidc_already_linked", "This account was linked to SSO by another sign-in. Please try again."],
])("login_shows_the_oidc_flash_for_%s", async (code, text) => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, oidc_enabled: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
  });
  renderApp(`/auth/login?error=${code}`);
  expect(await screen.findByRole("alert")).toHaveTextContent(text);
});

test("login_shows_the_oidc_flash_detail", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, oidc_enabled: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/flash": {
      body: { errors: "The authorization code has expired (invalid_grant)" },
    },
  });
  renderApp("/auth/login?error=oidc_token_failed");
  await waitFor(() =>
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Authentication failed: The authorization code has expired (invalid_grant)",
    ),
  );
});

test("totp_page_shows_error_from_form_redirect", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/session/pending": {
      body: { totp_enabled: true, passkey_available: false },
    },
  });
  renderApp("/auth/login/totp?error=invalid_code");
  expect(await screen.findByRole("alert")).toHaveTextContent("Invalid code");
});

test("login_goes_to_totp_step", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": [UNAUTHORIZED, UNAUTHORIZED, { body: user() }],
    "POST /api/v1/accounts/session": { body: { totp_required: true, user: null } },
    "GET /api/v1/accounts/session/pending": {
      body: { totp_enabled: true, passkey_available: false },
    },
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
      "GET /api/v1/accounts/bootstrap": { body: PASSKEY_BOOTSTRAP },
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
      "GET /api/v1/accounts/bootstrap": { body: PASSKEY_BOOTSTRAP },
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
      "GET /api/v1/accounts/bootstrap": { body: PASSKEY_BOOTSTRAP },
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
      "GET /api/v1/accounts/session/pending": {
        body: { totp_enabled: true, passkey_available: true },
      },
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
      "GET /api/v1/accounts/session/pending": {
        body: { totp_enabled: true, passkey_available: true },
      },
      "POST /auth/login/totp/passkey-options": {
        body: {
          publicKey: { challenge: "AAAA", allowCredentials: [], userVerification: "preferred" },
        },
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

test("login_shows_the_passkey_button_only_when_the_server_says_passkeys_are_available", async () => {
  const restore = enablePasskeyBrowser(async () => ASSERTION);
  try {
    // Available, even with password sign-in off (Elixir's @passkeys_available).
    stubApi({
      "GET /api/v1/accounts/bootstrap": {
        body: { ...PASSKEY_BOOTSTRAP, local_enabled: false, oidc_enabled: true },
      },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
    });
    renderApp("/auth/login");
    expect(
      await screen.findByRole("button", { name: "Sign in with a passkey" }),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Username")).not.toBeInTheDocument();
  } finally {
    restore();
  }
});

test("login_hides_the_passkey_button_when_the_host_cannot_use_passkeys", async () => {
  const restore = enablePasskeyBrowser(async () => ASSERTION);
  try {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
    });
    renderApp("/auth/login");
    await screen.findByRole("heading", { name: "Sign In" });
    expect(
      screen.queryByRole("button", { name: "Sign in with a passkey" }),
    ).not.toBeInTheDocument();
  } finally {
    restore();
  }
});

test("totp_page_shows_the_passkey_button_only_to_a_user_with_a_passkey", async () => {
  const restore = enablePasskeyBrowser(async () => ASSERTION);
  try {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": UNAUTHORIZED,
      "GET /api/v1/accounts/session/pending": {
        body: { totp_enabled: true, passkey_available: false },
      },
    });
    renderApp("/auth/login/totp");
    expect(await screen.findByLabelText("Authentication code")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Use a passkey" })).not.toBeInTheDocument();
  } finally {
    restore();
  }
});

test("totp_page_hides_the_code_form_for_a_passkey_only_account", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/session/pending": {
      body: { totp_enabled: false, passkey_available: true },
    },
  });
  renderApp("/auth/login/totp");
  expect(await screen.findByRole("button", { name: "Use a passkey" })).toBeInTheDocument();
  expect(screen.queryByLabelText("Authentication code")).not.toBeInTheDocument();
});

test("totp_page_explains_a_passkey_that_cannot_be_used_at_this_address", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/session/pending": {
      body: { totp_enabled: false, passkey_available: false },
    },
  });
  renderApp("/auth/login/totp");
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "Your passkey can't be used at this address.",
  );
});

test("totp_page_without_a_pending_sign_in_goes_back_to_login", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/session/pending": {
      status: 401,
      body: { error: { code: "no_pending_sign_in", message: "No sign-in in progress" } },
    },
  });
  const { router } = renderApp("/auth/login/totp");
  await waitFor(() => expect(router.state.location.pathname).toBe("/auth/login"));
  expect(router.state.location.search).toEqual({});
});

test("totp_page_with_an_expired_sign_in_returns_to_login_with_the_flash", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "GET /api/v1/accounts/session/pending": {
      status: 401,
      body: { error: { code: "sign_in_expired", message: "Sign-in expired, please try again" } },
    },
  });
  renderApp("/auth/login/totp");
  expect(await screen.findByRole("alert")).toHaveTextContent("Sign-in expired, please try again");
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
  expect(screen.queryByLabelText("Email")).not.toBeInTheDocument();
  fireEvent.click(screen.getByLabelText("Generate random password"));
  expect(screen.queryByLabelText("Password")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Create Admin Account" }));

  const shown = await screen.findByDisplayValue("Gen3rated-Passw0rd-xyzAB");
  expect(shown).toHaveAttribute("readonly");
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    username: "admin",
    display_name: null,
    password_mode: "random",
  });

  const writeText = vi.fn(async () => undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  fireEvent.click(screen.getByRole("button", { name: "Copy password" }));
  expect(await screen.findByText("Copied")).toBeInTheDocument();
  expect(writeText).toHaveBeenCalledWith("Gen3rated-Passw0rd-xyzAB");
  Reflect.deleteProperty(navigator, "clipboard");

  fireEvent.click(screen.getByRole("button", { name: "Continue to Mydia" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(screen.queryByDisplayValue("Gen3rated-Passw0rd-xyzAB")).not.toBeInTheDocument();
});

test("setup_custom_password_lands_home", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, needs_setup: true } },
    "GET /api/v1/accounts/me": UNAUTHORIZED,
    "POST /api/v1/accounts/setup": {
      status: 201,
      body: { user: user(), generated_password: null },
    },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/setup");
  await screen.findByRole("heading", { name: "Welcome to Mydia!" });
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "admin" } });
  expect(screen.queryByLabelText("Email")).not.toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Display Name (Optional)"), { target: { value: "Ada" } });
  fireEvent.change(screen.getByLabelText("Password"), { target: { value: "password123" } });
  fireEvent.click(screen.getByRole("button", { name: "Create Admin Account" }));

  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({
    username: "admin",
    display_name: "Ada",
    password_mode: "custom",
    password: "password123",
  });
});
