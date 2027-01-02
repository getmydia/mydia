import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { check } from "../accounts/adminUi";

type Schemas = components["schemas"];
export type Answers = Schemas["QualityGuideAnswers"];
export type Question = keyof Answers;
export type GuideStatus = Schemas["QualityGuideStatus"];
export type GuideLibrary = Schemas["QualityGuideLibrary"];
export type GuidePreview = Schemas["QualityGuidePreview"];
export type LibraryMatch = Schemas["QualityGuideMatch"];
export type Suggestion = Schemas["QualityGuideSuggestion"];

const guideKey = ["admin", "quality", "guide"] as const;
registerEventInvalidations("quality.profiles_changed", [[...guideKey]]);
registerEventInvalidations("settings.config_reloaded", [[...guideKey]]);

/** What most people want, for who has neither answers nor a library to read them off. */
export const DEFAULT_ANSWERS: Answers = {
  resolution: "1080p",
  size: "balanced",
  codec: "any",
  hdr: "sdr",
  audio: "any",
  upgrades: "target",
};

/** The questions that make sense after `answers`, in order. */
export function questionsFor(answers: Answers): Question[] {
  const uhd = answers.resolution === "prefer_2160p" || answers.resolution === "2160p";
  return [
    "resolution",
    "size",
    // 4K is x265 whatever the answer.
    ...(answers.resolution === "2160p" ? [] : (["codec"] as const)),
    ...(uhd ? (["hdr"] as const) : []),
    "audio",
    "upgrades",
  ];
}

/** `answers` with a question answered, and without what that rules out. */
export function withAnswer(answers: Answers, question: Question, value: string): Answers {
  const next: Answers = { ...answers, [question]: value };
  // As the server does: nobody releases 720p remuxes.
  return next.resolution === "720p" && next.size === "remux" ? { ...next, size: "high" } : next;
}

/** Whether two sets of answers make the same profile. */
export function sameAnswers(a: Answers, b: Answers): boolean {
  const questions = questionsFor(a);
  return (
    questions.length === questionsFor(b).length &&
    questions.every((question) => a[question] === b[question])
  );
}

export const guideQuery = queryOptions({
  queryKey: [...guideKey, "status"] as const,
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/quality/guide");
    check(response.ok, error);
    return data as GuideStatus;
  },
});

export const guideLibraryQuery = queryOptions({
  queryKey: [...guideKey, "library"] as const,
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/quality/guide/library");
    check(response.ok, error);
    return data as GuideLibrary;
  },
});

export const guidePreviewQuery = (answers: Answers) =>
  queryOptions({
    queryKey: [...guideKey, "preview", answers] as const,
    queryFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/quality/guide/preview", {
        body: answers,
      });
      check(response.ok, error);
      return data as GuidePreview;
    },
  });

export async function saveGuide(answers: Answers, applyToLibrary: boolean): Promise<GuideStatus> {
  const { data, error, response } = await api.PUT("/api/v1/quality/guide", {
    body: { answers, apply_to_library: applyToLibrary },
  });
  check(response.ok, error);
  return data as GuideStatus;
}

const AUDIO_LANGUAGE = "downloads.audio_language";

/** The server's "Download audio" setting, which the sound question shows too. */
export const audioLanguageQuery = queryOptions({
  queryKey: [...guideKey, "audio-language"] as const,
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/settings/general/{key}", {
      params: { path: { key: AUDIO_LANGUAGE } },
    });
    check(response.ok, error);
    return data ?? null;
  },
});

export async function saveAudioLanguage(value: string): Promise<void> {
  const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
    params: { path: { key: AUDIO_LANGUAGE } },
    body: { value },
  });
  check(response.ok, error);
}
