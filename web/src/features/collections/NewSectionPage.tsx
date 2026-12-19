import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { FlashBanner } from "../accounts/adminUi";
import { checkStatus, collectionsKey, refreshAll, StatusFailure } from "./api";
import { useFlash } from "./flash";
import { HeroIcon } from "./heroIcons";
import { sectionPresetDescription, sectionPresetName } from "./labels";

/** `/sections/new` (Elixir `SectionLive.New`): pick a section preset. */
export function NewSectionPage() {
  const t = useT();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useFlash();

  useEffect(() => {
    document.title = `${t("Add a section")} · Mydia`;
  }, [t]);

  const presets = useQuery({
    queryKey: [...collectionsKey, "section-presets"],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/collections/sections/presets");
      checkStatus(response, error);
      return data!;
    },
    staleTime: 60_000,
  });

  // The server returns the caller's pinned section of that name when there is one.
  const create = useMutation({
    mutationFn: async (preset: string) => {
      const { data, error, response } = await api.POST("/api/v1/collections/sections", {
        body: { preset },
      });
      checkStatus(response, error);
      return data!;
    },
    onSuccess: (section) => {
      refreshAll(queryClient);
      void navigate({ to: "/sections/$id", params: { id: section.id } });
    },
    onError: (e) =>
      setFlash({
        kind: "error",
        text:
          e instanceof StatusFailure && e.status === 422 && e.message === "unknown preset"
            ? t("That section type is not available.")
            : t("Could not create that section."),
      }),
  });

  return (
    <div className="mx-auto max-w-2xl py-8">
      <h1 className="mb-2 text-2xl font-bold">{t("Add a section")}</h1>
      <p className="mb-6 text-base-content/70">
        {t(
          "A section is a saved filter pinned to your sidebar. It is yours alone; nobody else's sidebar changes.",
        )}
      </p>
      {flash && (
        <div className="mb-4">
          <FlashBanner flash={flash} />
        </div>
      )}
      <ul className="space-y-3">
        {(presets.data ?? []).map((preset) => (
          <li key={preset.key}>
            <button
              id={`preset-${preset.key}`}
              type="button"
              disabled={create.isPending}
              onClick={() => create.mutate(preset.key)}
              className="card w-full bg-base-200 text-left transition-colors hover:bg-base-300"
            >
              <div className="card-body flex-row items-center gap-4 py-4">
                <HeroIcon name={preset.icon} className="h-8 w-8 shrink-0 text-primary" />
                <div>
                  <div className="font-semibold">{sectionPresetName(t, preset)}</div>
                  <div className="text-sm text-base-content/70">
                    {sectionPresetDescription(t, preset)}
                  </div>
                </div>
              </div>
            </button>
          </li>
        ))}
        <li>
          <Link
            id="preset-custom"
            to="/collections"
            className="card w-full bg-base-200 transition-colors hover:bg-base-300"
          >
            <div className="card-body flex-row items-center gap-4 py-4">
              <HeroIcon name="squares-2x2" className="h-8 w-8 shrink-0 text-primary" />
              <div>
                <div className="font-semibold">{t("Custom")}</div>
                <div className="text-sm text-base-content/70">
                  {t(
                    'Build a smart collection with your own rules, then use "Pin to sidebar" on it to add it here.',
                  )}
                </div>
              </div>
            </div>
          </Link>
        </li>
      </ul>
    </div>
  );
}
