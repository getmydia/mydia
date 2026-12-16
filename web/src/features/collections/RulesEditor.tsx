import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { type Preview, type RuleFields, type RulesForm, ruleFieldsQuery } from "./api";
import { HeroIcon } from "./heroIcons";
import { fieldGroups, operatorLabel, validationError, valueOptionLabel, valuePlaceholder } from "./labels";

/** One editor row: `value` is always text, lists joined with ", " (Elixir's `value_string/1`). */
export type Condition = { field: string; operator: string; value: string };

export type Rules = {
  match_type: string;
  conditions: Condition[];
  sort_field: string;
  sort_direction: string;
  limit: string;
};

const DEFAULT_CONDITION: Condition = { field: "", operator: "eq", value: "" };
const MULTI = ["in", "not_in", "contains_any"];
/** `SmartRulesFields.get_operators/1` for a field it does not know. */
const GENERIC_OPERATORS = ["eq", "gt", "gte", "lt", "lte", "in", "not_in", "contains", "between"];

export const DEFAULT_RULES: Rules = {
  match_type: "all",
  conditions: [DEFAULT_CONDITION],
  sort_field: "",
  sort_direction: "desc",
  limit: "",
};

/** `value_list/1`. */
export function valueList(value: string): string[] {
  return value
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s !== "");
}

function valueString(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (Array.isArray(value)) return value.map(String).join(", ");
  return String(value);
}

/** `parse_existing_rules/2`: a stored rules map as editor state. */
export function rulesFromStored(stored: unknown): Rules {
  if (!stored || typeof stored !== "object") return DEFAULT_RULES;
  const r = stored as Record<string, unknown>;
  const conds = Array.isArray(r.conditions) ? r.conditions : [];
  const sort = (r.sort && typeof r.sort === "object" ? r.sort : {}) as Record<string, unknown>;
  return {
    match_type: typeof r.match_type === "string" ? r.match_type : "all",
    conditions:
      conds.length === 0
        ? [DEFAULT_CONDITION]
        : conds.map((c) => {
            const o = (c && typeof c === "object" ? c : {}) as Record<string, unknown>;
            return {
              field: typeof o.field === "string" ? o.field : "",
              operator: typeof o.operator === "string" ? o.operator : "eq",
              value: valueString(o.value),
            };
          }),
    sort_field: typeof sort.field === "string" ? sort.field : "",
    sort_direction: typeof sort.direction === "string" ? sort.direction : "desc",
    limit: r.limit === undefined || r.limit === null ? "" : String(r.limit),
  };
}

/** The API's `RulesForm`: multi-value operators send their list. */
export function toForm(rules: Rules): RulesForm {
  return {
    match_type: rules.match_type,
    conditions: rules.conditions.map((c) => ({
      field: c.field,
      operator: c.operator,
      value: MULTI.includes(c.operator) ? valueList(c.value) : c.value,
    })),
    sort_field: rules.sort_field,
    sort_direction: rules.sort_direction,
    limit: rules.limit,
  };
}

function operatorsFor(fields: RuleFields | undefined, field: string): string[] {
  return fields?.fields.find((f) => f.name === field)?.operators ?? GENERIC_OPERATORS;
}

/**
 * The smart rules editor (`smart_rules_editor/1`): match type, condition rows
 * (field, operator, value), sort and limit, plus a live preview of what the
 * rules match.
 */
export function RulesEditor({ rules, onChange }: { rules: Rules; onChange: (next: Rules) => void }) {
  const t = useT();
  const fields = useQuery(ruleFieldsQuery);
  const set = (patch: Partial<Rules>) => onChange({ ...rules, ...patch });
  const setCondition = (index: number, next: Condition) =>
    set({ conditions: rules.conditions.map((c, i) => (i === index ? next : c)) });

  const changeField = (index: number, field: string) => {
    const old = rules.conditions[index]!;
    if (field === old.field) return;
    // A new field resets the value and takes its first operator.
    if (field !== "") setCondition(index, { field, operator: operatorsFor(fields.data, field)[0] ?? "eq", value: "" });
    else setCondition(index, { ...old, field });
  };
  const changeOperator = (index: number, operator: string) => {
    const old = rules.conditions[index]!;
    // A list cannot follow a switch to a single-value operator: keep its first entry.
    const narrow = MULTI.includes(old.operator) && !MULTI.includes(operator);
    setCondition(index, { ...old, operator, value: narrow ? (valueList(old.value)[0] ?? "") : old.value });
  };
  const remove = (index: number) => {
    const next = rules.conditions.filter((_, i) => i !== index);
    set({ conditions: next.length === 0 ? [DEFAULT_CONDITION] : next });
  };

  return (
    <div className="space-y-4">
      <div className="card border border-base-300 bg-base-200/50">
        <div className="card-body p-3 sm:p-4">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2 sm:gap-3">
              <div className="hidden h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-secondary/20 sm:flex">
                <HeroIcon name="funnel" className="h-4 w-4 text-secondary" />
              </div>
              <label className="flex min-w-0 items-center gap-2">
                <span className="shrink-0 text-sm font-medium">{t("Match")}</span>
                <select
                  className="select select-sm select-bordered min-w-0 bg-base-100"
                  value={rules.match_type}
                  onChange={(e) => set({ match_type: e.target.value })}
                >
                  <option value="all">{t("all conditions")}</option>
                  <option value="any">{t("any condition")}</option>
                </select>
              </label>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-secondary btn-outline shrink-0 gap-1"
              onClick={() => set({ conditions: [...rules.conditions, DEFAULT_CONDITION] })}
            >
              <HeroIcon name="plus" className="h-4 w-4" /> {t("Add")}
            </button>
          </div>

          <ol className="space-y-2">
            {rules.conditions.map((c, index) => (
              <li
                key={index}
                aria-label={`${index + 1}`}
                className="grid grid-cols-[1.5rem_minmax(0,1fr)_auto] items-center gap-2 rounded-lg border border-base-300 bg-base-100 p-3 shadow-sm sm:flex"
              >
                <div className="badge badge-sm badge-ghost h-6 w-6 shrink-0 font-mono">{index + 1}</div>
                <select
                  aria-label={t("Select field...")}
                  className="select select-sm select-bordered w-full min-w-0 bg-base-100 sm:flex-1"
                  value={c.field}
                  onChange={(e) => changeField(index, e.target.value)}
                >
                  <option value="">{t("Select field...")}</option>
                  {fieldGroups(t).map((g) => (
                    <optgroup key={g.label} label={g.label}>
                      {g.fields.map((f) => (
                        <option key={f.name} value={f.name}>
                          {f.label}
                        </option>
                      ))}
                    </optgroup>
                  ))}
                </select>
                <select
                  className="select select-sm select-bordered w-full bg-base-100 max-sm:col-span-3 sm:w-32"
                  value={c.operator}
                  onChange={(e) => changeOperator(index, e.target.value)}
                >
                  {operatorsFor(fields.data, c.field).map((op) => (
                    <option key={op} value={op}>
                      {operatorLabel(t, op, c.field)}
                    </option>
                  ))}
                </select>
                <ValueInput fields={fields.data} condition={c} onChange={(value) => setCondition(index, { ...c, value })} />
                <button
                  type="button"
                  className="btn btn-ghost btn-sm btn-square text-base-content/50 hover:bg-error/10 hover:text-error max-sm:col-start-3 max-sm:row-start-1"
                  title={t("Remove condition")}
                  aria-label={t("Remove condition")}
                  disabled={rules.conditions.length <= 1}
                  onClick={() => remove(index)}
                >
                  <HeroIcon name="trash" className="h-4 w-4" />
                </button>
              </li>
            ))}
          </ol>
        </div>
      </div>

      <div className="card border border-base-300 bg-base-200/50">
        <div className="card-body p-3 sm:p-4">
          <div className="mb-3 flex items-center gap-3">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-primary/20">
              <HeroIcon name="arrows-up-down" className="h-4 w-4 text-primary" />
            </div>
            <span className="text-sm font-medium">{t("Sort & Limit")}</span>
            <span className="text-xs text-base-content/50">{t("(Optional)")}</span>
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <label className="form-control">
              <span className="label py-1 text-xs">{t("Sort by")}</span>
              <select
                className="select select-sm select-bordered w-full bg-base-100"
                value={rules.sort_field}
                onChange={(e) => set({ sort_field: e.target.value })}
              >
                <option value="">{t("Default order")}</option>
                <option value="title">{t("Title")}</option>
                <option value="year">{t("Year")}</option>
                <option value="rating">{t("Rating")}</option>
                <option value="added_date">{t("Date Added")}</option>
              </select>
            </label>
            <label className="form-control">
              <span className="label py-1 text-xs">{t("Direction")}</span>
              <select
                className="select select-sm select-bordered w-full bg-base-100"
                value={rules.sort_direction}
                onChange={(e) => set({ sort_direction: e.target.value })}
              >
                <option value="asc">{t("Ascending")}</option>
                <option value="desc">{t("Descending")}</option>
              </select>
            </label>
            <label className="form-control">
              <span className="label py-1 text-xs">{t("Max items")}</span>
              <input
                type="number"
                min={0}
                max={1000}
                placeholder={t("No limit")}
                className="input input-sm input-bordered w-full bg-base-100"
                value={rules.limit}
                onChange={(e) => set({ limit: e.target.value })}
              />
            </label>
          </div>
        </div>
      </div>

      <RulesPreview rules={rules} />
    </div>
  );
}

const inputClass = "max-sm:col-span-3 w-full min-w-0 bg-base-100 sm:flex-1";

function ValueInput({
  fields,
  condition: c,
  onChange,
}: {
  fields: RuleFields | undefined;
  condition: Condition;
  onChange: (value: string) => void;
}) {
  const t = useT();
  const def = fields?.fields.find((f) => f.name === c.field);
  const label = t("Value...");
  const options = (fields?.values[c.field] ?? []).map((o) => ({
    value: o.value,
    label: valueOptionLabel(t, c.field, o.value, o.label),
  }));

  if (def?.type === "enum") {
    const multi = MULTI.includes(c.operator);
    const stored = valueList(c.value);
    const selected = multi ? stored : stored.slice(0, 1);
    // A stored value the library no longer produces stays visible and selectable.
    const all = [...options, ...selected.filter((v) => !options.some((o) => o.value === v)).map((v) => ({ value: v, label: v }))];
    return multi ? (
      <select
        multiple
        size={4}
        aria-label={label}
        className={`select select-sm select-bordered ${inputClass}`}
        value={selected}
        onChange={(e) => onChange([...e.target.selectedOptions].map((o) => o.value).join(", "))}
      >
        {all.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    ) : (
      <select
        aria-label={label}
        className={`select select-sm select-bordered ${inputClass}`}
        value={selected[0] ?? ""}
        onChange={(e) => onChange(e.target.value)}
      >
        <option value="">{t("Select...")}</option>
        {all.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    );
  }
  if (def?.type === "boolean") {
    return (
      <select
        aria-label={label}
        className={`select select-sm select-bordered ${inputClass}`}
        value={c.value}
        onChange={(e) => onChange(e.target.value)}
      >
        <option value="">{t("Select...")}</option>
        {options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    );
  }
  if (def?.type === "number" && c.operator === "between") {
    return (
      <input
        type="text"
        aria-label={label}
        className={`input input-sm input-bordered ${inputClass}`}
        placeholder={def.input_opts?.step ? t("e.g. 7.0, 9.0") : t("e.g. 2000, 2024")}
        value={c.value}
        onChange={(e) => onChange(e.target.value)}
      />
    );
  }
  if (def?.type === "number") {
    return (
      <input
        type="number"
        aria-label={label}
        className={`input input-sm input-bordered ${inputClass}`}
        min={def.input_opts?.min ?? 1900}
        max={def.input_opts?.max ?? 2100}
        step={def.input_opts?.step ?? 1}
        value={c.value}
        onChange={(e) => onChange(e.target.value)}
      />
    );
  }
  if (def?.type === "date" && c.operator !== "within_last") {
    return (
      <input
        type="date"
        aria-label={label}
        className={`input input-sm input-bordered ${inputClass}`}
        value={/^\d{4}-\d{2}-\d{2}/.test(c.value) ? c.value.slice(0, 10) : c.value}
        onChange={(e) => onChange(e.target.value)}
      />
    );
  }
  return (
    <input
      type="text"
      aria-label={label}
      className={`input input-sm input-bordered ${inputClass}`}
      placeholder={valuePlaceholder(t, c.operator)}
      value={c.value}
      onChange={(e) => onChange(e.target.value)}
    />
  );
}

/** What the rules match right now (`POST /rules/preview`), debounced. */
function RulesPreview({ rules }: { rules: Rules }) {
  const t = useT();
  const [debounced, setDebounced] = useState(rules);
  useEffect(() => {
    const timer = setTimeout(() => setDebounced(rules), 300);
    return () => clearTimeout(timer);
  }, [rules]);
  const preview = useQuery({
    queryKey: ["collections", "preview", debounced],
    queryFn: async (): Promise<Preview> => {
      const { data, error } = await api.POST("/api/v1/collections/rules/preview", { body: toForm(debounced) });
      if (error || !data) throw new Error("could not preview", { cause: error });
      return data;
    },
    placeholderData: (previous) => previous,
  });
  const data = preview.data;
  return (
    <section aria-label={t("Preview Results")} className="card border border-base-300 bg-base-200/50">
      <div className="card-body gap-2 p-3 sm:p-4">
        <div className="flex items-center justify-between gap-2">
          <span className="text-sm font-medium">{t("Preview Results")}</span>
          {data && data.errors.length === 0 && (
            <span id="rules-preview-count" className="badge badge-ghost badge-sm">
              {t.nt("%{count} item", "%{count} items", data.count)}
            </span>
          )}
          {preview.isFetching && <span className="loading loading-spinner loading-xs" />}
        </div>
        {data && data.errors.length > 0 && (
          <ul className="text-xs text-error">
            {data.errors.map((e) => (
              <li key={e}>{validationError(t, e)}</li>
            ))}
          </ul>
        )}
        {data && data.errors.length === 0 && data.items.length > 0 && (
          <ul aria-label={t("Preview Results")} className="flex gap-2 overflow-x-auto pb-1">
            {data.items.map((item) => (
              <li key={item.id} className="w-14 shrink-0" title={item.title}>
                <img src={posterUrl(item.poster_path, "w185")} alt={item.title} loading="lazy" className="aspect-[2/3] w-full rounded object-cover" />
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
