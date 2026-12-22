import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { clearFlash } from "../../components/Flash";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  clearFlash("info");
  clearFlash("error");
});

const SHOW = "00000000-0000-4000-8000-00000000b001";
const EP1 = "00000000-0000-4000-8000-00000000b101";
const EP2 = "00000000-0000-4000-8000-00000000b102";
const KEEP = "00000000-0000-4000-8000-00000000f001";

const inDays = (days: number) => new Date(Date.now() + days * 86_400_000 - 3_600_000).toISOString();
const past = () => new Date(Date.now() - 3_600_000).toISOString();

const episode = (id: string, season: number, n: number, over: Record<string, unknown> = {}) => ({
  id,
  season_number: season,
  episode_number: n,
  title: `Episode ${n}`,
  overview: null,
  air_date: "2020-01-01",
  monitored: true,
  status: "missing",
  still_path: null,
  files: [],
  ...over,
});

const season = (number: number, episodes: unknown[]) => ({
  season_number: number,
  available: 0,
  total: episodes.length,
  size: 0,
  episodes,
});

const detail = (over: Record<string, unknown> = {}) => ({
  id: SHOW,
  type: "tv_show",
  title: "Long Show",
  original_title: null,
  year: 2020,
  release_date: null,
  first_air_date: "2020-01-05",
  runtime: 60,
  vote_average: 8,
  status: "Ended",
  content_rating: null,
  category: "tv_show",
  category_override: false,
  monitored: true,
  monitor_new_seasons: "all",
  overview: "A show.",
  genres: [],
  poster_path: null,
  backdrop_path: null,
  tmdb_id: null,
  tvdb_id: null,
  imdb_id: null,
  cast: [],
  crew: [],
  videos: [],
  files: [],
  availability: { state: "missing", monitored: true },
  seasons: [season(1, [episode(EP1, 1, 1)])],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  ...over,
});

const cleanup = (over: Record<string, unknown> = {}) => ({
  media_item_id: SHOW,
  title: "Long Show",
  unit: "season",
  season_number: 1,
  episode_id: null,
  episode_number: null,
  episode_ids: [EP1],
  file_count: 1,
  bytes: 1024,
  eligible_at: inDays(2),
  ...over,
});

const smartSpace = (over: Record<string, unknown> = {}) => ({
  rule: { unit: "season", grace_days: 7 },
  override: null,
  due: [],
  keeps: [],
  ...over,
});

const keep = (over: Record<string, unknown> = {}) => ({
  id: KEEP,
  media_item_id: SHOW,
  title: "Long Show",
  season_number: 1,
  episode_id: null,
  episode_season: null,
  episode_number: null,
  inserted_at: "2026-12-01T00:00:00Z",
  ...over,
});

function routes(
  role: "admin" | "readonly" | "guest",
  item: unknown,
  extra: Parameters<typeof stubApi>[0] = {},
) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 0, tv_shows: 1 } },
    [`GET /api/v1/library/items/${SHOW}`]: { body: item },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const smartPath = `GET /api/v1/collections/smart-space/shows/${SHOW}`;
const keepPath = "POST /api/v1/collections/smart-space/keeps";
const unkeepPath = `DELETE /api/v1/collections/smart-space/keeps/${KEEP}`;
const overridePath = `PUT /api/v1/collections/smart-space/shows/${SHOW}/override`;

test("menu_shows_the_inherited_rule_and_due_badges", async () => {
  const item = detail({
    seasons: [season(2, [episode(EP2, 2, 1)]), season(1, [episode(EP1, 1, 1)])],
  });
  stubApi(
    routes("admin", item, {
      [smartPath]: {
        body: smartSpace({
          due: [
            cleanup({ season_number: 1, episode_ids: [EP1], eligible_at: inDays(2) }),
            cleanup({
              season_number: 2,
              episode_ids: [EP2],
              eligible_at: past(),
            }),
          ],
        }),
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  expect(await screen.findByText("Cleans up in 2 days")).toBeInTheDocument();
  expect(document.getElementById("season-1-smart-space-due")).toHaveTextContent(
    "Cleans up in 2 days",
  );
  expect(document.getElementById("season-2-smart-space-due")).toHaveTextContent("next run");

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  expect(
    await screen.findByRole("menuitem", { name: "Smart Space: Inherit (season, 7 days)" }),
  ).toHaveAttribute("id", "smart-space-menu");
});

test("override_modal_saves_off_and_hides_the_controls", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      [smartPath]: [
        {
          body: smartSpace({
            due: [cleanup({ eligible_at: inDays(2) })],
          }),
        },
        { body: smartSpace({ rule: null, override: { mode: "off" } }) },
      ],
      [overridePath]: { body: { mode: "off" } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  expect(await screen.findByText("Cleans up in 2 days")).toBeInTheDocument();

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  fireEvent.click(await screen.findByRole("menuitem", { name: /Smart Space: Inherit/ }));
  const dialog = await screen.findByRole("dialog", { name: "Smart Space" });
  expect(
    within(dialog).getByText(
      "Move this show's watched seasons or episodes to the trash after a grace period.",
    ),
  ).toBeInTheDocument();
  const mode = within(dialog).getByRole("combobox", { name: "For this show" });
  expect(mode).toHaveValue("inherit");
  expect(within(dialog).getByRole("combobox", { name: "Clean up" })).toHaveValue("season");
  expect(
    within(dialog).getByRole("spinbutton", { name: "Days to wait after the last viewer finishes" }),
  ).toHaveValue(7);
  expect(document.getElementById("smart-space-custom-fields")).toHaveClass("hidden");

  fireEvent.change(mode, { target: { value: "off" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

  await waitFor(() => expect(calls.find((c) => c.method === "PUT")?.body).toEqual({ mode: "off" }));
  expect(await screen.findByText("Smart Space setting saved")).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(document.getElementById("season-1-smart-space-due")).toBeNull();
  expect(document.getElementById("season-1-keep")).toBeNull();

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  expect(await screen.findByRole("menuitem", { name: "Smart Space: Off" })).toBeInTheDocument();
});

test("custom_episode_override_shows_episode_keep_toggles", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      [smartPath]: [
        { body: smartSpace({ rule: null }) },
        {
          body: smartSpace({
            rule: { unit: "episode", grace_days: 3 },
            override: { mode: "custom", unit: "episode", grace_days: 3 },
          }),
        },
      ],
      [overridePath]: { body: { mode: "custom", unit: "episode", grace_days: 3 } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  expect(document.getElementById(`episode-${EP1}-keep`)).toBeNull();

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Smart Space: Inherit (off)" }));
  const dialog = await screen.findByRole("dialog", { name: "Smart Space" });
  const mode = within(dialog).getByRole("combobox", { name: "For this show" });
  fireEvent.change(mode, { target: { value: "custom" } });
  expect(document.getElementById("smart-space-custom-fields")).not.toHaveClass("hidden");
  fireEvent.change(within(dialog).getByRole("combobox", { name: "Clean up" }), {
    target: { value: "episode" },
  });
  fireEvent.change(
    within(dialog).getByRole("spinbutton", { name: "Days to wait after the last viewer finishes" }),
    { target: { value: "3" } },
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

  await waitFor(() =>
    expect(calls.find((c) => c.method === "PUT")?.body).toEqual({
      mode: "custom",
      unit: "episode",
      grace_days: 3,
    }),
  );
  expect(await screen.findByText("Smart Space setting saved")).toBeInTheDocument();
  expect(await screen.findByRole("button", { name: "Keep" })).toHaveAttribute(
    "id",
    `episode-${EP1}-keep`,
  );
  expect(document.getElementById("season-1-keep")).toBeNull();

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  expect(
    await screen.findByRole("menuitem", { name: "Smart Space: Custom (episode, 3 days)" }),
  ).toBeInTheDocument();
});

test("season_keep_toggles_create_and_remove", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      [smartPath]: [
        { body: smartSpace({ due: [cleanup({ eligible_at: inDays(2) })] }) },
        {
          body: smartSpace({
            keeps: [keep()],
          }),
        },
        { body: smartSpace({ due: [cleanup({ eligible_at: inDays(2) })] }) },
      ],
      [keepPath]: { body: keep() },
      [unkeepPath]: { status: 204 },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  const button = await waitFor(() => {
    const el = document.getElementById("season-1-keep");
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  expect(button).toHaveAttribute("aria-pressed", "false");
  expect(button).toHaveAttribute("aria-label", "Keep");
  expect(document.getElementById("season-1-smart-space-due")).not.toBeNull();

  fireEvent.click(button);
  await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({
    media_item_id: SHOW,
    unit: "season",
    season_number: 1,
    episode_id: null,
  });
  await waitFor(() => {
    expect(document.getElementById("season-1-keep")).toHaveAttribute("aria-pressed", "true");
  });
  expect(document.getElementById("season-1-keep")).toHaveAttribute("aria-label", "Stop keeping");
  expect(document.getElementById("season-1-smart-space-due")).toBeNull();

  fireEvent.click(document.getElementById("season-1-keep")!);
  await waitFor(() =>
    expect(calls.some((c) => c.method === "DELETE" && c.path.endsWith(KEEP))).toBe(true),
  );
  await waitFor(() => {
    expect(document.getElementById("season-1-keep")).toHaveAttribute("aria-pressed", "false");
  });
  expect(document.getElementById("season-1-smart-space-due")).not.toBeNull();
});

test("episode_keep_toggles_and_shows_the_due_label_as_its_title", async () => {
  const calls = stubApi(
    routes("admin", detail(), {
      [smartPath]: [
        {
          body: smartSpace({
            rule: { unit: "episode", grace_days: 3 },
            due: [
              cleanup({
                unit: "episode",
                season_number: 1,
                episode_id: EP1,
                episode_number: 1,
                episode_ids: [EP1],
                eligible_at: inDays(2),
              }),
            ],
          }),
        },
        {
          body: smartSpace({
            rule: { unit: "episode", grace_days: 3 },
            keeps: [keep({ season_number: null, episode_id: EP1 })],
          }),
        },
        {
          body: smartSpace({
            rule: { unit: "episode", grace_days: 3 },
            due: [
              cleanup({
                unit: "episode",
                season_number: 1,
                episode_id: EP1,
                episode_number: 1,
                episode_ids: [EP1],
                eligible_at: inDays(2),
              }),
            ],
          }),
        },
      ],
      [keepPath]: { body: keep({ season_number: null, episode_id: EP1 }) },
      [unkeepPath]: { status: 204 },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  const button = await waitFor(() => {
    const el = document.getElementById(`episode-${EP1}-keep`);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  expect(button).toHaveAttribute("title", "Cleans up in 2 days");
  expect(button).toHaveAttribute("aria-pressed", "false");

  fireEvent.click(button);
  await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({
    media_item_id: SHOW,
    unit: "episode",
    season_number: null,
    episode_id: EP1,
  });
  await waitFor(() => {
    expect(document.getElementById(`episode-${EP1}-keep`)).toHaveAttribute("aria-pressed", "true");
  });
  expect(document.getElementById(`episode-${EP1}-keep`)).toHaveAttribute(
    "aria-label",
    "Stop keeping",
  );

  fireEvent.click(document.getElementById(`episode-${EP1}-keep`)!);
  await waitFor(() =>
    expect(calls.some((c) => c.method === "DELETE" && c.path.endsWith(KEEP))).toBe(true),
  );
  await waitFor(() => {
    expect(document.getElementById(`episode-${EP1}-keep`)).toHaveAttribute("aria-pressed", "false");
  });
});

test("failed_override_and_keep_flash_elixir_messages", async () => {
  stubApi(
    routes("admin", detail(), {
      [smartPath]: { body: smartSpace({}) },
      [overridePath]: { status: 422, body: { error: "invalid" } },
      [keepPath]: { status: 500, body: { error: "boom" } },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  const keepButton = await waitFor(() => {
    const el = document.getElementById("season-1-keep");
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  fireEvent.click(keepButton);
  expect(await screen.findByText("Could not keep that.")).toBeInTheDocument();

  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  fireEvent.click(await screen.findByRole("menuitem", { name: /Smart Space: Inherit/ }));
  const dialog = await screen.findByRole("dialog", { name: "Smart Space" });
  fireEvent.change(within(dialog).getByRole("combobox", { name: "For this show" }), {
    target: { value: "off" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Could not save the Smart Space setting")).toBeInTheDocument();
  expect(screen.getByRole("dialog", { name: "Smart Space" })).toBeInTheDocument();
});

test("readonly_keeps_the_due_badge_but_hides_editor_and_keep_buttons", async () => {
  stubApi(
    routes("readonly", detail(), {
      [smartPath]: {
        body: smartSpace({ due: [cleanup({ eligible_at: inDays(2) })] }),
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Show" })).toBeInTheDocument();
  expect(await screen.findByText("Cleans up in 2 days")).toBeInTheDocument();
  expect(document.getElementById("season-1-smart-space-due")).not.toBeNull();
  expect(document.getElementById("season-1-keep")).toBeNull();
  // Elixir still lists the rule in the monitoring menu, disabled.
  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  expect(
    await screen.findByRole("menuitem", { name: "Smart Space: Inherit (season, 7 days)" }),
  ).toBeDisabled();
});

test("movie_page_has_no_smart_space_controls", async () => {
  const movie = detail({
    type: "movie",
    title: "Long Movie",
    seasons: [],
    first_air_date: null,
    release_date: "2020-01-05",
  });
  const calls = stubApi(
    routes("admin", movie, {
      [smartPath]: { body: smartSpace({}) },
    }),
  );
  renderApp(`/movies/${SHOW}`);
  expect(await screen.findByRole("heading", { level: 1, name: "Long Movie" })).toBeInTheDocument();
  expect(document.getElementById("smart-space-menu")).toBeNull();
  expect(document.getElementById("season-1-keep")).toBeNull();
  expect(calls.some((c) => c.path.includes(`/smart-space/shows/${SHOW}`))).toBe(false);
});

test("override_modal_starts_from_the_stored_override", async () => {
  stubApi(
    routes("admin", detail(), {
      [smartPath]: {
        body: smartSpace({
          rule: { unit: "episode", grace_days: 4 },
          override: { mode: "custom", unit: "episode", grace_days: 4 },
        }),
      },
    }),
  );
  renderApp(`/tv/${SHOW}`);
  await screen.findByRole("heading", { level: 1, name: "Long Show" });
  fireEvent.click(document.getElementById("episode-monitoring-menu")!);
  fireEvent.click(await screen.findByRole("menuitem", { name: /Smart Space: Custom/ }));
  const dialog = await screen.findByRole("dialog", { name: "Smart Space" });
  expect(within(dialog).getByRole("combobox", { name: "For this show" })).toHaveValue("custom");
  expect(within(dialog).getByRole("combobox", { name: "Clean up" })).toHaveValue("episode");
  expect(
    within(dialog).getByRole("spinbutton", { name: "Days to wait after the last viewer finishes" }),
  ).toHaveValue(4);
  expect(document.getElementById("smart-space-custom-fields")).not.toHaveClass("hidden");
});
