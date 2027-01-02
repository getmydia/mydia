import { useQuery } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { AppLink, HeroIcon } from "../accounts/kit";
import { AdminPage } from "../indexers/adminChrome";
import { AnswerList, LibraryMatchView, LibrarySummaryView, SuggestionReasons } from "./GuideViews";
import {
  type GuideLibrary,
  type GuideStatus,
  guideLibraryQuery,
  guideQuery,
  sameAnswers,
} from "./guide";
import { QualityGuide } from "./QualityGuide";

/** `/admin/quality`: the guided setup, with the profile editor behind "Advanced". */
export function QualityPage() {
  const t = useT();
  const status = useQuery(guideQuery);
  const library = useQuery(guideLibraryQuery);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    document.title = `${t("Configuration - Quality")} · Mydia`;
  }, [t]);

  const close = () => setOpen(false);
  return (
    <AdminPage page="quality">
      {status.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {status.isPending && <span className="loading loading-spinner loading-lg text-primary/50" />}
      {status.data &&
        (open ? (
          <div className="mx-auto max-w-[800px]">
            <QualityGuide
              status={status.data}
              library={library.data ?? null}
              skippable={false}
              nav={{
                index: 0,
                total: 1,
                back: close,
                next: () => {
                  close();
                  showFlash({ kind: "info", text: t("Quality saved") });
                },
                finish: () => Promise.resolve(close()),
                savePrefs: () => Promise.resolve(),
              }}
            />
          </div>
        ) : (
          <Overview
            status={status.data}
            library={library.data}
            reading={library.isPending}
            onStart={() => setOpen(true)}
          />
        ))}
    </AdminPage>
  );
}

function Card({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="card bg-base-200">
      <div className="card-body gap-4 p-4 sm:p-6">
        <h2 className="text-lg font-semibold">{title}</h2>
        {children}
      </div>
    </section>
  );
}

function Overview({
  status,
  library,
  reading,
  onStart,
}: {
  status: GuideStatus;
  library: GuideLibrary | undefined;
  /** The library is still being analyzed for this page. */
  reading: boolean;
  onStart: () => void;
}) {
  const t = useT();
  const { answers, profile, default_profile_name: defaultName } = status;
  const suggestion = library?.suggestion;
  return (
    <div className="grid max-w-4xl gap-4">
      {answers && profile ? (
        <Card title={t("Your quality")}>
          <AnswerList answers={answers} />
          {profile.customized && (
            <p className="text-sm text-base-content/70">
              {t(
                "The profile “%{name}” was edited since. Changing your answers here replaces those edits.",
                { name: profile.name },
              )}
            </p>
          )}
          {!profile.is_default && (
            <div role="status" className="alert alert-warning">
              <span>
                {defaultName
                  ? t("New titles use the profile “%{name}” instead of these answers.", {
                      name: defaultName,
                    })
                  : t("New titles have no quality profile, so these answers are not used.")}
              </span>
            </div>
          )}
          {library?.current && <LibraryMatchView match={library.current} answers={answers} />}
          <button type="button" className="btn btn-primary self-start" onClick={onStart}>
            {t("Change my answers")}
          </button>
        </Card>
      ) : (
        <Card title={t("What quality do you want?")}>
          <p className="text-base-content/70">
            {t(
              "Answer a few questions about your screens, sound and disk space. Mydia picks the right releases from that, and shows how well your library matches.",
            )}
          </p>
          {defaultName && (
            <p className="text-sm text-base-content/70">
              {t("Until then, new titles use the profile “%{name}”.", { name: defaultName })}
            </p>
          )}
          <button type="button" className="btn btn-primary self-start" onClick={onStart}>
            {t("Get started")}
          </button>
        </Card>
      )}

      {reading && (
        <div className="flex items-center gap-2 p-2 text-sm text-base-content/60">
          <span className="loading loading-spinner loading-sm" />
          {t("Reading your library…")}
        </div>
      )}
      {library && suggestion && (
        <Card title={t("What your library looks like")}>
          <LibrarySummaryView summary={library.summary} />
          {answers && !sameAnswers(answers, suggestion.answers) && (
            <details className="text-sm">
              <summary className="cursor-pointer font-medium">
                {t("Answers that would suit it better")}
              </summary>
              <div className="mt-3 grid gap-3">
                <AnswerList answers={suggestion.answers} />
                <SuggestionReasons suggestion={suggestion} />
              </div>
            </details>
          )}
        </Card>
      )}

      <AppLink
        id="quality-advanced"
        to="/admin/quality/profiles"
        className="flex items-center gap-3 rounded-box border border-base-content/10 p-4 transition-colors hover:bg-base-200"
      >
        <HeroIcon name="wrench-screwdriver" className="size-5 shrink-0 text-base-content/60" />
        <span className="flex-1">
          <span className="font-medium">{t("Advanced: quality profiles")}</span>
          <span className="block text-sm text-base-content/60">
            {t("Edit every rule yourself, or keep separate profiles for some titles.")}
          </span>
        </span>
        <HeroIcon name="chevron-right" className="size-4 text-base-content/60" />
      </AppLink>
    </div>
  );
}
