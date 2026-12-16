import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import { type Collection, type PresetCard, StatusFailure, checkStatus, collectionsKey, collectionsQuery, refreshAll } from "./api";
import { CollectionDialog, Dialog } from "./CollectionDialog";
import { flashNext, useFlash } from "./flash";
import { HeroIcon } from "./heroIcons";
import { presetDescription, presetGroupLabel, presetName, serverMessage, typeLabel } from "./labels";

const TYPE_BADGE: Record<string, string> = { smart: "badge-secondary", manual: "badge-primary" };

export function TypeBadge({ type, size = "badge-sm" }: { type: string; size?: string }) {
  const t = useT();
  return (
    <span className={`badge ${size} gap-1 ${TYPE_BADGE[type] ?? "badge-ghost"}`}>
      <HeroIcon name={type === "smart" ? "sparkles" : "folder"} className="h-3 w-3" />
      {typeLabel(t, type)}
    </span>
  );
}

/** `/collections` (Elixir `CollectionLive.Index`). */
export function CollectionsPage() {
  const t = useT();
  const navigate = useNavigate();
  const [view, setView] = useState<"grid" | "list">("grid");
  const [search, setSearch] = useState("");
  const [q, setQ] = useState("");
  const [type, setType] = useState<string | null>(null);
  const [visibility, setVisibility] = useState<string | null>(null);
  const [flash, setFlash] = useFlash();
  const [creating, setCreating] = useState(false);
  const [gallery, setGallery] = useState(false);

  useEffect(() => {
    document.title = `${t("Collections")} · Mydia`;
  }, [t]);
  useEffect(() => {
    const timer = setTimeout(() => setQ(search), 300);
    return () => clearTimeout(timer);
  }, [search]);

  const list = useQuery({ ...collectionsQuery({ type, visibility, q }), placeholderData: (previous) => previous });
  const collections = list.data ?? [];
  const empty = list.isSuccess && collections.length === 0;

  return (
    <div className="container mx-auto">
      <div className="mb-6 flex flex-col justify-between gap-4 md:flex-row md:items-center">
        <div>
          <h1 className="text-2xl font-bold">{t("Collections")}</h1>
          <p className="text-base-content/60">{t("Organize your media into custom groups")}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <ViewToggle view={view} onChange={setView} />
          <button id="browse-presets-button" type="button" className="btn btn-outline gap-2" onClick={() => setGallery(true)}>
            <HeroIcon name="squares-2x2" className="h-4 w-4" /> {t("Browse presets")}
          </button>
          <button type="button" className="btn btn-primary gap-2" onClick={() => setCreating(true)}>
            <HeroIcon name="plus" className="h-5 w-5" /> {t("New Collection")}
          </button>
        </div>
      </div>

      {flash && (
        <div className="mb-4">
          <FlashBanner flash={flash} />
        </div>
      )}

      <div className="mb-4 flex flex-col gap-3 md:mb-6 md:flex-row md:gap-4">
        <div className="flex-1">
          <input
            type="text"
            className="input input-bordered w-full"
            placeholder={t("Search collections...")}
            aria-label={t("Search collections...")}
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        </div>
        <div className="join">
          <select
            className="select select-bordered join-item"
            aria-label={t("All Types")}
            value={type ?? ""}
            onChange={(e) => setType(e.target.value || null)}
          >
            <option value="">{t("All Types")}</option>
            <option value="manual">{t("Manual")}</option>
            <option value="smart">{t("Smart")}</option>
          </select>
          <select
            className="select select-bordered join-item"
            aria-label={t("All Visibility")}
            value={visibility ?? ""}
            onChange={(e) => setVisibility(e.target.value || null)}
          >
            <option value="">{t("All Visibility")}</option>
            <option value="private">{t("Private")}</option>
            <option value="shared">{t("Shared")}</option>
          </select>
        </div>
      </div>

      {!empty && view === "grid" && (
        <ul
          id="collections-grid"
          aria-label={t("Collections")}
          className="grid grid-cols-2 gap-3 pb-6 sm:grid-cols-3 md:grid-cols-4 md:gap-4 md:pb-8 lg:grid-cols-5 xl:grid-cols-6"
        >
          {collections.map((c) => (
            <CollectionCard key={c.id} collection={c} />
          ))}
        </ul>
      )}
      {!empty && view === "list" && <CollectionList collections={collections} />}

      {empty && (
        <div id="empty-state" className="flex flex-col items-center justify-center py-16 text-center">
          <HeroIcon name="folder" className="mb-4 h-16 w-16 text-base-content/30" />
          <h3 className="mb-2 text-xl font-semibold text-base-content/70">{t("No collections found")}</h3>
          <p className="max-w-md text-base-content/50">{t("Create a collection to organize your media into custom groups.")}</p>
          <div className="mt-4 flex flex-wrap justify-center gap-2">
            <button type="button" className="btn btn-primary gap-2" onClick={() => setCreating(true)}>
              <HeroIcon name="plus" className="h-5 w-5" /> {t("Create your first collection")}
            </button>
            <button id="browse-presets-button-empty" type="button" className="btn btn-outline gap-2" onClick={() => setGallery(true)}>
              <HeroIcon name="squares-2x2" className="h-4 w-4" /> {t("Browse presets")}
            </button>
          </div>
        </div>
      )}

      {creating && (
        <CollectionDialog
          onClose={() => setCreating(false)}
          onFlash={(f) => (f.kind === "info" ? flashNext(f) : setFlash(f))}
          onSaved={(saved) => {
            setCreating(false);
            void navigate({ to: "/collections/$id", params: { id: saved.id } });
          }}
        />
      )}
      {gallery && <PresetGallery onClose={() => setGallery(false)} onFlash={setFlash} />}
    </div>
  );
}

function ViewToggle({ view, onChange }: { view: "grid" | "list"; onChange: (v: "grid" | "list") => void }) {
  const t = useT();
  const option = (value: "grid" | "list", label: string, icon: string) => (
    <label className={`btn btn-sm join-item ${view === value ? "btn-active" : "btn-ghost"}`} title={label}>
      <input
        type="radio"
        name="collections-view-mode"
        className="sr-only"
        aria-label={label}
        checked={view === value}
        onChange={() => onChange(value)}
      />
      <HeroIcon name={icon} className="h-4 w-4" />
    </label>
  );
  return (
    <div role="radiogroup" aria-label={t("View mode")} className="join">
      {option("grid", t("Grid"), "squares-2x2")}
      {option("list", t("List"), "list-bullet")}
    </div>
  );
}

/** `collection_card/1`. */
function CollectionCard({ collection: c }: { collection: Collection }) {
  const t = useT();
  return (
    <li className="group relative h-full">
      <div className="card h-full overflow-hidden bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl">
        <Link to="/collections/$id" params={{ id: c.id }} aria-label={c.name}>
          <figure className="relative aspect-[2/3] overflow-hidden bg-base-300">
            {c.poster_paths.length === 0 ? (
              <div className="flex h-full w-full flex-col items-center justify-center bg-gradient-to-br from-base-200 to-base-300">
                <HeroIcon name={c.type === "smart" ? "sparkles" : "folder"} className="h-16 w-16 text-base-content/20" />
              </div>
            ) : (
              <div className="hover-gallery h-full w-full">
                {c.poster_paths.map((p, i) => (
                  <img key={p} src={posterUrl(p, "w342")} alt={i === 0 ? t("Collection poster") : ""} loading="lazy" />
                ))}
              </div>
            )}
            <div className="absolute top-2 right-2 z-10 shadow-md">
              <TypeBadge type={c.type} />
            </div>
            {c.is_system && (
              <div className="badge badge-ghost badge-sm absolute top-2 left-2 z-10 gap-1 shadow-md">
                <HeroIcon name="star" className="h-3 w-3" />
              </div>
            )}
          </figure>
        </Link>
        {c.owned && !c.is_system && (
          <div className="absolute right-2 bottom-14 z-20 flex flex-col gap-1 opacity-0 transition-opacity duration-200 group-hover:opacity-100">
            <Link
              to="/collections/$id"
              params={{ id: c.id }}
              search={{ edit: true }}
              className="btn btn-circle btn-ghost btn-sm bg-base-100/90 shadow-lg"
              title={t("Edit Collection")}
              aria-label={t("Edit Collection")}
            >
              <HeroIcon name="pencil" className="h-4 w-4" />
            </Link>
          </div>
        )}
        <div className="card-body gap-1 p-3">
          <h3 className="line-clamp-2 text-sm font-semibold">{c.name}</h3>
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-base-content/70">{t.nt("%{count} item", "%{count} items", c.item_count)}</span>
            {c.visibility === "shared" && (
              <span className="badge badge-xs badge-outline gap-1">
                <HeroIcon name="globe-alt" className="h-3 w-3" /> {t("Shared")}
              </span>
            )}
          </div>
        </div>
      </div>
    </li>
  );
}

/** `collection_list/1` and `collection_row/1`. */
function CollectionList({ collections }: { collections: Collection[] }) {
  const t = useT();
  return (
    <div id="collections-list" className="card overflow-hidden bg-base-100 shadow-lg">
      <table className="table">
        <thead>
          <tr className="bg-base-200">
            <th className="w-14" />
            <th>{t("Name")}</th>
            <th className="hidden text-center md:table-cell">{t.pt("collection", "Type")}</th>
            <th className="hidden text-center lg:table-cell">{t("Items")}</th>
            <th className="hidden text-center lg:table-cell">{t("Visibility")}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {collections.map((c) => (
            <tr key={c.id} className="hover:bg-base-200/50">
              <td>
                {c.poster_paths[0] ? (
                  <img src={posterUrl(c.poster_paths[0], "w342")} alt="" loading="lazy" className="h-14 w-10 rounded bg-base-300 object-cover shadow-sm" />
                ) : (
                  <div className="flex h-14 w-10 items-center justify-center rounded bg-base-300 shadow-sm">
                    <HeroIcon name={c.type === "smart" ? "sparkles" : "folder"} className="h-5 w-5 text-base-content/30" />
                  </div>
                )}
              </td>
              <td>
                <div className="flex items-center gap-2">
                  <Link to="/collections/$id" params={{ id: c.id }} className="line-clamp-1 font-medium hover:text-primary">
                    {c.name}
                  </Link>
                  {c.is_system && (
                    <span className="badge badge-xs badge-ghost">
                      <HeroIcon name="star" className="h-3 w-3" />
                    </span>
                  )}
                </div>
                {c.description && <div className="line-clamp-1 text-sm text-base-content/60">{c.description}</div>}
              </td>
              <td className="hidden text-center md:table-cell">
                <TypeBadge type={c.type} />
              </td>
              <td className="hidden text-center text-base-content/70 lg:table-cell">{c.item_count}</td>
              <td className="hidden text-center lg:table-cell">
                {c.visibility === "shared" ? (
                  <span className="badge badge-sm badge-outline gap-1">
                    <HeroIcon name="globe-alt" className="h-3 w-3" /> {t("Shared")}
                  </span>
                ) : (
                  <span className="badge badge-sm badge-ghost gap-1">
                    <HeroIcon name="lock-closed" className="h-3 w-3" /> {t("Private")}
                  </span>
                )}
              </td>
              <td className="text-right">
                {c.owned && !c.is_system && (
                  <Link
                    to="/collections/$id"
                    params={{ id: c.id }}
                    search={{ edit: true }}
                    className="btn btn-circle btn-ghost btn-sm"
                    title={t("Edit Collection")}
                    aria-label={t("Edit Collection")}
                  >
                    <HeroIcon name="pencil" className="h-4 w-4" />
                  </Link>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** The preset gallery (`PresetComponents.preset_gallery/1`). */
function PresetGallery({ onClose, onFlash }: { onClose: () => void; onFlash: (f: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  // Keys added during this visit, a confirmation that the click landed.
  const [added, setAdded] = useState<Set<string>>(new Set());
  const catalog = useQuery({
    queryKey: [...collectionsKey, "presets"],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/collections/presets");
      checkStatus(response, error);
      return data!;
    },
  });
  const add = useMutation({
    mutationFn: async (key: string) => {
      const { data, error, response } = await api.POST("/api/v1/collections/presets/{key}", { params: { path: { key } } });
      checkStatus(response, error);
      return { key, collection: data! };
    },
    onSuccess: ({ key, collection }) => {
      setAdded((s) => new Set(s).add(key));
      onFlash({ kind: "info", text: t('Added "%{name}"', { name: collection.name }) });
      refreshAll(queryClient);
    },
    onError: (e) => {
      const message = e instanceof StatusFailure ? e.message : undefined;
      onFlash({
        kind: "error",
        text:
          message === "unknown preset"
            ? t("That preset is no longer available.")
            : serverMessage(t, message, t("Failed to create collection")),
      });
    },
  });
  const presets = catalog.data?.presets ?? [];
  return (
    <Dialog
      id="preset-gallery-modal"
      onClose={onClose}
      title={
        <div className="flex items-center gap-3">
          <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-primary/20">
            <HeroIcon name="squares-2x2" className="h-5 w-5 text-primary" />
          </div>
          <div>
            <h3 className="text-lg font-bold">{t("Browse presets")}</h3>
            <div className="text-xs font-normal text-base-content/60">{t("Common collections, ready to add")}</div>
          </div>
        </div>
      }
      actions={
        <button id="close-preset-gallery" type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Done")}
        </button>
      }
    >
      {catalog.isPending && <span className="loading loading-spinner loading-md" />}
      <div className="space-y-6">
        {(catalog.data?.groups ?? []).map((group) => {
          const inGroup = presets.filter((p) => p.group === group);
          if (inGroup.length === 0) return null;
          return (
            <section key={group} aria-label={presetGroupLabel(t, group)}>
              <h3 className="mb-3 text-sm font-semibold text-base-content/70">{presetGroupLabel(t, group)}</h3>
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {inGroup.map((p) => (
                  <PresetCardView key={p.key} preset={p} added={added.has(p.key)} onAdd={() => add.mutate(p.key)} busy={add.isPending} />
                ))}
              </div>
            </section>
          );
        })}
      </div>
    </Dialog>
  );
}

function PresetCardView({ preset, added, onAdd, busy }: { preset: PresetCard; added: boolean; onAdd: () => void; busy: boolean }) {
  const t = useT();
  return (
    <div
      id={`preset-card-${preset.key}`}
      className={`card card-compact border border-base-300 bg-base-200 transition-all duration-200 ${
        added ? "opacity-60" : "hover:border-primary/40 hover:shadow-md"
      }`}
    >
      <div className="card-body">
        <div className="flex items-start gap-3">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-primary/15">
            <HeroIcon name={preset.icon} className="h-5 w-5 text-primary" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="truncate text-sm font-semibold">{presetName(t, preset)}</div>
            <div className="line-clamp-2 text-xs text-base-content/60">{presetDescription(t, preset)}</div>
          </div>
        </div>
        <div className="mt-2 flex items-center justify-between gap-2">
          <span className="badge badge-ghost badge-sm">{t.nt("%{count} item", "%{count} items", preset.count)}</span>
          {added ? (
            <span id={`preset-added-${preset.key}`} className="text-xs font-medium text-success">
              <HeroIcon name="check" className="inline h-4 w-4 align-text-bottom" /> {t("Added")}
            </span>
          ) : (
            <button
              id={`preset-add-${preset.key}`}
              type="button"
              className="btn btn-primary btn-xs"
              disabled={busy}
              onClick={onAdd}
            >
              {t("Add")}
            </button>
          )}
        </div>
        {preset.added && !added && <div className="text-xs text-base-content/50">{t("You already have a collection with this name.")}</div>}
      </div>
    </div>
  );
}
