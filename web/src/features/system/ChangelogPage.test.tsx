import { screen } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

test("renders_release_notes_and_new_badge", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/system/changelog": {
      body: {
        latest: "0.20.0",
        entries: [
          {
            version: "0.20.0",
            markdown: "## Notes",
            html: "<h2>Notes</h2><p>Fresh stuff</p>",
            unseen: true,
          },
          { version: "0.19.0", markdown: "## Older", html: "<h2>Older</h2>", unseen: false },
        ],
      },
    },
  } as Parameters<typeof stubApi>[0]);
  renderApp("/changelog");
  expect(await screen.findByRole("heading", { level: 1, name: "What's new" })).toBeInTheDocument();
  await screen.findByText("v0.20.0");
  const first = document.getElementById("changelog-entry-0-20-0")!;
  expect(first).toHaveTextContent("v0.20.0");
  expect(first.querySelector("details")).toHaveAttribute("open");
  expect(first).toHaveTextContent("New");
  expect(first).toHaveTextContent("Fresh stuff");
  expect(document.getElementById("changelog-entry-0-19-0")!).not.toHaveTextContent("New");
});

test("shows_empty_state", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/system/changelog": { body: { latest: null, entries: [] } },
  } as Parameters<typeof stubApi>[0]);
  renderApp("/changelog");
  expect(
    await screen.findByText("No release notes are bundled with this build."),
  ).toBeInTheDocument();
});
