import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { CLAIM, openWelcome, savedPrefs, sent, stubServer } from "./testing";

const CLAIMS = "/api/v1/remote-access/claims";
const listeners = new Map<string, (e: { data: string }) => void>();

beforeEach(() => {
  listeners.clear();
  vi.stubGlobal(
    "EventSource",
    class {
      addEventListener(topic: string, fn: (e: { data: string }) => void) {
        listeners.set(topic, fn);
      }
      close() {}
    },
  );
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const player = () => screen.findByRole("heading", { name: "Watch anywhere" });

test("claim_is_created_only_on_the_player_step", async () => {
  const calls = stubServer({ role: "user" });
  openWelcome("home");
  await screen.findByRole("heading", { name: "Make it yours" });
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(0);
  click("Skip");
  await player();
  expect(await screen.findByText(CLAIM.code)).toBeInTheDocument();
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(1);
});

test("pairing_is_noticed", async () => {
  const calls = stubServer({ role: "user" });
  openWelcome("player");
  await screen.findByText(CLAIM.code);
  act(() =>
    listeners.get("remote_access.claim_consumed")?.({
      data: JSON.stringify({
        payload: { user_id: "00000000-0000-4000-8000-000000000001" },
      }),
    }),
  );
  expect(await screen.findByText("Device connected.")).toBeInTheDocument();
  expect(screen.queryByText(CLAIM.code)).not.toBeInTheDocument();
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(1);
});

test("an_expired_code_can_be_renewed", async () => {
  const calls = stubServer({
    role: "user",
    extra: {
      [`POST ${CLAIMS}`]: [
        { status: 201, body: { ...CLAIM, expires_at: new Date(Date.now() - 1000).toISOString() } },
        { status: 201, body: CLAIM },
      ],
    },
  });
  openWelcome("player");
  expect(await screen.findByText("Pairing code expired")).toBeInTheDocument();
  click("New Code");
  expect(await screen.findByText(CLAIM.code)).toBeInTheDocument();
  expect(screen.queryByText("Pairing code expired")).not.toBeInTheDocument();
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(2);
});

test("remote_access_off_leaves_pairing_out", async () => {
  const calls = stubServer({ role: "user", remoteAccess: false });
  openWelcome("player");
  await player();
  await waitFor(() =>
    expect(sent(calls, "GET", "/api/v1/remote-access/status").length).toBeGreaterThan(0),
  );
  expect(screen.getByText("Android")).toBeInTheDocument();
  expect(screen.queryByText("Generating pairing code...")).not.toBeInTheDocument();
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(0);
});

test("unreadable_remote_access_leaves_pairing_out", async () => {
  const calls = stubServer({
    role: "user",
    extra: { "GET /api/v1/remote-access/status": { status: 500, body: {} } },
  });
  openWelcome("player");
  await player();
  expect(screen.getByText("Android")).toBeInTheDocument();
  expect(sent(calls, "POST", CLAIMS)).toHaveLength(0);
});

test("pairing_error_does_not_block_finish", async () => {
  const calls = stubServer({
    role: "user",
    extra: { [`POST ${CLAIMS}`]: { status: 503, body: {} } },
  });
  const { router } = openWelcome("player");
  expect(
    await screen.findByText("P2P service is still starting up. Please try again in a moment."),
  ).toBeInTheDocument();
  click("Finish");
  await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  expect(savedPrefs(calls)).toEqual([{ onboarding: "done" }]);
});

test("watching_in_this_browser_finishes_first", async () => {
  const calls = stubServer({ role: "user" });
  const assign = vi.fn();
  vi.stubGlobal("location", { ...window.location, assign });
  openWelcome("player");
  await player();
  fireEvent.click(screen.getByText("Play in this browser"));
  await waitFor(() => expect(assign).toHaveBeenCalledWith("/player"));
  expect(savedPrefs(calls)).toEqual([{ onboarding: "done" }]);
});

test("opening_the_browser_player_in_a_new_tab_leaves_the_step_open", async () => {
  const calls = stubServer();
  openWelcome("player");
  await player();
  const link = screen.getByText("Play in this browser");
  // `true`: the browser's own handling of the link was not prevented.
  expect(fireEvent.click(link, { ctrlKey: true })).toBe(true);
  expect(fireEvent.click(link, { metaKey: true })).toBe(true);
  expect(savedPrefs(calls)).toEqual([]);
});
