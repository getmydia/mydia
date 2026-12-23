import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, user } from "../../test/app";
import { savedPrefs, stubServer } from "./testing";

afterEach(() => vi.unstubAllGlobals());

const invite = () => screen.findByRole("heading", { name: "Take a quick tour" });
const OLDER = { onboarding: undefined };

test("older_account_is_invited", async () => {
  stubServer({ role: "user", prefs: OLDER });
  const { router } = renderApp("/");
  await invite();
  expect(document.getElementById("player-cta-banner")).toBeNull();
  fireEvent.click(screen.getByRole("link", { name: "Take the tour" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/welcome"));
});

test("dismissing_marks_done_and_brings_the_player_banner_back", async () => {
  const calls = stubServer({ role: "user", prefs: OLDER });
  renderApp("/");
  await invite();
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  await waitFor(() => expect(document.getElementById("player-cta-banner")).not.toBeNull());
  expect(screen.queryByText("Take a quick tour")).not.toBeInTheDocument();
  expect(savedPrefs(calls)).toEqual([{ onboarding: "done" }]);
});

test("a_failed_dismissal_brings_the_card_back", async () => {
  const calls = stubServer({
    role: "user",
    prefs: OLDER,
    extra: { "PATCH /api/v1/accounts/me/preferences": { status: 500, body: {} } },
  });
  renderApp("/");
  await invite();
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  await waitFor(() => expect(savedPrefs(calls)).toHaveLength(1));
  await invite();
});

test("no_invite_when_done", async () => {
  stubServer({ role: "user", prefs: { onboarding: "done" } });
  renderApp("/");
  await waitFor(() => expect(document.getElementById("player-cta-banner")).not.toBeNull());
  expect(screen.queryByText("Take a quick tour")).not.toBeInTheDocument();
});

test("profile_reopens_the_tour", async () => {
  stubServer({ role: "user", prefs: { onboarding: "done" } });
  const { router } = renderApp("/profile");
  fireEvent.click(await screen.findByRole("link", { name: "Take the tour" }));
  await screen.findByRole("heading", { name: "Choose your look" });
  expect(router.state.location.pathname).toBe("/welcome");
});

test("a_failed_dismissal_brings_the_card_back_when_the_server_is_gone", async () => {
  const down = { status: 503, body: {} };
  const me = { ...user("user"), preferences: { interface_language: "en" } };
  let up = true;
  const calls = stubServer({
    extra: {
      "GET /api/v1/accounts/me": () => (up ? { body: me } : down),
      "PATCH /api/v1/accounts/me/preferences": down,
    },
  });
  renderApp("/");
  await invite();
  up = false;
  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  await waitFor(() => expect(savedPrefs(calls)).toHaveLength(1));
  await invite();
});
