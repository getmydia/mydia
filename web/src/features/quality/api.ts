import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { check } from "../accounts/adminUi";

export type QualityStandards = {
  preferred_video_codecs?: string[] | null;
  preferred_audio_codecs?: string[] | null;
  preferred_audio_channels?: string[] | null;
  min_resolution?: string | null;
  max_resolution?: string | null;
  preferred_resolutions?: string[] | null;
  target_resolution?: string | null;
  target_audio?: boolean;
  preferred_sources?: string[] | null;
  excluded_sources?: string[] | null;
  movie_min_size_mb?: number | null;
  movie_max_size_mb?: number | null;
  episode_min_size_mb?: number | null;
  episode_max_size_mb?: number | null;
  hdr_formats?: string[] | null;
  require_hdr?: boolean | null;
  min_ratio?: number | null;
  freeleech_preference?: string | null;
};

export type ProfileFormatScore = {
  format_slug: string;
  score: number;
  reject: boolean;
};

export type QualityProfile = {
  id: string;
  name: string;
  description: string | null;
  upgrades_allowed: boolean;
  upgrade_until_score: number;
  min_upgrade_margin: number;
  grab_delay_hours: number;
  is_system: boolean;
  version: number;
  source_url: string | null;
  last_synced_at: string | null;
  quality_standards: QualityStandards | null;
  custom_format_scores: ProfileFormatScore[];
  is_default: boolean;
  inserted_at: string;
  updated_at: string;
};

export type QualityProfileInput = {
  name: string;
  description?: string | null;
  upgrades_allowed?: boolean;
  upgrade_until_score?: number;
  min_upgrade_margin?: number;
  grab_delay_hours?: number;
  quality_standards: QualityStandards;
};

export type QualityProfilePatch = {
  name?: string;
  description?: string;
  upgrades_allowed?: boolean;
  upgrade_until_score?: number;
  min_upgrade_margin?: number;
  grab_delay_hours?: number;
  quality_standards?: QualityStandards;
};

export type CustomFormat = {
  id: string | null;
  slug: string;
  name: string;
  description: string | null;
  patterns: string[];
  builtin: boolean;
  overridden: boolean;
};

export type CustomFormatInput = {
  name: string;
  slug?: string | null;
  description?: string | null;
  patterns: string[];
};

export type CustomFormatPatch = {
  name?: string;
  description?: string;
  patterns?: string[];
};

export type PatternTestResult =
  | { pattern: string; status: "match" }
  | { pattern: string; status: "miss" }
  | { pattern: string; status: "error"; message: string };

export type ScoreReleaseRequest = {
  release_name: string;
  profile_id?: string | null;
  media_type?: "movie" | "episode";
  size_bytes?: number | null;
  patterns?: string[];
};

export type ScoreReleaseResponse = {
  release_name: string;
  parsed: {
    resolution: string | null;
    source: string | null;
    codec: string | null;
    audio: string | null;
    hdr_format: string | null;
    dolby_vision: boolean;
    proper: boolean;
    repack: boolean;
    effective_resolution: string;
    trash_score: number;
    is_cam_tier: boolean;
  };
  quality_score: {
    score: number;
    breakdown: Record<string, number>;
    violations: string[];
  } | null;
  custom_formats: {
    score: number;
    reject: boolean;
    matched: string[];
    matched_details: { slug: string; name: string; score: number; reject: boolean }[];
  };
  limit_violation: string | null;
  rejected: boolean;
  pattern_results?: PatternTestResult[];
};

export const qualityProfilesKey = ["admin", "quality", "profiles"] as const;
export const customFormatsKey = ["admin", "quality", "custom-formats"] as const;

registerEventInvalidations("quality.profiles_changed", [[...qualityProfilesKey]]);
registerEventInvalidations("quality.custom_formats_changed", [[...customFormatsKey]]);
registerEventInvalidations("settings.config_reloaded", [[...qualityProfilesKey]]);

// Isolated client wrapper for `/api/v1/quality/*` routes until `gen:api` updates `schema.d.ts`.
type ApiResult<T> = Promise<{ data?: T; error?: unknown; response: Response }>;
type RawApi = {
  GET: <T>(path: string, init?: Record<string, unknown>) => ApiResult<T>;
  POST: <T>(path: string, init?: Record<string, unknown>) => ApiResult<T>;
  PATCH: <T>(path: string, init?: Record<string, unknown>) => ApiResult<T>;
  PUT: <T>(path: string, init?: Record<string, unknown>) => ApiResult<T>;
  DELETE: <T>(path: string, init?: Record<string, unknown>) => ApiResult<T>;
};
const rawApi = api as unknown as RawApi;

export const qualityProfilesQuery = {
  queryKey: qualityProfilesKey,
  queryFn: async () => {
    const { data, error, response } = await rawApi.GET<QualityProfile[]>(
      "/api/v1/quality/profiles",
    );
    check(response.ok, error);
    if (!data) {
      throw new Error("could not load quality profiles");
    }
    return data;
  },
};

export const customFormatsQuery = {
  queryKey: customFormatsKey,
  queryFn: async () => {
    const { data, error, response } = await rawApi.GET<CustomFormat[]>(
      "/api/v1/quality/custom-formats",
    );
    check(response.ok, error);
    if (!data) {
      throw new Error("could not load custom formats");
    }
    return data;
  },
};

export type QualityPreset = components["schemas"]["QualityPreset"];

/** The community profiles bundled with the server; they change only with a release. */
export const qualityPresetsQuery = queryOptions({
  queryKey: ["admin", "quality", "presets"] as const,
  staleTime: Number.POSITIVE_INFINITY,
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/quality/presets");
    check(response.ok, error);
    return data ?? [];
  },
});

export async function importQualityPreset(id: string): Promise<void> {
  const { error, response } = await api.POST("/api/v1/quality/presets/{id}/import", {
    params: { path: { id } },
  });
  check(response.ok, error);
}

export async function importProfileUrl(url: string): Promise<void> {
  const { error, response } = await api.POST("/api/v1/quality/profiles/import", { body: { url } });
  check(response.ok, error);
}

export async function createQualityProfile(body: QualityProfileInput): Promise<QualityProfile> {
  const { data, error, response } = await rawApi.POST<QualityProfile>("/api/v1/quality/profiles", {
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create quality profile");
  }
  return data;
}

export async function updateQualityProfile(
  id: string,
  body: QualityProfilePatch,
): Promise<QualityProfile> {
  const { data, error, response } = await rawApi.PATCH<QualityProfile>(
    "/api/v1/quality/profiles/{id}",
    {
      params: { path: { id } },
      body,
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update quality profile");
  }
  return data;
}

export async function deleteQualityProfile(id: string, force = false): Promise<void> {
  const { error, response } = await rawApi.DELETE<void>("/api/v1/quality/profiles/{id}", {
    params: { path: { id }, query: force ? { force: true } : undefined },
  });
  check(response.ok, error);
}

export async function setProfileScores(
  id: string,
  scores: ProfileFormatScore[],
): Promise<QualityProfile> {
  const { data, error, response } = await rawApi.PUT<QualityProfile>(
    "/api/v1/quality/profiles/{id}/scores",
    {
      params: { path: { id } },
      body: { scores },
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update custom format scores");
  }
  return data;
}

export async function setDefaultQualityProfile(profileId: string | null): Promise<void> {
  const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
    params: { path: { key: "media.default_quality_profile_id" } },
    body: { value: profileId ?? "" },
  });
  check(response.ok, error);
}

export async function createCustomFormat(body: CustomFormatInput): Promise<CustomFormat> {
  const { data, error, response } = await rawApi.POST<CustomFormat>(
    "/api/v1/quality/custom-formats",
    { body },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create custom format");
  }
  return data;
}

export async function updateCustomFormat(
  idOrSlug: string,
  body: CustomFormatPatch,
): Promise<CustomFormat> {
  const { data, error, response } = await rawApi.PATCH<CustomFormat>(
    "/api/v1/quality/custom-formats/{id}",
    {
      params: { path: { id: idOrSlug } },
      body,
    },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update custom format");
  }
  return data;
}

export async function deleteCustomFormat(idOrSlug: string): Promise<void> {
  const { error, response } = await rawApi.DELETE<void>("/api/v1/quality/custom-formats/{id}", {
    params: { path: { id: idOrSlug } },
  });
  check(response.ok, error);
}

export async function scoreRelease(body: ScoreReleaseRequest): Promise<ScoreReleaseResponse> {
  const { data, error, response } = await rawApi.POST<ScoreReleaseResponse>(
    "/api/v1/quality/score",
    { body },
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not score release");
  }
  return data;
}
