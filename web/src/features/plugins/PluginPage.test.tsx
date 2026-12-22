import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  delete document.documentElement.dataset.colorScheme;
  delete document.documentElement.dataset.theme;
});

const session = {
  slug: "demo",
  title: "Demo Page",
  icon: "hero-puzzle-piece",
  session_id: "sid-1",
  frame_token: "tok",
  frame_url: "/plugins/demo/app/?frame_token=tok",
  choices: ["once", "session", "always"],
};

const pendingWrite = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000p1",
  plugin_slug: "demo",
  session_id: "sid-1",
  op: "playback_watched",
  surface: "playback:watched",
  args: {},
  description: "Marked Episode 1 watched",
  expires_at: "2026-12-15T11:00:00Z",
  inserted_at: "2026-12-15T10:00:00Z",
  ...over,
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/plugins/pages": { body: [] },
    "POST /api/v1/plugins/demo/page-session": { body: session },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

function frame(): HTMLIFrameElement {
  const element = document.getElementById("plugin-frame-sid-1");
  expect(element).not.toBeNull();
  return element as HTMLIFrameElement;
}

function postFromFrame(data: unknown) {
  const iframe = frame();
  const event = new MessageEvent("message", { data });
  Object.defineProperty(event, "source", { value: iframe.contentWindow });
  window.dispatchEvent(event);
}

function stubPost(frameElement: HTMLIFrameElement) {
  const spy = vi.fn();
  Object.defineProperty(frameElement.contentWindow as Window, "postMessage", {
    value: spy,
    writable: true,
  });
  return spy;
}

test("renders_sandboxed_iframe_posts_theme_and_links_activity", async () => {
  stubApi(base());
  renderApp("/plugins/demo");

  expect(await screen.findByRole("heading", { name: "Demo Page" })).toBeInTheDocument();
  document.documentElement.dataset.colorScheme = "dark";
  expect(document.title).toBe("Demo Page · Mydia");
  const iframe = frame();
  expect(iframe.getAttribute("src")).toBe("/plugins/demo/app/?frame_token=tok");
  expect(iframe.getAttribute("sandbox")).toBe("allow-scripts allow-forms");
  expect(iframe.getAttribute("referrerpolicy")).toBe("no-referrer");
  expect(iframe.getAttribute("title")).toBe("Demo Page");
  expect(document.getElementById("plugin-activity-link")).toHaveAttribute(
    "href",
    "/plugins/demo/activity",
  );

  const spy = stubPost(iframe);
  fireEvent.load(iframe);
  expect(spy).toHaveBeenCalledWith({ mydia: "theme", theme: "mydia-dark" }, "*");
});

test("an_open_page_gets_a_new_token_before_the_old_one_expires", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const calls = stubApi(
      base({
        "POST /api/v1/plugins/demo/page-session/sid-1/token": { body: { frame_token: "tok-2" } },
      }),
    );
    renderApp("/plugins/demo");
    await screen.findByRole("heading", { name: "Demo Page" });
    const spy = stubPost(frame());
    await vi.advanceTimersByTimeAsync(45 * 60 * 1000);
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ mydia: "token", token: "tok-2" }, "*"));
    expect(calls.filter((call) => call.path.endsWith("/token"))).toHaveLength(1);
    expect(frame().getAttribute("src")).toBe("/plugins/demo/app/?frame_token=tok");
  } finally {
    vi.useRealTimers();
  }
});

test("unavailable_page_shows_notice_and_other_errors_retry", async () => {
  stubApi(
    base({
      "POST /api/v1/plugins/demo/page-session": {
        status: 404,
        body: { error: { code: "not_found", message: "plugin page not found" } },
      },
    }),
  );
  renderApp("/plugins/demo");
  expect(await screen.findByText("This plugin page is not available.")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Home" })).toBeInTheDocument();
});

test("page_session_error_can_retry", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/plugins/demo/page-session": [
        { status: 500, body: { error: { code: "internal", message: "boom" } } },
        { body: session },
      ],
    }),
  );
  renderApp("/plugins/demo");
  expect(await screen.findByRole("alert")).toHaveTextContent("An error occurred");
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByRole("heading", { name: "Demo Page" })).toBeInTheDocument();
  expect(calls.filter((call) => call.path === "/api/v1/plugins/demo/page-session").length).toBe(2);
});

test("confirm_writes_modal_confirms_choice_and_posts_results", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/plugins/demo/pending": {
        body: [
          pendingWrite(),
          pendingWrite({
            id: "00000000-0000-4000-8000-0000000000p2",
            surface: "collections:favorite",
            op: "collections_favorite",
            description: "Favorited Movie",
          }),
        ],
      },
      "POST /api/v1/plugins/demo/pending/confirm": {
        body: [
          {
            id: "00000000-0000-4000-8000-0000000000p1",
            ok: true,
            result: { ok: true },
            error: null,
          },
          { id: "00000000-0000-4000-8000-0000000000p2", ok: true, result: {}, error: null },
        ],
      },
    }),
  );
  renderApp("/plugins/demo");
  await screen.findByRole("heading", { name: "Demo Page" });
  const iframe = frame();
  const postMessage = stubPost(iframe);

  postFromFrame({
    mydia: "confirm",
    ids: ["00000000-0000-4000-8000-0000000000p1", "00000000-0000-4000-8000-0000000000p2"],
  });

  const dialog = await screen.findByRole("dialog", { name: "Demo Page wants to make changes" });
  expect(dialog).toBeInTheDocument();
  expect(screen.getByText("Watch history")).toBeInTheDocument();
  expect(screen.getByText("Favorites")).toBeInTheDocument();
  expect(screen.getByText("Marked Episode 1 watched")).toBeInTheDocument();
  expect(screen.getByText("Favorited Movie")).toBeInTheDocument();
  expect(
    screen.getByText("Every change is listed under Activity and can be undone there."),
  ).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Allow once" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Allow for this session" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Always allow" })).toBeInTheDocument();

  const pendingCall = calls.find((call) => call.path === "/api/v1/plugins/demo/pending");
  expect(pendingCall?.body).toEqual({
    session_id: "sid-1",
    ids: ["00000000-0000-4000-8000-0000000000p1", "00000000-0000-4000-8000-0000000000p2"],
  });

  postFromFrame({ mydia: "confirm", ids: ["00000000-0000-4000-8000-0000000000p1"] });
  expect(calls.filter((call) => call.path === "/api/v1/plugins/demo/pending").length).toBe(1);

  fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
  await waitFor(() =>
    expect(calls.some((call) => call.path === "/api/v1/plugins/demo/pending/confirm")).toBe(true),
  );
  const confirmCall = calls.find((call) => call.path === "/api/v1/plugins/demo/pending/confirm");
  expect(confirmCall?.body).toEqual({
    session_id: "sid-1",
    ids: ["00000000-0000-4000-8000-0000000000p1", "00000000-0000-4000-8000-0000000000p2"],
    choice: "once",
  });
  await waitFor(() =>
    expect(postMessage).toHaveBeenCalledWith(
      {
        mydia: "confirmed",
        results: [
          {
            id: "00000000-0000-4000-8000-0000000000p1",
            ok: true,
            result: { ok: true },
            error: null,
          },
          { id: "00000000-0000-4000-8000-0000000000p2", ok: true, result: {}, error: null },
        ],
      },
      "*",
    ),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

test("deny_posts_denied_and_expired_pending_posts_expired", async () => {
  let pendingCount = 0;
  const calls = stubApi(
    base({
      "POST /api/v1/plugins/demo/pending": () => {
        pendingCount += 1;
        if (pendingCount === 1) {
          return { body: [pendingWrite()] };
        }
        return {
          status: 422,
          body: { error: { code: "invalid", message: "pending writes expired or not found" } },
        };
      },
      "POST /api/v1/plugins/demo/pending/deny": { body: { message: "denied" } },
    }),
  );
  renderApp("/plugins/demo");
  await screen.findByRole("heading", { name: "Demo Page" });
  const iframe = frame();
  const postMessage = stubPost(iframe);

  postFromFrame({ mydia: "confirm", ids: ["00000000-0000-4000-8000-0000000000p1"] });
  await screen.findByRole("dialog", { name: "Demo Page wants to make changes" });
  fireEvent.click(screen.getByRole("button", { name: "Deny" }));
  await waitFor(() =>
    expect(postMessage).toHaveBeenCalledWith(
      { mydia: "denied", ids: ["00000000-0000-4000-8000-0000000000p1"] },
      "*",
    ),
  );
  const denyCall = calls.find((call) => call.path === "/api/v1/plugins/demo/pending/deny");
  expect(denyCall?.body).toEqual({
    session_id: "sid-1",
    ids: ["00000000-0000-4000-8000-0000000000p1"],
  });

  postFromFrame({ mydia: "confirm", ids: ["00000000-0000-4000-8000-0000000000p1"] });
  await waitFor(() =>
    expect(postMessage).toHaveBeenCalledWith(
      { mydia: "expired", ids: ["00000000-0000-4000-8000-0000000000p1"] },
      "*",
    ),
  );
});

test("choice_not_allowed_denies_pending_writes", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/plugins/demo/pending": { body: [pendingWrite()] },
      "POST /api/v1/plugins/demo/pending/confirm": {
        status: 403,
        body: { error: { code: "forbidden", message: "choice not allowed" } },
      },
      "POST /api/v1/plugins/demo/pending/deny": { body: { message: "denied" } },
    }),
  );
  renderApp("/plugins/demo");
  await screen.findByRole("heading", { name: "Demo Page" });
  const iframe = frame();
  const postMessage = stubPost(iframe);

  postFromFrame({ mydia: "confirm", ids: ["00000000-0000-4000-8000-0000000000p1"] });
  await screen.findByRole("dialog", { name: "Demo Page wants to make changes" });
  fireEvent.click(screen.getByRole("button", { name: "Always allow" }));
  await waitFor(() =>
    expect(calls.some((call) => call.path === "/api/v1/plugins/demo/pending/deny")).toBe(true),
  );
  await waitFor(() =>
    expect(postMessage).toHaveBeenCalledWith(
      { mydia: "denied", ids: ["00000000-0000-4000-8000-0000000000p1"] },
      "*",
    ),
  );
});
