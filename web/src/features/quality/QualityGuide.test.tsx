import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";
import { GUIDE, openWelcome, sent, stubServer } from "../onboarding/testing";
import { questionsFor, sameAnswers, withAnswer } from "./guide";

afterEach(() => vi.unstubAllGlobals());

const ANSWERS = {
  resolution: "1080p",
  size: "balanced",
  codec: "any",
  hdr: "sdr",
  audio: "any",
  upgrades: "target",
} as const;
const SUGGESTED = { ...ANSWERS, size: "small", codec: "prefer_x265" } as const;
const PROFILE = {
  id: "p1",
  name: "My quality",
  description: "",
  is_default: true,
  customized: false,
};
const MATCH = {
  checked: 10,
  matching: 7,
  upgradable: 2,
  upgradable_elsewhere: 1,
  unchecked: 1,
  issues: [
    { issue: "lower_resolution", count: 2 },
    { issue: "too_large", count: 1 },
  ],
  examples: [{ item_id: "m1", title: "Old Film", issues: ["lower_resolution"] }],
};
const LIBRARY = {
  summary: {
    movies: 10,
    episodes: 0,
    unchecked: 1,
    resolutions: [{ value: "1080p", count: 10 }],
    video_codecs: [{ value: "h265", count: 8 }],
    hdr: [{ value: "sdr", count: 10 }],
    audio: [{ value: "stereo", count: 10 }],
  },
  suggestion: { answers: SUGGESTED, reasons: [{ kind: "full_hd", percent: 100 }] },
  current: null,
};
const EMPTY = {
  summary: {
    movies: 0,
    episodes: 0,
    unchecked: 0,
    resolutions: [],
    video_codecs: [],
    hdr: [],
    audio: [],
  },
  suggestion: null,
  current: null,
};
const PREVIEW = {
  rules: {
    description: "",
    upgrades_allowed: true,
    upgrade_until_score: 80,
    min_upgrade_margin: 5,
    quality_standards: {},
    custom_format_scores: [],
    notes: ["uhd_only_skips_titles"],
  },
  library: MATCH,
};

const guideRoutes = (extra: Parameters<typeof stubApi>[0] = {}) => ({
  "GET /api/v1/quality/guide": { body: GUIDE },
  "GET /api/v1/quality/guide/library": { body: EMPTY },
  "POST /api/v1/quality/guide/preview": { body: PREVIEW },
  "PUT /api/v1/quality/guide": { body: { ...GUIDE, answers: ANSWERS, profile: PROFILE } },
  "GET /api/v1/settings/general/downloads.audio_language": {
    body: {
      key: "downloads.audio_language",
      value: "original",
      editable: true,
      kind: "string",
      label: "Download audio",
      secret: false,
      source: "default",
    },
  },
  ...extra,
});

const stubAdmin = (extra: Parameters<typeof stubApi>[0] = {}) =>
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/library/counts": { body: { movies: 0, tv_shows: 0 } },
    ...guideRoutes(extra),
  });

const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const title = (name: string) => screen.findByRole("heading", { level: 1, name });
const choose = (name: string) => fireEvent.click(screen.getByRole("radio", { name }));

test("questions_follow_the_resolution", () => {
  expect(questionsFor(ANSWERS)).toEqual(["resolution", "size", "codec", "audio", "upgrades"]);
  expect(questionsFor({ ...ANSWERS, resolution: "prefer_2160p" })).toContain("hdr");
  expect(questionsFor({ ...ANSWERS, resolution: "2160p" })).not.toContain("codec");
  // An answer to a question that is not asked makes no difference.
  expect(sameAnswers(ANSWERS, { ...ANSWERS, hdr: "hdr10" })).toBe(true);
  expect(sameAnswers(ANSWERS, SUGGESTED)).toBe(false);
});

test("a_remux_answer_does_not_outlive_its_question", () => {
  const remux = { ...ANSWERS, size: "remux" } as const;
  expect(withAnswer(remux, "resolution", "720p").size).toBe("high");
  expect(withAnswer(remux, "resolution", "2160p").size).toBe("remux");
});

test("the_guide_asks_one_question_at_a_time_and_saves_the_answers", async () => {
  const calls = stubAdmin({
    "GET /api/v1/quality/guide": { body: { ...GUIDE, titles_with_other_profile: 3 } },
    "PUT /api/v1/settings/general/downloads.audio_language": { body: {} },
  });
  renderApp("/admin/quality");
  fireEvent.click(await screen.findByRole("button", { name: "Get started" }));

  await title("How sharp should the picture be?");
  expect((screen.getByRole("radio", { name: "1080p" }) as HTMLInputElement).checked).toBe(true);
  choose("4K when available");
  press("Continue");
  await title("How much space may a movie take?");
  choose("High quality");
  press("Continue");
  await title("Is x265 okay?");
  press("Back");
  await title("How much space may a movie take?");
  expect((screen.getByRole("radio", { name: "High quality" }) as HTMLInputElement).checked).toBe(
    true,
  );
  press("Continue");
  await title("Is x265 okay?");
  press("Continue");
  await title("Can your screens show HDR?");
  choose("HDR10");
  press("Continue");
  await title("What do you listen on?");
  fireEvent.change(await screen.findByLabelText("Spoken language"), { target: { value: "fr" } });
  press("Continue");
  await title("Should Mydia replace files with better ones?");
  choose("No, keep what I have");
  press("Continue");

  await title("Here is what Mydia will do");
  expect(await screen.findByText("70% of your library matches")).toBeDefined();
  expect(screen.getByText("A title without a 4K release will never be downloaded.")).toBeDefined();
  fireEvent.click(screen.getByRole("checkbox", { name: /titles with another profile/ }));
  press("Save");

  await waitFor(() =>
    expect(sent(calls, "PUT", "/api/v1/quality/guide")).toEqual([
      {
        answers: {
          resolution: "prefer_2160p",
          size: "high",
          codec: "any",
          hdr: "hdr10",
          audio: "any",
          upgrades: "never",
        },
        apply_to_library: true,
      },
    ]),
  );
  expect(sent(calls, "PUT", "/api/v1/settings/general/downloads.audio_language")).toEqual([
    { value: "fr" },
  ]);
  expect(await screen.findByText("Quality saved")).toBeDefined();
  expect(await screen.findByRole("button", { name: "Change my answers" })).toBeDefined();
});

test("a_library_suggests_answers_that_can_be_used_as_they_are", async () => {
  const calls = stubAdmin({ "GET /api/v1/quality/guide/library": { body: LIBRARY } });
  renderApp("/admin/quality");
  await screen.findByRole("heading", { name: "What your library looks like" });
  press("Get started");
  await title("This is what your library looks like");
  expect(screen.getByText("100% of your titles are in 1080p")).toBeDefined();
  press("Use this");
  await title("Here is what Mydia will do");

  // One answer can still be changed from the summary.
  press("Change: File size");
  await title("How much space may a movie take?");
  const small = screen.getByRole("radio", { name: "Small" });
  expect(
    within(small.closest("label") as HTMLElement).getByText("Like your library"),
  ).toBeDefined();
  press("Back");
  press("Back");
  await title("This is what your library looks like");
  press("Use this");
  await title("Here is what Mydia will do");
  expect(screen.queryByRole("checkbox", { name: /titles with another profile/ })).toBeNull();
  press("Save");
  await waitFor(() =>
    expect(sent(calls, "PUT", "/api/v1/quality/guide")).toEqual([
      { answers: SUGGESTED, apply_to_library: false },
    ]),
  );
});

test("a_failed_save_stays_on_the_result", async () => {
  stubAdmin({
    "GET /api/v1/quality/guide/library": { body: LIBRARY },
    "PUT /api/v1/quality/guide": { status: 500, body: { error: { code: "x", message: "no" } } },
  });
  renderApp("/admin/quality");
  await screen.findByRole("heading", { name: "What your library looks like" });
  press("Get started");
  await title("This is what your library looks like");
  press("Use this");
  await title("Here is what Mydia will do");
  press("Save");
  expect(await screen.findByText("Could not save. Please try again.")).toBeDefined();
});

test("the_page_shows_the_answers_and_how_the_library_matches", async () => {
  stubAdmin({
    "GET /api/v1/quality/guide": {
      body: {
        ...GUIDE,
        answers: ANSWERS,
        profile: { ...PROFILE, is_default: false, customized: true },
      },
    },
    "GET /api/v1/quality/guide/library": { body: { ...LIBRARY, current: MATCH } },
  });
  renderApp("/admin/quality");
  await screen.findByRole("heading", { name: "Your quality" });
  expect(await screen.findByText("70% of your library matches")).toBeDefined();
  expect(screen.getByText("7 of 10 files")).toBeDefined();
  // One of the two upgradable files has a profile of its own.
  expect(screen.getByText(/looks for a better version of 1 file,/)).toBeDefined();
  expect(screen.getByRole("link", { name: "Old Film" }).getAttribute("href")).toBe("/media/m1");
  expect(
    screen.getByText("New titles use the profile “Any” instead of these answers."),
  ).toBeDefined();
  expect(screen.getByText(/was edited since/)).toBeDefined();
  expect(screen.getByText("Answers that would suit it better")).toBeDefined();
  expect(
    screen.getByRole("link", { name: /Advanced: quality profiles/ }).getAttribute("href"),
  ).toBe("/admin/quality/profiles");
});

test("onboarding_asks_about_quality_after_the_library", async () => {
  const calls = stubServer({ qualityAnswered: false, extra: guideRoutes() });
  openWelcome("quality");
  await title("How sharp should the picture be?");
  expect(screen.getByText("Step 3 of 5")).toBeDefined();
  for (const next of [
    "How much space may a movie take?",
    "Is x265 okay?",
    "What do you listen on?",
    "Should Mydia replace files with better ones?",
    "Here is what Mydia will do",
  ]) {
    press("Continue");
    await title(next);
  }
  press("Save");
  await waitFor(() => expect(sent(calls, "PUT", "/api/v1/quality/guide")).toHaveLength(1));
  expect(await screen.findByText("Step 4 of 5")).toBeDefined();
});

test("onboarding_can_skip_the_quality_questions", async () => {
  const calls = stubServer({ qualityAnswered: false, extra: guideRoutes() });
  openWelcome("quality");
  await title("How sharp should the picture be?");
  press("Skip");
  expect(await screen.findByText("Step 4 of 5")).toBeDefined();
  expect(sent(calls, "PUT", "/api/v1/quality/guide")).toEqual([]);
});
