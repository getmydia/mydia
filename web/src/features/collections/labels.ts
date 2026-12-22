/**
 * Translated text for collections: the catalogs (presets, section presets,
 * field definitions) and the rules validator carry English, so the web side
 * translates by key like Elixir's `PresetComponents`, `SectionLive.New` and
 * `CollectionLive.RuleLabels`. Unknown keys fall back to the server's text.
 */
import type { useT } from "../../i18n";

type T = ReturnType<typeof useT>;

export function typeLabel(t: T, type: string): string {
  return type === "smart" ? t("Smart") : t("Manual");
}

export function presetGroupLabel(t: T, group: string): string {
  const known: Record<string, string> = {
    Decades: t("Decades"),
    Genres: t("Genres"),
    Highlights: t("Highlights"),
    Series: t("Series"),
    Language: t("Language"),
  };
  return known[group] ?? group;
}

export function presetName(t: T, preset: { key: string; name: string }): string {
  const known: Record<string, string> = {
    decade_1980s: t("1980s"),
    decade_1990s: t("1990s"),
    decade_2000s: t("2000s"),
    decade_2010s: t("2010s"),
    decade_2020s: t("2020s"),
    genre_action: t("Action"),
    genre_comedy: t("Comedy"),
    genre_horror: t("Horror"),
    genre_science_fiction: t("Science Fiction"),
    genre_documentary: t("Documentary"),
    genre_animation: t("Animation"),
    highly_rated: t("Highly Rated"),
    recently_added: t("Recently Added"),
    ongoing_series: t("Ongoing Series"),
    completed_series: t("Completed Series"),
    foreign_language: t("Foreign Language"),
  };
  return known[preset.key] ?? preset.name;
}

export function presetDescription(t: T, preset: { key: string; description: string }): string {
  const known: Record<string, string> = {
    decade_1980s: t("Everything released between 1980 and 1989."),
    decade_1990s: t("Everything released between 1990 and 1999."),
    decade_2000s: t("Everything released between 2000 and 2009."),
    decade_2010s: t("Everything released between 2010 and 2019."),
    decade_2020s: t("Everything released between 2020 and 2029."),
    genre_action: t("Action titles from across your library."),
    genre_comedy: t("Comedies from across your library."),
    genre_horror: t("Horror titles from across your library."),
    genre_science_fiction: t("Science fiction and fantasy from across your library."),
    genre_documentary: t("Documentaries from across your library."),
    genre_animation: t("Animated titles from across your library."),
    highly_rated: t("Rated 8.0 or better."),
    recently_added: t("Added to your library in the last 30 days."),
    ongoing_series: t("Series that are still releasing new episodes."),
    completed_series: t("Series that have finished their run."),
    foreign_language: t("Titles whose original language is not English."),
  };
  return known[preset.key] ?? preset.description;
}

export function sectionPresetName(t: T, preset: { key: string; name: string }): string {
  const known: Record<string, string> = {
    anime: t("Anime"),
    cartoons: t("Cartoons"),
    documentaries: t("Documentaries"),
  };
  return known[preset.key] ?? preset.name;
}

export function sectionPresetDescription(
  t: T,
  preset: { key: string; description: string },
): string {
  const known: Record<string, string> = {
    anime: t("Japanese animation, movies and series, out of Movies and TV."),
    cartoons: t("Western animation, movies and series, out of Movies and TV."),
    documentaries: t("Anything tagged with the Documentary genre. Stays in Movies and TV."),
  };
  return known[preset.key] ?? preset.description;
}

/** The editor's field `<select>` (Elixir hardcodes these groups and order). */
export function fieldGroups(t: T): { label: string; fields: { name: string; label: string }[] }[] {
  return [
    {
      label: t("Basic"),
      fields: [
        { name: "category", label: t("Category") },
        { name: "type", label: t.pt("smart rule field", "Type") },
        { name: "year", label: t("Year") },
        { name: "title", label: t("Title") },
        { name: "monitored", label: t.pt("monitoring", "Monitored") },
      ],
    },
    {
      label: t("Metadata"),
      fields: [
        { name: "metadata.vote_average", label: t("Rating") },
        { name: "metadata.genres", label: t("Genre") },
        { name: "metadata.original_language", label: t("Language") },
        { name: "metadata.status", label: t.pt("smart rule field", "Status") },
      ],
    },
    { label: t("Dates"), fields: [{ name: "inserted_at", label: t("Date Added") }] },
  ];
}

/** `operator_label/2`: dates read before/after. */
export function operatorLabel(t: T, op: string, field: string): string {
  if (field === "inserted_at") {
    const date: Record<string, string> = {
      gt: t("after"),
      gte: t("on or after"),
      lt: t("before"),
      lte: t("on or before"),
    };
    if (date[op]) {
      return date[op];
    }
  }
  const known: Record<string, string> = {
    eq: t("equals"),
    gt: t("greater than"),
    gte: t("at least"),
    lt: t("less than"),
    lte: t("at most"),
    in: t("is one of"),
    not_in: t("is not one of"),
    contains: t("contains"),
    contains_any: t("contains any of"),
    between: t("between"),
    within_last: t("in the last (days)"),
  };
  return known[op] ?? op;
}

/** `RuleLabels.value_option/2`: fixed vocabularies translate, data (genres, languages) does not. */
export function valueOptionLabel(t: T, field: string, value: string, label: string): string {
  if (field === "type") {
    if (value === "movie") {
      return t("Movie");
    }
    if (value === "tv_show") {
      return t("TV Show");
    }
  }
  if (field === "category") {
    const known: Record<string, string> = {
      movie: t("Movie"),
      anime_movie: t.pt("media category", "Anime Movie"),
      cartoon_movie: t.pt("media category", "Cartoon Movie"),
      tv_show: t("TV Show"),
      anime_series: t.pt("media category", "Anime Series"),
      cartoon_series: t.pt("media category", "Cartoon Series"),
    };
    if (known[value]) {
      return known[value];
    }
  }
  if (field === "monitored") {
    if (value === "true") {
      return t("Yes (Monitored)");
    }
    if (value === "false") {
      return t("No (Not Monitored)");
    }
  }
  return label;
}

export function valuePlaceholder(t: T, op: string): string {
  if (op === "in" || op === "not_in" || op === "contains_any") {
    return t("value1, value2, ...");
  }
  if (op === "between") {
    return t("min, max");
  }
  return t("Value...");
}

const FIXED_ERRORS = [
  "Invalid JSON",
  "Rules must be a map or JSON string",
  "match_type must be 'all' or 'any'",
  "conditions must be a list",
  "sort must be an object",
  "limit must be a positive integer",
];

type Pattern = [RegExp, (m: string[], index: string) => string];

function conditionPatterns(t: T): Pattern[] {
  return [
    [/^field is required$/, (_m, i) => t("conditions[%{index}]: field is required", { index: i })],
    [
      /^unknown field '(.*)'$/s,
      ([f = ""], i) => t("conditions[%{index}]: unknown field '%{field}'", { index: i, field: f }),
    ],
    [
      /^operator is required$/,
      (_m, i) => t("conditions[%{index}]: operator is required", { index: i }),
    ],
    [
      /^unknown operator '(.*)'$/s,
      ([o = ""], i) =>
        t("conditions[%{index}]: unknown operator '%{operator}'", { index: i, operator: o }),
    ],
    [/^value is required$/, (_m, i) => t("conditions[%{index}]: value is required", { index: i })],
    [
      /^value must be a list for operator '(.*)'$/s,
      ([o = ""], i) =>
        t("conditions[%{index}]: value must be a list for operator '%{operator}'", {
          index: i,
          operator: o,
        }),
    ],
    [
      /^value must be a \[min, max\] list for 'between'$/,
      (_m, i) =>
        t("conditions[%{index}]: value must be a [min, max] list for 'between'", { index: i }),
    ],
    [/^must be an object$/, (_m, i) => t("conditions[%{index}]: must be an object", { index: i })],
    [
      /^within_last is only valid on date fields$/,
      (_m, i) => t("conditions[%{index}]: within_last is only valid on date fields", { index: i }),
    ],
    [
      /^(.*) within_last requires a positive whole number of days, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t(
          "conditions[%{index}]: %{field} within_last requires a positive whole number of days, got: %{value}",
          {
            index: i,
            field: f,
            value: v,
          },
        ),
    ],
    [
      /^invalid type value\(s\): (.*)\. Valid values: (.*)$/s,
      ([bad = "", valid = ""], i) =>
        t("conditions[%{index}]: invalid type value(s): %{invalid}. Valid values: %{valid}", {
          index: i,
          invalid: bad,
          valid: valid,
        }),
    ],
    [
      /^invalid type value '(.*)'\. Valid values: (.*)$/s,
      ([bad = "", valid = ""], i) =>
        t("conditions[%{index}]: invalid type value '%{invalid}'. Valid values: %{valid}", {
          index: i,
          invalid: bad,
          valid: valid,
        }),
    ],
    [
      /^(.*) requires text values, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t("conditions[%{index}]: %{field} requires text values, got: %{value}", {
          index: i,
          field: f,
          value: v,
        }),
    ],
    [
      /^(.*) requires a text value, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t("conditions[%{index}]: %{field} requires a text value, got: %{value}", {
          index: i,
          field: f,
          value: v,
        }),
    ],
    [
      /^(.*) between requires two numeric values$/s,
      ([f = ""], i) =>
        t("conditions[%{index}]: %{field} between requires two numeric values", {
          index: i,
          field: f,
        }),
    ],
    [
      /^(.*) requires numeric values, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t("conditions[%{index}]: %{field} requires numeric values, got: %{value}", {
          index: i,
          field: f,
          value: v,
        }),
    ],
    [
      /^(.*) requires a numeric value, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t("conditions[%{index}]: %{field} requires a numeric value, got: %{value}", {
          index: i,
          field: f,
          value: v,
        }),
    ],
    [
      /^(.*) requires true or false, got: (.*)$/s,
      ([f = "", v = ""], i) =>
        t("conditions[%{index}]: %{field} requires true or false, got: %{value}", {
          index: i,
          field: f,
          value: v,
        }),
    ],
  ];
}

/** `RuleLabels.validation_error/1`: one `SmartRules.validate/1` sentence, translated when known. */
export function validationError(t: T, error: string): string {
  if (FIXED_ERRORS.includes(error)) {
    return t(error);
  }
  const sortField = /^sort\.field '(.*)' is invalid$/s.exec(error)?.[1];
  if (sortField !== undefined) {
    return t("sort.field '%{value}' is invalid", { value: sortField });
  }
  const sortDirection = /^sort\.direction '(.*)' is invalid$/s.exec(error)?.[1];
  if (sortDirection !== undefined) {
    return t("sort.direction '%{value}' is invalid", { value: sortDirection });
  }
  const [, index, detail] = /^conditions\[(\d+)\]: (.*)$/s.exec(error) ?? [];
  if (index !== undefined && detail !== undefined) {
    for (const [re, build] of conditionPatterns(t)) {
      const c = re.exec(detail);
      if (c) {
        return build(c.slice(1), index);
      }
    }
  }
  return error;
}

/** `RuleLabels.invalid_rules_message/1`. */
export function invalidRulesMessage(t: T, errors: string[]): string {
  return t("Invalid smart rules: %{errors}", {
    errors: errors.map((e) => validationError(t, e)).join(", "),
  });
}

/**
 * A 422's message as Elixir flashes it: the server sends the changeset's
 * first message (`translate_error/1`'s msgid) or `Invalid rules: <errors>`.
 */
export function serverMessage(t: T, message: string | undefined, fallback: string): string {
  if (!message) {
    return fallback;
  }
  const rules = /^Invalid rules: (.*)$/s.exec(message)?.[1];
  if (rules !== undefined) {
    return invalidRulesMessage(t, [rules]);
  }
  return t(validationError(t, message));
}
