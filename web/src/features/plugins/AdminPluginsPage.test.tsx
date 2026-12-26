import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, stubApi } from "../../test/app";
import { FakeEventSource } from "../../test/events";
import {
  base,
  declaredSource,
  findRow,
  getRow,
  heldReply,
  installedPlugin,
  officialSource,
  queryRow,
  section,
  store,
  storeItem,
  thirdPartySource,
} from "./adminFixtures";

afterEach(() => vi.unstubAllGlobals());

test("renders_installed_plugin_rows_badges_and_sources", async () => {
  const pending = installedPlugin({
    slug: "pending-plugin",
    name: "Pending Plugin",
    origin: "source",
    source_name: "Example plugins",
    pending_approval: true,
    enabled: false,
    granted_capabilities: {},
    removable: true,
    has_settings: false,
  });
  const reapproval = installedPlugin({
    slug: "reapproval",
    name: "Reapproval",
    origin: "sideloaded",
    needs_reapproval: true,
    ungranted_capabilities: { "net:http": ["new.example"] },
    capabilities: { "net:http": ["discord.com", "new.example"] },
    granted_capabilities: { "net:http": ["discord.com"] },
    shelf_failures: { failing: 2, last_error: "rate limited" },
    multi_instance: true,
    instances: [
      {
        id: "i1",
        plugin_slug: "reapproval",
        name: "Living room",
        enabled: true,
        settings: {},
        approved_endpoints: [],
        remote_accounts: [],
        schedule_failures: 0,
        source: "db",
      },
    ],
  });
  const bundled = installedPlugin({
    slug: "bundled-plugin",
    name: "Bundled Plugin",
    origin: "bundled",
    removable: false,
    enabled: false,
    network_hosts: [],
  });

  stubApi(
    base({
      "GET /api/v1/plugins": { body: [installedPlugin(), pending, reapproval, bundled] },
      "GET /api/v1/plugins/sources": { body: [officialSource, thirdPartySource, declaredSource] },
    }),
  );
  renderApp("/admin/plugins");

  expect(await screen.findByRole("heading", { level: 1, name: "Plugins" })).toBeInTheDocument();

  const discord = await findRow("Discord");
  expect(within(discord).getByText("v1.2.0")).toBeInTheDocument();
  expect(within(discord).getByText("Mydia store")).toHaveClass("badge-ghost");
  expect(within(discord).getByText("active")).toHaveClass("badge-success");
  expect(within(discord).getByText("Can contact: discord.com")).toBeInTheDocument();
  expect(within(discord).getByRole("button", { name: "Disable" })).toBeEnabled();
  expect(within(discord).getByRole("button", { name: "Settings" })).toBeEnabled();

  const pendingRow = getRow("Pending Plugin");
  expect(within(pendingRow).getByText("Third-party · Example plugins")).toHaveClass(
    "badge-warning",
  );
  expect(within(pendingRow).getByText("inactive")).toHaveClass("badge-ghost");
  expect(within(pendingRow).getByRole("button", { name: "Review & approve" })).toBeInTheDocument();
  expect(within(pendingRow).queryByRole("button", { name: "Details" })).not.toBeInTheDocument();
  expect(within(pendingRow).getByRole("button", { name: "Settings" })).toBeDisabled();
  expect(
    within(pendingRow).getByRole("button", { name: "Settings" }).closest(".tooltip"),
  ).toHaveAttribute("data-tip", "Approve this plugin before editing its settings");
  expect(within(pendingRow).getByRole("button", { name: "Remove" })).toBeInTheDocument();

  const reapprovalRow = getRow("Reapproval");
  expect(within(reapprovalRow).getByText("Sideloaded")).toBeInTheDocument();
  expect(within(reapprovalRow).getByText("needs re-approval")).toHaveClass("badge-warning");
  expect(
    within(reapprovalRow).getByText(/This version asks for more than you approved: new\.example/),
  ).toBeInTheDocument();
  expect(
    within(reapprovalRow).getByText("Suggestions failing for 2 people: rate limited"),
  ).toBeInTheDocument();
  expect(within(reapprovalRow).getByText("Living room")).toBeInTheDocument();
  expect(
    within(reapprovalRow).getByRole("button", { name: "Review & re-approve" }),
  ).toBeInTheDocument();

  const bundledRow = getRow("Bundled Plugin");
  expect(within(bundledRow).getByText("Bundled")).toBeInTheDocument();
  expect(within(bundledRow).queryByRole("button", { name: "Remove" })).not.toBeInTheDocument();

  const sources = document.getElementById("plugin-sources") as HTMLElement;
  expect(within(sources).getByText("Mydia plugin index")).toBeInTheDocument();
  expect(within(sources).getAllByText("ABC123FINGERPRINT").length).toBeGreaterThan(0);
  expect(within(sources).getByText("Example plugins")).toBeInTheDocument();
  expect(within(sources).getByText("Declared plugins")).toBeInTheDocument();
  expect(within(sources).getByText("Declared")).toBeInTheDocument();
  expect(within(sources).getByText("Disabled")).toBeInTheDocument();
  expect(within(sources).getByText("catalog unreachable")).toBeInTheDocument();
  expect(within(sources).getByText("Official")).toBeInTheDocument();
  expect(within(sources).getAllByRole("button", { name: "Remove" }).length).toBeGreaterThan(0);
});

test("empty_state_and_settings_disabled_reason_for_configured_per_server", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins": {
        body: [
          installedPlugin({
            slug: "plex",
            name: "Plex",
            multi_instance: true,
            has_settings: false,
            removable: false,
          }),
        ],
      },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Plex");
  expect(within(row).getByText("No instances configured yet.")).toBeInTheDocument();
  expect(within(row).getByRole("button", { name: "Settings" })).toBeDisabled();
  expect(within(row).getByRole("button", { name: "Settings" }).closest(".tooltip")).toHaveAttribute(
    "data-tip",
    "Configured per server on Media servers",
  );
});

test("sections_show_what_to_do_next", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins": {
        body: [
          installedPlugin(),
          installedPlugin({ slug: "waiting", name: "Waiting", needs_setup: true }),
        ],
      },
      "GET /api/v1/plugins/store": store([storeItem()]),
    }),
  );
  renderApp("/admin/plugins");
  await (await section("plugins-available")).findByText("Assistant");
  expect(screen.getAllByRole("heading", { level: 2 }).map((h) => h.textContent)).toEqual([
    "Ready to set up1",
    "Installed1",
    "Available1",
    "Plugin sources",
  ]);
  expect((await section("plugins-ready")).getByText("Waiting")).toBeInTheDocument();
  expect((await section("plugins-installed")).queryByText("Waiting")).not.toBeInTheDocument();
});

test("empty_sections_have_no_heading", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins": { body: [] },
      "GET /api/v1/plugins/store": store([storeItem()]),
    }),
  );
  renderApp("/admin/plugins");
  await (await section("plugins-available")).findByText("Assistant");
  expect(screen.queryByRole("heading", { name: /^Installed/ })).not.toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: /^Ready to set up/ })).not.toBeInTheDocument();
});

test("set_up_opens_settings_or_the_wizard", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins": {
        body: [
          installedPlugin({ needs_setup: true }),
          installedPlugin({
            slug: "server-plugin",
            name: "Server Plugin",
            needs_setup: true,
            setup: true,
            multi_instance: true,
            has_settings: false,
          }),
        ],
      },
    }),
  );
  renderApp("/admin/plugins");
  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Set up" }));
  const settings = screen.getByRole("dialog", { name: "Discord settings" });
  fireEvent.click(within(settings).getByRole("button", { name: "Cancel" }));

  fireEvent.click(within(await findRow("Server Plugin")).getByRole("button", { name: "Set up" }));
  await waitFor(() => expect(document.getElementById("plugin-setup-modal")).not.toBeNull());
});

test("store_failure_leaves_installed_plugins_usable", async () => {
  let fails = true;
  stubApi(
    base({
      "GET /api/v1/plugins/store": () => (fails ? { status: 500, body: {} } : store([storeItem()])),
    }),
  );
  renderApp("/admin/plugins");
  expect(within(await findRow("Discord")).getByRole("button", { name: "Settings" })).toBeEnabled();
  const available = await section("plugins-available");
  const retry = await available.findByRole("button", { name: "Try again" });
  expect(available.getByRole("alert")).toHaveTextContent("Could not load the plugin store.");
  fails = false;
  fireEvent.click(retry);
  expect(await available.findByText("Assistant")).toBeInTheDocument();
  expect(available.queryByRole("alert")).not.toBeInTheDocument();
});

test("partial_store_failure_keeps_the_cards", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/store": store([storeItem()], {
        error: "catalog signature invalid",
        source_count: 2,
        failed_count: 1,
      }),
    }),
  );
  renderApp("/admin/plugins");
  const available = await section("plugins-available");
  expect(
    await available.findByText("1 of 2 sources could not be loaded: catalog signature invalid"),
  ).toBeInTheDocument();
  expect(available.getByText("Assistant")).toBeInTheDocument();
});

test("a_failed_source_is_not_reported_as_everything_installed", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/store": store([], {
        error: "catalog signature invalid",
        failed_count: 1,
      }),
    }),
  );
  renderApp("/admin/plugins");
  const available = await section("plugins-available");
  await available.findByText(/could not be loaded: catalog signature invalid/);
  expect(available.getByRole("button", { name: "Try again" })).toBeInTheDocument();
  expect(available.queryByText(/every plugin/)).not.toBeInTheDocument();
});

test("everything_installed", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/store": store([storeItem({ slug: "discord", state: "installed" })]),
    }),
  );
  renderApp("/admin/plugins");
  const available = await section("plugins-available");
  expect(
    await available.findByText("You have every plugin from your sources."),
  ).toBeInTheDocument();
});

test("no_sources", async () => {
  stubApi(base({ "GET /api/v1/plugins/store": store([], { source_count: 0 }) }));
  renderApp("/admin/plugins");
  const available = await section("plugins-available");
  expect(await available.findByText("No plugin sources.")).toBeInTheDocument();
  fireEvent.click(available.getByRole("button", { name: "Add source" }));
  expect(screen.getByRole("dialog", { name: "Add a plugin source" })).toBeInTheDocument();
});

test("card_shows_what_it_adds", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/store": store([
        storeItem(),
        storeItem({ slug: "plain", name: "Plain", summary: null, icon: null, adds: [] }),
      ]),
    }),
  );
  renderApp("/admin/plugins");
  const card = await section("catalog-card-official-assistant");
  expect(card.getByText("Chat with your library.")).toBeInTheDocument();
  expect(card.getByText("Mydia")).toBeInTheDocument();
  expect(card.getByText("Adds a page")).toBeInTheDocument();
  expect(card.getByText("Adds a Home shelf")).toBeInTheDocument();
  expect(document.querySelector("#catalog-card-official-assistant .hero-sparkles")).not.toBeNull();
  const plain = await section("catalog-card-official-plain");
  expect(plain.getByText("A long story about the assistant.")).toBeInTheDocument();
  expect(document.querySelector("#catalog-card-official-plain .hero-puzzle-piece")).not.toBeNull();
});

test("two_sources_install_their_own_package", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/store": store([
        storeItem(),
        storeItem({
          source_id: "s1",
          source_name: "Example plugins",
          package_url: "https://plugins.example.com/assistant.wasm",
        }),
      ]),
      "POST /api/v1/plugins/install": { body: { status: "active", slug: "assistant" } },
    }),
  );
  renderApp("/admin/plugins");
  const card = await section("catalog-card-src-s1-assistant");
  expect(card.getByText("Third-party · Example plugins")).toBeInTheDocument();
  fireEvent.click(card.getByRole("button", { name: "Install" }));
  const dialog = document.getElementById("confirm-approval");
  fireEvent.click(dialog as HTMLElement);
  await waitFor(() => expect(calls.some((call) => call.method === "POST")).toBe(true));
  expect(calls.find((call) => call.method === "POST")?.body).toMatchObject({
    package_url: "https://plugins.example.com/assistant.wasm",
    source_id: "s1",
  });
});

test("a_row_offers_the_store_versions", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/store": store([
        storeItem({ slug: "discord", name: "Discord", version: "1.3.0", state: "update" }),
        storeItem({
          slug: "discord",
          name: "Discord",
          version: "9.0.0",
          state: "other_source",
          source_id: "s1",
          source_name: "Example plugins",
          installed_from: "the Mydia plugin index",
        }),
      ]),
    }),
  );
  renderApp("/admin/plugins");
  const row = within(await findRow("Discord"));
  expect(await row.findByRole("button", { name: "Update to v1.3.0" })).toBeInTheDocument();
  expect(row.getByRole("button", { name: "More actions" })).toBeInTheDocument();
  fireEvent.click(row.getByRole("button", { name: "Replace with v9.0.0 from Example plugins" }));
  expect(screen.getByText(/This replaces Discord from the Mydia plugin index/)).toBeInTheDocument();
});

test("a_waiting_plugin_can_be_turned_off", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": { body: [installedPlugin({ needs_setup: true })] },
      "PATCH /api/v1/plugins/discord/enabled": { body: installedPlugin({ enabled: false }) },
    }),
  );
  renderApp("/admin/plugins");
  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Disable" }));
  await waitFor(() =>
    expect(calls.find((call) => call.method === "PATCH")?.body).toEqual({ enabled: false }),
  );
});

test("only_changes_to_what_is_installed_read_the_store_again", async () => {
  let list = [installedPlugin()];
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": () => ({ body: list }),
      "PATCH /api/v1/plugins/discord/enabled": () => {
        list = [installedPlugin({ enabled: false })];
        return { body: list[0] };
      },
      "DELETE /api/v1/plugins/discord": () => {
        list = [];
        return { body: { message: "removed" } };
      },
    }),
  );
  const reads = () => calls.filter((call) => call.path === "/api/v1/plugins/store").length;
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  await waitFor(() => expect(reads()).toBe(1));

  // Every read makes the server contact each source.
  fireEvent.focus(window);
  document.dispatchEvent(new Event("visibilitychange"));
  fireEvent.click(within(row).getByRole("button", { name: "Disable" }));
  expect(
    await within(await findRow("Discord")).findByRole("button", { name: "Enable" }),
  ).toBeEnabled();
  expect(reads()).toBe(1);

  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Remove" }));
  const confirm = within(screen.getByRole("dialog", { name: "Remove plugin" }));
  fireEvent.click(confirm.getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(reads()).toBe(2));
});

test("toggles_enables_and_removes_a_plugin", async () => {
  let list = [installedPlugin()];
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": () => ({ body: list }),
      "PATCH /api/v1/plugins/discord/enabled": (call: { body: unknown }) => {
        list = [installedPlugin({ enabled: !(call.body as { enabled: boolean }).enabled })];
        return { body: list[0] };
      },
      "DELETE /api/v1/plugins/discord": () => {
        list = [];
        return { body: { message: "removed" } };
      },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  fireEvent.click(within(row).getByRole("button", { name: "Disable" }));
  expect(await screen.findByText("Updated discord.")).toBeInTheDocument();
  const patch = calls.find((call) => call.method === "PATCH");
  expect(patch?.body).toEqual({ enabled: false });

  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Remove" }));
  const confirm = screen.getByRole("dialog", { name: "Remove plugin" });
  expect(
    within(confirm).getByText(
      "Remove Discord? This also deletes its settings, approvals and suggestions.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
  expect(await screen.findByText("Removed discord.")).toBeInTheDocument();
  expect(calls.some((call) => call.method === "DELETE")).toBe(true);
  await waitFor(() => expect(queryRow("Discord")).not.toBeInTheDocument());
});

test("detail_modal_shows_capabilities_revokes_and_opens_logs", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/plugins/discord/revoke": { body: { message: "revoked" } },
      "GET /api/v1/plugins/discord/logs": { body: [] },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  fireEvent.click(within(row).getByRole("button", { name: "Details" }));

  const dialog = screen.getByRole("dialog", { name: "Discord" });
  expect(within(dialog).getByText("Granted capabilities")).toBeInTheDocument();
  expect(within(dialog).getByText("Talks to")).toBeInTheDocument();
  expect(within(dialog).getByText("discord.com")).toBeInTheDocument();
  expect(within(dialog).getByText(/reacts to new titles/)).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Revoke" }));
  const confirm = screen.getByRole("dialog", { name: "Revoke plugin capabilities" });
  fireEvent.click(within(confirm).getByRole("button", { name: "Revoke" }));
  expect(await screen.findByText("Revoked discord.")).toBeInTheDocument();
  expect(
    calls.some((call) => call.method === "POST" && call.path === "/api/v1/plugins/discord/revoke"),
  ).toBe(true);

  const rowAgain = await findRow("Discord");
  fireEvent.click(within(rowAgain).getByRole("button", { name: "Logs" }));
  const logsDialog = screen.getByRole("dialog", { name: "Discord logs" });
  expect(within(logsDialog).getByText("Activity log")).toBeInTheDocument();
});

test("approves_an_installed_plugin_and_reapproves_new_capabilities", async () => {
  let pending = true;
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": () => ({
        body: [
          installedPlugin({
            slug: "pending-plugin",
            name: "Pending Plugin",
            pending_approval: pending,
            granted_capabilities: {},
            capabilities: { "net:http": ["api.example.com"] },
            network_hosts: [],
          }),
        ],
      }),
      "POST /api/v1/plugins/pending-plugin/approve": () => {
        pending = false;
        return { body: installedPlugin({ slug: "pending-plugin" }) };
      },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Pending Plugin");
  fireEvent.click(within(row).getByRole("button", { name: "Review & approve" }));

  const dialog = screen.getByRole("dialog", { name: "Approve Pending Plugin" });
  expect(
    within(dialog).getByText("It can't run until you approve. Approval is all-or-nothing."),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("api.example.com")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Approve & activate" }));

  expect(await screen.findByText("Pending Plugin is ready.")).toBeInTheDocument();
  expect(
    calls.some(
      (call) => call.method === "POST" && call.path === "/api/v1/plugins/pending-plugin/approve",
    ),
  ).toBe(true);
});

test("reapproval_modal_marks_new_capabilities_and_flashes_reapproved", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": {
        body: [
          installedPlugin({
            slug: "reapproval",
            name: "Reapproval",
            needs_reapproval: true,
            capabilities: { "net:http": ["discord.com", "new.example"] },
            granted_capabilities: { "net:http": ["discord.com"] },
            ungranted_capabilities: { "net:http": ["new.example"] },
          }),
        ],
      },
      "POST /api/v1/plugins/reapproval/approve": { body: installedPlugin({ slug: "reapproval" }) },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Reapproval");
  fireEvent.click(within(row).getByRole("button", { name: "Review & re-approve" }));

  const dialog = screen.getByRole("dialog", { name: "Re-approve Reapproval" });
  expect(within(dialog).getByText(/asks for 1 thing you haven't approved/)).toBeInTheDocument();
  expect(within(dialog).getByText("New")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Re-approve" }));
  expect(
    await screen.findByText(
      "Reapproval re-approved. Its newly requested capabilities are now granted.",
    ),
  ).toBeInTheDocument();
  expect(
    calls.some(
      (call) => call.method === "POST" && call.path === "/api/v1/plugins/reapproval/approve",
    ),
  ).toBe(true);
});

test("a_row_replaces_its_plugin_with_approval", async () => {
  const item = {
    slug: "plex",
    name: "Plex",
    version: "2.0.0",
    description: "Plex media server support.",
    author: "Mydia",
    package_url: "https://plugins.example.com/plex-2.0.0.wasm",
    integrity: "sha256:abc",
    source_url: "https://plugins.example.com/index.json",
    source_id: "00000000-0000-4000-8000-0000000000s1",
    source_name: "Example plugins",
    manifest: {
      slug: "plex",
      name: "Plex",
      version: "2.0.0",
      capabilities: { "net:http": ["plex.example.com"], "surfaces:page": [] },
      settings_schema: [],
      multi_instance: true,
    },
    state: "other_source",
    installed_version: "1.0.0",
    installed_from: "a sideloaded file",
  };
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": {
        body: [installedPlugin({ slug: "plex", name: "Plex", origin: "sideloaded" })],
      },
      "GET /api/v1/plugins/store": {
        body: {
          catalog: [item],
          status: "available",
          error: null,
          source_count: 1,
          failed_count: 0,
        },
      },
      "POST /api/v1/plugins/install": {
        body: { status: "active", slug: "plex", name: "Plex", version: "2.0.0" },
      },
    }),
  );
  renderApp("/admin/plugins");
  const row = within(await findRow("Plex"));
  fireEvent.click(
    await row.findByRole("button", { name: "Replace with v2.0.0 from Example plugins" }),
  );

  const approval = screen.getByRole("dialog", { name: "Replace Plex" });
  expect(
    within(approval).getByText(
      /This plugin comes from Example plugins \(plugins\.example\.com\), not the Mydia plugin index/,
    ),
  ).toBeInTheDocument();
  expect(
    within(approval).getByText(
      "This replaces Plex from a sideloaded file. Future updates will come from Example plugins (plugins.example.com).",
    ),
  ).toBeInTheDocument();
  expect(within(approval).getByText("plex.example.com")).toBeInTheDocument();
  fireEvent.click(within(approval).getByRole("button", { name: "Approve & replace" }));

  expect(await screen.findByText("Plex now runs v2.0.0.")).toBeInTheDocument();
  const post = calls.find(
    (call) => call.method === "POST" && call.path === "/api/v1/plugins/install",
  );
  expect(post?.body).toEqual({
    package_url: item.package_url,
    integrity: item.integrity,
    manifest: item.manifest,
    source_url: item.source_url,
    source_id: item.source_id,
    source_name: item.source_name,
  });
  await waitFor(() =>
    expect(screen.queryByRole("dialog", { name: "Replace Plex" })).not.toBeInTheDocument(),
  );
});

test("settings_modal_saves_fields_and_ceilings", async () => {
  const plugin = installedPlugin({
    capabilities: {
      "net:http": ["discord.com"],
      "events:subscribe": ["media_item.added", "download.completed"],
      "surfaces:write": ["playback:watched"],
      "surfaces:page": [],
    },
    granted_capabilities: {
      "net:http": ["discord.com"],
      "events:subscribe": ["media_item.added", "download.completed"],
      "surfaces:write": ["playback:watched"],
      "surfaces:page": [],
    },
    settings: {
      webhook_url: "https://discord.com/api/webhooks/1",
      token: "stored-secret",
      events: ["media_item.added"],
    },
    settings_schema: [
      {
        key: "webhook_url",
        label: "Webhook URL",
        type: "url",
        grants_host: true,
        hint: "Where to post.",
        allow_private: true,
      },
      { key: "token", label: "Token", type: "secret" },
      { key: "events", label: "Events", type: "events" },
    ],
    role_ceilings: { admin: "always" },
  });
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": { body: [plugin] },
      "PATCH /api/v1/plugins/discord/settings": { body: plugin },
      "PUT /api/v1/plugins/discord/ceilings": { body: plugin },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  fireEvent.click(within(row).getByRole("button", { name: "Settings" }));

  const dialog = screen.getByRole("dialog", { name: "Discord settings" });
  expect(within(dialog).getByLabelText("Webhook URL")).toHaveValue(
    "https://discord.com/api/webhooks/1",
  );
  expect(
    within(dialog).getByText(/Where to post\. This address may be on your local network/),
  ).toBeInTheDocument();
  expect(within(dialog).getByLabelText("Token")).toHaveValue("");
  const added = within(dialog).getByLabelText("Added to library");
  expect(added).toBeChecked();
  const completed = within(dialog).getByLabelText("Download completed");
  expect(completed).not.toBeChecked();

  fireEvent.change(within(dialog).getByLabelText("Webhook URL"), {
    target: { value: "https://discord.com/api/webhooks/2" },
  });
  fireEvent.click(completed);
  fireEvent.click(within(dialog).getByRole("button", { name: "Save settings" }));

  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  const patch = calls.find((call) => call.method === "PATCH");
  expect(patch?.body).toEqual({
    settings: {
      webhook_url: "https://discord.com/api/webhooks/2",
      events: ["media_item.added", "download.completed"],
    },
  });

  const rowAgain = await findRow("Discord");
  fireEvent.click(within(rowAgain).getByRole("button", { name: "Settings" }));
  const dialogAgain = screen.getByRole("dialog", { name: "Discord settings" });
  fireEvent.change(within(dialogAgain).getByLabelText("Admin"), { target: { value: "once" } });
  fireEvent.click(within(dialogAgain).getByRole("button", { name: "Save permissions" }));
  expect(await screen.findByText("Permissions saved.")).toBeInTheDocument();
  const put = calls.find((call) => call.method === "PUT");
  expect(put?.body).toEqual({
    ceilings: { admin: "once", user: "always", guest: "session", readonly: "none" },
  });
});

test("settings_modal_locks_fields_the_environment_declares", async () => {
  const plugin = installedPlugin({
    settings: { webhook_url: "https://hooks.example.com/1", channel: "news" },
    settings_schema: [
      { key: "webhook_url", label: "Webhook URL", type: "url" },
      { key: "channel", label: "Channel", type: "string" },
    ],
    env_keys: ["webhook_url"],
  });
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": { body: [plugin] },
      "PATCH /api/v1/plugins/discord/settings": { body: plugin },
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  fireEvent.click(within(row).getByRole("button", { name: "Settings" }));

  const dialog = within(screen.getByRole("dialog", { name: "Discord settings" }));
  expect(dialog.getByLabelText("Webhook URL")).toBeDisabled();
  expect(
    dialog.getByText("Set in the environment or config file. Change it there."),
  ).toBeInTheDocument();
  expect(dialog.getByLabelText("Channel")).toBeEnabled();
  fireEvent.change(dialog.getByLabelText("Channel"), { target: { value: "releases" } });
  fireEvent.click(dialog.getByRole("button", { name: "Save settings" }));

  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  expect(calls.find((call) => call.method === "PATCH")?.body).toEqual({
    settings: { channel: "releases" },
  });
});

async function openSettings(over: Record<string, unknown>) {
  const plugin = installedPlugin(over);
  const calls = stubApi(
    base({
      "GET /api/v1/plugins": { body: [plugin] },
      "PATCH /api/v1/plugins/discord/settings": { body: plugin },
    }),
  );
  renderApp("/admin/plugins");
  fireEvent.click(within(await findRow("Discord")).getByRole("button", { name: "Settings" }));
  const dialog = within(screen.getByRole("dialog", { name: "Discord settings" }));
  return {
    dialog,
    save: () => fireEvent.click(dialog.getByRole("button", { name: "Save settings" })),
    patches: () => calls.filter((call) => call.method === "PATCH"),
  };
}

test("required_events_report_what_is_missing", async () => {
  const { dialog, save, patches } = await openSettings({
    capabilities: { "events:subscribe": ["media_item.added"] },
    settings: { events: [] },
    settings_schema: [{ key: "events", label: "Events", type: "events", required: true }],
  });
  save();
  const group = dialog.getByRole("group", { name: /^Events/ });
  expect(group).toHaveAccessibleDescription("Fill this in to continue.");
  const box = within(group).getByRole("checkbox");
  expect(box).toHaveAttribute("aria-invalid", "true");
  expect(box).toHaveFocus();
  expect(patches()).toHaveLength(0);
});

test("required_fields_block_the_save", async () => {
  const { dialog, save, patches } = await openSettings({
    settings: {},
    settings_schema: [{ key: "url", label: "Address", type: "url", required: true }],
  });
  const field = dialog.getByRole("textbox", { name: /^Address/ });
  expect(field).toHaveAttribute("aria-required", "true");

  save();
  expect(await dialog.findByText("Fill this in to continue.")).toBeInTheDocument();
  expect(field).toHaveAccessibleDescription("Fill this in to continue.");
  expect(field).toHaveFocus();
  expect(patches()).toHaveLength(0);

  fireEvent.change(field, { target: { value: "https://hooks.example.com/1" } });
  expect(dialog.queryByText("Fill this in to continue.")).not.toBeInTheDocument();
  save();
  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  expect(patches()).toHaveLength(1);
});

test("hidden_required_field_does_not_block", async () => {
  const { save, patches } = await openSettings({
    settings: { provider: "OpenAI" },
    settings_schema: [
      { key: "provider", label: "Provider", type: "enum", options: ["Ollama", "OpenAI"] },
      {
        key: "url",
        label: "Address",
        type: "url",
        required: true,
        visible_when: { provider: ["", "Ollama"] },
      },
    ],
  });
  save();
  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  expect(patches()).toHaveLength(1);
});

test("blank_secret_does_not_block", async () => {
  const { save, patches } = await openSettings({
    settings: {},
    settings_schema: [
      { key: "token", label: "Token", type: "secret", required: true },
      { key: "channel", label: "Channel", type: "string" },
    ],
  });
  save();
  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  expect(patches()[0]?.body).toEqual({ settings: { channel: "" } });
});

test("environment_field_does_not_block", async () => {
  const { save, patches } = await openSettings({
    settings: {},
    env_keys: ["url"],
    settings_schema: [{ key: "url", label: "Address", type: "url", required: true }],
  });
  save();
  expect(await screen.findByText("Discord settings saved.")).toBeInTheDocument();
  expect(patches()).toHaveLength(1);
});

test("unset_choice_shows_choose", async () => {
  const { dialog } = await openSettings({
    settings: { format: "Slack" },
    settings_schema: [
      { key: "target", label: "Target", type: "enum", options: ["Discord", "Slack"] },
      { key: "format", label: "Format", type: "enum", options: ["Discord", "Slack"] },
    ],
  });
  const names = (label: string) =>
    within(dialog.getByRole("combobox", { name: label }))
      .getAllByRole("option")
      .map((option) => option.textContent);
  expect(dialog.getByRole("combobox", { name: "Target" })).toHaveDisplayValue("Choose…");
  expect(names("Target")).toEqual(["Choose…", "Discord", "Slack"]);
  expect(names("Format")).toEqual(["Discord", "Slack"]);
});

test("logs_modal_filters_activity_and_runs_test_event", async () => {
  const log = {
    id: "00000000-0000-4000-8000-0000000000l1",
    slug: "discord",
    invocation_id: "inv1",
    source: "guest",
    level: "info",
    message: "posted new title",
    metadata: {},
    test_run: false,
    instance_id: null,
    inserted_at: "2026-12-15T10:00:00Z",
  };
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/discord/logs": [
        { body: [log] },
        {
          body: [
            { ...log, level: "warn", message: "slow response", source: "host", test_run: true },
          ],
        },
        { body: [] },
      ],
      "POST /api/v1/plugins/discord/test": [
        { body: { message: "dispatched" } },
        {
          status: 404,
          body: { error: { code: "not_found", message: "plugin has no enabled instance to test" } },
        },
      ],
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  fireEvent.click(within(row).getByRole("button", { name: "Logs" }));

  const dialog = screen.getByRole("dialog", { name: "Discord logs" });
  expect(await within(dialog).findByText("posted new title")).toBeInTheDocument();
  expect(within(dialog).getByText("log")).toBeInTheDocument();
  expect(
    calls.some((call) => call.path.includes("/logs?") && call.path.includes("level=debug")),
  ).toBe(true);

  fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "warn" } });
  expect(await within(dialog).findByText("slow response")).toBeInTheDocument();
  expect(within(dialog).getByText("test")).toBeInTheDocument();
  expect(calls.some((call) => call.path.includes("level=warn"))).toBe(true);

  fireEvent.click(within(dialog).getByRole("tab", { name: "Test" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Run test" }));
  expect(
    await screen.findByText("Test media_item.added dispatched to discord."),
  ).toBeInTheDocument();
  const post = calls.find(
    (call) => call.method === "POST" && call.path === "/api/v1/plugins/discord/test",
  );
  expect(post?.body).toEqual({ event: "media_item.added" });

  fireEvent.click(within(dialog).getByRole("button", { name: "Run test" }));
  expect(await screen.findByText("discord has no enabled instance to test.")).toBeInTheDocument();
});

test("logs_modal_lists_network_requests_and_tails_both_logs", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const request = {
    id: "00000000-0000-4000-8000-0000000000n1",
    inserted_at: "2026-12-15T10:00:00Z",
    severity: "info",
    method: "POST",
    url: "https://api.example.com/v1/hooks?token=x",
    host: "api.example.com",
    status: 204,
    bytes: 2048,
    duration_ms: 41,
    outcome: "ok",
  };
  const refused = {
    ...request,
    id: "00000000-0000-4000-8000-0000000000n2",
    severity: "warning",
    url: "https://blocked.example.com/",
    status: null,
    bytes: 0,
    outcome: "host_not_allowed",
  };
  stubApi(
    base({
      "GET /api/v1/plugins": { body: [{ ...installedPlugin(), available_update: "2.0.0" }] },
      "GET /api/v1/plugins/discord/logs": { body: [] },
      "GET /api/v1/plugins/discord/requests": [{ body: [request] }, { body: [refused, request] }],
    }),
  );
  renderApp("/admin/plugins");
  const row = await findRow("Discord");
  expect(within(row).getByText("update available")).toBeInTheDocument();
  fireEvent.click(within(row).getByRole("button", { name: "Logs" }));
  const dialog = screen.getByRole("dialog", { name: "Discord logs" });
  await within(dialog).findByText(/No activity yet/);

  const events = FakeEventSource.last!;
  const line = {
    id: "00000000-0000-4000-8000-0000000000l9",
    slug: "discord",
    invocation_id: "inv9",
    source: "guest",
    level: "info",
    message: "live line",
    metadata: {},
    test_run: false,
    instance_id: null,
    inserted_at: "2026-12-15T10:00:01Z",
  };
  act(() => {
    events.emit("plugins.log_added", { log: { ...line, slug: "other", message: "not mine" } });
    events.emit("plugins.log_added", { log: line });
  });
  expect(await within(dialog).findByText("live line")).toBeInTheDocument();
  expect(within(dialog).queryByText("not mine")).toBeNull();

  fireEvent.click(within(dialog).getByRole("tab", { name: "Network" }));
  const cell = within(dialog).getByText("api.example.com/v1/hooks");
  expect(cell).toHaveAttribute("title", request.url);
  const requestRow = cell.closest("tr")!;
  for (const text of ["POST", "204", "2.0 KB", "41ms", "ok"]) {
    expect(within(requestRow).getByText(text)).toBeInTheDocument();
  }

  act(() =>
    events.emit("activity.created", {
      event: { type: "plugin.http_request", actor_id: "discord" },
    }),
  );
  const refusedRow = (await within(dialog).findByText("blocked.example.com/")).closest("tr")!;
  expect(refusedRow).toHaveClass("text-warning");
  expect(within(refusedRow).getByText("host_not_allowed")).toHaveClass("badge-error");
});

test("a_cancelled_source_check_leaves_nothing_behind", async () => {
  const check = heldReply();
  const calls = stubApi(base({ "POST /api/v1/plugins/sources/preview": check.reply }));
  renderApp("/admin/plugins");
  fireEvent.click(await screen.findByRole("button", { name: "Add source" }));
  let dialog = within(screen.getByRole("dialog", { name: "Add a plugin source" }));
  fireEvent.change(dialog.getByLabelText("Catalog URL"), {
    target: { value: "https://plugins.example.com/index.json" },
  });
  fireEvent.click(dialog.getByRole("button", { name: "Check source" }));
  await waitFor(() => expect(calls.some((call) => call.method === "POST")).toBe(true));
  fireEvent.click(dialog.getByRole("button", { name: "Cancel" }));
  fireEvent.click(screen.getByRole("button", { name: "Add source" }));
  check.send({
    url: "https://plugins.example.com/index.json",
    name: "Example plugins",
    public_key: "RWQ...",
    fingerprint: "DEF456FINGERPRINT",
    plugin_count: 3,
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
  dialog = within(screen.getByRole("dialog", { name: "Add a plugin source" }));
  expect(dialog.getByLabelText("Catalog URL")).toHaveValue("");
  expect(dialog.queryByRole("button", { name: "Trust and add" })).not.toBeInTheDocument();
});

test("sources_add_preview_trust_and_remove_and_sideload", async () => {
  let sources: Record<string, unknown>[] = [officialSource];
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/sources": () => ({ body: sources }),
      "POST /api/v1/plugins/sources/preview": {
        body: {
          url: "https://plugins.example.com/index.json",
          name: "Example plugins",
          public_key: "RWQ...",
          fingerprint: "DEF456FINGERPRINT",
          plugin_count: 3,
        },
      },
      "POST /api/v1/plugins/sources": () => {
        sources = [officialSource, thirdPartySource];
        return { body: thirdPartySource };
      },
      "DELETE /api/v1/plugins/sources/00000000-0000-4000-8000-0000000000s1": () => {
        sources = [officialSource];
        return { body: { message: "removed" } };
      },
      "POST /api/v1/plugins/sideload": {
        body: { status: "inactive", slug: "local", name: "Local", version: "0.1.0" },
      },
    }),
  );
  renderApp("/admin/plugins");

  const sourcesCard = await waitFor(() => {
    const el = document.getElementById("plugin-sources");
    if (!el) {
      throw new Error("no sources");
    }
    return el;
  });
  await within(sourcesCard).findByText("Mydia plugin index");
  fireEvent.click(within(sourcesCard).getByRole("button", { name: "Add source" }));
  const addDialog = screen.getByRole("dialog", { name: "Add a plugin source" });
  fireEvent.change(within(addDialog).getByLabelText("Catalog URL"), {
    target: { value: "https://plugins.example.com/index.json" },
  });
  fireEvent.click(within(addDialog).getByRole("button", { name: "Check source" }));
  expect(await within(addDialog).findByText("DEF456FINGERPRINT")).toBeInTheDocument();
  expect(
    within(addDialog).getByText(/Adding this source trusts whoever holds the signing key/),
  ).toBeInTheDocument();
  fireEvent.click(within(addDialog).getByRole("button", { name: "Trust and add" }));
  await waitFor(() =>
    expect(screen.queryByRole("dialog", { name: "Add a plugin source" })).not.toBeInTheDocument(),
  );
  const addCall = calls.find(
    (call) => call.method === "POST" && call.path === "/api/v1/plugins/sources",
  );
  expect(addCall?.body).toEqual({
    url: "https://plugins.example.com/index.json",
    name: "Example plugins",
    public_key: "RWQ...",
  });

  const thirdPartyRow = await screen.findByText("Example plugins");
  const rowElement = thirdPartyRow.closest("tr");
  expect(rowElement).not.toBeNull();
  fireEvent.click(within(rowElement as HTMLElement).getByRole("button", { name: "Remove" }));
  const confirm = screen.getByRole("dialog", { name: "Remove source?" });
  fireEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(calls.some((call) => call.method === "DELETE")).toBe(true));

  expect(calls.filter((call) => call.path === "/api/v1/plugins/store")).toHaveLength(3);

  fireEvent.click(screen.getByRole("button", { name: "Install from file" }));
  const sideload = screen.getByRole("dialog", { name: "Install from file" });
  fireEvent.click(within(sideload).getByRole("button", { name: "Install" }));
  expect(await within(sideload).findByText("The manifest is not valid JSON")).toBeInTheDocument();
  fireEvent.change(within(sideload).getByLabelText("Manifest JSON"), {
    target: { value: JSON.stringify({ slug: "local", name: "Local", version: "0.1.0" }) },
  });
  fireEvent.click(within(sideload).getByRole("button", { name: "Install" }));
  expect(await screen.findByText("Installed local.")).toBeInTheDocument();
  const sideloadCall = calls.find(
    (call) => call.method === "POST" && call.path === "/api/v1/plugins/sideload",
  );
  expect(sideloadCall?.body).toEqual({
    manifest: { slug: "local", name: "Local", version: "0.1.0" },
    approve: false,
  });
});
