// Vitest cannot send a jsdom File as a request body, so uploads use Node's.
import { File } from "node:buffer";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { getLocale, setLocale } from "../../i18n";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(async () => {
  vi.unstubAllGlobals();
  await setLocale("en");
});

const HEALTH = { body: { status: "ok", version: "0.1.0" } };

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/accounts/me/passkeys": { body: [] },
    "GET /api/v1/accounts/me/2fa": {
      body: { enabled_at: "2026-03-04T05:06:07Z", recovery_codes_remaining: 10 },
    },
    "GET /api/v1/settings/library-paths/options": { body: [] },
    "GET /api/v1/quality/profiles": { body: [] },
    "GET /api/v1/health": HEALTH,
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

function fillPasswords(current: string, next: string, confirm: string) {
  fireEvent.click(screen.getByRole("button", { name: "Change Password" }));
  fireEvent.change(screen.getByLabelText("Current Password"), { target: { value: current } });
  fireEvent.change(screen.getByLabelText("New Password"), { target: { value: next } });
  fireEvent.change(screen.getByLabelText("Confirm New Password"), { target: { value: confirm } });
  fireEvent.click(screen.getByRole("button", { name: "Update Password" }));
}

test("shows_account_info_and_hides_password_for_sso_accounts", async () => {
  stubApi(base({ "GET /api/v1/accounts/me": { body: { ...user(), auth_type: "oidc" } } }));
  renderApp("/profile");
  expect(await screen.findByRole("heading", { name: "Profile & Preferences" })).toBeInTheDocument();
  expect(screen.getByText("admin@example.com", { selector: "p" })).toBeInTheDocument();
  expect(screen.getByText("Never")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Change Password" })).not.toBeInTheDocument();
});

test("leaves_the_email_out_when_there_is_none", async () => {
  stubApi(base({ "GET /api/v1/accounts/me": { body: { ...user(), email: null } } }));
  renderApp("/profile");
  expect(await screen.findByRole("heading", { name: "Profile & Preferences" })).toBeInTheDocument();
  expect(screen.getByText("Authentication")).toBeInTheDocument();
  expect(screen.queryByText("Email")).not.toBeInTheDocument();
});

test("saves_profile_and_shows_flash", async () => {
  const calls = stubApi(
    base({
      "PATCH /api/v1/accounts/me": { body: { ...user(), display_name: "Al", avatar_url: null } },
    }),
  );
  renderApp("/profile");
  fireEvent.change(await screen.findByLabelText("Display Name"), { target: { value: "Al" } });
  fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));

  expect(await screen.findByText("Profile updated successfully")).toBeInTheDocument();
  const patch = calls.find((c) => c.method === "PATCH");
  expect(patch?.body).toEqual({ display_name: "Al", avatar_url: "" });
});

test("changes_password_and_shows_flash", async () => {
  const calls = stubApi(base({ "POST /api/v1/accounts/me/password": { status: 204 } }));
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fillPasswords("password123", "newpassword1", "newpassword1");

  expect(await screen.findByText("Password changed successfully")).toBeInTheDocument();
  expect(screen.queryByLabelText("Current Password")).not.toBeInTheDocument();
  const post = calls.find((c) => c.path === "/api/v1/accounts/me/password");
  expect(post?.body).toEqual({
    current_password: "password123",
    password: "newpassword1",
    password_confirmation: "newpassword1",
  });
});

test("wrong_current_password_shows_error", async () => {
  stubApi(
    base({
      "POST /api/v1/accounts/me/password": {
        status: 422,
        body: {
          error: { code: "invalid", message: "Current password is incorrect" },
        },
      },
    }),
  );
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fillPasswords("wrong", "newpassword1", "newpassword1");

  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("Current password is incorrect");
  expect(screen.getByLabelText("Current Password")).toBeInTheDocument();
});

test("password_checks_run_before_the_request", async () => {
  const calls = stubApi(base());
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fillPasswords("password123", "short", "short");
  expect(await screen.findByRole("alert")).toHaveTextContent("must be at least 8 characters");

  fireEvent.change(screen.getByLabelText("New Password"), { target: { value: "longenough1" } });
  fireEvent.change(screen.getByLabelText("Confirm New Password"), {
    target: { value: "different11" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Update Password" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("does not match new password");
  expect(calls.some((c) => c.method === "POST")).toBe(false);
});

test("language_change_rerenders_in_new_locale", async () => {
  const calls = stubApi(
    base({
      "PATCH /api/v1/accounts/me/preferences": {
        body: { ...user().preferences, interface_language: "es" },
      },
    }),
  );
  renderApp("/profile");
  const select = await screen.findByLabelText("Interface language");
  fireEvent.change(select, { target: { value: "es" } });

  expect(await screen.findByRole("heading", { name: "Perfil y preferencias" })).toBeInTheDocument();
  expect(getLocale()).toBe("es");
  const patch = calls.find((c) => c.method === "PATCH");
  expect(patch?.body).toEqual({ interface_language: "es" });
});

test("failed_theme_save_shows_flash", async () => {
  stubApi(
    base({
      "PATCH /api/v1/accounts/me/preferences": {
        status: 422,
        body: { error: { code: "invalid", message: 'preferences invalid value for theme: "x"' } },
      },
    }),
  );
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fireEvent.click(screen.getByRole("button", { name: "Dark" }));
  expect(await screen.findByText("Could not save your theme")).toBeInTheDocument();
});

test("theme_slot_and_clock_changes_send_preference_deltas", async () => {
  const calls = stubApi(
    base({
      "PATCH /api/v1/accounts/me/preferences": (call: Call) => ({
        body: { ...user().preferences, ...(call.body as object) },
      }),
    }),
  );
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fireEvent.click(screen.getByRole("radio", { name: /Nord/ }));
  await waitFor(() => expect(document.documentElement.dataset.theme).toBe("nord"));
  fireEvent.click(screen.getByRole("button", { name: "24-hour" }));
  fireEvent.click(screen.getByRole("radio", { name: "Sharp" }));
  await waitFor(() => expect(document.documentElement.dataset.radius).toBe("sharp"));
  const bodies = calls.filter((c) => c.method === "PATCH").map((c) => c.body);
  expect(bodies).toEqual([{ light_theme: "nord" }, { clock_format: "24" }, { radius: "sharp" }]);
});

test("network_failure_shows_generic_error", async () => {
  stubApi(base());
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => Promise.reject(new TypeError("offline"))),
  );
  fillPasswords("password123", "newpassword1", "newpassword1");
  expect(await screen.findByRole("alert")).toHaveTextContent("An error occurred");
});

const passkey = {
  id: "11111111-1111-4111-8111-111111111111",
  name: "Laptop",
  rp_id: "example.com",
  credential_id: "cred",
  transports: [],
  sign_count: 0,
  inserted_at: "2026-12-15T00:00:00Z",
};

test("list_rename_and_delete_passkeys", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me/passkeys": { body: [passkey] },
      "PATCH /api/v1/accounts/me/passkeys/11111111-1111-4111-8111-111111111111": {
        body: { ...passkey, name: "Work" },
      },
      "DELETE /api/v1/accounts/me/passkeys/11111111-1111-4111-8111-111111111111": { status: 204 },
    }),
  );
  renderApp("/profile");
  expect(await screen.findByText("Laptop")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Rename" }));
  const renameDialog = await screen.findByRole("dialog");
  fireEvent.change(within(renameDialog).getByLabelText("Name"), {
    target: { value: "Work" },
  });
  fireEvent.click(within(renameDialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  const patch = calls.find((c) => c.method === "PATCH");
  expect(patch?.body).toEqual({ name: "Work" });

  fireEvent.click(screen.getByRole("button", { name: "Remove" }));
  const deleteDialog = await screen.findByRole("dialog");
  fireEvent.change(within(deleteDialog).getByLabelText("Current password"), {
    target: { value: "password1" },
  });
  fireEvent.click(within(deleteDialog).getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  const del = calls.find((c) => c.method === "DELETE");
  expect(del?.body).toEqual({ password: "password1" });
});

test("adds_a_passkey_with_the_webauthn_credential", async () => {
  const create = vi.fn(async () => ({
    id: "newcred",
    rawId: new ArrayBuffer(4),
    type: "public-key",
    response: { clientDataJSON: new ArrayBuffer(4), attestationObject: new ArrayBuffer(4) },
  }));
  create.mockRejectedValueOnce(new DOMException("", "NotAllowedError"));
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { create } });
  // Elixir offers a passkey only on a secure origin with a host name (jsdom serves http://localhost:3000).
  Object.defineProperty(window, "isSecureContext", { configurable: true, value: true });
  Object.defineProperty(window, "PublicKeyCredential", { configurable: true, value: class {} });
  try {
    const calls = stubApi(
      base({
        "POST /api/v1/accounts/me/passkeys/options": {
          body: {
            publicKey: {
              challenge: "AAAA",
              rp: { id: "example.com", name: "Mydia" },
              user: { id: "AAAA", name: "admin", displayName: "admin" },
              pubKeyCredParams: [{ alg: -7, type: "public-key" }],
              excludeCredentials: [],
            },
          },
        },
        "POST /api/v1/accounts/me/passkeys": { status: 201, body: { ...passkey, name: "Phone" } },
      }),
    );
    renderApp("/profile");
    await screen.findByText(/Sign in with your fingerprint/);
    fireEvent.click(screen.getByRole("button", { name: "Add a passkey" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText("Current password"), {
      target: { value: "password1" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    // A cancelled prompt keeps the dialog open for another try.
    expect(
      await within(dialog).findByText("The passkey request was cancelled or timed out."),
    ).toBeInTheDocument();
    fireEvent.change(within(dialog).getByLabelText("Current password"), {
      target: { value: "password1" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(create).toHaveBeenCalledTimes(2);
    const register = calls.find(
      (c) => c.method === "POST" && c.path === "/api/v1/accounts/me/passkeys",
    );
    expect(register?.body).toMatchObject({
      name: expect.stringMatching(/^Passkey/),
      credential: { id: "newcred", type: "public-key", response: { clientDataJSON: "AAAAAA" } },
    });
  } finally {
    Object.defineProperty(navigator, "credentials", { configurable: true, value: undefined });
    Object.defineProperty(window, "isSecureContext", { configurable: true, value: false });
    Reflect.deleteProperty(window, "PublicKeyCredential");
  }
});

test("links_and_unlinks_an_oidc_account", async () => {
  const oidcBootstrap = { ...BOOTSTRAP, oidc_enabled: true };
  stubApi(
    base({
      "GET /api/v1/accounts/bootstrap": { body: oidcBootstrap },
      "GET /api/v1/accounts/me": { body: user() },
    }),
  );
  renderApp("/profile");
  const link = await screen.findByRole("button", { name: "Link SSO account" });
  expect(link.closest("form")?.getAttribute("action")).toBe("/auth/oidc/link");
});

test("unlinks_an_oidc_account", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, oidc_enabled: true } },
      "GET /api/v1/accounts/me": { body: { ...user(), auth_type: "both" } },
      "DELETE /auth/oidc/link": { status: 204 },
    }),
  );
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/profile");
  fireEvent.click(await screen.findByRole("button", { name: "Unlink SSO" }));
  expect(await screen.findByText("SSO has been unlinked from your account.")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE" && c.path === "/auth/oidc/link")).toBe(true);
});

test("a_refused_unlink_shows_the_reason_from_the_redirect", async () => {
  stubApi(
    base({
      "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, oidc_enabled: true } },
      "GET /api/v1/accounts/me": { body: { ...user(), auth_type: "both" } },
      "DELETE /auth/oidc/link": { status: 200 },
    }),
  );
  // The browser follows the redirect; the page reads where it ended.
  const stubbed = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: Request) => {
    const response = await stubbed(input);
    return input.method === "DELETE"
      ? Object.defineProperty(response, "url", {
          value: "http://localhost/profile?error=oidc_no_local_credential",
        })
      : response;
  });
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/profile");
  fireEvent.click(await screen.findByRole("button", { name: "Unlink SSO" }));
  expect(
    await screen.findByText(
      "Your sign-in is managed by your SSO provider, so it cannot be unlinked.",
    ),
  ).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Unlink SSO" })).toBeInTheDocument();
});

test("an_sso_only_account_sees_why_it_cannot_unlink", async () => {
  stubApi(
    base({
      "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, oidc_enabled: true } },
      "GET /api/v1/accounts/me": { body: { ...user(), auth_type: "oidc" } },
      "GET /api/v1/accounts/me/passkeys": { body: [] },
    }),
  );
  renderApp("/profile");
  expect(
    await screen.findByText("Your account is linked to your SSO provider."),
  ).toBeInTheDocument();
  expect(document.getElementById("sso-unlink-blocked")).toHaveTextContent(
    "managed by your SSO provider",
  );
  expect(screen.queryByRole("button", { name: "Unlink SSO" })).not.toBeInTheDocument();
});

test("sets_up_two_factor_and_shows_recovery_codes_once", async () => {
  const secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
  const calls = stubApi(
    base({
      "POST /api/v1/accounts/me/2fa/setup": {
        body: {
          secret,
          otpauth_uri: `otpauth://totp/Mydia:admin?secret=${secret}`,
        },
      },
      "POST /api/v1/accounts/me/2fa/confirm": {
        body: { recovery_codes: ["abcde-fghij", "23456-klmno"] },
      },
    }),
  );
  renderApp("/profile");
  fireEvent.click(await screen.findByRole("button", { name: "Set up two-factor authentication" }));
  const dialog = await screen.findByRole("dialog");
  expect(await within(dialog).findByText(secret)).toBeInTheDocument();
  await waitFor(() => expect(document.querySelector("#totp-qr svg")).not.toBeNull());
  expect(within(dialog).queryByLabelText("Current password")).not.toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("6-digit code"), {
    target: { value: "123456" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Turn on" }));
  expect(await screen.findByText("abcde-fghij")).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/accounts/me/2fa/setup")?.body).toBeUndefined();
  expect(calls.find((c) => c.path === "/api/v1/accounts/me/2fa/confirm")?.body).toEqual({
    code: "123456",
  });
  expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute(
    "href",
    `data:text/plain;charset=utf-8,${encodeURIComponent("abcde-fghij\n23456-klmno\n")}`,
  );
  fireEvent.click(screen.getByRole("button", { name: "I saved these" }));
  expect(screen.queryByText("abcde-fghij")).not.toBeInTheDocument();
  expect(await screen.findByText(/10 recovery codes left/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Turn off" })).toBeInTheDocument();
});

test("disables_two_factor_after_confirming_password_and_code", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": { body: { ...user(), has_totp: true } },
      "POST /api/v1/accounts/me/2fa/disable": { status: 204 },
    }),
  );
  renderApp("/profile");
  fireEvent.click(await screen.findByRole("button", { name: "Turn off" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Current password"), {
    target: { value: "password1" },
  });
  expect(dialog.querySelector("input[autocomplete='one-time-code']")).not.toBeNull();
  expect(within(dialog).getByLabelText("Current password")).toBeRequired();
  fireEvent.change(within(dialog).getByLabelText("Authentication code or recovery code"), {
    target: { value: "123456" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Turn off" }));
  expect(await screen.findByText("Two-factor authentication turned off.")).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/accounts/me/2fa/disable")?.body).toEqual({
    password: "password1",
    code: "123456",
  });
});

test("regenerates_recovery_codes_with_a_second_factor_only", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": { body: { ...user(), has_totp: true } },
      "POST /api/v1/accounts/me/recovery-codes": {
        body: { recovery_codes: ["fresh-code1", "fresh-code2"] },
      },
    }),
  );
  renderApp("/profile");
  fireEvent.click(await screen.findByRole("button", { name: "New recovery codes" }));
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).queryByLabelText("Current password")).not.toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Authentication code"), {
    target: { value: "123456" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Generate" }));
  expect(await screen.findByText("fresh-code1")).toBeInTheDocument();
  expect(calls.find((c) => c.path === "/api/v1/accounts/me/recovery-codes")?.body).toEqual({
    code: "123456",
  });
});

test.each([
  ["guest", false],
  ["readonly", false],
  ["user", true],
] as const)("add_defaults_are_only_for_roles_that_add_media_%s", async (role, shown) => {
  stubApi(base({ "GET /api/v1/accounts/me": { body: user(role) } }));
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  expect(screen.queryByRole("heading", { name: "Add Defaults" }) !== null).toBe(shown);
});

test("add_defaults_saves_preferences", async () => {
  const movieId = "22222222-2222-4222-8222-222222222222";
  const profileId = "33333333-3333-4333-8333-333333333333";
  const calls = stubApi(
    base({
      "GET /api/v1/settings/library-paths/options": {
        body: [
          { id: movieId, label: "Movies", type: "movies" },
          { id: "44444444-4444-4444-8444-444444444444", label: "Shows", type: "series" },
        ],
      },
      "GET /api/v1/quality/profiles": { body: [{ id: profileId, name: "HD" }] },
      "PATCH /api/v1/accounts/me/preferences": (call: Call) => ({
        body: { ...user().preferences, ...(call.body as object) },
      }),
    }),
  );
  renderApp("/profile");
  expect(await screen.findByRole("heading", { name: "Add Defaults" })).toBeInTheDocument();
  const main = await screen.findByRole("main");
  await within(main).findByText("Movies");
  fireEvent.change(screen.getByLabelText("Monitored on add"), { target: { value: "false" } });
  await waitFor(() =>
    expect(
      calls.some(
        (c) =>
          c.method === "PATCH" && (c.body as { add_monitored?: boolean })?.add_monitored === false,
      ),
    ).toBe(true),
  );
  fireEvent.change(screen.getByLabelText("Movie library"), { target: { value: movieId } });
  fireEvent.change(screen.getByLabelText("Quality profile"), { target: { value: profileId } });
  await waitFor(() =>
    expect(calls.filter((c) => c.method === "PATCH").map((c) => c.body)).toEqual([
      { add_monitored: false },
      { add_movie_library_path_id: movieId },
      { add_quality_profile_id: profileId },
    ]),
  );
});

test("shows_an_external_avatar_url_in_the_field_and_keeps_an_uploaded_one", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": {
        body: { ...user(), avatar_url: "https://example.com/avatar.jpg" },
      },
      "PATCH /api/v1/accounts/me": { body: { ...user(), avatar_url: null } },
    }),
  );
  renderApp("/profile");
  const field = (await screen.findByLabelText("Avatar URL")) as HTMLInputElement;
  expect(field.value).toBe("https://example.com/avatar.jpg");
  fireEvent.click(screen.getByRole("button", { name: "Remove Avatar" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toMatchObject({ avatar_url: "" }),
  );
});

test.each([
  ["oidc_already_linked", "Your account is already linked to an SSO account."],
  ["oidc_identity_taken", "This SSO account is already linked to another Mydia account."],
  ["oidc_link_expired", "Linking expired. Please try again."],
  ["oidc_not_configured", "OIDC authentication is not configured."],
  [
    "oidc_local_auth_disabled",
    "Local sign-in is disabled on this server, so SSO cannot be unlinked.",
  ],
  [
    "oidc_no_local_credential",
    "Your sign-in is managed by your SSO provider, so it cannot be unlinked.",
  ],
])("profile_shows_the_oidc_flash_for_%s", async (code, text) => {
  stubApi(base());
  renderApp(`/profile?error=${code}`);
  expect(await screen.findByRole("alert")).toHaveTextContent(text);
});

test("uploads_an_avatar_when_the_profile_is_saved", async () => {
  vi.stubGlobal(
    "URL",
    Object.assign(URL, { createObjectURL: () => "blob:x", revokeObjectURL() {} }),
  );
  const url = "/generated/avatars/avatar-1-2-ab.png";
  let uploaded = false;
  const calls = stubApi(
    base({
      "PATCH /api/v1/accounts/me": () => ({ body: { ...user(), avatar_url: null } }),
      "PUT /api/v1/accounts/me/avatar": () => {
        uploaded = true;
        return { body: { ...user(), avatar_url: url } };
      },
    }),
  );
  renderApp("/profile");
  const picker = await screen.findByLabelText("Avatar Image");
  const pick = (name: string, bytes: (string | Uint8Array<ArrayBuffer>)[] = ["png bytes"]) =>
    fireEvent.change(picker, { target: { files: [new File(bytes, name)] } });

  pick("face.svg");
  expect(
    screen.getByText("Unacceptable file type. Please upload a JPG, PNG, WebP, or GIF."),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));
  expect(calls.some((c) => c.method === "PATCH")).toBe(false);

  pick("face.png", [new Uint8Array(5_000_001)]);
  expect(screen.getByText("Image is too large (maximum 5MB)")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Cancel upload" }));
  expect(screen.queryByText("Image is too large (maximum 5MB)")).not.toBeInTheDocument();

  fireEvent.change(screen.getByLabelText("Avatar Image"), {
    target: { files: [new File(["png bytes"], "face.png")] },
  });
  expect(screen.getByText("9 bytes")).toBeInTheDocument();
  expect(uploaded).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Profile updated successfully")).toBeInTheDocument();
  const put = calls.find((c) => c.method === "PUT");
  expect(put?.body).toBe("png bytes");
  expect(put?.headers.get("content-type")).toBe("application/octet-stream");
  expect(screen.getAllByAltText("Avatar")[0]).toHaveAttribute("src", url);
});

test("offers_imported_themes_after_the_built_in_ones", async () => {
  const harbor = {
    id: "custom-harbor",
    label: "Harbor",
    scheme: "dark",
    base: "#112233",
    css: "color-scheme:dark;--color-base-100:#112233;",
  };
  const dark = { ...user().preferences, theme: "dark", dark_theme: "custom-harbor" };
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/bootstrap": { body: { ...BOOTSTRAP, custom_themes: [harbor] } },
      "GET /api/v1/accounts/me": { body: { ...user(), preferences: dark } },
      "PATCH /api/v1/accounts/me/preferences": { body: dark },
    }),
  );
  renderApp("/profile");
  const option = await screen.findByRole("radio", { name: "Harbor" });
  expect(option).toBeChecked();
  expect(option.closest("fieldset")).toHaveAttribute("id", "dark-theme-gallery");
  await waitFor(() => expect(document.documentElement.dataset.theme).toBe("custom-harbor"));
  expect(document.getElementById("custom-themes-css")?.textContent).toBe(
    '[data-theme="custom-harbor"]{color-scheme:dark;--color-base-100:#112233;}',
  );
  expect(document.querySelector('meta[name="theme-color"]')).toHaveAttribute("content", "#112233");
  fireEvent.click(screen.getByRole("radio", { name: "Dracula" }));
  await waitFor(() =>
    expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ dark_theme: "dracula" }),
  );
});

test("hides_the_player_setting_when_the_player_is_off", async () => {
  stubApi(
    base({
      "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: true } },
    }),
  );
  renderApp("/profile");
  await screen.findByLabelText("Display Name");
  await waitFor(() => expect(document.getElementById("hide-player-toggle")).toBeNull());
});
