import { onlineManager } from "@tanstack/react-query";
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

function routes(initial: Status, extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/indexers/": { body: { data: [] } },
    "GET /api/v1/indexers/cardigann/definitions": { body: [] },
    "GET /api/v1/indexers/trackers": { body: [] },
    "GET /api/v1/indexers/search/stats": { body: {} },
    [`GET ${ENGINE}`]: { body: initial },
    ...extra,
  };
}

async function openPage(initial: Status, extra: Routes = {}) {
  const calls = stubApi(routes(initial, extra));
  const { queryClient } = renderApp("/admin/indexers");
  const section = await screen.findByRole("region", { name: "How library indexers run" });
  return { calls, queryClient, section: within(section) };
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

/** As a person does: the browser focuses what is clicked, `fireEvent` does not. */
function click(element: HTMLElement) {
  element.focus();
  fireEvent.click(element);
}
const region = () => screen.getByRole("region", { name: "How library indexers run" });
const lostConnection = () => {
  throw new TypeError("Failed to fetch");
};
const UNREACHABLE = "Could not reach the server. Check your connection and try again.";

const LANTERN = {
  id: "00000000-0000-4000-8000-0000000000aa",
  indexer_id: "lantern-public",
  name: "Lantern Public",
  description: "Invented tracker",
  language: "en-US",
  type: "public",
  encoding: "UTF-8",
  links: { default: "http://lantern.example/" },
  active_link: "http://lantern.example/",
  link_status: null,
  capabilities: {},
  schema_version: "v11",
  enabled: true,
  in_library: true,
  config: {},
  health_status: "healthy",
  last_health_check_at: null,
  last_successful_query_at: null,
  consecutive_failures: 0,
  flaresolverr_required: false,
  verified_engines: [],
  flaresolverr_enabled: false,
  last_synced_at: null,
  inserted_at: "2027-01-01T00:00:00Z",
  updated_at: "2027-01-01T00:00:00Z",
};

/** A reply that is held back until `answer` is called. */
function heldReply() {
  let answer = (_body: unknown) => {};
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
    answer: (body: unknown) => settled(() => answer(body)),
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
  const { section } = await openPage(status(), {
    [`PUT ${ENGINE}`]: conflict("Set by the CARDIGANN_ENGINE environment variable"),
  });
  change();
  fireEvent.click(card(PROWLARR_NAME));
  const error = await section.findByText(
    "Could not switch engine: Set by the CARDIGANN_ENGINE environment variable",
  );
  expect(error.closest("[role=alert]")).toBeInTheDocument();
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
  await emit(switching({ state: "failed", error: "It took too long." }));
  expect(live).toHaveTextContent("The Prowlarr-based engine is not available. It took too long.");
  await emit(status({ desired: "prowlarr", active: "prowlarr" }));
  expect(live).toHaveTextContent("Engine: Prowlarr-based");
});

test("a_failure_shows_the_reason_as_text_and_can_be_retried", async () => {
  const reason = "The server answered with <b>HTTP error 404</b>.";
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
});

test("a_permanent_failure_has_no_retry_time", async () => {
  await openPage(
    switching({
      state: "failed",
      error: "There is no Prowlarr-based engine for this platform (haiku-m68k).",
    }),
  );
  expect(screen.getByRole("button", { name: "Retry now" })).toBeEnabled();
  expect(screen.queryByText(/Next attempt/)).not.toBeInTheDocument();
  expect(screen.getByText(/Mydia will not try again by itself\./)).toHaveTextContent(
    "Choose Built-in to end the switch.",
  );
});

test("a_locked_permanent_failure_does_not_offer_the_builtin", async () => {
  await openPage({ ...switching({ state: "failed", error: "It is damaged." }), locked: true });
  expect(screen.getByText(/Mydia will not try again by itself\./)).toBeInTheDocument();
  expect(screen.queryByText(/end the switch/)).not.toBeInTheDocument();
});

test("a_locked_engine_says_why_and_offers_no_change", async () => {
  const { section } = await openPage(status({ locked: true, cache_bytes: MB }));
  expect(section.getByText("Set by CARDIGANN_ENGINE")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Change" })).not.toBeInTheDocument();
  // Which engine runs is fixed, the unused file is not.
  expect(removeButton()).toBeInTheDocument();

  await emit({ ...switching({ state: "loading" }), locked: true });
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
  const { section } = await openPage(status({ cache_bytes: MB }), {
    [`DELETE ${ENGINE}/cache`]: conflict(message),
  });
  change();
  fireEvent.click(removeButton()!);
  expect((await section.findByText(message)).closest("[role=alert]")).toBeInTheDocument();
});

test("disabled_library_indexers_are_explained_and_do_not_look_like_a_stuck_switch", async () => {
  const chosen = status({ enabled: false, desired: "prowlarr" });
  const { calls, section } = await openPage(chosen, {
    [`PUT ${ENGINE}`]: { body: status({ enabled: false }) },
  });
  expect(section.getByText(/^Library indexers are disabled/)).toHaveTextContent(
    "disabled by the ENABLE_CARDIGANN environment variable.",
  );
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

test("choosing_the_builtin_during_a_failure_keeps_the_picker_and_the_focus", async () => {
  await openPage(switching({ state: "failed", error: "It took too long." }), {
    [`PUT ${ENGINE}`]: { body: status({ cache_bytes: 107 * MB }) },
  });
  click(card("Built-in"));
  await waitFor(() => expect(removeButton()).toBeInTheDocument());
  expect(screen.queryByText("It took too long.")).not.toBeInTheDocument();
  expect(card("Built-in")).toBeChecked();
  expect(card("Built-in")).toHaveFocus();
});

test("choosing_a_card_keeps_the_focus_on_it", async () => {
  await openPage(status(), { [`PUT ${ENGINE}`]: { body: switching({ state: "pending" }) } });
  change();
  click(card(PROWLARR_NAME));
  await screen.findByRole("progressbar");
  expect(card(PROWLARR_NAME)).toHaveFocus();
});

test("a_retry_that_worked_leaves_the_focus_in_the_section", async () => {
  await openPage(switching({ state: "failed", error: "It took too long." }), {
    [`POST ${ENGINE}/retry`]: { body: switching({ state: "pending" }) },
  });
  click(screen.getByRole("button", { name: "Retry now" }));
  await screen.findByRole("progressbar");
  await waitFor(() => expect(region()).toHaveFocus());
});

test("a_removal_leaves_the_focus_in_the_section", async () => {
  await openPage(status({ cache_bytes: MB }), { [`DELETE ${ENGINE}/cache`]: { body: status() } });
  change();
  click(removeButton()!);
  await waitFor(() => expect(removeButton()).not.toBeInTheDocument());
  await waitFor(() => expect(region()).toHaveFocus());
});

test("a_slow_retry_does_not_take_the_focus_from_elsewhere", async () => {
  const held = heldReply();
  const { calls, section } = await openPage(
    switching({ state: "failed", error: "It took too long." }),
    { [`POST ${ENGINE}/retry`]: held.reply },
  );
  click(screen.getByRole("button", { name: "Retry now" }));
  await waitFor(() => expect(requests(calls, "POST", `${ENGINE}/retry`)).toHaveLength(1));
  const elsewhere = section.getByRole("link", { name: "How they compare" });
  elsewhere.focus();
  await held.answer(switching({ state: "pending" }));
  expect(screen.getByRole("progressbar")).toBeInTheDocument();
  expect(elsewhere).toHaveFocus();
});

test("a_retry_that_fails_says_so_and_can_be_repeated", async () => {
  const { calls, section } = await openPage(
    switching({ state: "failed", error: "It took too long." }),
    {
      [`POST ${ENGINE}/retry`]: [conflict("Not now"), { body: switching({ state: "pending" }) }],
    },
  );
  const retry = screen.getByRole("button", { name: "Retry now" });
  click(retry);
  const error = await section.findByText("Not now");
  expect(error.closest("[role=alert]")).toBeInTheDocument();
  expect(retry).toHaveFocus();

  click(retry);
  await screen.findByRole("progressbar");
  expect(section.queryByText("Not now")).not.toBeInTheDocument();
  expect(requests(calls, "POST", `${ENGINE}/retry`)).toHaveLength(2);
});

test("a_lost_connection_has_its_own_sentence", async () => {
  const failed = switching({ state: "failed", error: "It took too long." });
  const { section } = await openPage(failed, {
    [`PUT ${ENGINE}`]: lostConnection,
    [`POST ${ENGINE}/retry`]: lostConnection,
  });
  click(card("Built-in"));
  expect((await section.findByText(UNREACHABLE)).closest("[role=alert]")).toBeInTheDocument();
  expect(card(PROWLARR_NAME)).toBeChecked();
  click(screen.getByRole("button", { name: "Retry now" }));
  await waitFor(() => expect(section.queryByText(UNREACHABLE)).not.toBeInTheDocument());
  expect(await section.findByText(UNREACHABLE)).toBeInTheDocument();
});

test("a_choice_made_offline_fails_and_is_not_sent_later", async () => {
  const { calls, section } = await openPage(status(), { [`PUT ${ENGINE}`]: lostConnection });
  change();
  onlineManager.setOnline(false);
  try {
    click(card(PROWLARR_NAME));
    expect(await section.findByText(UNREACHABLE)).toBeInTheDocument();
    expect(card("Built-in")).toBeChecked();
  } finally {
    await settled(() => onlineManager.setOnline(true));
  }
  expect(requests(calls, "PUT", ENGINE)).toHaveLength(1);
});

test("a_403_shows_the_server_message", async () => {
  const { section } = await openPage(status(), {
    [`PUT ${ENGINE}`]: {
      status: 403,
      body: { error: "Forbidden", message: "You do not have permission to do this" },
    },
  });
  change();
  click(card(PROWLARR_NAME));
  expect(
    await section.findByText("Could not switch engine: You do not have permission to do this"),
  ).toBeInTheDocument();
  expect(card("Built-in")).toBeChecked();
});

test("of_two_quick_choices_the_last_one_wins", async () => {
  const held = heldReply();
  const { calls } = await openPage(status(), {
    [`PUT ${ENGINE}`]: [held.reply, { body: status() }],
  });
  change();
  click(card(PROWLARR_NAME));
  click(card("Built-in"));
  await waitFor(() => expect(requests(calls, "PUT", ENGINE)).toHaveLength(1));
  await held.answer(switching({ state: "pending" }));
  expect(card("Built-in")).toBeChecked();
  await waitFor(() => expect(requests(calls, "PUT", ENGINE)).toHaveLength(2));
  expect(requests(calls, "PUT", ENGINE).map((call) => call.body)).toEqual([
    { engine: "prowlarr" },
    { engine: "builtin" },
  ]);
  await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
  expect(card("Built-in")).toBeChecked();
});

test("a_choice_that_worked_takes_the_refusal_of_the_one_before_with_it", async () => {
  const [first, second] = [heldReply(), heldReply()];
  const refused = "Could not switch engine: Set elsewhere";
  const { calls, section } = await openPage(status(), {
    [`PUT ${ENGINE}`]: [{ ...first.reply, status: 409 }, second.reply],
  });
  change();
  click(card(PROWLARR_NAME));
  click(card("Built-in"));
  await waitFor(() => expect(requests(calls, "PUT", ENGINE)).toHaveLength(1));
  await first.answer(conflict("Set elsewhere").body);
  expect(await section.findByText(refused)).toBeInTheDocument();
  await second.answer(status());
  await waitFor(() => expect(section.queryByText(refused)).not.toBeInTheDocument());
  expect(requests(calls, "PUT", ENGINE)).toHaveLength(2);
});

/** A restart of the server drops the stream, and what happens meanwhile is not sent again. */
test("the_engine_is_asked_for_again_when_the_stream_is_back", async () => {
  const { calls } = await openPage(status(), {
    [`GET ${ENGINE}`]: [
      { body: status() },
      { body: status({ desired: "prowlarr", active: "prowlarr" }) },
    ],
  });
  await settled(() => FakeEventSource.last!.emit("open", null));
  expect(requests(calls, "GET", ENGINE)).toHaveLength(1);
  await settled(() => FakeEventSource.last!.emit("error", null));
  await settled(() => FakeEventSource.last!.emit("open", null));
  await waitFor(() => expect(requests(calls, "GET", ENGINE)).toHaveLength(2));
  expect(document.getElementById("cardigann-engine-active")).toHaveTextContent(PROWLARR_NAME);
});

test("a_card_is_described_with_its_badges_and_drawbacks", async () => {
  await openPage(switching({ state: "loading" }));
  expect(card("Built-in")).toHaveAccessibleDescription(/^Active Mydia's own Cardigann engine\./);
  expect(card("Built-in")).toHaveAccessibleDescription(
    /Drawback: Results can differ from Prowlarr's on some trackers$/,
  );
  expect(card(PROWLARR_NAME)).toHaveAccessibleDescription(
    /^Switching Recommended for private trackers Runs Prowlarr's own Cardigann code inside Mydia\./,
  );
});

test("disabled_library_indexers_without_any_trace_of_an_engine_show_nothing", async () => {
  stubApi(routes(status({ enabled: false })));
  renderApp("/admin/indexers");
  // Shown once everything has loaded.
  await screen.findByText(/^No indexers configured yet/);
  expect(screen.queryByText("Library Indexers")).not.toBeInTheDocument();
  expect(screen.queryByText("How library indexers run")).not.toBeInTheDocument();
});

test("disabled_library_indexers_with_a_cached_engine_show_the_section_until_the_page_closes", async () => {
  await openPage(status({ enabled: false, cache_bytes: MB }), {
    [`DELETE ${ENGINE}/cache`]: { body: status({ enabled: false }) },
  });
  change();
  click(removeButton()!);
  await waitFor(() => expect(removeButton()).not.toBeInTheDocument());
  expect(region()).toBeInTheDocument();
});

test("disabled_library_indexers_that_exist_show_the_section", async () => {
  await openPage(status({ enabled: false }), {
    "GET /api/v1/indexers/cardigann/definitions": { body: [LANTERN] },
  });
  expect(screen.getByText("Lantern Public")).toBeInTheDocument();
});

test("a_running_switch_is_asked_for_every_ten_seconds", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const { calls } = await openPage(status(), {
      [`GET ${ENGINE}`]: [
        { body: switching({ state: "loading" }) },
        { body: status({ desired: "prowlarr", active: "prowlarr" }) },
      ],
    });
    expect(screen.getByRole("progressbar")).toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(8_000));
    expect(requests(calls, "GET", ENGINE)).toHaveLength(1);
    await act(() => vi.advanceTimersByTimeAsync(3_000));
    expect(requests(calls, "GET", ENGINE)).toHaveLength(2);
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    // Nothing is left to wait for.
    await act(() => vi.advanceTimersByTimeAsync(30_000));
    expect(requests(calls, "GET", ENGINE)).toHaveLength(2);
  } finally {
    vi.useRealTimers();
  }
});

test("an_error_goes_once_the_engine_has_moved_on_and_not_with_mere_progress", async () => {
  const downloading = (bytes: number) => switching({ state: "downloading", bytes, total: 20 * MB });
  const { section } = await openPage(downloading(MB), { [`PUT ${ENGINE}`]: lostConnection });
  click(card("Built-in"));
  expect(await section.findByText(UNREACHABLE)).toBeInTheDocument();
  await emit(downloading(2 * MB));
  expect(section.getByText("2.0 / 20.0 MB")).toBeInTheDocument();
  expect(section.getByText(UNREACHABLE)).toBeInTheDocument();

  await emit(status({ desired: "prowlarr", active: "prowlarr" }));
  expect(section.queryByText(UNREACHABLE)).not.toBeInTheDocument();
});

test("a_refusal_stays_when_the_page_catches_up_and_goes_with_the_next_change", async () => {
  const failed = switching({ state: "failed", error: "It took too long." });
  const { section } = await openPage(status(), {
    // The page did not know of the lock yet.
    [`GET ${ENGINE}`]: [{ body: status() }, { body: { ...failed, locked: true } }],
    [`PUT ${ENGINE}`]: conflict("Set elsewhere"),
  });
  change();
  click(card(PROWLARR_NAME));
  const text = "Could not switch engine: Set elsewhere";
  await section.findByText("Set by CARDIGANN_ENGINE");
  await settled(() => {});
  expect(section.getByText(text)).toBeInTheDocument();

  await emit({ ...switching({ state: "pending" }), locked: true });
  expect(section.queryByText(text)).not.toBeInTheDocument();
});

test("a_load_from_before_the_error_does_not_clear_it", async () => {
  const held = heldReply();
  const now = switching({ state: "failed", error: "It took too long." });
  const { calls, queryClient, section } = await openPage(now, {
    [`GET ${ENGINE}`]: [{ body: now }, held.reply, { body: now }],
    [`PUT ${ENGINE}`]: lostConnection,
  });
  void queryClient.refetchQueries({ queryKey: ["indexers", "engine"] });
  await waitFor(() => expect(requests(calls, "GET", ENGINE)).toHaveLength(2));
  click(card("Built-in"));
  expect(await section.findByText(UNREACHABLE)).toBeInTheDocument();
  await held.answer(switching({ state: "loading" }));
  expect(section.getByText(UNREACHABLE)).toBeInTheDocument();
  expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
});

const VERIFIED_ON = "2027-02-03";
const BOTH = {
  ...LANTERN,
  id: "both",
  name: "Both Ways",
  verified_engines: ["builtin", "prowlarr"],
};
const BUILTIN_ONLY = { ...LANTERN, id: "one", name: "Home Grown", verified_engines: ["builtin"] };
const PROWLARR_ONLY = { ...LANTERN, id: "two", name: "Far Shore", verified_engines: ["prowlarr"] };
const NEITHER = { ...LANTERN, id: "three", name: "Fog Bank", verified_engines: [] };
const TRACKERS: Routes = {
  "GET /api/v1/indexers/cardigann/definitions": {
    body: [BOTH, BUILTIN_ONLY, PROWLARR_ONLY, NEITHER],
  },
};
const row = (definition: { id: string }) =>
  within(document.getElementById(`library-indexer-${definition.id}`)!);
/** What a tracker's badge says and explains, or `null` without one. */
function badge(definition: { id: string }) {
  const found = row(definition).queryByRole("button", { name: /^Verified/ });
  return (
    found && [
      found.textContent,
      document.getElementById(found.getAttribute("aria-describedby")!)!.textContent,
    ]
  );
}

test("a_tracker_verified_on_the_active_engine_says_so", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), TRACKERS);
  const matched = "Search results matched Prowlarr's on the Built-in engine (checked Feb 3, 2027).";
  expect(badge(BOTH)).toEqual(["Verified", matched]);
  expect(badge(BUILTIN_ONLY)).toEqual(["Verified", matched]);
  expect(row(BOTH).getByRole("button", { name: "Verified" })).toHaveAccessibleDescription(matched);
});

test("a_tracker_verified_only_on_the_other_engine_names_it", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), TRACKERS);
  expect(badge(PROWLARR_ONLY)).toEqual([
    "Verified on Prowlarr-based",
    "Search results matched Prowlarr's only on the Prowlarr-based engine (checked Feb 3, 2027). Change it under How library indexers run.",
  ]);
});

test("a_tracker_that_was_not_verified_says_nothing", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), TRACKERS);
  expect(badge(NEITHER)).toBeNull();
});

test("the_day_of_the_check_does_not_move_with_the_time_zone", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), {
    ...TRACKERS,
    "GET /api/v1/accounts/me": {
      body: { ...user("admin"), preferences: { time_zone: "Pacific/Pago_Pago" } },
    },
  });
  await waitFor(() => expect(badge(BOTH)![1]).toContain("checked Feb 3, 2027"));
});

test("badges_follow_the_engine_that_serves_searches", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), TRACKERS);
  await emit({ ...switching({ state: "downloading" }), verified_on: VERIFIED_ON });
  expect(badge(BUILTIN_ONLY)![0]).toBe("Verified");
  expect(badge(PROWLARR_ONLY)![0]).toBe("Verified on Prowlarr-based");

  await emit(status({ desired: "prowlarr", active: "prowlarr", verified_on: VERIFIED_ON }));
  expect(badge(BUILTIN_ONLY)![0]).toBe("Verified on Built-in");
  expect(badge(PROWLARR_ONLY)![0]).toBe("Verified");
  expect(badge(BOTH)![0]).toBe("Verified");
});

test("badges_follow_the_chosen_engine_while_library_indexers_are_disabled", async () => {
  await openPage(
    status({ enabled: false, desired: "prowlarr", verified_on: VERIFIED_ON }),
    TRACKERS,
  );
  expect(badge(PROWLARR_ONLY)![0]).toBe("Verified");
  expect(badge(BUILTIN_ONLY)![0]).toBe("Verified on Built-in");
});

test("each_engine_names_the_enabled_trackers_verified_on_it_alone", async () => {
  const more = { ...PROWLARR_ONLY, id: "four", name: "Tide Pool" };
  const off = { ...PROWLARR_ONLY, id: "five", name: "Switched Off", enabled: false };
  const elsewhere = { ...PROWLARR_ONLY, id: "six", name: "Not Added", in_library: false };
  await openPage(status({ verified_on: VERIFIED_ON }), {
    "GET /api/v1/indexers/cardigann/definitions": {
      body: [BOTH, BUILTIN_ONLY, PROWLARR_ONLY, more, off, elsewhere, NEITHER],
    },
  });
  change();
  expect(card("Built-in")).toHaveAccessibleDescription(
    /Only verified on this engine: Home Grown\.$/,
  );
  expect(card(PROWLARR_NAME)).toHaveAccessibleDescription(
    /Only verified on this engine: Far Shore, Tide Pool\.$/,
  );
});

test("engines_without_trackers_of_their_own_do_not_mention_any", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), {
    "GET /api/v1/indexers/cardigann/definitions": { body: [BOTH, NEITHER] },
  });
  change();
  expect(screen.queryByText(/Only verified on this engine/)).not.toBeInTheDocument();
});

test("the_library_browser_shows_the_same_badges", async () => {
  await openPage(status({ verified_on: VERIFIED_ON }), TRACKERS);
  fireEvent.click(screen.getByRole("button", { name: "Add More" }));
  const listed = (definition: { id: string }) =>
    within(document.getElementById(`library-definition-${definition.id}`)!);
  expect(listed(BOTH).getByRole("button", { name: "Verified" })).toBeInTheDocument();
  expect(
    listed(PROWLARR_ONLY).getByRole("button", { name: "Verified on Prowlarr-based" }),
  ).toBeInTheDocument();
  expect(listed(NEITHER).queryByRole("button", { name: /^Verified/ })).not.toBeInTheDocument();
});
