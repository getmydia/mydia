import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useParams } from "@tanstack/react-router";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { FlashBanner } from "../accounts/adminUi";
import { ListingPage } from "../library/ListingPage";
import { type Collection, checkStatus, refreshAll, ruleFieldsQuery, sectionQuery } from "./api";
import { Dialog } from "./CollectionDialog";
import { flashNext, useFlash } from "./flash";
import { HeroIcon } from "./heroIcons";

/**
 * `/sections/:id` (the section mode of Elixir `MediaLive.Index`): the
 * `/movies` listing over a pinned smart collection's rules, with its icon,
 * a rules error state and, for its owner, the section settings.
 */
export function SectionPage() {
  const t = useT();
  const { id } = useParams({ strict: false }) as { id: string };
  const [flash, setFlash] = useFlash();
  const [settings, setSettings] = useState(false);
  const query = useQuery(sectionQuery(id));
  const page = query.data;

  // A manual or unknown collection is not a section. Elixir flashes this on
  // its way home; the page says it in place.
  if (query.isSuccess && page === null) {
    return (
      <div role="alert" className="alert alert-error">
        <span>{t("That section is no longer available.")}</span>
        <Link to="/" className="btn btn-sm">
          {t("Home")}
        </Link>
      </div>
    );
  }
  if (!page) {
    return query.isPending ? <div className="skeleton h-10 w-64" /> : null;
  }
  const section = page.collection;

  return (
    <>
      {flash && (
        <div className="mb-4">
          <FlashBanner flash={flash} />
        </div>
      )}
      <ListingPage
        key={section.id}
        kind="movies"
        section={{
          id: section.id,
          name: section.name,
          icon: section.sidebar_icon,
          disabled: page.rules_error,
          header: page.rules_error && (
            <div id="section-rules-error" role="alert" className="alert alert-warning mt-3">
              <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
              <span>
                {t(
                  "This section's rules can't be read, so it has nothing to show. Edit the collection to fix them.",
                )}
              </span>
              <Link to="/collections/$id" params={{ id: section.id }} className="btn btn-sm">
                {t("Edit rules")}
              </Link>
            </div>
          ),
          actions: section.owned && (
            <button
              id="open-section-settings"
              type="button"
              className="btn btn-ghost btn-sm btn-circle"
              aria-label={t("Section settings")}
              title={t("Section settings")}
              onClick={() => setSettings(true)}
            >
              <HeroIcon name="cog-6-tooth" className="h-5 w-5" />
            </button>
          ),
        }}
      />
      {settings && (
        <SectionSettings section={section} onClose={() => setSettings(false)} onFlash={setFlash} />
      )}
    </>
  );
}

/** `section_settings_modal/1`: name, icon, exclusivity (when eligible), and unpinning. */
function SectionSettings({
  section,
  onClose,
  onFlash,
}: {
  section: Collection;
  onClose: () => void;
  onFlash: (f: { kind: "info" | "error"; text: string }) => void;
}) {
  const t = useT();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const fields = useQuery(ruleFieldsQuery);
  const [name, setName] = useState(section.name);
  const [icon, setIcon] = useState(section.sidebar_icon ?? "");
  const [exclusive, setExclusive] = useState(section.exclusive);
  const icons = fields.data?.sidebar_icons ?? [];

  const save = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.PATCH("/api/v1/collections/sections/{id}", {
        params: { path: { id: section.id } },
        body: {
          name,
          sidebar_icon: icon || null,
          exclusive: exclusive && section.exclusive_eligible,
        },
      });
      checkStatus(response, error);
    },
    onSuccess: () => {
      refreshAll(queryClient);
      onFlash({ kind: "info", text: t("Section updated") });
      onClose();
    },
    onError: () => onFlash({ kind: "error", text: t("Could not update the section") }),
  });
  const unpin = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/collections/{id}/pin", {
        params: { path: { id: section.id } },
      });
      checkStatus(response, error);
    },
    onSuccess: () => {
      refreshAll(queryClient);
      flashNext({ kind: "info", text: t("Section removed from the sidebar") });
      void navigate({ to: "/tv" });
    },
    onError: () => onFlash({ kind: "error", text: t("Could not remove the section") }),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };
  return (
    <Dialog
      id="section-settings-modal"
      onClose={onClose}
      title={t("Section settings")}
      actions={
        <>
          <button
            id="unpin-section"
            type="button"
            className="btn btn-ghost text-error"
            disabled={unpin.isPending}
            onClick={() => unpin.mutate()}
          >
            {t("Remove from sidebar")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="submit"
            form="section-settings-form"
            className="btn btn-primary"
            disabled={save.isPending}
          >
            {t("Save")}
          </button>
        </>
      }
    >
      <form id="section-settings-form" onSubmit={submit} className="space-y-3">
        <label className="form-control">
          <span className="label py-1 text-sm font-medium">{t("Name")}</span>
          <input
            type="text"
            className="input input-bordered w-full"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label className="form-control">
          <span className="label py-1 text-sm font-medium">{t("Icon")}</span>
          <select
            className="select select-bordered w-full"
            value={icon}
            onChange={(e) => setIcon(e.target.value)}
          >
            {!icons.includes(icon) && <option value={icon}>{icon}</option>}
            {icons.map((i) => (
              <option key={i} value={i}>
                {i}
              </option>
            ))}
          </select>
        </label>
        {section.exclusive_eligible && (
          <label className="label mt-4 cursor-pointer justify-start gap-3">
            <input
              id="section-exclusive-toggle"
              type="checkbox"
              className="toggle toggle-primary"
              checked={exclusive}
              onChange={(e) => setExclusive(e.target.checked)}
            />
            <span className="whitespace-normal">{t("Keep these out of Movies and TV")}</span>
          </label>
        )}
      </form>
    </Dialog>
  );
}
