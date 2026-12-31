import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const row = (over: Record<string, unknown>) => ({
  key: "x",
  label: "X",
  kind: "string",
  value: null,
  source: "default",
  editable: true,
  secret: false,
  ...over,
});

const GENERAL = {
  categories: [
    {
      name: "Server",
      rows: [
        row({
          key: "server.port",
          label: "Port",
          kind: "int",
          value: 4000,
          source: "environment_variable",
          editable: false,
        }),
        row({
          key: "server.host",
          label: "Host",
          kind: "string",
          value: "0.0.0.0",
          source: "default",
          editable: false,
        }),
        // Registered but not on Elixir's page.
        row({
          key: "server.secret_key_base",
          label: "Secret key base",
          secret: true,
          value: "••••••••",
          editable: false,
          source: "environment_variable",
        }),
      ],
    },
    {
      name: "Library",
      rows: [
        row({
          key: "library.auto_repair_enabled",
          label: "Auto-Repair Database Issues",
          kind: "bool",
          value: false,
          source: "database",
        }),
      ],
    },
    {
      name: "Language",
      rows: [
        row({
          key: "ui.default_locale",
          label: "Interface language",
          kind: "select",
          options: ["en", "es"],
          value: "en",
        }),
      ],
    },
  ],
  invalid: [],
};

const field = (name: string, value: string, over: Record<string, unknown> = {}) => ({
  name,
  value,
  source: "default",
  env_var: "",
  saved: false,
  ...over,
});

const PROXY = {
  configured: false,
  config_error: null,
  vpn_paused: null,
  vpn_offered: false,
  fields: [
    field("url", ""),
    field("bypass", ""),
    field("target", "url"),
    field("indexers", "true"),
    field("metadata", "true"),
    field("other", "true"),
  ],
};

const VPN = {
  enabled: false,
  status: null,
  torrent_leak: null,
  proxy_leak: null,
  warnings: [] as string[],
  fields: [
    field("enabled", "false"),
    field("provider", ""),
    field("type", ""),
    field("openvpn_user", ""),
    field("openvpn_password", ""),
    field("wireguard_private_key", ""),
    field("wireguard_addresses", ""),
    field("server_countries", ""),
    field("server_regions", ""),
    field("server_cities", ""),
    field("server_hostnames", ""),
    field("port_forwarding", "false"),
  ],
  providers: [
    {
      name: "airvpn",
      label: "AirVPN",
      types: ["openvpn", "wireguard"],
      port_forwarding: false,
      extra_env: { wireguard: ["MYDIA_VPN_WIREGUARD_PRESHARED_KEY"] },
    },
    {
      name: "privatevpn",
      label: "PrivateVPN",
      types: ["openvpn"],
      port_forwarding: true,
      extra_env: {},
    },
  ],
  missing: [] as string[],
  env_names: [] as string[],
};

/** `fields` with some values replaced. */
const withFields = <T extends { fields: ReturnType<typeof field>[] }>(
  view: T,
  over: Record<string, Record<string, unknown>>,
) => ({ ...view, fields: view.fields.map((f) => ({ ...f, ...over[f.name] })) });

/** The Tailscale section's data in a state, with what that state adds. */
const tailscale = (state: string, status: Record<string, unknown> = {}, source = "database") => ({
  enabled: state !== "off",
  enabled_source: source,
  status: {
    state,
    login_url: null,
    url: null,
    addresses: [],
    https: "disabled",
    error: null,
    ...status,
  },
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/vpn/settings": { body: VPN },
    "GET /api/v1/vpn/proxy": { body: PROXY },
    "GET /api/v1/remote-access/tailscale": { body: tailscale("off") },
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/settings/general": { body: GENERAL },
    "GET /api/v1/accounts/themes": { body: [] },
    "GET /api/v1/accounts/users": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const rowOf = (id: string) => document.getElementById(id) as HTMLElement;

test("env_setting_renders_read_only_with_env_badge", async () => {
  stubApi(base());
  renderApp("/admin/settings");
  await screen.findByRole("heading", { name: "Server" });
  const port = rowOf("setting-server-port");
  expect(within(port).getByText("ENV")).toBeInTheDocument();
  expect(within(port).getByText("4000")).toBeInTheDocument();
  expect(within(port).getByText("server.port")).toBeInTheDocument();
  expect(within(port).queryByRole("textbox")).not.toBeInTheDocument();
  const host = rowOf("setting-server-host");
  expect(within(host).getByText("0.0.0.0")).toBeInTheDocument();
  expect(within(host).getByText("Default")).toBeInTheDocument();
  expect(within(host).queryByRole("textbox")).not.toBeInTheDocument();
  // Neither can be saved, so each row says where to change it.
  expect(within(port).getByText(/PORT environment variable/)).toBeInTheDocument();
  expect(within(host).getByText(/LISTEN_ADDRESS environment variable/)).toBeInTheDocument();
  // Only the settings Elixir's page lists are shown.
  expect(screen.queryByText("Secret key base")).not.toBeInTheDocument();
  expect(screen.getByText("Environment (read-only)")).toBeInTheDocument();
});

test("settings_page_is_a_system_hub_page", async () => {
  stubApi(base());
  renderApp("/admin/settings");
  expect(await screen.findByRole("heading", { level: 1, name: "System" })).toBeInTheDocument();
  expect(document.title).toBe("Configuration - Settings · Mydia");
  expect(screen.getByText("Runtime server settings")).toBeInTheDocument();
});

test("toggle_saves_and_shows_flash", async () => {
  let enabled = false;
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": () => ({
        body: {
          ...GENERAL,
          categories: GENERAL.categories.map((c) =>
            c.name === "Library"
              ? {
                  ...c,
                  rows: [
                    row({
                      key: "library.auto_repair_enabled",
                      label: "Auto-Repair Database Issues",
                      kind: "bool",
                      value: enabled,
                      source: "database",
                    }),
                  ],
                }
              : c,
          ),
        },
      }),
      "PUT /api/v1/settings/general/library.auto_repair_enabled": () => {
        enabled = true;
        return {
          body: row({
            key: "library.auto_repair_enabled",
            kind: "bool",
            value: true,
            source: "database",
          }),
        };
      },
    }),
  );
  renderApp("/admin/settings");
  const box = await waitFor(
    () =>
      rowOf("setting-library-auto_repair_enabled").querySelector(
        "input[type=checkbox]",
      ) as HTMLInputElement,
  );
  expect(box).not.toBeChecked();
  fireEvent.click(box);
  expect(await screen.findByText("Setting updated successfully")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({ value: "true" });
  await waitFor(() =>
    expect(
      rowOf("setting-library-auto_repair_enabled").querySelector("input[type=checkbox]"),
    ).toBeChecked(),
  );
});

test("env_controlled_refusal_shows_error", async () => {
  stubApi(
    base({
      "PUT /api/v1/settings/general/library.auto_repair_enabled": {
        status: 422,
        body: { error: { code: "invalid", message: "x" } },
      },
    }),
  );
  renderApp("/admin/settings");
  fireEvent.click(
    await waitFor(
      () =>
        rowOf("setting-library-auto_repair_enabled").querySelector(
          "input[type=checkbox]",
        ) as HTMLInputElement,
    ),
  );
  expect(await screen.findByText("Invalid setting value")).toBeInTheDocument();
});

test("language_select_saves_default_locale_and_invalid_rows_can_be_removed", async () => {
  let removed = false;
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": () => ({
        body: {
          ...GENERAL,
          invalid: removed
            ? []
            : [
                {
                  id: "00000000-0000-4000-8000-0000000000bb",
                  key: "foo.bar",
                  reason: "foo.bar: unknown key",
                },
              ],
        },
      }),
      "PUT /api/v1/settings/general/ui.default_locale": {
        body: row({ key: "ui.default_locale", value: "es" }),
      },
      "DELETE /api/v1/settings/invalid/00000000-0000-4000-8000-0000000000bb": () => {
        removed = true;
        return { status: 204 };
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByText("Some saved settings are not being applied")).toBeInTheDocument();
  fireEvent.change(
    await waitFor(() => document.getElementById("language-ui-language") as HTMLElement),
    { target: { value: "es" } },
  );
  await screen.findByText("Setting updated successfully");
  expect(calls.find((c) => c.path.endsWith("ui.default_locale"))?.body).toEqual({ value: "es" });
  fireEvent.click(screen.getByRole("button", { name: "Remove" }));
  await waitFor(() =>
    expect(screen.queryByText("Some saved settings are not being applied")).not.toBeInTheDocument(),
  );
});

test("renders_proxy_vpn_smart_space_and_language_sections", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [
            ...GENERAL.categories,
            {
              name: "Media",
              rows: [row({ key: "media.movies_path", label: "Movies Path", value: "/movies" })],
            },
            {
              name: "Smart Space",
              rows: [
                row({
                  key: "smart_space.enabled",
                  label: "Clean up watched TV",
                  kind: "bool",
                  value: true,
                }),
                row({
                  key: "smart_space.unit",
                  label: "What to clean up",
                  kind: "select",
                  options: ["season", "episode"],
                  value: "season",
                }),
                row({
                  key: "smart_space.grace_days",
                  label: "Grace period (days)",
                  kind: "int",
                  value: 7,
                }),
                row({
                  key: "smart_space.watched_by",
                  label: "Who has to have watched it",
                  kind: "select",
                  options: ["all_started", "any", "selected"],
                  value: "all_started",
                }),
                row({
                  key: "smart_space.selected_users",
                  label: "Selected people",
                  kind: "list",
                  value: [],
                }),
              ],
            },
          ],
          invalid: [],
        },
      },
      "GET /api/v1/accounts/users": { body: [{ ...user(), username: "alice" }] },
      "PUT /api/v1/settings/general/smart_space.grace_days": {
        body: row({ key: "smart_space.grace_days", value: 3 }),
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByRole("heading", { name: "Outbound proxy" })).toBeInTheDocument();
  expect(rowOf("proxy-url-value").textContent).toBe("Not configured: requests go direct");
  expect(screen.getByRole("heading", { name: "Built-in VPN" })).toBeInTheDocument();
  expect(rowOf("vpn-state-value").textContent).toBe("Not configured");
  expect(screen.getByRole("heading", { name: "Language" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "Smart Space" })).toBeInTheDocument();

  await screen.findByRole("heading", { name: "Smart Space" });
  fireEvent.change(document.getElementById("smart-space-grace-days") as HTMLElement, {
    target: { value: "3" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.getByText("Setting updated successfully")).toBeInTheDocument());
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({ value: "3" });
});

test("language_section_renders_the_elixir_rows", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [
            {
              name: "Language",
              rows: [
                row({
                  key: "ui.default_locale",
                  label: "Interface language",
                  kind: "select",
                  options: ["es", "en"],
                  value: "en",
                }),
                row({
                  key: "metadata.language",
                  label: "Metadata language",
                  kind: "string",
                  value: "en-US",
                  source: "database",
                }),
              ],
            },
            {
              name: "Downloads",
              rows: [
                row({
                  key: "downloads.audio_language",
                  label: "Download audio",
                  value: "original",
                }),
                row({
                  key: "downloads.subtitle_language",
                  label: "Subtitle languages",
                  kind: "list",
                  value: ["en"],
                }),
              ],
            },
            {
              name: "Streaming",
              rows: [
                row({
                  key: "streaming.audio_language",
                  label: "Playback audio",
                  kind: "list",
                  value: ["ja", "en"],
                }),
              ],
            },
          ],
          invalid: [],
        },
      },
      "PUT /api/v1/settings/general/metadata.language": {
        body: row({
          key: "metadata.language",
          label: "Metadata language",
          value: "de-DE",
          source: "database",
        }),
      },
      "PUT /api/v1/settings/general/downloads.subtitle_language": {
        body: row({ key: "downloads.subtitle_language" }),
      },
      "PUT /api/v1/settings/general/streaming.audio_language": {
        body: row({ key: "streaming.audio_language" }),
      },
    }),
  );
  renderApp("/admin/settings");
  const lang = await screen.findByRole("heading", { name: "Language" });
  expect(lang).toBeInTheDocument();
  const section = document.getElementById("language-settings") as HTMLElement;
  expect(document.getElementById("language-ui-language")).toHaveValue("en");
  expect(within(section).getAllByRole("option", { name: "Español" })).toHaveLength(1);
  const input = document.getElementById("language-metadata-language") as HTMLElement;
  fireEvent.change(input, { target: { value: "de-DE" } });
  fireEvent.blur(input);
  await waitFor(() => expect(screen.getByText("Setting updated successfully")).toBeInTheDocument());

  // The last acquisition chip cannot be cleared; adding one writes the whole list.
  expect(within(section).getByRole("checkbox", { name: "English" })).toBeDisabled();
  fireEvent.click(within(section).getByRole("checkbox", { name: "Spanish" }));
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("downloads.subtitle_language"))?.body).toEqual({
      value: "en,es",
    }),
  );

  // Playback audio keeps Preferred then Fallback.
  fireEvent.change(document.getElementById("language-playback-fallback") as HTMLElement, {
    target: { value: "fr" },
  });
  await waitFor(() =>
    expect(calls.find((c) => c.path.endsWith("streaming.audio_language"))?.body).toEqual({
      value: "ja,fr",
    }),
  );
});

test("tools_section_renders_auto_provision_and_path_overrides", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [
            ...GENERAL.categories,
            {
              name: "Tools",
              rows: [
                row({
                  key: "tools.auto_provision",
                  label: "Download media tools automatically",
                  kind: "bool",
                  value: true,
                  source: "database",
                }),
                row({
                  key: "tools.ffmpeg_path",
                  label: "FFmpeg path",
                  value: "/usr/bin/ffmpeg",
                  source: "database",
                }),
                row({
                  key: "tools.ffprobe_path",
                  label: "FFprobe path",
                  value: null,
                  source: "default",
                }),
                row({
                  key: "tools.fpcalc_path",
                  label: "Fpcalc path",
                  value: "/usr/bin/fpcalc",
                  source: "database",
                }),
              ],
            },
          ],
        },
      },
      "PUT /api/v1/settings/general/tools.auto_provision": {
        body: row({
          key: "tools.auto_provision",
          label: "Download media tools automatically",
          kind: "bool",
          value: false,
          source: "database",
        }),
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByRole("heading", { name: "Tools" })).toBeInTheDocument();
  const section = document.getElementById("settings-tools") as HTMLElement;
  const ffmpeg = rowOf("setting-tools-ffmpeg_path");
  expect(ffmpeg).toHaveTextContent("FFmpeg path");
  expect(ffmpeg).toHaveTextContent("tools.ffmpeg_path");
  expect(ffmpeg).toHaveTextContent("Full path to an ffmpeg executable");
  expect((ffmpeg.querySelector("input") as HTMLInputElement).value).toBe("/usr/bin/ffmpeg");
  expect(
    (rowOf("setting-tools-fpcalc_path").querySelector("input") as HTMLInputElement).value,
  ).toBe("/usr/bin/fpcalc");
  const ffprobe = rowOf("setting-tools-ffprobe_path");
  expect(ffprobe).toHaveTextContent("FFprobe path");
  expect((ffprobe.querySelector("input") as HTMLInputElement).value).toBe("");
  expect(within(section).getByText("Download media tools automatically")).toBeInTheDocument();
  expect(within(section).getByText(/Download missing ffmpeg/)).toBeInTheDocument();

  const box = rowOf("setting-tools-auto_provision").querySelector(
    "input[type=checkbox]",
  ) as HTMLInputElement;
  expect(box).toBeChecked();
  fireEvent.click(box);
  expect(await screen.findByText("Setting updated successfully")).toBeInTheDocument();
  const put = calls.find((c) => c.method === "PUT");
  expect(put?.path).toBe("/api/v1/settings/general/tools.auto_provision");
  expect(put?.body).toEqual({ value: "false" });
});

test("themes_section_imports_renames_and_deletes", async () => {
  let imported = false;
  const theme = (over: Record<string, unknown> = {}) => ({
    id: "00000000-0000-4000-8000-0000000000a1",
    slug: "dracula",
    label: "Dracula",
    scheme: "dark",
    variables: {},
    base: "100%",
    selections: 0,
    inserted_at: "2026-12-15T00:00:00Z",
    updated_at: "2026-12-15T00:00:00Z",
    ...over,
  });
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/themes": () => ({
        body: imported
          ? [
              theme(),
              theme({ id: "00000000-0000-4000-8000-0000000000a2", slug: "nord", label: "Nord" }),
            ]
          : [theme()],
      }),
      "POST /api/v1/accounts/themes/preview": {
        body: {
          theme: {
            slug: "nord",
            label: "Nord",
            scheme: "dark",
            variables: { "--color-primary": "#88c0d0" },
            base: "#2e3440",
            ignored: ["--shadow", "--glow"],
          },
          errors: [],
        },
      },
      "POST /api/v1/accounts/themes": (call: Call) => {
        if (!(call.body as { replace: boolean }).replace) {
          return { status: 409, body: { error: { code: "conflict", message: "taken" } } };
        }
        imported = true;
        return {
          status: 201,
          body: theme({ id: "00000000-0000-4000-8000-0000000000a2", slug: "nord", label: "Nord" }),
        };
      },
      "PATCH /api/v1/accounts/themes/00000000-0000-4000-8000-0000000000a1": {
        body: theme({ label: "Dracula Updated" }),
      },
      "DELETE /api/v1/accounts/themes/00000000-0000-4000-8000-0000000000a1": { status: 204 },
    }),
  );
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/admin/settings");
  const section =
    (document.getElementById("custom-themes") as HTMLElement | null) ??
    (await waitFor(() => {
      const el = document.getElementById("custom-themes");
      if (!el) {
        throw new Error("no themes section");
      }
      return el;
    }));
  expect(await within(section).findByText("Dracula")).toBeInTheDocument();
  expect(within(section).getByRole("link", { name: "Export as CSS" })).toHaveAttribute(
    "href",
    "/admin/themes/dracula/export.css",
  );
  expect(within(section).getByRole("heading", { name: /Themes\s*1/ })).toBeInTheDocument();

  fireEvent.click(within(section).getByRole("button", { name: "Import theme" }));
  const importDialog = await screen.findByRole("dialog", { name: "Import theme" });
  const css = '@plugin "daisyui/theme" { name: "nord"; }';
  fireEvent.change(within(importDialog).getByLabelText("Or upload a .css file"), {
    target: { files: [new File([css], "nord.css", { type: "text/css" })] },
  });
  await waitFor(() => expect(within(importDialog).getByLabelText("Theme CSS")).toHaveValue(css));
  // The unsaved theme is drawn in its own colours.
  const preview = await waitFor(() => {
    const el = document.getElementById("import-theme-preview");
    if (!el) {
      throw new Error("no preview");
    }
    return el;
  });
  expect(within(preview).getByRole("heading", { name: "Nord" })).toBeInTheDocument();
  expect(within(preview).getByText("custom-nord")).toBeInTheDocument();
  expect(preview.style.getPropertyValue("--color-primary")).toBe("#88c0d0");
  expect(
    within(importDialog).getByText(
      "Only daisyUI theme variables are imported. These were ignored: --shadow, --glow",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(importDialog).getByRole("button", { name: "Import" }));
  expect(
    await within(importDialog).findByText(
      "A theme called Nord already exists. Replace it with this one?",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(importDialog).getByRole("button", { name: "Replace" }));
  expect(await screen.findByText("Imported Nord")).toBeInTheDocument();
  expect(
    calls
      .filter((c) => c.path === "/api/v1/accounts/themes" && c.method === "POST")
      .map((c) => c.body),
  ).toEqual([
    { css, replace: false },
    { css, replace: true },
  ]);

  fireEvent.click(within(section).getAllByRole("button", { name: "Rename" })[0]);
  fireEvent.change(within(section).getByLabelText("Name"), {
    target: { value: "Dracula Updated" },
  });
  fireEvent.click(within(section).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Renamed to Dracula Updated")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ label: "Dracula Updated" });

  fireEvent.click(within(section).getAllByRole("button", { name: "Delete" })[0]);
  expect(await screen.findByText("Deleted Dracula")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(true);
});

test("theme_import_lists_the_problems_and_refuses_other_files", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/accounts/themes/preview": {
        body: { theme: null, errors: ["Missing required colors: --color-primary", "Bad value"] },
      },
    }),
  );
  renderApp("/admin/settings");
  fireEvent.click(await screen.findByRole("button", { name: "Import theme" }));
  const dialog = await screen.findByRole("dialog", { name: "Import theme" });
  const save = within(dialog).getByRole("button", { name: "Import" });
  fireEvent.click(save);
  expect(
    await within(dialog).findByText("Paste a theme's CSS or choose a .css file."),
  ).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Theme CSS"), { target: { value: "name: x" } });
  expect(await within(dialog).findByText("Bad value")).toBeInTheDocument();
  expect(within(dialog).getAllByRole("listitem")).toHaveLength(2);
  fireEvent.click(save);
  expect(await within(dialog).findByText("Bad value")).toBeInTheDocument();
  expect(calls.some((c) => c.path === "/api/v1/accounts/themes" && c.method === "POST")).toBe(
    false,
  );
  fireEvent.change(within(dialog).getByLabelText("Or upload a .css file"), {
    target: { files: [new File(["x"], "theme.txt")] },
  });
  expect(
    await within(dialog).findByText("theme.txt: Only .css files can be imported."),
  ).toBeInTheDocument();
});

test("crash_reporting_shows_its_figures_while_it_is_on", async () => {
  const general = {
    categories: [
      {
        name: "Crash Reporting",
        rows: [
          row({
            key: "crash_reporting.enabled",
            label: "Crash reporting",
            kind: "bool",
            value: true,
          }),
        ],
      },
    ],
    invalid: [],
  };
  const figures = (queued: number) => ({
    body: {
      enabled: true,
      queued_reports: queued,
      tracked_errors: 4,
      metadata_relay_url: "https://relay.example",
    },
  });
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": { body: general },
      "GET /api/v1/system/crash-reports": [figures(2), figures(0)],
      "DELETE /api/v1/system/crash-reports": { status: 204 },
    }),
  );
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/admin/settings");
  const link = await screen.findByRole("link", { name: /4 errors/ });
  expect(link).toHaveAttribute("href", "/admin/errors");
  fireEvent.click(screen.getByRole("button", { name: "Clear" }));
  expect(await screen.findByText("Crash report queue cleared")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(true);
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Clear" })).not.toBeInTheDocument(),
  );
});

test("the_proxy_row_tests_the_proxy_and_shows_why_it_is_paused", async () => {
  const proxy = withFields(
    { ...PROXY, configured: true, vpn_offered: true, vpn_paused: "the VPN tunnel is connecting" },
    {
      url: { value: "http://user:****@proxy.example:8080", source: "standard_env" },
      metadata: { value: "false" },
    },
  );
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": { body: GENERAL },
      "GET /api/v1/vpn/proxy": { body: proxy },
      "POST /api/v1/vpn/proxy/test": { body: { status: 200, ms: 42, error: null } },
      "PUT /api/v1/vpn/proxy": (call: Call) =>
        (call.body as { values: Record<string, string> }).values.url?.startsWith("ftp")
          ? {
              body: {
                saved: false,
                confirm_off: false,
                errors: { url: "must be an http:// or https:// proxy URL with a host" },
              },
            }
          : { body: { saved: true, confirm_off: false, errors: {} } },
    }),
  );
  renderApp("/admin/settings");
  await screen.findByRole("heading", { name: "Outbound proxy" });
  expect(rowOf("proxy-url-value").textContent).toBe("http://user:****@proxy.example:8080");
  expect(rowOf("proxy-source").textContent).toBe("HTTP_PROXY env");
  expect(rowOf("proxy-categories-value").textContent).toBe("Used for: Indexers, Other");
  expect(rowOf("proxy-vpn-paused").textContent).toContain(
    "paused until it reconnects: the VPN tunnel is connecting.",
  );

  fireEvent.click(screen.getByRole("button", { name: "Test proxy" }));
  expect(
    await screen.findByText("The metadata relay answered HTTP 200 through the proxy in 42 ms"),
  ).toHaveClass("text-success");

  fireEvent.click(within(rowOf("proxy-row")).getByRole("button", { name: "Edit" }));
  const url = screen.getByLabelText("Proxy URL");
  fireEvent.change(url, { target: { value: "ftp://proxy" } });
  fireEvent.click(rowOf("proxy-save"));
  expect(
    await screen.findByText("must be an http:// or https:// proxy URL with a host"),
  ).toBeInTheDocument();
  fireEvent.change(url, { target: { value: "http://user:****@proxy.example:9090" } });
  fireEvent.click(rowOf("proxy-save"));
  expect(await screen.findByText("Proxy settings saved")).toBeInTheDocument();
  // The answer was about the previous proxy.
  expect(document.getElementById("proxy-test-result")).toBeNull();
  const saved = calls.filter((c) => c.method === "PUT").at(-1)?.body;
  expect(saved).toEqual({
    values: {
      url: "http://user:****@proxy.example:9090",
      bypass: "",
      target: "url",
      indexers: "true",
      metadata: "false",
      other: "true",
    },
  });
});

test("the_vpn_row_shows_the_live_status_and_its_leak_checks", async () => {
  stubApi(
    base({
      "GET /api/v1/settings/general": { body: GENERAL },
      "GET /api/v1/vpn/settings": {
        body: {
          ...VPN,
          enabled: true,
          status: {
            state: "connected",
            provider: "PrivateVPN",
            public_ip: "203.0.113.9",
            detail: null,
          },
          torrent_leak: { state: "verified", detail: null },
          proxy_leak: { state: "failed", detail: "The proxy leaks." },
          warnings: ["MYDIA_VPN_HTTPPROXY is set by Mydia itself."],
        },
      },
    }),
  );
  renderApp("/admin/settings");
  await screen.findByRole("heading", { name: "Built-in VPN" });
  expect(rowOf("vpn-state-value").textContent).toBe(
    "Connected: via PrivateVPN, public IP 203.0.113.9",
  );
  expect(rowOf("vpn-leak-torrent").textContent).toBe("Torrent traffic: verified");
  expect(rowOf("vpn-leak-proxy").textContent).toBe("Proxy: failed. The proxy leaks.");
  expect(rowOf("vpn-warnings").textContent).toContain("MYDIA_VPN_HTTPPROXY");
});

test("the_vpn_form_follows_the_provider_keeps_secrets_and_confirms_turning_off", async () => {
  const vpn = withFields(
    { ...VPN, enabled: true, env_names: ["MYDIA_VPN_TZ"] },
    {
      enabled: { value: "true" },
      provider: { value: "airvpn", source: "database" },
      type: { value: "wireguard", source: "database" },
      wireguard_private_key: { saved: true, source: "database" },
      wireguard_addresses: { value: "10.0.0.2/32" },
    },
  );
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": { body: GENERAL },
      "GET /api/v1/vpn/settings": { body: vpn },
      "PUT /api/v1/vpn/settings": (call: Call) => {
        const { values, confirm_off } = call.body as {
          values: Record<string, string>;
          confirm_off: boolean;
        };
        const asks = values.enabled === "false" && !confirm_off;
        return { body: { saved: !asks, confirm_off: asks, errors: {} } };
      },
    }),
  );
  renderApp("/admin/settings");
  await screen.findByRole("heading", { name: "Built-in VPN" });
  fireEvent.click(within(rowOf("vpn-settings-row")).getByRole("button", { name: "Edit" }));
  expect(rowOf("vpn-extra-env").textContent).toContain("MYDIA_VPN_WIREGUARD_PRESHARED_KEY");
  expect(rowOf("vpn-env-names").textContent).toBe("MYDIA_VPN_TZ");
  // The saved key is not shown; Replace opens an empty field.
  expect(document.getElementById("vpn-field-wireguard_private_key")).toBeNull();
  fireEvent.click(rowOf("vpn-secret-replace-wireguard_private_key"));
  expect(screen.getByLabelText("WireGuard private key")).toHaveValue("");

  // A provider with OpenVPN only asks for its sign-in, and offers port forwarding.
  fireEvent.change(screen.getByLabelText("Provider"), { target: { value: "privatevpn" } });
  expect(screen.getByLabelText("OpenVPN username")).toBeInTheDocument();
  expect(screen.getByLabelText("Ask the provider for a forwarded port")).toBeInTheDocument();
  expect(document.getElementById("vpn-type")).toBeNull();

  fireEvent.click(screen.getByLabelText("Run the built-in VPN"));
  fireEvent.click(rowOf("vpn-settings-save"));
  fireEvent.click(await screen.findByRole("button", { name: "Turn VPN off and save" }));
  expect(await screen.findByText("VPN settings saved. Applying them now.")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "PUT").at(-1)?.body).toMatchObject({
    confirm_off: true,
    values: { enabled: "false", provider: "privatevpn", type: "openvpn", port_forwarding: "false" },
  });
});

test("the_vpn_form_says_what_the_container_still_needs", async () => {
  stubApi(
    base({
      "GET /api/v1/settings/general": { body: GENERAL },
      "GET /api/v1/vpn/settings": { body: { ...VPN, missing: ["net_admin", "tun"] } },
    }),
  );
  renderApp("/admin/settings");
  await screen.findByRole("heading", { name: "Built-in VPN" });
  fireEvent.click(within(rowOf("vpn-settings-row")).getByRole("button", { name: "Edit" }));
  expect(rowOf("vpn-setup-card").textContent).toContain("Missing: TUN device");
  expect(screen.getByLabelText("Run the built-in VPN")).toBeDisabled();
});

test("player_off_hides_the_playback_settings", async () => {
  const rows = [
    row({ key: "streaming.audio_language", label: "Audio", value: "en" }),
    row({ key: "streaming.subtitle_language", label: "Subtitles", value: "" }),
    row({ key: "streaming.max_transcode_height", label: "Max height", kind: "int" }),
  ];
  const page = (player_enabled: boolean) => {
    stubApi({
      "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
      "GET /api/v1/accounts/me": { body: user("admin") },
      "GET /api/v1/shell/flags": { body: { player_enabled, import_lists_enabled: true } },
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [...GENERAL.categories, { name: "Streaming", rows }],
        },
      },
    });
    renderApp("/admin/settings");
  };
  page(true);
  await waitFor(() => expect(document.getElementById("settings-streaming")).not.toBeNull());
  expect(document.getElementById("language-row-playback-audio")).not.toBeNull();
  cleanup();

  page(false);
  await waitFor(() => expect(document.getElementById("settings-server")).not.toBeNull());
  await waitFor(() => expect(document.getElementById("settings-streaming")).toBeNull());
  expect(document.getElementById("language-row-playback-audio")).toBeNull();
  expect(document.getElementById("language-row-subtitle-playback")).toBeNull();
});

test("the_tailscale_switch_connects_and_offers_the_login_page", async () => {
  let view = tailscale("off", {}, "default");
  const calls = stubApi(
    base({
      "GET /api/v1/remote-access/tailscale": () => ({ body: view }),
      "PUT /api/v1/remote-access/tailscale": () => {
        view = tailscale("needs_login", { login_url: "https://login.tailscale.test/a/1" });
        return { body: view };
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByRole("heading", { name: "Tailscale" })).toBeInTheDocument();
  expect(rowOf("tailscale-state").textContent).toBe("Off");
  fireEvent.click(screen.getByRole("checkbox", { name: "Connect Tailscale" }));
  const login = await screen.findByRole("link", { name: "Approve this server in Tailscale" });
  expect(login).toHaveAttribute("href", "https://login.tailscale.test/a/1");
  expect(screen.getByText("Waiting for your approval")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({ enabled: true });
});

test("a_tailscale_status_newer_than_the_save_is_kept", async () => {
  let view = tailscale("off", {}, "default");
  stubApi(
    base({
      "GET /api/v1/remote-access/tailscale": () => ({ body: view }),
      "PUT /api/v1/remote-access/tailscale": () => {
        view = tailscale("needs_login", { login_url: "https://login.tailscale.test/a/1" });
        return { body: tailscale("connecting") };
      },
    }),
  );
  renderApp("/admin/settings");
  fireEvent.click(await screen.findByRole("checkbox", { name: "Connect Tailscale" }));
  expect(
    await screen.findByRole("link", { name: "Approve this server in Tailscale" }),
  ).toBeInTheDocument();
});

test("a_failed_tailscale_status_shows_an_error_with_retry", async () => {
  let failing = true;
  stubApi(
    base({
      "GET /api/v1/remote-access/tailscale": () =>
        failing
          ? { status: 500, body: { error: { code: "internal", message: "Internal server error" } } }
          : { body: tailscale("off") },
    }),
  );
  renderApp("/admin/settings");
  const retry = await screen.findByRole("button", { name: "Retry" });
  expect(screen.getByRole("heading", { name: "Tailscale" })).toBeInTheDocument();
  failing = false;
  fireEvent.click(retry);
  expect(await screen.findByRole("checkbox", { name: "Connect Tailscale" })).toBeInTheDocument();
});

test("the_tailscale_row_links_to_the_address_and_explains_https", async () => {
  const url = "http://mydia.tail1234.ts.net";
  let view = tailscale("online", { url, addresses: ["100.64.0.7"] });
  stubApi(base({ "GET /api/v1/remote-access/tailscale": () => ({ body: view }) }));
  renderApp("/admin/settings");
  expect(await screen.findByRole("link", { name: url })).toHaveAttribute("href", url);
  expect(rowOf("tailscale-https").textContent).toContain("Turn on HTTPS Certificates");
  expect(rowOf("tailscale-players").textContent).toContain("Paired players do not need this");
  cleanup();

  view = tailscale("online", { url, https: "failed", error: "rate limited" });
  renderApp("/admin/settings");
  await screen.findByRole("link", { name: url });
  expect(rowOf("tailscale-https").textContent).toContain("rate limited");
  cleanup();

  view = tailscale(
    "online",
    { url: url.replace("http", "https"), https: "ready" },
    "environment_variable",
  );
  renderApp("/admin/settings");
  await screen.findByRole("link", { name: "https://mydia.tail1234.ts.net" });
  expect(document.getElementById("tailscale-https")).toBeNull();
  // The variable decides, so there is no switch.
  expect(screen.queryByRole("checkbox", { name: "Connect Tailscale" })).not.toBeInTheDocument();
  expect(within(rowOf("tailscale-row")).getByText("ENV")).toBeInTheDocument();
});
