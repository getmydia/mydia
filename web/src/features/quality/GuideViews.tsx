import { useT } from "../../i18n";
import { AppLink } from "../accounts/kit";
import {
  type Answers,
  type GuideLibrary,
  type LibraryMatch,
  type Question,
  questionsFor,
  type Suggestion,
} from "./guide";
import { answerLabel, issueText, questionLabel, reasonText, valueLabel } from "./guideText";

/** What was answered, one line per question. */
export function AnswerList({
  answers,
  onChange,
}: {
  answers: Answers;
  onChange?: (question: Question) => void;
}) {
  const t = useT();
  return (
    <dl className="divide-y divide-base-content/10 rounded-box border border-base-content/10">
      {questionsFor(answers).map((question) => (
        <div key={question} className="flex items-center gap-3 px-4 py-2.5">
          <dt className="w-24 shrink-0 text-sm text-base-content/60">
            {questionLabel(t, question)}
          </dt>
          <dd className="flex min-w-0 flex-1 items-center justify-between gap-2">
            <span className="font-medium">{answerLabel(t, question, answers)}</span>
            {onChange && (
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                aria-label={t("Change: %{question}", { question: questionLabel(t, question) })}
                onClick={() => onChange(question)}
              >
                {t("Change")}
              </button>
            )}
          </dd>
        </div>
      ))}
    </dl>
  );
}

export function SuggestionReasons({ suggestion }: { suggestion: Suggestion }) {
  const t = useT();
  return (
    <div>
      <h2 className="mb-1 text-sm font-semibold">{t("Why this")}</h2>
      <ul className="list-disc space-y-0.5 pl-5 text-sm text-base-content/70">
        {suggestion.reasons.map((reason) => (
          <li key={reason.kind}>{reasonText(t, reason)}</li>
        ))}
      </ul>
    </div>
  );
}

/** How much of the library fits a set of answers, and what does not. */
export function LibraryMatchView({
  match,
  answers,
  everyTitle = false,
}: {
  match: LibraryMatch;
  answers: Answers;
  /** Count titles that have another quality profile as following this one. */
  everyTitle?: boolean;
}) {
  const t = useT();
  if (match.checked === 0) {
    return match.unchecked > 0 ? (
      <p className="text-sm text-base-content/70">
        {t("Mydia is still reading your files. Come back later to see how well they match.")}
      </p>
    ) : null;
  }
  const upgradable = match.upgradable - (everyTitle ? 0 : match.upgradable_elsewhere);
  // "Until it has what I asked for" is about the resolution and the sound.
  const leavesSome =
    answers.upgrades === "target" &&
    match.issues.some(({ issue }) => issue === "codec" || issue === "hdr");
  const percent = Math.floor((match.matching / match.checked) * 100);
  return (
    <section aria-label={t("Your library")} className="grid gap-3">
      <div>
        <div className="flex items-baseline justify-between gap-3">
          <h2 className="font-semibold">{t("%{percent}% of your library matches", { percent })}</h2>
          <span className="text-sm text-base-content/60">
            {t.nt("%{matching} of %{count} file", "%{matching} of %{count} files", match.checked, {
              matching: match.matching,
            })}
          </span>
        </div>
        <progress
          className="progress progress-primary mt-2 h-2 w-full"
          value={match.matching}
          max={match.checked}
          aria-label={t("%{percent}% of your library matches", { percent })}
        />
      </div>
      {match.issues.length > 0 && (
        <ul className="grid gap-x-6 gap-y-1 text-sm sm:grid-cols-2">
          {match.issues.map(({ issue, count }) => (
            <li key={issue} className="flex justify-between gap-3">
              <span className="text-base-content/70">{issueText(t, issue, answers)}</span>
              <span className="font-medium tabular-nums">{count}</span>
            </li>
          ))}
        </ul>
      )}
      {match.matching < match.checked && (
        <p className="text-sm text-base-content/70">
          {upgradable > 0
            ? t.nt(
                "Mydia looks for a better version of %{count} file, a few searches a day. Files that are sharper or bigger than you asked for stay.",
                "Mydia looks for better versions of %{count} files, a few searches a day. Files that are sharper or bigger than you asked for stay.",
                upgradable,
              )
            : answers.upgrades !== "never"
              ? t("None of them needs replacing.")
              : t("They all stay as they are, because upgrades are off.")}
          {leavesSome && (
            <> {t("A file is not replaced only for its video format or its missing HDR.")}</>
          )}
        </p>
      )}
      {match.examples.length > 0 && (
        <details className="text-sm">
          <summary className="cursor-pointer font-medium">{t("Some titles that differ")}</summary>
          <ul className="mt-2 grid gap-1">
            {match.examples.map((example) => (
              <li key={example.item_id}>
                <AppLink to={`/media/${example.item_id}`} className="link link-hover font-medium">
                  {example.title}
                </AppLink>{" "}
                <span className="text-base-content/60">
                  {example.issues.map((issue) => issueText(t, issue, answers)).join(" · ")}
                </span>
              </li>
            ))}
          </ul>
        </details>
      )}
      {match.unchecked > 0 && (
        <p className="text-xs text-base-content/60">
          {t.nt(
            "%{count} file is not analyzed yet and not counted.",
            "%{count} files are not analyzed yet and not counted.",
            match.unchecked,
          )}
        </p>
      )}
    </section>
  );
}

/** A share in percent that is only 0 or 100 when it really is none or all. */
function share(count: number, total: number): string {
  const percent = Math.round((count / total) * 100);
  if (percent === 0 && count > 0) {
    return "<1%";
  }
  return percent === 100 && count < total ? ">99%" : `${percent}%`;
}

/** What the library's files are like: one list of shares for each property. */
export function LibrarySummaryView({ summary }: { summary: GuideLibrary["summary"] }) {
  const t = useT();
  const total = summary.movies + summary.episodes;
  const groups = [
    { title: t("Resolution"), values: summary.resolutions },
    { title: t("Video format"), values: summary.video_codecs },
    { title: t("HDR"), values: summary.hdr },
    { title: t("Sound"), values: summary.audio },
  ];
  return (
    <div className="grid gap-6 sm:grid-cols-2">
      {groups.map(({ title, values }) => (
        <div key={title}>
          <h3 className="mb-2 text-sm font-medium text-base-content/60">{title}</h3>
          <ul className="grid gap-2">
            {values.slice(0, 5).map(({ value, count }) => (
              <li key={value} className="grid grid-cols-[6rem_1fr_3rem] items-center gap-2 text-sm">
                <span className="truncate">{valueLabel(t, value)}</span>
                <progress
                  className="progress progress-primary h-2"
                  value={count}
                  max={total}
                  aria-label={valueLabel(t, value)}
                />
                <span className="text-right tabular-nums">{share(count, total)}</span>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </div>
  );
}
