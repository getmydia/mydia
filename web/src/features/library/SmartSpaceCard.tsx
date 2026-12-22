import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useId, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { flash as toastFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { checkedData, checkStatus, collectionsKey } from "../collections/api";

export type ShowSmartSpace = components["schemas"]["ShowSmartSpace"];
type SmartSpaceRule = components["schemas"]["RuleBody"];
type Override = components["schemas"]["OverrideBody"];
type Keep = components["schemas"]["KeepBody"];
type T = ReturnType<typeof useT>;

const showSmartSpaceKey = (id: string) => [...collectionsKey, "smart-space", "show", id] as const;

const showSmartSpaceQuery = (id: string) => ({
  queryKey: showSmartSpaceKey(id),
  queryFn: async (): Promise<ShowSmartSpace> => {
    const { data, error, response } = await api.GET(
      "/api/v1/collections/smart-space/shows/{media_item_id}",
      { params: { path: { media_item_id: id } } },
    );
    return checkedData(response, data, error);
  },
});

/** `SmartSpaceComponents.due_label/1`: `next run`, else `Cleans up in N days` rounded up. */
export function dueLabel(t: T, eligibleAt: string, now = Date.now()): string {
  const seconds = (new Date(eligibleAt).getTime() - now) / 1000;
  if (seconds <= 0) {
    return t("next run");
  }
  const days = Math.max(Math.ceil(seconds / 86_400), 1);
  return t.nt("Cleans up in %{count} day", "Cleans up in %{count} days", days);
}

function ruleText(t: T, rule: SmartSpaceRule | null | undefined): string {
  if (!rule) {
    return t("off");
  }
  const unit = rule.unit === "episode" ? t("episode") : t("season");
  return `${unit}, ${t.nt("%{count} day", "%{count} days", rule.grace_days)}`;
}

/** `SmartSpaceComponents.menu_label/1`. */
export function smartSpaceMenuLabel(t: T, data: ShowSmartSpace): string {
  if (data.override?.mode === "off") {
    return t("Smart Space: Off");
  }
  if (data.override?.mode === "custom") {
    return t("Smart Space: Custom (%{rule})", { rule: ruleText(t, data.rule) });
  }
  if (!data.rule) {
    return t("Smart Space: Inherit (off)");
  }
  return t("Smart Space: Inherit (%{rule})", { rule: ruleText(t, data.rule) });
}

export function seasonDueAt(data: ShowSmartSpace, seasonNumber: number): string | null {
  return (
    data.due.find((c) => c.unit === "season" && c.season_number === seasonNumber)?.eligible_at ??
    null
  );
}

export function episodeDueAt(data: ShowSmartSpace, episodeId: string): string | null {
  return (
    data.due.find((c) => c.unit === "episode" && c.episode_ids.includes(episodeId))?.eligible_at ??
    null
  );
}

export function seasonKeep(data: ShowSmartSpace, seasonNumber: number): Keep | undefined {
  return data.keeps.find((k) => k.episode_id == null && k.season_number === seasonNumber);
}

export function episodeKeep(data: ShowSmartSpace, episodeId: string): Keep | undefined {
  return data.keeps.find((k) => k.episode_id === episodeId);
}

function parseGrace(value: string): number | null {
  const match = /^[+-]?\d+$/.exec(value.trim());
  return match ? Number(match[0]) : null;
}

type KeepTarget = { unit: "season"; seasonNumber: number } | { unit: "episode"; episodeId: string };

function keepIdFor(data: ShowSmartSpace, target: KeepTarget): string | null {
  return target.unit === "season"
    ? (seasonKeep(data, target.seasonNumber)?.id ?? null)
    : (episodeKeep(data, target.episodeId)?.id ?? null);
}

export type OverrideDraft = { mode: string; unit: string; graceDays: string };

export type SmartSpaceControls = {
  data: ShowSmartSpace;
  canKeep: boolean;
  busy: boolean;
  onKeepSeason: (seasonNumber: number) => void;
  onKeepEpisode: (episodeId: string) => void;
};

/** `MediaLive.Show.SmartSpaceEvents` and `SmartSpaceComponents`'s controls. */
export function useShowSmartSpace(id: string, enabled: boolean) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery({ ...showSmartSpaceQuery(id), enabled });
  const data = query.data;
  const refresh = () => queryClient.invalidateQueries({ queryKey: showSmartSpaceKey(id) });

  const keepMutation = useMutation({
    mutationFn: async ({ target, keepId }: { target: KeepTarget; keepId: string | null }) => {
      if (keepId) {
        const { error, response } = await api.DELETE("/api/v1/collections/smart-space/keeps/{id}", {
          params: { path: { id: keepId } },
        });
        checkStatus(response, error);
        return;
      }
      const { error, response } = await api.POST("/api/v1/collections/smart-space/keeps", {
        body: {
          media_item_id: id,
          unit: target.unit,
          season_number: target.unit === "season" ? target.seasonNumber : null,
          episode_id: target.unit === "episode" ? target.episodeId : null,
        },
      });
      checkStatus(response, error);
    },
    onError: () => toastFlash("error", t("Could not keep that.")),
    onSettled: () => void refresh(),
  });

  const overrideMutation = useMutation({
    mutationFn: async (draft: OverrideDraft) => {
      const custom = draft.mode === "custom";
      const body = custom
        ? { mode: draft.mode, unit: draft.unit, grace_days: parseGrace(draft.graceDays) }
        : { mode: draft.mode };
      const { error, response } = await api.PUT(
        "/api/v1/collections/smart-space/shows/{media_item_id}/override",
        { params: { path: { media_item_id: id } }, body },
      );
      checkStatus(response, error);
    },
    onSuccess: () => toastFlash("info", t("Smart Space setting saved")),
    onError: () => toastFlash("error", t("Could not save the Smart Space setting")),
    onSettled: () => void refresh(),
  });

  const toggle = (target: KeepTarget) => {
    if (!data) {
      return;
    }
    keepMutation.mutate({ target, keepId: keepIdFor(data, target) });
  };

  return {
    data,
    overrideMutation,
    busy: keepMutation.isPending,
    onKeepSeason: (seasonNumber: number) => toggle({ unit: "season", seasonNumber }),
    onKeepEpisode: (episodeId: string) => toggle({ unit: "episode", episodeId }),
  };
}

/** `SmartSpaceComponents.override_modal/1`. */
export function SmartSpaceOverrideModal({
  overrideRule,
  busy,
  onSave,
  onClose,
}: {
  overrideRule: Override | null | undefined;
  busy: boolean;
  onSave: (draft: OverrideDraft) => void;
  onClose: () => void;
}) {
  const t = useT();
  const title = useId();
  const [mode, setMode] = useState(overrideRule?.mode ?? "inherit");
  const [unit, setUnit] = useState(overrideRule?.unit ?? "season");
  const [graceDays, setGraceDays] = useState(String(overrideRule?.grace_days ?? 7));
  const custom = mode === "custom";
  const submit = (e: FormEvent) => {
    e.preventDefault();
    onSave({ mode, unit, graceDays });
  };
  const fieldClass = "label mb-1 text-sm font-medium text-base-content/80 whitespace-normal";
  const selectClass =
    "select w-full bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
  const inputClass = "input w-full bg-base-200/50 transition-colors duration-150 focus:bg-base-100";
  return (
    <div
      id="smart-space-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={title}
    >
      <div className="modal-box max-w-sm">
        <h3 id={title} className="mb-1 text-lg font-bold">
          {t("Smart Space")}
        </h3>
        <p className="mb-4 text-sm text-base-content/60">
          {t("Move this show's watched seasons or episodes to the trash after a grace period.")}
        </p>
        <form id="smart-space-override-form" onSubmit={submit}>
          <div>
            <label>
              <span className={fieldClass}>{t("For this show")}</span>
              <select
                id="smart_space_mode"
                name="smart_space[mode]"
                className={selectClass}
                value={mode}
                onChange={(e) => setMode(e.target.value)}
              >
                <option value="inherit">{t("Inherit the global setting")}</option>
                <option value="off">{t("Off")}</option>
                <option value="custom">{t("Custom")}</option>
              </select>
            </label>
          </div>
          <div id="smart-space-custom-fields" className={custom ? "" : "hidden"}>
            <div>
              <label>
                <span className={fieldClass}>{t("Clean up")}</span>
                <select
                  id="smart_space_unit"
                  name="smart_space[unit]"
                  className={selectClass}
                  value={unit}
                  onChange={(e) => setUnit(e.target.value)}
                >
                  <option value="season">{t("A season at a time")}</option>
                  <option value="episode">{t("Episode by episode")}</option>
                </select>
              </label>
            </div>
            <div>
              <label>
                <span className={fieldClass}>
                  {t("Days to wait after the last viewer finishes")}
                </span>
                <input
                  id="smart_space_grace_days"
                  name="smart_space[grace_days]"
                  type="number"
                  min="0"
                  className={inputClass}
                  value={graceDays}
                  onChange={(e) => setGraceDays(e.target.value)}
                />
              </label>
            </div>
          </div>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" id="smart-space-save" className="btn btn-primary" disabled={busy}>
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
