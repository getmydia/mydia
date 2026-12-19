import { BOOTSTRAP, type stubApi, user } from "../../test/app";

export const MANUAL = "00000000-0000-4000-8000-00000000c001";
export const SMART = "00000000-0000-4000-8000-00000000c002";
export const MATRIX = "00000000-0000-4000-8000-00000000a001";
export const AKIRA = "00000000-0000-4000-8000-00000000a002";

export function collection(over: Record<string, unknown> = {}) {
  return {
    id: MANUAL,
    name: "Weekend",
    description: null,
    type: "manual",
    visibility: "private",
    is_system: false,
    owned: true,
    pinned: false,
    exclusive: false,
    exclusive_eligible: false,
    item_count: 2,
    poster_paths: ["/matrix.jpg"],
    rules: null,
    sidebar_icon: null,
    sort_order: "position",
    ...over,
  };
}

export const RULE_FIELDS = {
  fields: [
    {
      name: "type",
      label: "Type",
      group: "Basic",
      type: "enum",
      operators: ["eq", "in", "not_in"],
      has_values: true,
    },
    {
      name: "year",
      label: "Year",
      group: "Basic",
      type: "number",
      operators: ["eq", "gt", "gte", "lt", "lte", "between"],
      has_values: false,
    },
    {
      name: "title",
      label: "Title",
      group: "Basic",
      type: "text",
      operators: ["eq", "contains"],
      has_values: false,
    },
  ],
  operators: [],
  sidebar_icons: ["hero-sparkles", "hero-film", "hero-tv"],
  sort_fields: ["title", "year", "rating", "added_date"],
  values: {
    type: [
      { value: "movie", label: "Movie" },
      { value: "tv_show", label: "TV Show" },
    ],
  },
};

export function base(role: "admin" | "user" = "admin", extra: Parameters<typeof stubApi>[0] = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 2, tv_shows: 5 } },
    "GET /api/v1/collections/sections": { body: [] },
    "GET /api/v1/collections/rules/fields": { body: RULE_FIELDS },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}
