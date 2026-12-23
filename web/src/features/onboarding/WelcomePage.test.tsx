import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { meQuery } from "../../app/auth";
import { renderApp, type stubApi, UNAUTHORIZED, user } from "../../test/app";
import { openWelcome, savedPrefs, sent, stubServer } from "./testing";

afterEach(() => vi.unstubAllGlobals());

const html = document.documentElement;
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const look = () => screen.findByRole("heading", { name: "Choose your look" });
const home = () => screen.findByRole("heading", { name: "Make it yours" });

test("pending_account_is_sent_from_home_to_welcome", async () => {
  stubServer();
  const { router } = renderApp("/");
  await look();
  expect(router.state.location.pathname).toBe("/welcome");
  expect(screen.queryByRole("navigation", { name: "Sidebar" })).not.toBeInTheDocument();
});

test("direct_link_is_not_redirected", async () => {
  stubServer();
  const { router } = renderApp("/requests");
  await screen.findByRole("navigation", { name: "Sidebar" });
  expect(router.state.location.pathname).toBe("/requests");
});

test.each([
  ["done", { onboarding: "done" }],
  ["an older account", { onboarding: undefined }],
])("home_stays_open_for_%s", async (_name, prefs) => {
  stubServer({ prefs });
  const { router } = renderApp("/");
  await screen.findByRole("navigation", { name: "Sidebar" });
  expect(router.state.location.pathname).toBe("/");
});

test("welcome_needs_a_signed_in_user", async () => {
  stubServer({ extra: { "GET /api/v1/accounts/me": UNAUTHORIZED } });
  const { router } = openWelcome();
  await waitFor(() => expect(router.state.location.pathname).toBe("/auth/login"));
});

test("look_previews_then_saves", async () => {
  const calls = stubServer();
  const { router } = openWelcome();
  await look();
  expect(screen.getByRole("button", { name: "Match my device" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  click("Dark");
  expect(html.dataset.themeMode).toBe("dark");
  fireEvent.click(screen.getByLabelText("Dracula"));
  expect(html.dataset.theme).toBe("dracula");
  expect(savedPrefs(calls)).toEqual([]);

  click("Continue");
  await waitFor(() => expect(router.state.location.search).toEqual({ step: "library" }));
  expect(savedPrefs(calls)).toEqual([
    { theme: "dark", light_theme: "mydia-light", dark_theme: "dracula" },
  ]);
  expect(html.dataset.theme).toBe("dracula");
});

test("look_skip_restores_the_saved_theme", async () => {
  const calls = stubServer({ prefs: { theme: "light" } });
  const { router } = openWelcome();
  await look();
  click("Dark");
  expect(html.dataset.themeMode).toBe("dark");
  click("Skip");
  await waitFor(() => expect(router.state.location.search).toEqual({ step: "library" }));
  expect(html.dataset.themeMode).toBe("light");
  expect(savedPrefs(calls)).toEqual([]);
});

test("leaving_restores_the_saved_theme", async () => {
  stubServer({ prefs: { theme: "light" } });
  const { router } = openWelcome();
  await look();
  click("Dark");
  click("Skip setup");
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(html.dataset.themeMode).toBe("light");
});

test("look_starts_from_the_saved_theme", async () => {
  const calls = stubServer({
    prefs: { onboarding: "done", theme: "dark", dark_theme: "nord-gone", light_theme: "nord" },
  });
  openWelcome();
  await look();
  expect(screen.getByRole("button", { name: "Dark" })).toHaveAttribute("aria-pressed", "true");
  click("Continue");
  await waitFor(() => expect(savedPrefs(calls)).toHaveLength(1));
  // A theme an admin deleted falls back to the default, as on Profile.
  expect(savedPrefs(calls)[0]).toEqual({
    theme: "dark",
    light_theme: "nord",
    dark_theme: "mydia-dark",
  });
});

test("steps_follow_the_address_and_back", async () => {
  stubServer({ role: "user" });
  const { router } = openWelcome("home");
  await home();
  expect(screen.getByText("Step 2 of 3")).toBeInTheDocument();
  click("Back");
  await look();
  expect(router.state.location.search).toEqual({ step: "look" });
  expect(screen.queryByRole("button", { name: "Back" })).not.toBeInTheDocument();
  await act(async () => router.history.back());
  await home();
});

test("a_step_this_person_does_not_get_opens_the_first", async () => {
  stubServer({ role: "guest" });
  openWelcome("library");
  await look();
});

test("failed_save_stays_on_the_step", async () => {
  stubServer({ extra: { "PATCH /api/v1/accounts/me/preferences": { status: 500, body: {} } } });
  const { router } = openWelcome();
  await look();
  click("Continue");
  expect(await screen.findByRole("alert")).toHaveTextContent("Could not save. Please try again.");
  await look();
  click("Skip");
  await waitFor(() => expect(router.state.location.search).toEqual({ step: "library" }));
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

test("skip_setup_marks_done", async () => {
  const calls = stubServer();
  const { router } = openWelcome();
  await look();
  click("Skip setup");
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(savedPrefs(calls)).toEqual([{ onboarding: "done" }]);
});

test("failed_done_still_reaches_home", async () => {
  stubServer({ extra: { "PATCH /api/v1/accounts/me/preferences": { status: 500, body: {} } } });
  const { router } = openWelcome();
  await look();
  click("Skip setup");
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  await act(async () => router.navigate({ to: "/requests" }));
  await act(async () => router.navigate({ to: "/" }));
  expect(router.state.location.pathname).toBe("/");
});

test("a_step_whose_status_cannot_be_read_is_left_out", async () => {
  stubServer({
    extra: {
      "GET /api/v1/settings/library-paths": { status: 500, body: {} },
      "GET /api/v1/shell/flags": { status: 500, body: {} },
    },
  });
  openWelcome();
  await look();
  expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
});

test("steps_stay_put_when_the_library_list_changes", async () => {
  const calls = stubServer();
  openWelcome("library");
  await screen.findByText("Step 2 of 4");
  fireEvent.change(screen.getByLabelText("Movies folder"), { target: { value: "/media/movies" } });
  click("Continue");
  await home();
  await waitFor(() =>
    expect(sent(calls, "GET", "/api/v1/settings/library-paths").length).toBeGreaterThan(1),
  );
  expect(screen.getByText("Step 3 of 4")).toBeInTheDocument();
  click("Back");
  expect(await screen.findByText("Step 2 of 4")).toBeInTheDocument();
});

test("welcome_opens_the_event_stream", async () => {
  const urls: string[] = [];
  vi.stubGlobal(
    "EventSource",
    class {
      constructor(url: string) {
        urls.push(url);
      }
      addEventListener() {}
      close() {}
    },
  );
  stubServer();
  openWelcome();
  await look();
  expect(urls).toEqual(["/api/v1/events"]);
});

test("setup_leads_into_the_flow", async () => {
  const created = { ...user(), preferences: { ...user().preferences, onboarding: "pending" } };
  let signedIn = false;
  stubServer({
    extra: {
      "GET /api/v1/accounts/bootstrap": () => ({
        body: {
          needs_setup: !signedIn,
          local_enabled: true,
          oidc_enabled: false,
          passkeys_available: false,
          default_locale: "en",
          locales: ["en"],
          custom_themes: [],
        },
      }),
      "GET /api/v1/accounts/me": () => (signedIn ? { body: created } : UNAUTHORIZED),
      "POST /api/v1/accounts/setup": () => {
        signedIn = true;
        return { status: 201, body: { user: created, generated_password: "Gen3rated-Passw0rd" } };
      },
    } as Parameters<typeof stubApi>[0],
  });
  const { router } = renderApp("/setup");
  await screen.findByRole("heading", { name: "Welcome to Mydia!" });
  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "admin" } });
  fireEvent.click(screen.getByLabelText("Generate random password"));
  click("Create Admin Account");
  // The password comes first; its button leads to the flow.
  await screen.findByDisplayValue("Gen3rated-Passw0rd");
  click("Continue to Mydia");
  await look();
  expect(router.state.location.pathname).toBe("/welcome");
});

/** A preferences reply that stays unread until `finish` is called. */
function slowReply(body: unknown) {
  let finish = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      finish = () => {
        controller.enqueue(new TextEncoder().encode(JSON.stringify(body)));
        controller.close();
      };
    },
  });
  return { reply: { stream }, finish };
}

test("a_late_save_does_not_move_someone_who_left_the_step", async () => {
  const slow = slowReply({ onboarding: "pending" });
  const calls = stubServer({
    role: "user",
    extra: { "PATCH /api/v1/accounts/me/preferences": slow.reply },
  });
  const { router } = openWelcome("home");
  await home();
  fireEvent.change(screen.getByLabelText("Country"), { target: { value: "CA" } });
  click("Continue");
  await waitFor(() => expect(savedPrefs(calls)).toHaveLength(1));
  click("Back");
  await look();
  await act(async () => {
    slow.finish();
    await new Promise((r) => setTimeout(r, 50));
  });
  expect(router.state.location.search).toEqual({ step: "look" });
});

test("a_late_save_does_not_undo_a_newer_one", async () => {
  const slow = slowReply({ onboarding: "pending", theme: "dark" });
  const calls = stubServer({
    role: "user",
    extra: {
      "PATCH /api/v1/accounts/me/preferences": [
        slow.reply,
        { body: { onboarding: "done", theme: "dark" } },
      ],
    },
  });
  const { queryClient } = openWelcome();
  await look();
  click("Dark");
  click("Continue");
  await waitFor(() => expect(savedPrefs(calls)).toHaveLength(1));
  click("Skip setup");
  const cached = () =>
    queryClient.getQueryData<{ preferences: object }>(meQuery.queryKey)?.preferences;
  await waitFor(() => expect(cached()).toMatchObject({ onboarding: "done" }));
  await act(async () => {
    slow.finish();
    await new Promise((r) => setTimeout(r, 50));
  });
  expect(cached()).toMatchObject({ onboarding: "done", theme: "dark" });
});
