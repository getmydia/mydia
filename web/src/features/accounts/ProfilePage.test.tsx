import { fireEvent, screen, waitFor } from "@testing-library/react";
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
  fireEvent.change(screen.getByLabelText("Confirm New Password"), { target: { value: "different11" } });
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
        body: { error: { code: "invalid", message: "preferences invalid value for theme: \"x\"" } },
      },
    }),
  );
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  fireEvent.click(screen.getByRole("radio", { name: "Dark" }));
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
  fireEvent.click(screen.getByRole("radio", { name: "24-hour" }));
  fireEvent.click(screen.getByRole("radio", { name: "Sharp" }));
  await waitFor(() => expect(document.documentElement.dataset.radius).toBe("sharp"));
  const bodies = calls.filter((c) => c.method === "PATCH").map((c) => c.body);
  expect(bodies).toEqual([{ light_theme: "nord" }, { clock_format: "24" }, { radius: "sharp" }]);
});

test("network_failure_shows_generic_error", async () => {
  stubApi(base());
  renderApp("/profile");
  await screen.findByRole("heading", { name: "Profile & Preferences" });
  vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("offline"))));
  fillPasswords("password123", "newpassword1", "newpassword1");
  expect(await screen.findByRole("alert")).toHaveTextContent("An error occurred");
});
