/** `Mydia.Accounts.HomeLayout`: the Home widget catalog, role availability, defaults and layout. */

export type WidgetKey =
  | "hero"
  | "library_stats"
  | "system_health"
  | "quick_actions"
  | "recently_added"
  | "shelves"
  | "recently_added_movies"
  | "recently_added_tv"
  | "trending_movies"
  | "trending_tv"
  | "regional"
  | "episodes";

export type Widget = {
  key: WidgetKey;
  roles: "all" | string[];
  default: boolean;
  /** How much of a row the widget takes from `xl`: two adjacent halves share one. */
  span: "full" | "half";
};

/** The full catalog in display order. */
export const CATALOG: Widget[] = [
  { key: "hero", roles: "all", default: true, span: "full" },
  { key: "library_stats", roles: "all", default: true, span: "full" },
  { key: "system_health", roles: ["admin"], default: true, span: "half" },
  { key: "quick_actions", roles: "all", default: true, span: "half" },
  { key: "recently_added", roles: "all", default: true, span: "full" },
  { key: "shelves", roles: "all", default: true, span: "full" },
  { key: "recently_added_movies", roles: "all", default: false, span: "full" },
  { key: "recently_added_tv", roles: "all", default: false, span: "full" },
  { key: "trending_movies", roles: "all", default: true, span: "full" },
  { key: "trending_tv", roles: "all", default: true, span: "full" },
  { key: "regional", roles: "all", default: false, span: "full" },
  { key: "episodes", roles: "all", default: true, span: "full" },
];

const byKey = new Map(CATALOG.map((w) => [w.key as string, w]));

export const widgetOf = (key: string): Widget | undefined => byKey.get(key);

/** The catalog entries `role` may use (`available/1`; no role is a guest). */
export function available(role: string | null | undefined): Widget[] {
  return CATALOG.filter((w) => w.roles === "all" || w.roles.includes(role ?? "guest"));
}

/** The default visible keys, in catalog order. */
export const defaultKeys = (role: string | null | undefined): WidgetKey[] =>
  available(role)
    .filter((w) => w.default)
    .map((w) => w.key);

/**
 * `resolve/2`: a stored list becomes known, role-permitted, de-duplicated keys in stored
 * order; no list at all means the defaults, and an empty list stays empty.
 */
export function resolveWidgets(role: string | null | undefined, stored: unknown): WidgetKey[] {
  if (!Array.isArray(stored)) {
    return defaultKeys(role);
  }
  const allowed = new Set(available(role).map((w) => w.key as string));
  const out: WidgetKey[] = [];
  for (const key of stored) {
    if (typeof key === "string" && allowed.has(key) && !out.includes(key as WidgetKey)) {
      out.push(key as WidgetKey);
    }
  }
  return out;
}

/** `cells/1`: one `{key, span}` per widget; two adjacent halves stay halves, a lone half is full. */
export function cells(keys: WidgetKey[]): { key: WidgetKey; span: "full" | "half" }[] {
  const half = (k: WidgetKey) => widgetOf(k)?.span === "half";
  const out: { key: WidgetKey; span: "full" | "half" }[] = [];
  for (let i = 0; i < keys.length; i += 1) {
    const a = keys[i] as WidgetKey;
    const b = keys[i + 1];
    if (b !== undefined && half(a) && half(b)) {
      out.push({ key: a, span: "half" }, { key: b, span: "half" });
      i += 1;
    } else {
      out.push({ key: a, span: "full" });
    }
  }
  return out;
}

/** Available keys not in `visible`, in catalog order. */
export function hidden(role: string | null | undefined, visible: WidgetKey[]): WidgetKey[] {
  return available(role)
    .map((w) => w.key)
    .filter((k) => !visible.includes(k));
}

/** Removes `key` when visible, appends it otherwise. */
export function toggle(visible: WidgetKey[], key: WidgetKey): WidgetKey[] {
  return visible.includes(key) ? visible.filter((k) => k !== key) : [...visible, key];
}
