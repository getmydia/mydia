import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import { COUNTRIES, countryFlag } from "./countries";
import { type Item, type ItemActionsConfig, MediaRail, RailSkeleton } from "./DiscoverParts";
import type { TitleType } from "./discoverParams";

export type Service = { id: number; name: string };
type Provider = components["schemas"]["WatchProvider"];
type T = ReturnType<typeof useT>;

/** `RegionalSources.source`: one row of the country tab. */
export type Source = {
  param: string;
  kind: "in_cinemas" | "coming_soon" | "service";
  name?: string;
};

/** `RegionalSources.sources_for/3`: cinemas for movies, then the user's services. */
export function sourcesFor(country: string | null, services: Service[], type: TitleType): Source[] {
  if (!country) {
    return [];
  }
  const out: Source[] = [];
  if (type === "movie") {
    out.push(
      { param: "in_cinemas", kind: "in_cinemas" },
      { param: "coming_soon", kind: "coming_soon" },
    );
  }
  for (const s of services) {
    out.push({ param: `service-${s.id}`, kind: "service", name: s.name });
  }
  return out;
}

export const sourceLabel = (t: T, s: Source): string =>
  s.kind === "in_cinemas"
    ? t("In cinemas")
    : s.kind === "coming_soon"
      ? t("Coming soon")
      : t("Latest on %{service}", { service: s.name ?? "" });

/** The saved `discover_streaming_services` preference, ignoring malformed entries. */
export function savedServices(value: unknown): Service[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.flatMap((v) => {
    const id = (v as { id?: unknown } | null)?.id;
    const name = (v as { name?: unknown } | null)?.name;
    return typeof id === "number" && typeof name === "string" ? [{ id, name }] : [];
  });
}

/** `regional_rows/1`: the country tab's landing rows. */
export function RegionalRows({
  sources,
  type,
  hasServices,
  rows,
  retry,
  onOpenSettings,
  isIgnored,
  onIgnore,
  onUnignore,
  actions,
  onSelectReport,
  hidden,
}: {
  sources: Source[];
  type: TitleType;
  hasServices: boolean;
  rows: Record<string, { status: "loading" | "ok" | "error"; items: Item[] }>;
  retry: (param: string) => void;
  onOpenSettings: () => void;
  isIgnored: (item: Item) => boolean;
  onIgnore: (item: Item) => void;
  onUnignore: (item: Item) => void;
  actions?: ItemActionsConfig;
  onSelectReport?: (item: Item) => void;
  hidden: (item: Item) => boolean;
}) {
  const t = useT();
  return (
    <div id="discover-regional-rows" className="space-y-2">
      {!hasServices && (
        <div id="discover-services-prompt" className="card mb-6 bg-base-200">
          <div className="card-body flex-row items-center justify-between gap-4 py-4">
            <div>
              <h2 className="font-semibold">{t("Pick your streaming services")}</h2>
              <p className="text-sm text-base-content/60">
                {t("See the latest titles on the services you subscribe to.")}
              </p>
            </div>
            <button
              id="discover-services-prompt-open"
              type="button"
              className="btn btn-primary btn-sm"
              onClick={onOpenSettings}
            >
              {t("Pick services")}
            </button>
          </div>
        </div>
      )}
      {sources.map((source) => {
        const row = rows[source.param] ?? { status: "loading" as const, items: [] };
        const items = row.items.filter((i) => !hidden(i));
        return (
          <section key={source.param} id={`discover-row-${source.param}`} className="mb-6 md:mb-8">
            <div className="mb-3 flex items-center justify-between gap-3">
              <h2 className="truncate text-lg font-semibold md:text-xl">
                {sourceLabel(t, source)}
              </h2>
              <Link
                id={`discover-row-${source.param}-see-all`}
                to="/discover"
                search={
                  {
                    ...(type === "tv_show" ? { type } : {}),
                    category: "home",
                    source: source.param,
                  } as never
                }
                className="btn btn-ghost btn-sm"
              >
                {t("See all")} <HeroIcon name="arrow-right" className="ml-1 h-4 w-4" />
              </Link>
            </div>
            {row.status === "loading" ? (
              <RailSkeleton id={`discover-row-${source.param}-skeleton`} count={10} />
            ) : row.status === "error" ? (
              <div className="alert">
                <HeroIcon name="exclamation-triangle" className="h-5 w-5 text-warning" />
                <span>{t("Could not load this row.")}</span>
                <button
                  id={`discover-row-${source.param}-retry`}
                  type="button"
                  className="btn btn-sm"
                  onClick={() => retry(source.param)}
                >
                  {t("Retry")}
                </button>
              </div>
            ) : items.length === 0 ? (
              <p
                id={`discover-row-${source.param}-empty`}
                className="py-4 text-sm text-base-content/60"
              >
                {t("Nothing here right now.")}
              </p>
            ) : (
              <MediaRail
                id={`discover-row-${source.param}-rail`}
                items={items}
                actions={actions}
                isIgnored={isIgnored}
                onIgnore={onIgnore}
                onUnignore={onUnignore}
                onSelect={onSelectReport}
              />
            )}
          </section>
        );
      })}
    </div>
  );
}

/** `country_settings/1`: pick the home country and the streaming services to follow. */
export function CountrySettings({
  savedCountry,
  savedServices: saved,
  saving,
  onSave,
  onRemove,
  onClose,
}: {
  savedCountry: string | null;
  savedServices: Service[];
  saving: boolean;
  onSave: (country: string, services: Service[]) => void;
  onRemove: () => void;
  onClose: () => void;
}) {
  const t = useT();
  const [country, setCountry] = useState<string | null>(savedCountry);
  const [selected, setSelected] = useState<Set<number>>(() => new Set(saved.map((s) => s.id)));
  const providers = useQuery({
    queryKey: ["metadata", "regional-services", country],
    enabled: country !== null,
    staleTime: 3600_000,
    queryFn: async (): Promise<Provider[]> => {
      const { data, error } = await api.GET("/api/v1/metadata/regional/services", {
        params: { query: { country: country ?? "" } },
      });
      if (error || !data) {
        throw new Error("services failed");
      }
      return data;
    },
  });
  // A new country's services replace the ticks that it does not offer.
  const offered = providers.data;
  useEffect(() => {
    if (!offered) {
      return;
    }
    setSelected((prev) => new Set([...prev].filter((id) => offered.some((p) => p.id === id))));
  }, [offered]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!country) {
      return;
    }
    const ticked = (offered ?? [])
      .filter((p) => selected.has(p.id))
      .map((p) => ({ id: p.id, name: p.name }));
    // The services are only known once they load; before that, keep the saved ones for the saved country.
    onSave(country, offered ? ticked : country === savedCountry ? saved : []);
  };

  return (
    <div
      id="discover-country-settings"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="discover-country-settings-title"
    >
      <div className="modal-box max-w-2xl">
        <h3 id="discover-country-settings-title" className="text-lg font-bold">
          {t("Your country")}
        </h3>
        <p className="mt-1 text-sm text-base-content/60">
          {t("See what is in cinemas and on your streaming services where you live.")}
        </p>
        <form id="discover-country-settings-form" onSubmit={submit} className="mt-4 space-y-4">
          <label className="fieldset">
            <span className="fieldset-legend">{t("Country")}</span>
            <select
              name="country"
              className="select select-bordered w-full"
              aria-label={t("Country")}
              value={country ?? ""}
              onChange={(e) => setCountry(e.target.value || null)}
            >
              <option value="">{t("Pick a country")}</option>
              {COUNTRIES.map(([code, name]) => (
                <option key={code} value={code}>
                  {countryFlag(code)} {name}
                </option>
              ))}
            </select>
          </label>

          {country && (
            <div id="discover-country-settings-services">
              <span className="fieldset-legend">{t("Streaming services")}</span>
              {providers.isError ? (
                <div className="alert alert-warning">
                  <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
                  <span>{t("Could not load the services for this country.")}</span>
                  <button
                    id="discover-country-settings-retry"
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void providers.refetch()}
                  >
                    {t("Retry")}
                  </button>
                </div>
              ) : providers.data ? (
                <div className="filter flex max-h-64 flex-wrap gap-2 overflow-y-auto p-1">
                  {providers.data.map((p) => (
                    <input
                      key={p.id}
                      type="checkbox"
                      name="services[]"
                      value={p.id}
                      className="btn btn-sm"
                      aria-label={p.name}
                      checked={selected.has(p.id)}
                      onChange={(e) =>
                        setSelected((prev) => {
                          const next = new Set(prev);
                          if (e.target.checked) {
                            next.add(p.id);
                          } else {
                            next.delete(p.id);
                          }
                          return next;
                        })
                      }
                    />
                  ))}
                </div>
              ) : (
                <div className="flex justify-center py-6">
                  <span className="loading loading-spinner loading-md text-primary" />
                </div>
              )}
            </div>
          )}

          <div className="modal-action items-center">
            {savedCountry && (
              <button
                id="discover-country-settings-remove"
                type="button"
                className="btn btn-ghost mr-auto text-error"
                onClick={onRemove}
              >
                {t("Remove")}
              </button>
            )}
            <button
              id="discover-country-settings-cancel"
              type="button"
              className="btn btn-ghost"
              onClick={onClose}
            >
              {t("Cancel")}
            </button>
            <button
              id="discover-country-settings-save"
              type="submit"
              className="btn btn-primary"
              disabled={!country || saving}
            >
              {t("Save")}
            </button>
          </div>
        </form>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
