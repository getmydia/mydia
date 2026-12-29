import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp } from "../../test/app";
import { savedPrefs, sent, stubServer } from "../onboarding/testing";
import { installedPlugin } from "./adminFixtures";

afterEach(() => vi.unstubAllGlobals());

const PLUGINS = "GET /api/v1/plugins";
const QUIET = {
  onboarding: "done",
  setup_checklist_dismissed: true,
  player_banner_dismissed: true,
};
const webhook = (over: Record<string, unknown> = {}) =>
  installedPlugin({ slug: "webhook-notifier", name: "Webhook Notifier", ...over });

type Options = NonNullable<Parameters<typeof stubServer>[0]>;

function open(path: string, { prefs = {}, extra = {}, ...rest }: Options = {}) {
  const calls = stubServer({
    prefs: { ...QUIET, ...prefs },
    extra: {
      [PLUGINS]: { body: [webhook()] },
      "GET /api/v1/requests": { body: [] },
      ...extra,
    },
    ...rest,
  });
  renderApp(path);
  return calls;
}

const card = () => document.getElementById("suggest-assistant");
const line = () => document.getElementById("suggest-webhook-notifier");
/** Long enough for every stubbed answer to have been shown. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 50));
const asked = (calls: ReturnType<typeof open>) =>
  waitFor(() => expect(sent(calls, "GET", "/api/v1/plugins").length).toBeGreaterThan(0));

test("assistant_card_links_to_its_install_dialog", async () => {
  open("/");
  await waitFor(() => expect(card()).not.toBeNull());
  const root = within(card() as HTMLElement);
  expect(root.getByRole("heading", { name: "Meet the Assistant" })).toBeInTheDocument();
  expect(root.getByRole("link", { name: "See the Assistant" })).toHaveAttribute(
    "href",
    "/admin/plugins?plugin=assistant",
  );
});

const pending = () => ({ stream: new ReadableStream<Uint8Array>({}) });
const EMPTY_SETUP = {
  "GET /api/v1/downloads/clients": { body: { data: [] } },
  "GET /api/v1/indexers": { body: { data: [] } },
  "GET /api/v1/indexers/cardigann/health": { body: null },
  "GET /api/v1/accounts/users": { body: [] },
};

test.each<[string, Options]>([
  [
    "the_checklist_is_loading",
    {
      prefs: { setup_checklist_dismissed: false },
      extra: { ...EMPTY_SETUP, "GET /api/v1/accounts/users": pending },
    },
  ],
  ["the_checklist_shows", { prefs: { setup_checklist_dismissed: false }, extra: EMPTY_SETUP }],
  ["the_invitation_shows", { prefs: { onboarding: undefined } }],
  ["the_player_banner_shows", { prefs: { player_banner_dismissed: false } }],
  ["it_is_installed", { extra: { [PLUGINS]: { body: [installedPlugin({ slug: "assistant" })] } } }],
  ["it_was_dismissed", { prefs: { dismissed_plugin_suggestions: ["assistant"] } }],
  ["plugins_cannot_be_read", { extra: { [PLUGINS]: { status: 500, body: {} } } }],
  ["plugins_are_loading", { extra: { [PLUGINS]: pending } }],
])("assistant_card_hidden_while_%s", async (_name, options) => {
  open("/", options);
  await screen.findByRole("heading", { name: "Welcome to Mydia" });
  await settle();
  expect(card()).toBeNull();
});

test("a_user_sees_no_suggestion_and_asks_for_no_plugins", async () => {
  const calls = open("/", { role: "user" });
  await screen.findByRole("heading", { name: "Welcome to Mydia" });
  await settle();
  expect(card()).toBeNull();
  expect(sent(calls, "GET", "/api/v1/plugins")).toEqual([]);
});

test.each([
  ["missing", []],
  ["off", [webhook({ enabled: false })]],
  ["not set up", [webhook({ needs_setup: true })]],
])("webhook_line_shown_when_the_plugin_is_%s", async (_name, plugins) => {
  open("/admin/requests", { extra: { [PLUGINS]: { body: plugins } } });
  await waitFor(() => expect(line()).not.toBeNull());
  const root = within(line() as HTMLElement);
  expect(root.getByText("Get notified when someone requests a title")).toBeInTheDocument();
  expect(root.getByRole("link", { name: "Set up notifications" })).toHaveAttribute(
    "href",
    "/admin/plugins?plugin=webhook-notifier",
  );
});

test.each<[string, Options]>([
  ["set up", {}],
  [
    "dismissed",
    {
      prefs: { dismissed_plugin_suggestions: ["webhook-notifier"] },
      extra: { [PLUGINS]: { body: [] } },
    },
  ],
  ["unreadable", { extra: { [PLUGINS]: { status: 500, body: {} } } }],
])("webhook_line_hidden_when_%s", async (_name, options) => {
  open("/admin/requests", options);
  await screen.findByRole("group", { name: "Filter requests by status" });
  await settle();
  expect(line()).toBeNull();
});

test("dismissing_keeps_the_other", async () => {
  const calls = open("/", { prefs: { dismissed_plugin_suggestions: ["webhook-notifier"] } });
  await waitFor(() => expect(card()).not.toBeNull());
  fireEvent.click(within(card() as HTMLElement).getByRole("button", { name: "Dismiss" }));
  await waitFor(() => expect(card()).toBeNull());
  await waitFor(() =>
    expect(savedPrefs(calls)).toEqual([
      { dismissed_plugin_suggestions: ["webhook-notifier", "assistant"] },
    ]),
  );
});

test("dismissing_keeps_what_another_tab_dismissed", async () => {
  const calls = open("/");
  await waitFor(() => expect(card()).not.toBeNull());
  // Straight to the server, as another tab would: this one does not hear of it.
  await fetch(
    new Request(new URL("/api/v1/accounts/me/preferences", window.location.origin), {
      method: "PATCH",
      body: JSON.stringify({ dismissed_plugin_suggestions: ["webhook-notifier"] }),
    }),
  );
  fireEvent.click(within(card() as HTMLElement).getByRole("button", { name: "Dismiss" }));
  await waitFor(() =>
    expect(savedPrefs(calls).at(-1)).toEqual({
      dismissed_plugin_suggestions: ["webhook-notifier", "assistant"],
    }),
  );
});

test.each(["/", "/admin/requests", "/admin/media-servers", "/integrations"])(
  "%s_never_asks_the_store",
  async (path) => {
    const calls = open(path);
    if (path === "/" || path === "/admin/requests") {
      await asked(calls);
    } else {
      await screen.findAllByRole("heading", { level: 1 });
    }
    await settle();
    expect(calls.filter((call) => call.path.includes("/plugins/store"))).toEqual([]);
  },
);
