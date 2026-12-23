import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { type Collection, checkedData, refreshAll, StatusFailure } from "./api";
import { HeroIcon } from "./heroIcons";
import { invalidRulesMessage, serverMessage, typeLabel } from "./labels";
import { DEFAULT_RULES, type Rules, RulesEditor, rulesFromStored, toForm } from "./RulesEditor";

/**
 * Elixir's `<.modal>` (`CoreComponents.modal/1`): a `<dialog open>` with the
 * title in an `h3`, a scrolling body, an actions row and a close button.
 */
export function Dialog({
  id,
  title,
  onClose,
  actions,
  boxClass,
  children,
}: {
  id: string;
  title?: ReactNode;
  onClose: () => void;
  actions?: ReactNode;
  boxClass?: string;
  children: ReactNode;
}) {
  const t = useT();
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <dialog
      id={id}
      open
      aria-labelledby={title ? `${id}-title` : undefined}
      className="modal px-3 pt-[calc(0.75rem+env(safe-area-inset-top,0px))] pb-[calc(0.75rem+env(safe-area-inset-bottom,0px))] sm:px-4"
    >
      <div
        className={`modal-box relative flex max-h-[calc(100dvh-1.5rem-env(safe-area-inset-top,0px)-env(safe-area-inset-bottom,0px))] w-full flex-col overflow-hidden p-4 sm:max-h-[calc(100dvh-3rem)] sm:p-6 ${boxClass ?? ""}`}
      >
        {title && (
          <h3 id={`${id}-title`} className="mb-3 shrink-0 pr-10 text-lg font-bold">
            {title}
          </h3>
        )}
        <div className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 py-2">{children}</div>
        {actions && (
          <div className="modal-action mt-4 shrink-0 border-t border-base-300 pt-3">{actions}</div>
        )}
        <button
          type="button"
          className="btn btn-circle btn-ghost btn-sm absolute top-2 right-2"
          onClick={onClose}
        >
          <HeroIcon name="x-mark" className="h-5 w-5" />
        </button>
      </div>
      <div className="modal-backdrop">
        <button type="button" onClick={onClose}>
          {t("close")}
        </button>
      </div>
    </dialog>
  );
}

function DialogTitle({
  icon,
  title,
  subtitle,
  smart,
}: {
  icon: string;
  title: string;
  subtitle: ReactNode;
  smart?: boolean;
}) {
  return (
    <div className="flex items-center gap-3">
      <div
        className={`flex h-10 w-10 items-center justify-center rounded-xl ${smart ? "bg-secondary/20" : "bg-primary/20"}`}
      >
        <HeroIcon name={icon} className={`h-5 w-5 ${smart ? "text-secondary" : "text-primary"}`} />
      </div>
      <div>
        <div className="text-lg font-bold">{title}</div>
        <div className="flex items-center gap-1 text-xs font-normal text-base-content/60">
          {subtitle}
        </div>
      </div>
    </div>
  );
}

type Draft = { type: string; name: string; description: string; visibility: string; rules: Rules };

/**
 * The create dialog (`CollectionLive.Index`'s new-collection modal) and the
 * edit dialog (`CollectionLive.Show`'s), one form: type only when creating,
 * visibility only for admins, the rules editor for smart collections.
 */
export function CollectionDialog({
  collection,
  onClose,
  onSaved,
  onFlash,
}: {
  /** The collection to edit; absent to create one. */
  collection?: Collection;
  onClose: () => void;
  onSaved: (saved: Collection) => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const admin = me.data?.role === "admin";
  const [draft, setDraft] = useState<Draft>(() => ({
    type: collection?.type ?? "manual",
    name: collection?.name ?? "",
    description: collection?.description ?? "",
    visibility: collection?.visibility ?? "private",
    rules: collection ? rulesFromStored(collection.rules) : DEFAULT_RULES,
  }));
  const set = (patch: Partial<Draft>) => setDraft((d) => ({ ...d, ...patch }));
  const smart = draft.type === "smart";

  const save = useMutation({
    mutationFn: async (): Promise<Collection> => {
      const rules = smart ? toForm(draft.rules) : null;
      if (!collection) {
        const { data, error, response } = await api.POST("/api/v1/collections", {
          body: {
            type: draft.type,
            name: draft.name,
            description: draft.description,
            visibility: admin ? draft.visibility : "private",
            rules,
          },
        });
        return checkedData(response, data, error);
      }
      if (rules) {
        // Elixir validates the rules before saving and flashes every error.
        const { data: preview } = await api.POST("/api/v1/collections/rules/preview", {
          body: rules,
        });
        if (preview && preview.errors.length > 0) {
          throw new RulesInvalid(preview.errors);
        }
      }
      const { data, error, response } = await api.PATCH("/api/v1/collections/{id}", {
        params: { path: { id: collection.id } },
        body: {
          name: draft.name,
          description: draft.description,
          visibility: admin ? draft.visibility : undefined,
          rules,
        },
      });
      return checkedData(response, data, error);
    },
    onSuccess: (saved) => {
      refreshAll(queryClient);
      onFlash({
        kind: "info",
        text: collection ? t("Collection updated") : t("Collection created successfully"),
      });
      onSaved(saved);
    },
    onError: (e) => onFlash({ kind: "error", text: saveError(e) }),
  });

  function saveError(e: unknown): string {
    if (e instanceof RulesInvalid) {
      return invalidRulesMessage(t, e.errors);
    }
    const status = e instanceof StatusFailure ? e.status : 0;
    if (!collection && status === 403) {
      return t("You don't have permission to create shared collections");
    }
    if (collection && status === 403) {
      return collection.is_system
        ? t("System collections cannot be edited")
        : t("You don't have permission to edit this collection");
    }
    const fallback = collection
      ? t("Failed to update collection")
      : t("Failed to create collection");
    return serverMessage(t, e instanceof StatusFailure ? e.message : undefined, fallback);
  }

  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };

  const formId = collection ? "edit-collection-form" : "new-collection-form";
  return (
    <Dialog
      id={collection ? "edit-collection-modal" : "new-collection-modal"}
      onClose={onClose}
      title={
        collection ? (
          <DialogTitle
            icon={smart ? "sparkles" : "pencil-square"}
            smart={smart}
            title={t("Edit Collection")}
            subtitle={
              <>
                <span className={`badge badge-xs ${smart ? "badge-secondary" : "badge-primary"}`}>
                  {typeLabel(t, draft.type)}
                </span>
                {collection.name}
              </>
            }
          />
        ) : (
          <DialogTitle
            icon="folder-plus"
            title={t("Create Collection")}
            subtitle={t("Organize your media into groups")}
          />
        )
      }
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" form={formId} className="btn btn-primary" disabled={save.isPending}>
            {collection ? (
              t("Save Changes")
            ) : (
              <>
                <HeroIcon name="plus" className="h-4 w-4" /> {t("Create Collection")}
              </>
            )}
          </button>
        </>
      }
    >
      <form id={formId} onSubmit={submit}>
        <div className="space-y-3">
          {!collection && <TypeSelector value={draft.type} onChange={(type) => set({ type })} />}
          <div className={`grid gap-3 ${admin ? "sm:grid-cols-2" : ""}`}>
            <div className="form-control">
              {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
              <label className="label py-1">
                <span className="label-text text-sm font-medium">{t("Name")}</span>
              </label>
              <input
                type="text"
                name="collection[name]"
                required
                className="input input-sm input-bordered w-full"
                placeholder={collection ? undefined : t("My Collection")}
                value={draft.name}
                onChange={(e) => set({ name: e.target.value })}
              />
            </div>
            {admin && (
              <div className="form-control">
                {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
                <label className="label py-1">
                  <span className="label-text text-sm font-medium">{t("Visibility")}</span>
                </label>
                <select
                  name="collection[visibility]"
                  className="select select-sm select-bordered w-full"
                  value={draft.visibility}
                  onChange={(e) => set({ visibility: e.target.value })}
                >
                  <option value="private">{t("Private")}</option>
                  <option value="shared">{t("Shared")}</option>
                </select>
              </div>
            )}
          </div>
          <div className="form-control">
            {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
            <label className="label py-1">
              <span className="label-text text-sm font-medium">{t("Description")}</span>
              <span className="label-text-alt text-xs">{t("Optional")}</span>
            </label>
            <input
              type="text"
              name="collection[description]"
              className="input input-sm input-bordered w-full"
              placeholder={t("What's this collection about?")}
              value={draft.description}
              onChange={(e) => set({ description: e.target.value })}
            />
          </div>
          {smart && (
            <>
              <div className="divider my-2 text-xs text-base-content/50">
                <HeroIcon name="sparkles" className="h-4 w-4" /> {t("Smart Rules")}
              </div>
              <RulesEditor rules={draft.rules} onChange={(rules) => set({ rules })} />
            </>
          )}
        </div>
      </form>
    </Dialog>
  );
}

class RulesInvalid extends Error {
  constructor(readonly errors: string[]) {
    super("invalid rules");
  }
}

/** `type_selector/1`. */
function TypeSelector({ value, onChange }: { value: string; onChange: (type: string) => void }) {
  const t = useT();
  const option = (type: "manual" | "smart", icon: string, title: string, hint: string) => {
    const on = value === type;
    const manual = type === "manual";
    const tone = on
      ? manual
        ? "border-primary bg-primary/10"
        : "border-secondary bg-secondary/10"
      : manual
        ? "border-base-300 hover:border-primary/50"
        : "border-base-300 hover:border-secondary/50";
    return (
      <label
        className={`flex flex-1 cursor-pointer items-center gap-3 rounded-lg border-2 p-3 transition-all sm:p-4 ${tone}`}
      >
        <input
          type="radio"
          name="collection[type]"
          value={type}
          className={`radio ${manual ? "radio-primary" : "radio-secondary"}`}
          checked={on}
          onChange={() => onChange(type)}
        />
        <div>
          <div className="flex items-center gap-2 font-medium">
            <HeroIcon name={icon} className="h-5 w-5" /> {title}
          </div>
          <div className="text-sm text-base-content/60">{hint}</div>
        </div>
      </label>
    );
  };
  return (
    <div className="flex flex-col gap-2">
      {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
      <label className="label">
        <span className="label-text font-medium">{t("Collection Type")}</span>
      </label>
      <div className="flex flex-col gap-2 sm:flex-row">
        {option("manual", "folder", t("Manual"), t("Curate items by hand, drag to reorder"))}
        {option("smart", "sparkles", t("Smart"), t("Auto-populate based on filter rules"))}
      </div>
    </div>
  );
}
