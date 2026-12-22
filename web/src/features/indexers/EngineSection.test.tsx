import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";
import { FakeEventSource } from "../../test/events";
import type { CardigannEngineStatus } from "./api";

beforeEach(() => vi.stubGlobal("EventSource", FakeEventSource));
afterEach(() => vi.unstubAllGlobals());

type Status = CardigannEngineStatus;
type Transition = NonNullable<Status["transition"]>;
type Routes = Parameters<typeof stubApi>[0];

const ENGINE = "/api/v1/indexers/cardigann/engine";
const PROWLARR_NAME = "Prowlarr-based";
const MB = 1024 * 1024;

function status(over: Partial<Status> = {}): Status {
  return {
    enabled: true,
    locked: false,
    desired: "builtin",
    active: "builtin",
    cache_bytes: null,
    transition: null,
    ...over,
  };
}

/** Prowlarr's engine was chosen and is not serving yet. */
function switching(transition: Partial<Transition> & Pick<Transition, "state">): Status {
  return status({
    desired: "prowlarr",
    transition: { bytes: null, total: null, error: null, retry_at: null, ...transition },
  });
}

const conflict = (message: string) => ({
  status: 409,
  body: { error: { code: "conflict", message } },
});

async function openPage(initial: Status, extra: Routes = {}) {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/indexers/": { body: { data: [] } },
    "GET /api/v1/indexers/cardigann/definitions": { body: [] },
    "GET /api/v1/indexers/trackers": { body: [] },
    "GET /api/v1/indexers/search/stats": { body: {} },
    [`GET ${ENGINE}`]: { body: initial },
    ...extra,
  });
  renderApp("/admin/indexers");
  const section = await screen.findByRole("region", { name: "How library indexers run" });
  return { calls, section: within(section) };
}

const change = () => fireEvent.click(screen.getByRole("button", { name: "Change" }));
const card = (name: string) => screen.getByRole("radio", { name });
const removeButton = () =>
  screen.queryByRole("button", { name: /^Remove cached Prowlarr-based engine/ });
/** TanStack Query tells the page about a write in a timer, so `act` waits for one. */
const settled = (write: () => void) =>
  act(async () => {
    write();
    await new Promise((done) => setTimeout(done, 10));
  });
const emit = (payload: Status) =>
  settled(() => FakeEventSource.last!.emit("indexers.cardigann_engine", payload));
const requests = (calls: Call[], method: string, path: string) =>
  calls.filter((call) => call.method === method && call.path === path);

/** A reply that is held back until `answer` is called. */
function heldReply() {
  let answer = (_status: Status) => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      answer = (body) => {
        controller.enqueue(new TextEncoder().encode(JSON.stringify(body)));
        controller.close();
      };
    },
  });
  return {
    reply: { stream, contentType: "application/json" },
    answer: (body: Status) => settled(() => answer(body)),
  };
}

test("choosing_a_card_sends_the_engine_and_selects_it", async () => {
  const { calls } = await openPage(status(), {
    [`PUT ${ENGINE}`]: { body: switching({ state: "pending" }) },
  });
  change();
  const group = within(screen.getByRole("radiogroup", { name: "How library indexers run" }));
  expect(group.getAllByRole("radio")).toHaveLength(2);
  expect(card("Built-in")).toBeChecked();

  fireEvent.click(card(PROWLARR_NAME));
  expect(await screen.findByText("Switching")).toBeInTheDocument();
  expect(card(PROWLARR_NAME)).toBeChecked();
  expect(card("Built-in")).not.toBeChecked();
  expect(requests(calls, "PUT", ENGINE).map((call) => call.body)).toEqual([{ engine: "prowlarr" }]);
  // The built-in one goes on serving.
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent("Built-in");
  expect(
    screen.getByRole("progressbar", { name: "Preparing the Prowlarr-based engine" }),
  ).toBeInTheDocument();
});

test("a_choice_shows_before_the_server_answers", async () => {
  const { reply } = heldReply();
  await openPage(status(), { [`PUT ${ENGINE}`]: reply });
  change();
  fireEvent.click(card(PROWLARR_NAME));
  expect(card(PROWLARR_NAME)).toBeChecked();
});

test("a_refused_choice_shows_the_server_message", async () => {
  await openPage(status(), {
    [`PUT ${ENGINE}`]: conflict("Set by the CARDIGANN_ENGINE environment variable"),
  });
  change();
  fireEvent.click(card(PROWLARR_NAME));
  const flash = await screen.findByText(
    "Could not switch engine: Set by the CARDIGANN_ENGINE environment variable",
  );
  expect(flash.closest("[role=alert]")).toBeInTheDocument();
  expect(card("Built-in")).toBeChecked();
});

test("download_progress_comes_from_events", async () => {
  const { calls, section } = await openPage(switching({ state: "pending" }));
  const loads = requests(calls, "GET", ENGINE).length;
  const name = "Downloading the Prowlarr-based engine";

  await emit(switching({ state: "downloading", bytes: 5 * MB, total: 20 * MB }));
  const bar = screen.getByRole("progressbar", { name });
  expect(bar).toHaveAttribute("value", String(5 * MB));
  expect(bar).toHaveAttribute("max", String(20 * MB));
  expect(section.getByText("5.0 / 20.0 MB")).toBeInTheDocument();

  await emit(switching({ state: "downloading", bytes: 10 * MB, total: 20 * MB }));
  expect(screen.getByRole("progressbar", { name })).toHaveAttribute("value", String(10 * MB));
  expect(
    section.getByText("Built-in keeps serving searches until the Prowlarr-based engine is ready."),
  ).toBeInTheDocument();

  await emit(switching({ state: "loading" }));
  expect(
    screen.getByRole("progressbar", { name: "Loading the Prowlarr-based engine" }),
  ).not.toHaveAttribute("value");

  await emit(status({ desired: "prowlarr", active: "prowlarr", cache_bytes: 107 * MB }));
  expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent(PROWLARR_NAME);
  expect(requests(calls, "GET", ENGINE)).toHaveLength(loads);
});

test("a_download_of_unknown_size_has_an_indeterminate_bar", async () => {
  const { section } = await openPage(switching({ state: "downloading", bytes: 3 * MB }));
  expect(screen.getByRole("progressbar")).not.toHaveAttribute("value");
  expect(section.getByText("3.0 MB")).toBeInTheDocument();
});

test("state_changes_are_announced_and_progress_is_not", async () => {
  const { section } = await openPage(status());
  const live = section.getByRole("status");
  expect(live).toHaveTextContent("Engine: Built-in");

  await emit(switching({ state: "downloading", bytes: MB, total: 20 * MB }));
  expect(live).toHaveTextContent(/^Downloading the Prowlarr-based engine$/);
  await emit(switching({ state: "downloading", bytes: 2 * MB, total: 20 * MB }));
  expect(live).toHaveTextContent(/^Downloading the Prowlarr-based engine$/);
  await emit(switching({ state: "failed", error: "could not download it: timed out" }));
  expect(live).toHaveTextContent(
    "The Prowlarr-based engine is not available could not download it: timed out",
  );
  await emit(status({ desired: "prowlarr", active: "prowlarr" }));
  expect(live).toHaveTextContent("Engine: Prowlarr-based");
});

test("a_failure_shows_the_reason_as_text_and_can_be_retried", async () => {
  const reason = "could not download the Cardigann engine: <b>timed out</b>";
  const { calls, section } = await openPage(
    switching({ state: "failed", error: reason, retry_at: "2027-03-01T10:20:00Z" }),
    { [`POST ${ENGINE}/retry`]: { body: switching({ state: "pending" }) } },
  );
  const panel = within(document.getElementById("cardigann-engine-transition")!);
  expect(panel.getByText("The Prowlarr-based engine is not available")).toBeInTheDocument();
  expect(panel.getByText(reason)).toBeInTheDocument();
  expect(panel.getByText("Searches keep using the built-in engine.")).toBeInTheDocument();
  expect(panel.getByText(/^Next attempt at .*20/)).toBeInTheDocument();
  expect(section.queryByText("Switching")).not.toBeInTheDocument();
  expect(card(PROWLARR_NAME)).toBeChecked();

  fireEvent.click(panel.getByRole("button", { name: "Retry now" }));
  expect(
    await screen.findByRole("progressbar", { name: "Preparing the Prowlarr-based engine" }),
  ).toBeInTheDocument();
  expect(requests(calls, "POST", `${ENGINE}/retry`)).toHaveLength(1);
  // The button is gone, and the keyboard's place with it.
  expect(screen.getByRole("region", { name: "How library indexers run" })).toHaveFocus();
});

test("a_permanent_failure_has_no_retry_time", async () => {
  await openPage(
    switching({ state: "failed", error: "there is no Cardigann engine for haiku-m68k" }),
  );
  expect(screen.getByRole("button", { name: "Retry now" })).toBeEnabled();
  expect(screen.queryByText(/Next attempt/)).not.toBeInTheDocument();
});

test("a_locked_engine_cannot_be_chosen", async () => {
  const { section } = await openPage(status({ locked: true }));
  change();
  expect(section.getByText("ENV")).toHaveAttribute("data-tip", "Set by CARDIGANN_ENGINE");
  expect(card("Built-in")).toBeDisabled();
  expect(card(PROWLARR_NAME)).toBeDisabled();
});

test("the_cached_engine_can_be_removed_only_while_the_builtin_is_idle", async () => {
  const cached = { cache_bytes: 107 * MB };
  const { calls } = await openPage(status(), {
    [`DELETE ${ENGINE}/cache`]: { body: status() },
  });
  change();
  expect(removeButton()).not.toBeInTheDocument();
  await emit(status({ desired: "prowlarr", active: "prowlarr", ...cached }));
  expect(removeButton()).not.toBeInTheDocument();
  await emit({ ...switching({ state: "loading" }), ...cached });
  expect(removeButton()).not.toBeInTheDocument();
  await emit(status(cached));
  expect(removeButton()).toHaveTextContent("Remove cached Prowlarr-based engine (107.0 MB)");

  fireEvent.click(removeButton()!);
  expect(
    await screen.findByText("Removed the cached Prowlarr-based engine (107.0 MB)"),
  ).toBeInTheDocument();
  expect(removeButton()).not.toBeInTheDocument();
  expect(requests(calls, "DELETE", `${ENGINE}/cache`)).toHaveLength(1);
});

test("a_refused_removal_shows_the_server_message", async () => {
  const message = "Switch to the built-in engine before removing the cached one";
  await openPage(status({ cache_bytes: MB }), { [`DELETE ${ENGINE}/cache`]: conflict(message) });
  change();
  fireEvent.click(removeButton()!);
  expect((await screen.findByText(message)).closest("[role=alert]")).toBeInTheDocument();
});

test("disabled_library_indexers_are_explained_and_do_not_look_like_a_stuck_switch", async () => {
  const chosen = status({ enabled: false, desired: "prowlarr" });
  const { calls, section } = await openPage(chosen, {
    [`PUT ${ENGINE}`]: { body: status({ enabled: false }) },
  });
  expect(section.getByText(/^Library indexers are disabled/)).toHaveTextContent("ENABLE_CARDIGANN");
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent(PROWLARR_NAME);
  expect(screen.queryByRole("button", { name: /Add More/ })).not.toBeInTheDocument();
  change();
  expect(card(PROWLARR_NAME)).toBeChecked();
  expect(section.queryByText("Active")).not.toBeInTheDocument();
  expect(section.queryByText("Switching")).not.toBeInTheDocument();
  expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();

  // The choice is still open.
  fireEvent.click(card("Built-in"));
  await waitFor(() =>
    expect(document.getElementById("cardigann-engine-active")).toHaveTextContent("Built-in"),
  );
  expect(requests(calls, "PUT", ENGINE)).toHaveLength(1);
});

test("a_slow_answer_does_not_undo_a_newer_event", async () => {
  const held = heldReply();
  const done = status({ desired: "prowlarr", active: "prowlarr" });
  const { calls } = await openPage(status(), {
    [`GET ${ENGINE}`]: [{ body: status() }, { body: done }],
    [`PUT ${ENGINE}`]: held.reply,
  });
  change();
  fireEvent.click(card(PROWLARR_NAME));
  await waitFor(() => expect(requests(calls, "PUT", ENGINE)).toHaveLength(1));
  await emit(done);
  await held.answer(switching({ state: "pending" }));
  expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent(PROWLARR_NAME);
});

test("a_slow_load_does_not_undo_a_newer_event", async () => {
  const held = heldReply();
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/indexers/": { body: { data: [] } },
    "GET /api/v1/indexers/cardigann/definitions": { body: [] },
    [`GET ${ENGINE}`]: held.reply,
  });
  renderApp("/admin/indexers");
  await screen.findByRole("heading", { level: 1, name: "Configuration" });
  await emit(status({ desired: "prowlarr", active: "prowlarr" }));
  await held.answer(switching({ state: "loading" }));
  await screen.findByRole("region", { name: "How library indexers run" });
  expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent(PROWLARR_NAME);
});
