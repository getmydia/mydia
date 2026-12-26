import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, stubApi } from "../../test/app";
import {
  base,
  findRow,
  heldReply,
  installedPlugin,
  section,
  store,
  storeItem,
} from "./adminFixtures";

afterEach(() => vi.unstubAllGlobals());

const assistant = (over: Record<string, unknown> = {}) =>
  installedPlugin({
    slug: "assistant",
    name: "Assistant",
    icon: "hero-sparkles",
    adds: ["page"],
    settings: {},
    settings_schema: [{ key: "model", label: "Model", type: "string", required: true }],
    ...over,
  });

const PAGE = { slug: "assistant", title: "Assistant", icon: "hero-sparkles" };

/** A server whose installed list follows the calls, starting from `list`. */
function server(
  list: Record<string, unknown>[],
  installs: Record<string, unknown>,
  extra: Record<string, unknown> = {},
) {
  let plugins = list;
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": () => ({ body: plugins }),
      "GET /api/v1/plugins/pages": () => ({
        body: plugins.some((plugin) => plugin.slug === "assistant") ? [PAGE] : [],
      }),
      "GET /api/v1/plugins/store": store([storeItem({ slug: installs.slug, name: installs.name })]),
      "POST /api/v1/plugins/install": () => {
        plugins = [...plugins, installs];
        return { body: { status: "active", slug: installs.slug, name: installs.name } };
      },
      [`PATCH /api/v1/plugins/${String(installs.slug)}/settings`]: () => {
        plugins = plugins.map((plugin) => ({ ...plugin, needs_setup: false }));
        return { body: plugins[0] };
      },
      ...extra,
    }),
  );
  return { calls, installPosts: () => calls.filter((c) => c.path === "/api/v1/plugins/install") };
}

async function install(name: string) {
  fireEvent.click(await screen.findByRole("button", { name: "Install" }));
  const dialog = within(screen.getByRole("dialog", { name: `Install ${name}` }));
  fireEvent.click(dialog.getByRole("button", { name: "Approve & install" }));
  return dialog;
}

test("the_install_dialog_describes_the_plugin", async () => {
  server([], assistant());
  renderApp("/admin/plugins");
  fireEvent.click(await screen.findByRole("button", { name: "Install" }));
  const dialog = within(screen.getByRole("dialog", { name: "Install Assistant" }));
  expect(dialog.getByText("A long story about the assistant.")).toBeInTheDocument();
  expect(dialog.getByText("v0.6.1 · Mydia")).toBeInTheDocument();
});

test("install_continues_into_settings_then_offers_the_page", async () => {
  server([], assistant({ needs_setup: true }));
  renderApp("/admin/plugins");
  await install("Assistant");

  const settings = within(await screen.findByRole("dialog", { name: "Assistant settings" }));
  fireEvent.change(settings.getByRole("textbox", { name: /^Model/ }), { target: { value: "m" } });
  fireEvent.click(settings.getByRole("button", { name: "Save settings" }));

  const ready = within(await screen.findByRole("dialog", { name: "Assistant is ready" }));
  expect(ready.getByRole("link", { name: "Open Assistant" })).toHaveAttribute(
    "href",
    "/plugins/assistant",
  );
  expect(
    document.querySelector(
      '#sidebar a[href="/plugins/assistant"], nav a[href="/plugins/assistant"]',
    ),
  ).not.toBeNull();
});

test("install_without_setup_says_it_is_ready", async () => {
  server([], installedPlugin());
  renderApp("/admin/plugins");
  await install("Discord");
  expect(await screen.findByText("Discord is ready.")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("per_server_plugin_opens_its_wizard", async () => {
  server(
    [],
    installedPlugin({
      slug: "kino",
      name: "Kino",
      setup: true,
      multi_instance: true,
      needs_setup: true,
    }),
  );
  renderApp("/admin/plugins");
  await install("Kino");
  await waitFor(() => expect(document.getElementById("plugin-setup-modal")).not.toBeNull());
});

test("failed_install_can_be_tried_again", async () => {
  let fails = true;
  const list: Record<string, unknown>[] = [];
  server(list, installedPlugin(), {
    "GET /api/v1/plugins": () => ({ body: list }),
    "POST /api/v1/plugins/install": () => {
      if (fails) {
        return {
          status: 422,
          body: { error: { code: "x", message: "needs a newer Mydia" } },
        };
      }
      list.push(installedPlugin());
      return { body: { status: "active", slug: "discord" } };
    },
  });
  renderApp("/admin/plugins");
  const dialog = await install("Discord");
  expect(await dialog.findByRole("alert")).toHaveTextContent("needs a newer Mydia");
  fails = false;
  fireEvent.click(dialog.getByRole("button", { name: "Approve & install" }));
  expect(await screen.findByText("Discord is ready.")).toBeInTheDocument();
});

test("closing_the_settings_makes_no_claim", async () => {
  server([], assistant({ needs_setup: true }));
  renderApp("/admin/plugins");
  await install("Assistant");
  const settings = within(await screen.findByRole("dialog", { name: "Assistant settings" }));
  fireEvent.click(settings.getByRole("button", { name: "Cancel" }));
  expect((await section("plugins-ready")).getByText("Assistant")).toBeInTheDocument();
  expect(screen.queryByText(/is ready/)).not.toBeInTheDocument();
});

test("saving_settings_that_still_lack_something_makes_no_claim", async () => {
  server([], assistant({ needs_setup: true }), {
    "PATCH /api/v1/plugins/assistant/settings": { body: assistant({ needs_setup: true }) },
  });
  renderApp("/admin/plugins");
  await install("Assistant");
  const settings = within(await screen.findByRole("dialog", { name: "Assistant settings" }));
  fireEvent.change(settings.getByRole("textbox", { name: /^Model/ }), { target: { value: "m" } });
  fireEvent.click(settings.getByRole("button", { name: "Save settings" }));
  expect(await screen.findByText("Assistant settings saved.")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(screen.queryByText(/is ready/)).not.toBeInTheDocument();
});

test("install_survives_a_failed_refresh", async () => {
  let installed = false;
  const { installPosts } = server([], installedPlugin(), {
    "GET /api/v1/plugins": () => (installed ? { status: 500, body: {} } : { body: [] }),
    "GET /api/v1/plugins/store": () =>
      installed
        ? { status: 500, body: {} }
        : store([storeItem({ slug: "discord", name: "Discord" })]),
    "POST /api/v1/plugins/install": () => {
      installed = true;
      return { body: { status: "active", slug: "discord" } };
    },
  });
  renderApp("/admin/plugins");
  fireEvent.click(await screen.findByRole("button", { name: "Install" }));
  const confirm = screen.getByRole("button", { name: "Approve & install" });
  fireEvent.click(confirm);
  fireEvent.click(confirm);

  expect(await screen.findByText("Discord was installed.")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Install" })).not.toBeInTheDocument();
  expect(installPosts()).toHaveLength(1);
});

test("an_older_list_still_loading_does_not_hide_the_new_plugin", async () => {
  const old = heldReply();
  const listed = assistant({ needs_setup: true });
  let reads = 0;
  let installed = false;
  server([], listed, {
    "GET /api/v1/plugins": () => {
      reads += 1;
      return reads === 2 ? old.reply : { body: installed ? [listed] : [] };
    },
    "POST /api/v1/plugins/install": () => {
      installed = true;
      return { body: { status: "active", slug: "assistant" } };
    },
  });
  const app = renderApp("/admin/plugins");
  await screen.findByRole("button", { name: "Install" });
  void app.queryClient.refetchQueries({ queryKey: ["plugins", "installed"] });
  await waitFor(() => expect(reads).toBe(2));
  await install("Assistant");
  await waitFor(() => expect(installed).toBe(true));
  old.send([]);
  expect(await screen.findByRole("dialog", { name: "Assistant settings" })).toBeInTheDocument();
});

test("finishing_one_plugin_leaves_a_newer_dialog_open", async () => {
  const pages = heldReply();
  let saved = false;
  const other = installedPlugin({ needs_setup: true });
  const { calls } = server([], assistant(), {
    "GET /api/v1/plugins": () => ({ body: [assistant({ needs_setup: !saved }), other] }),
    "GET /api/v1/plugins/pages": () => (saved ? pages.reply : { body: [] }),
    "PATCH /api/v1/plugins/assistant/settings": () => {
      saved = true;
      return { body: assistant() };
    },
  });
  renderApp("/admin/plugins");
  fireEvent.click(within(await findRow("Assistant")).getByRole("button", { name: "Set up" }));
  const settings = within(screen.getByRole("dialog", { name: "Assistant settings" }));
  fireEvent.change(settings.getByRole("textbox", { name: /^Model/ }), { target: { value: "m" } });
  fireEvent.click(settings.getByRole("button", { name: "Save settings" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  await waitFor(() =>
    expect(calls.filter((call) => call.path === "/api/v1/plugins/pages").length).toBeGreaterThan(1),
  );
  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Set up" }));
  pages.send([PAGE]);
  expect(await screen.findByText("Assistant is ready.")).toBeInTheDocument();
  expect(screen.getByRole("dialog", { name: "Discord settings" })).toBeInTheDocument();
});

test("setting_up_later_also_offers_the_page", async () => {
  server([assistant({ needs_setup: true })], assistant());
  renderApp("/admin/plugins");
  fireEvent.click(within(await findRow("Assistant")).getByRole("button", { name: "Set up" }));
  const settings = within(screen.getByRole("dialog", { name: "Assistant settings" }));
  fireEvent.change(settings.getByRole("textbox", { name: /^Model/ }), { target: { value: "m" } });
  fireEvent.click(settings.getByRole("button", { name: "Save settings" }));
  expect(await screen.findByRole("dialog", { name: "Assistant is ready" })).toBeInTheDocument();
});

test("deep_link_opens_the_install_dialog_and_stays_closed", async () => {
  const { calls } = server([], assistant());
  const app = renderApp("/admin/plugins?plugin=assistant");
  const dialog = within(await screen.findByRole("dialog", { name: "Install Assistant" }));
  await waitFor(() => expect(app.router.state.location.search).toEqual({}));
  fireEvent.click(dialog.getByRole("button", { name: "Decline" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

  const before = calls.length;
  await app.queryClient.refetchQueries({ queryKey: ["plugins"] });
  expect(calls.length).toBeGreaterThan(before);
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test.each([
  ["needs setup", { needs_setup: true }, "Assistant settings"],
  ["works", {}, "Assistant"],
  ["waits for approval", { pending_approval: true, enabled: false }, "Approve Assistant"],
])("deep_link_to_an_installed_plugin_that_%s", async (_name, over, title) => {
  server([assistant(over)], assistant(), {
    // An installed plugin must not wait for the store.
    "GET /api/v1/plugins/store": { status: 500, body: {} },
  });
  renderApp("/admin/plugins?plugin=assistant");
  expect(await screen.findByRole("dialog", { name: title })).toBeInTheDocument();
});

test("deep_link_prefers_the_official_source", async () => {
  const other = { source_id: "s1", source_name: "Example plugins", author: "Somebody" };
  server([], assistant(), {
    "GET /api/v1/plugins/store": store([storeItem(other), storeItem()]),
  });
  renderApp("/admin/plugins?plugin=assistant");
  const dialog = within(await screen.findByRole("dialog", { name: "Install Assistant" }));
  expect(dialog.queryByText(/Somebody/)).not.toBeInTheDocument();
  expect(dialog.getByText(/Mydia/)).toBeInTheDocument();
});

test.each([
  ["assistant", false],
  ["example", true],
])("deep_link_to_%s_offered_only_by_another_source", async (slug, opens) => {
  const item = storeItem({
    slug,
    name: "Example",
    source_id: "s1",
    source_name: "Example plugins",
  });
  server([], assistant(), { "GET /api/v1/plugins/store": store([item]) });
  renderApp(`/admin/plugins?plugin=${slug}`);
  if (opens) {
    expect(await screen.findByRole("dialog", { name: "Install Example" })).toBeInTheDocument();
  } else {
    // Mydia's own links name this one, so nobody else may answer them.
    expect(await screen.findByText("Could not find that plugin.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  }
});

test("deep_link_to_a_plugin_that_is_off_offers_to_turn_it_on", async () => {
  const { calls } = server([assistant({ enabled: false })], assistant(), {
    "PATCH /api/v1/plugins/assistant/enabled": { body: assistant() },
  });
  renderApp("/admin/plugins?plugin=assistant");
  const details = within(await screen.findByRole("dialog", { name: "Assistant" }));
  fireEvent.click(details.getByRole("button", { name: "Enable" }));
  await waitFor(() =>
    expect(calls.find((call) => call.method === "PATCH")?.body).toEqual({ enabled: true }),
  );
});

test.each([
  ["no_source_lists_it", store([])],
  ["the_store_fails", { status: 500, body: {} }],
])("deep_link_unknown_when_%s", async (_name, reply) => {
  server([], assistant(), { "GET /api/v1/plugins/store": reply });
  renderApp("/admin/plugins?plugin=nobody");
  expect(await screen.findByText("Could not find that plugin.")).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});
