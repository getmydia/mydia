import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { LANGUAGES, languageName } from "../../app/languages";
import { useT } from "../../i18n";
import { HeroIcon } from "../accounts/kit";
import { StepFrame, type StepNav } from "../onboarding/StepFrame";
import { AnswerList, LibraryMatchView, SuggestionReasons } from "./GuideViews";
import {
  type Answers,
  audioLanguageQuery,
  DEFAULT_ANSWERS,
  type GuideLibrary,
  type GuideStatus,
  guidePreviewQuery,
  guideQuery,
  type Question,
  questionsFor,
  saveAudioLanguage,
  saveGuide,
  withAnswer,
} from "./guide";
import { noteText, optionsFor, questionText } from "./guideText";

type Stage = "suggestion" | Question | "result";

/**
 * The guided quality setup: one question at a time, then what the answers
 * mean for the library. Onboarding shows it as one of its steps, and
 * `/admin/quality` on its own.
 */
export function QualityGuide({
  status,
  library,
  nav,
  skippable,
}: {
  status: GuideStatus;
  library: GuideLibrary | null;
  /** `back` leaves the guide from its first stage, `next` once it is saved. */
  nav: StepNav;
  skippable: boolean;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const suggestion = library?.suggestion ?? null;
  const [answers, setAnswers] = useState<Answers>(
    status.answers ?? suggestion?.answers ?? DEFAULT_ANSWERS,
  );
  const [language, setLanguage] = useState<string | null>(null);
  const [applyToLibrary, setApplyToLibrary] = useState(false);

  const questions = questionsFor(answers);
  const stages: Stage[] = [
    ...(suggestion ? (["suggestion"] as const) : []),
    ...questions,
    "result",
  ];
  const [stage, setStage] = useState<Stage>(stages[0] ?? "resolution");
  const save = useMutation({
    mutationFn: async () => {
      if (language !== null) {
        await saveAudioLanguage(language);
      }
      return saveGuide(answers, applyToLibrary);
    },
    onSuccess: (saved) => queryClient.setQueryData(guideQuery.queryKey, saved),
  });

  const index = stages.indexOf(stage);
  const before = stages[index - 1];
  const go = (to: Stage | undefined) => {
    if (to) {
      setStage(to);
    }
    // The frame must not go on to what follows the guide.
    return Promise.resolve(false);
  };
  const frame = {
    nav: { ...nav, back: before ? () => void go(before) : nav.back },
    skippable,
    busy: save.isPending,
  };

  if (stage === "suggestion" && suggestion) {
    return (
      <StepFrame
        key={stage}
        {...frame}
        title={t("This is what your library looks like")}
        intro={t(
          "Mydia read the files you already have. Use this as it is, or go through the questions one by one.",
        )}
        continueLabel={t("Use this")}
        onContinue={() => {
          setAnswers(suggestion.answers);
          return go("result");
        }}
      >
        <AnswerList answers={suggestion.answers} />
        <SuggestionReasons suggestion={suggestion} />
        <button
          type="button"
          className="btn btn-outline self-start"
          onClick={() => void go("resolution")}
        >
          {t("Answer the questions myself")}
        </button>
      </StepFrame>
    );
  }

  if (stage === "result" || stage === "suggestion") {
    return (
      <StepFrame
        key={stage}
        {...frame}
        title={t("Here is what Mydia will do")}
        intro={t("You can change this at any time in the admin pages, under Quality.")}
        continueLabel={t("Save")}
        onContinue={async () => {
          await save.mutateAsync();
          return true;
        }}
      >
        <fieldset disabled={save.isPending} className="contents">
          <Result
            answers={answers}
            onChange={(question) => void go(question)}
            others={status.titles_with_other_profile}
            applyToLibrary={applyToLibrary}
            onApplyToLibrary={setApplyToLibrary}
          />
        </fieldset>
      </StepFrame>
    );
  }

  const text = questionText(t, stage);
  return (
    <StepFrame
      key={stage}
      {...frame}
      title={text.title}
      intro={text.intro}
      continueLabel={t("Continue")}
      onContinue={() => go(stages[index + 1])}
    >
      <Options
        question={stage}
        answers={answers}
        limits={status.size_limits}
        suggested={suggestion?.answers ?? null}
        onPick={(value) => setAnswers((a) => withAnswer(a, stage, value))}
      />
      {stage === "audio" && <AudioLanguage picked={language} onPick={setLanguage} />}
      <p className="text-xs text-base-content/60">
        {t("Question %{n} of %{total}", {
          n: questions.indexOf(stage) + 1,
          total: questions.length,
        })}
      </p>
    </StepFrame>
  );
}

function Options({
  question,
  answers,
  limits,
  suggested,
  onPick,
}: {
  question: Question;
  answers: Answers;
  limits: GuideStatus["size_limits"];
  suggested: Answers | null;
  onPick: (value: string) => void;
}) {
  const t = useT();
  return (
    <fieldset className="grid gap-3">
      <legend className="sr-only">{questionText(t, question).title}</legend>
      {optionsFor(t, question, answers, limits).map(({ value, title, text }) => (
        <label
          key={value}
          className="flex cursor-pointer items-start gap-3 rounded-box border border-base-content/15 p-4 transition-colors hover:bg-base-200 has-checked:border-primary has-checked:bg-primary/10 has-focus-visible:outline-2 has-focus-visible:outline-primary"
        >
          <input
            type="radio"
            name={`quality-${question}`}
            value={value}
            className="radio radio-primary radio-sm mt-0.5"
            checked={answers[question] === value}
            aria-labelledby={`quality-${question}-${value}`}
            aria-describedby={`quality-${question}-${value}-text`}
            onChange={() => onPick(value)}
          />
          <span className="min-w-0 flex-1">
            <span className="flex flex-wrap items-center gap-2">
              <span id={`quality-${question}-${value}`} className="font-semibold">
                {title}
              </span>
              {suggested?.[question] === value && (
                <span className="badge badge-sm badge-soft badge-primary">
                  {t("Like your library")}
                </span>
              )}
            </span>
            <span
              id={`quality-${question}-${value}-text`}
              className="mt-0.5 block text-sm text-base-content/70"
            >
              {text}
            </span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

/** The server's audio language, saved with the answers when it was changed. */
function AudioLanguage({
  picked,
  onPick,
}: {
  picked: string | null;
  onPick: (value: string) => void;
}) {
  const t = useT();
  const setting = useQuery({ ...audioLanguageQuery, retry: false });
  if (!setting.data) {
    return null;
  }
  const value =
    picked ?? (typeof setting.data.value === "string" ? setting.data.value : "original");
  const listed = value === "original" || LANGUAGES.some(([code]) => code === value);
  return (
    <div>
      <label htmlFor="quality-audio-language" className="mb-1 block text-sm font-medium">
        {t("Spoken language")}
      </label>
      <select
        id="quality-audio-language"
        className="select w-full sm:w-72"
        value={value}
        disabled={!setting.data.editable}
        aria-describedby="quality-audio-language-help"
        onChange={(e) => onPick(e.target.value)}
      >
        <option value="original">{t("Original language")}</option>
        {!listed && <option value={value}>{languageName(value)}</option>}
        {LANGUAGES.map(([code, name]) => (
          <option key={code} value={code}>
            {name}
          </option>
        ))}
      </select>
      <p id="quality-audio-language-help" className="mt-1 text-xs text-base-content/60">
        {setting.data.editable
          ? t("You can choose another language for a single title on its page.")
          : t(
              "Set in the server's environment or configuration file, so it cannot be changed here.",
            )}
      </p>
    </div>
  );
}

function Result({
  answers,
  onChange,
  others,
  applyToLibrary,
  onApplyToLibrary,
}: {
  answers: Answers;
  onChange: (question: Question) => void;
  others: number;
  applyToLibrary: boolean;
  onApplyToLibrary: (apply: boolean) => void;
}) {
  const t = useT();
  const preview = useQuery(guidePreviewQuery(answers));
  return (
    <>
      <AnswerList answers={answers} onChange={onChange} />
      <p className="text-sm text-base-content/70">
        {t(
          "Mydia never downloads full discs, 3D versions, enlarged pictures or cinema recordings on its own.",
        )}
      </p>
      {preview.data && preview.data.rules.notes.length > 0 && (
        <ul className="grid gap-2">
          {preview.data.rules.notes.map((note) => (
            <li key={note} className="flex items-start gap-2 text-sm">
              <HeroIcon name="information-circle" className="mt-0.5 size-4 shrink-0 text-info" />
              <span>{noteText(t, note)}</span>
            </li>
          ))}
        </ul>
      )}
      {preview.isPending && (
        <div className="flex items-center gap-2 text-sm text-base-content/60">
          <span className="loading loading-spinner loading-sm" />
          {t("Comparing with your library…")}
        </div>
      )}
      {preview.isError && (
        <p role="alert" className="text-sm text-error">
          {t("Could not compare this with your library. You can still save it.")}
        </p>
      )}
      {preview.data && (
        <LibraryMatchView
          match={preview.data.library}
          answers={answers}
          everyTitle={applyToLibrary}
        />
      )}
      {preview.data && preview.data.library.checked > 0 && (
        <p className="text-sm text-base-content/70">
          {answers.upgrades === "never"
            ? t(
                "This also applies to titles you already have that use the default quality profile.",
              )
            : t(
                "This also applies to titles you already have that use the default quality profile, so Mydia may replace their files.",
              )}
        </p>
      )}
      {others > 0 && (
        <label className="flex cursor-pointer items-start gap-3 rounded-box bg-base-200 p-4">
          <input
            type="checkbox"
            className="checkbox checkbox-primary checkbox-sm mt-0.5"
            checked={applyToLibrary}
            aria-describedby="quality-apply-help"
            onChange={(e) => onApplyToLibrary(e.target.checked)}
          />
          <span>
            <span className="font-medium">{t("Use this for titles with another profile too")}</span>
            <span id="quality-apply-help" className="mt-0.5 block text-sm text-base-content/70">
              {t.nt(
                "%{count} title has a quality profile of its own and keeps it unless you check this.",
                "%{count} titles have a quality profile of their own and keep it unless you check this.",
                others,
              )}
            </span>
          </span>
        </label>
      )}
    </>
  );
}
