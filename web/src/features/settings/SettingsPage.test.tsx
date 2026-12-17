import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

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
        row({ key: "server.port", label: "Port", kind: "int", value: 4000, source: "environment_variable", editable: false }),
        row({ key: "server.host", label: "Host", kind: "string", value: null, source: "default", editable: false }),
        row({ key: "server.secret_key_base", label: "Secret key base", secret: true, value: "••••••••", editable: false, source: "environment_variable" }),
      ],
    },
    {
      name: "Downloads",
      rows: [row({ key: "downloads.enabled", label: "Enabled downloads", kind: "bool", value: false, source: "database" })],
    },
    {
      name: "Language",
      rows: [
        row({ key: "ui.default_locale", label: "Interface language", kind: "select", options: ["en", "es"], value: "en" }),
      ],
    },
  ],
  invalid: [],
};

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user() },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/settings/general": { body: GENERAL },
    "GET /api/v1/accounts/themes": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("env_setting_renders_read_only_with_env_badge", async () => {
  stubApi(base());
  renderApp("/admin/settings");
  const port = (await screen.findByText("Port")).closest("[data-setting]") as HTMLElement;
  expect(within(port).getByText("ENV")).toBeInTheDocument();
  expect(within(port).getByText("4000")).toBeInTheDocument();
  expect(within(port).queryByRole("textbox")).not.toBeInTheDocument();
  const host = screen.getByText("Host").closest("[data-setting]") as HTMLElement;
  expect(within(host).getByText("Not set")).toBeInTheDocument();
  expect(within(host).getByText("Default")).toBeInTheDocument();
  const secret = screen.getByText("Secret key base").closest("[data-setting]") as HTMLElement;
  expect(within(secret).getByText(/••••••••/)).toBeInTheDocument();
  expect(screen.getByText("Environment (read-only)")).toBeInTheDocument();
});

test("toggle_saves_and_shows_flash", async () => {
  let enabled = false;
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": () => ({
        body: {
          ...GENERAL,
          categories: GENERAL.categories.map((c) =>
            c.name === "Downloads"
              ? { ...c, rows: [row({ key: "downloads.enabled", label: "Enabled downloads", kind: "bool", value: enabled, source: "database" })] }
              : c,
          ),
        },
      }),
      "PUT /api/v1/settings/general/downloads.enabled": () => {
        enabled = true;
        return { body: row({ key: "downloads.enabled", kind: "bool", value: true, source: "database" }) };
      },
    }),
  );
  renderApp("/admin/settings");
  const box = await screen.findByRole("checkbox", { name: "Enabled downloads" });
  expect(box).not.toBeChecked();
  fireEvent.click(box);
  expect(await screen.findByText("Setting updated successfully")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({ value: "true" });
  await waitFor(() => expect(screen.getByRole("checkbox", { name: "Enabled downloads" })).toBeChecked());
});

test("env_controlled_refusal_shows_error", async () => {
  stubApi(
    base({
      "PUT /api/v1/settings/general/downloads.enabled": {
        status: 422,
        body: { error: { code: "invalid", message: "x" } },
      },
    }),
  );
  renderApp("/admin/settings");
  fireEvent.click(await screen.findByRole("checkbox", { name: "Enabled downloads" }));
  expect(await screen.findByText("Invalid setting value")).toBeInTheDocument();
});

test("language_select_saves_default_locale_and_invalid_rows_can_be_removed", async () => {
  let removed = false;
  const calls = stubApi(
    base({
      "GET /api/v1/settings/general": () => ({
        body: {
          ...GENERAL,
          invalid: removed ? [] : [{ id: "00000000-0000-4000-8000-0000000000bb", key: "foo.bar", reason: "foo.bar: unknown key" }],
        },
      }),
      "PUT /api/v1/settings/general/ui.default_locale": { body: row({ key: "ui.default_locale", value: "es" }) },
      "DELETE /api/v1/settings/invalid/00000000-0000-4000-8000-0000000000bb": () => {
        removed = true;
        return { status: 204 };
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByText("Some saved settings are not being applied")).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Interface language"), { target: { value: "es" } });
  await screen.findByText("Setting updated successfully");
  expect(calls.find((c) => c.path.endsWith("ui.default_locale"))?.body).toEqual({ value: "es" });
  fireEvent.click(screen.getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(screen.queryByText("Some saved settings are not being applied")).not.toBeInTheDocument());
});

test("renders_proxy_vpn_smart_space_and_language_sections", async () => {
  stubApi(
    base({
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [
            ...GENERAL.categories,
            {
              name: "Proxy",
              rows: [row({ key: "proxy.url", label: "proxy.url", kind: "string", value: "http://proxy:8080" })],
            },
            {
              name: "VPN",
              rows: [
                row({
                  key: "vpn.enabled",
                  label: "Use the VPN",
                  kind: "bool",
                  value: false,
                }),
                row({
                  key: "vpn.openvpn_password",
                  label: "OpenVPN Password",
                  kind: "string",
                  value: "••••••••",
                  secret: true,
                }),
              ],
            },
            {
              name: "Smart Space",
              rows: [row({ key: "smart_space.enabled", label: "Clean up watched TV", kind: "bool", value: true })],
            },
          ],
          invalid: [],
        },
      },
      "PUT /api/v1/settings/general/vpn.openvpn_password": {
        body: row({ key: "vpn.openvpn_password", label: "OpenVPN Password", secret: true, value: "••••••••", source: "database" }),
      },
    }),
  );
  renderApp("/admin/settings");
  expect(await screen.findByRole("heading", { name: "Proxy" })).toBeInTheDocument();
  expect(document.querySelector('[data-setting="proxy.url"]')).not.toBeNull();
  expect(screen.getByRole("heading", { name: "VPN" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "Smart Space" })).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "Language" })).toBeInTheDocument();

  const secret = screen.getByLabelText("OpenVPN Password");
  fireEvent.change(secret, { target: { value: "new-secret" } });
  fireEvent.blur(secret);
  await waitFor(() => expect(screen.getByText("Setting updated successfully")).toBeInTheDocument());
});

test("language_section_renders_metadata_language_row", async () => {
  stubApi(
    base({
      "GET /api/v1/settings/general": {
        body: {
          ...GENERAL,
          categories: [
            {
              name: "Language",
              rows: [
                row({ key: "ui.default_locale", label: "Interface language", kind: "select", options: ["en", "es"], value: "en" }),
                row({ key: "metadata.language", label: "Metadata language", kind: "string", value: "en-US", source: "database" }),
              ],
            },
          ],
          invalid: [],
        },
      },
      "PUT /api/v1/settings/general/metadata.language": {
        body: row({ key: "metadata.language", label: "Metadata language", value: "de-DE", source: "database" }),
      },
    }),
  );
  renderApp("/admin/settings");
  const lang = await screen.findByRole("region", { name: "Language" });
  expect(within(lang).getByLabelText("Interface language")).toBeInTheDocument();
  const input = within(lang).getByLabelText("Metadata language");
  fireEvent.change(input, { target: { value: "de-DE" } });
  fireEvent.blur(input);
  await waitFor(() => expect(screen.getByText("Setting updated successfully")).toBeInTheDocument());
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
    inserted_at: "2026-12-15T00:00:00Z",
    updated_at: "2026-12-15T00:00:00Z",
    ...over,
  });
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/themes": () => ({ body: imported ? [theme(), theme({ id: "00000000-0000-4000-8000-0000000000a2", slug: "nord", label: "Nord" })] : [theme()] }),
      "POST /api/v1/accounts/themes": () => {
        imported = true;
        return { status: 201, body: theme({ id: "00000000-0000-4000-8000-0000000000a2", slug: "nord", label: "Nord" }) };
      },
      "PATCH /api/v1/accounts/themes/00000000-0000-4000-8000-0000000000a1": {
        body: theme({ label: "Dracula Updated" }),
      },
      "DELETE /api/v1/accounts/themes/00000000-0000-4000-8000-0000000000a1": { status: 204 },
    }),
  );
  renderApp("/admin/settings");
  const section = await screen.findByRole("region", { name: "Themes" });
  expect(await within(section).findByText("Dracula")).toBeInTheDocument();
  expect(within(section).getByRole("link", { name: "Export" })).toHaveAttribute("href", "/admin/themes/dracula/export.css");

  fireEvent.click(within(section).getByRole("button", { name: "Import Theme" }));
  const importDialog = await screen.findByRole("dialog", { name: "Import Theme" });
  fireEvent.change(within(importDialog).getByLabelText("Theme CSS"), { target: { value: "@plugin css" } });
  fireEvent.click(within(importDialog).getByRole("button", { name: "Import" }));
  expect(await screen.findByText("Theme imported.")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "POST")?.body).toEqual({ css: "@plugin css", replace: false });

  fireEvent.click(within(section).getAllByRole("button", { name: "Rename" })[0]);
  const renameDialog = await screen.findByRole("dialog", { name: "Rename Theme" });
  fireEvent.change(within(renameDialog).getByLabelText("Theme name"), { target: { value: "Dracula Updated" } });
  fireEvent.click(within(renameDialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Theme renamed.")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PATCH")?.body).toEqual({ label: "Dracula Updated" });

  fireEvent.click(within(section).getAllByRole("button", { name: "Delete" })[0]);
  const deleteDialog = await screen.findByRole("dialog", { name: "Delete Theme" });
  fireEvent.click(within(deleteDialog).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Theme deleted.")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "DELETE")).toBe(true);
});
