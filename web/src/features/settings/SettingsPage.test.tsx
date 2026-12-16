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
