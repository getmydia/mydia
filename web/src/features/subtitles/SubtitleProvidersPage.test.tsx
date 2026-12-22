import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const provider = (over: Record<string, unknown> = {}) => ({
  id: "registry::relay",
  name: "Mydia Relay",
  type: "relay",
  enabled: true,
  priority: 30,
  username: null,
  has_password: false,
  has_api_key: false,
  quota_remaining: null,
  quota_total: null,
  source: "registry",
  available: true,
  ...over,
});

const TYPES = [
  { type: "relay", name: "Mydia Relay", requires_credentials: false },
  { type: "opensubtitles", name: "OpenSubtitles", requires_credentials: true },
  { type: "gestdown", name: "Gestdown", requires_credentials: false },
  { type: "subdl", name: "SubDL", requires_credentials: true },
];

function base(providers: unknown, extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/subtitles/providers":
      typeof providers === "function" ? providers : { body: providers },
    "GET /api/v1/subtitles/provider-types": { body: TYPES },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("subtitle_providers_list_shows_sources_and_disables_actions", async () => {
  stubApi(
    base([
      provider({
        id: "runtime::subtitle_provider::Yaml OS",
        name: "Yaml OS",
        type: "opensubtitles",
        source: "runtime",
        priority: 40,
        quota_remaining: 12,
      }),
      provider({ available: false }),
    ]),
  );
  renderApp("/admin/subtitle-providers");
  expect(await screen.findByText("Yaml OS")).toBeInTheDocument();
  expect(screen.getByText("ENV")).toBeInTheDocument();
  expect(screen.getByText("Priority: 40 · Quota: 12 · Circuit: available")).toBeInTheDocument();
  expect(screen.getByText("Priority: 30 · Quota: unknown · Circuit: open")).toBeInTheDocument();
  expect(screen.getByText("Circuit open")).toBeInTheDocument();
  const yaml = within(
    document.getElementById("subtitle-provider-row-opensubtitles") as HTMLElement,
  );
  expect(yaml.getByRole("button", { name: "Edit" })).toBeDisabled();
  expect(yaml.getByRole("button", { name: "Delete" })).toBeDisabled();
  expect(yaml.getByRole("checkbox", { name: "Disable Yaml OS" })).toBeDisabled();
  const relay = within(document.getElementById("subtitle-provider-row-relay") as HTMLElement);
  expect(relay.getByRole("button", { name: "Edit" })).toBeEnabled();
  // Editing a built-in flashes Elixir's notice that saving creates a database row.
  fireEvent.click(relay.getByRole("button", { name: "Edit" }));
  expect(
    await screen.findByText(
      "Saving will create a database-managed configuration for this provider",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel" }));
  const del = relay.getByRole("button", { name: "Delete" });
  expect(del).toBeDisabled();
  expect(del.closest("[data-tip]")).toHaveAttribute(
    "data-tip",
    "Built-in and environment providers cannot be deleted",
  );
});

test("subtitle_provider_form_creates_and_shows_errors", async () => {
  let created = false;
  const calls = stubApi(
    base(
      () => ({
        body: created
          ? [
              provider({
                id: "p1",
                name: "SubDL",
                type: "subdl",
                source: "database",
                has_api_key: true,
              }),
            ]
          : [],
      }),
      {
        "POST /api/v1/subtitles/providers": (req: Call) => {
          if (!(req.body as Record<string, unknown>).api_key) {
            return {
              status: 422,
              body: {
                error: {
                  code: "invalid",
                  message: "name can't be blank; SubDL requires an API key",
                },
              },
            };
          }
          created = true;
          return {
            status: 201,
            body: provider({ id: "p1", name: "SubDL", type: "subdl", source: "database" }),
          };
        },
      },
    ),
  );
  renderApp("/admin/subtitle-providers");
  expect(
    await screen.findByText(
      "No subtitle providers configured yet. Built-in providers appear here on a fresh install.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "New" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("Add Subtitle Provider")).toBeInTheDocument();
  await within(dialog).findByRole("option", { name: "SubDL" });
  fireEvent.change(within(dialog).getByLabelText("Type"), { target: { value: "subdl" } });
  expect(within(dialog).getByText("SubDL requires an API key.")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Provider" }));
  expect(await within(dialog).findByText("Name: can't be blank")).toBeInTheDocument();
  expect(within(dialog).getAllByText("SubDL requires an API key.")).toHaveLength(2);

  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "SubDL" } });
  fireEvent.change(within(dialog).getByLabelText("API Key"), { target: { value: "k" } });
  fireEvent.change(within(dialog).getByLabelText("Priority"), { target: { value: "15" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save Provider" }));
  expect(await screen.findByText("Subtitle provider saved successfully")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "POST").at(-1)?.body).toMatchObject({
    name: "SubDL",
    type: "subdl",
    priority: 15,
    enabled: true,
    api_key: "k",
  });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(await screen.findByText("SubDL")).toBeInTheDocument();
});

test("subtitle_provider_toggle_test_and_delete", async () => {
  let rows = [
    provider({ id: "p1", name: "Mine", type: "gestdown", source: "database", priority: 5 }),
  ];
  const calls = stubApi(
    base(() => ({ body: rows }), {
      "POST /api/v1/subtitles/providers/p1/toggle": () => {
        rows = [{ ...rows[0], enabled: false }];
        return { body: rows[0] };
      },
      "POST /api/v1/subtitles/providers/p1/test": {
        body: { valid: true, message: "Provider configuration is valid" },
      },
      "DELETE /api/v1/subtitles/providers/p1": () => {
        rows = [];
        return { status: 204 };
      },
    }),
  );
  renderApp("/admin/subtitle-providers");
  fireEvent.click(await screen.findByRole("checkbox", { name: "Disable Mine" }));
  expect(await screen.findByRole("checkbox", { name: "Enable Mine" })).not.toBeChecked();
  fireEvent.click(screen.getByRole("button", { name: "Test configuration" }));
  expect(await screen.findByText("Provider configuration is valid")).toBeInTheDocument();
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(confirm).toHaveBeenCalledWith("Are you sure you want to delete this subtitle provider?");
  expect(calls.some((c) => c.method === "DELETE")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Subtitle provider deleted")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByText("Mine")).not.toBeInTheDocument());
});
