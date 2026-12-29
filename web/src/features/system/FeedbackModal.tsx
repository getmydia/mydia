import { useMutation } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { Dialog } from "../small_admin/kit";

type FeedbackType = components["schemas"]["FeedbackType"];
type FeedbackFailure = components["schemas"]["FeedbackFailureDetail"];

const DISCUSSIONS_URL = "https://github.com/getmydia/mydia/discussions/new/choose";
type T = ReturnType<typeof useT>;

/** The relay's limit on the message, in UTF-8 bytes. */
const MESSAGE_LIMIT = 4096;
/** The size is only worth showing once the limit is in sight. */
const SHOW_SIZE_FROM = MESSAGE_LIMIT * 0.75;

class SendFailure extends Error {
  constructor(readonly detail?: Partial<FeedbackFailure>) {
    super("could not send feedback");
  }
}

function failureMessage(t: T, error: Error): string {
  const detail = error instanceof SendFailure ? error.detail : undefined;
  if (detail?.code === "rate_limited") {
    const seconds = detail.retry_after;
    if (seconds === null || seconds === undefined) {
      return t("Feedback is rate limited. Try again later.");
    }
    if (seconds < 60) {
      return t.nt(
        "Feedback is rate limited. Try again in %{count} second.",
        "Feedback is rate limited. Try again in %{count} seconds.",
        seconds,
      );
    }
    return t.nt(
      "Feedback is rate limited. Try again in about %{count} minute.",
      "Feedback is rate limited. Try again in about %{count} minutes.",
      Math.floor(seconds / 60),
    );
  }
  if (detail?.code === "unavailable") {
    return t("Feedback service is temporarily unavailable. Please try again later.");
  }
  return t("Could not send feedback. Please try again later.");
}

/**
 * "Send feedback" (`FeedbackComponents.feedback_modal/1`), opened from the
 * account menu. Unlike Elixir's, the type is a row of buttons and a failure
 * shows in the dialog, which keeps the text.
 */
export function FeedbackModal({ onClose }: { onClose: () => void }) {
  const t = useT();
  const [type, setType] = useState<FeedbackType | null>(null);
  const [message, setMessage] = useState("");
  const [contact, setContact] = useState("");
  const size = new TextEncoder().encode(message).length;
  const tooLong = size > MESSAGE_LIMIT;

  const firstType = useRef<HTMLInputElement>(null);
  useEffect(() => firstType.current?.focus(), []);

  const send = useMutation({
    mutationFn: async (body: components["schemas"]["SendFeedbackRequest"]) => {
      const { error, response } = await api.POST("/api/v1/system/feedback", { body });
      if (!response.ok) {
        // A 401 has another body, without a `code`.
        throw new SendFailure((error as { error?: Partial<FeedbackFailure> } | undefined)?.error);
      }
    },
    onSuccess: () => {
      flash("info", t("Thanks, feedback sent."));
      onClose();
    },
  });

  const ready = type !== null && message.trim() !== "" && !tooLong && !send.isPending;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (ready) {
      send.mutate({ type, message, contact: contact.trim() || null });
    }
  };
  const types: { value: FeedbackType; label: string }[] = [
    { value: "bug", label: t("Bug report") },
    { value: "idea", label: t("Idea") },
    { value: "question", label: t("Question") },
  ];

  return (
    <Dialog
      id="feedback-modal"
      title={t("Send feedback")}
      // Closing mid-send would hide whether it was sent.
      onCancel={send.isPending ? undefined : onClose}
      actions={
        <>
          <button
            type="button"
            className="btn btn-ghost"
            disabled={send.isPending}
            onClick={onClose}
          >
            {t("Cancel")}
          </button>
          <button type="submit" form="feedback-form" className="btn btn-primary" disabled={!ready}>
            {send.isPending && <span className="loading loading-spinner loading-sm" />}
            {t("Send feedback")}
          </button>
        </>
      }
    >
      <p className="mb-4 text-sm text-base-content/75">
        {t("You can either")}{" "}
        <a
          href={DISCUSSIONS_URL}
          target="_blank"
          rel="noopener noreferrer"
          className="link link-primary font-medium"
        >
          {t("start a GitHub discussion")}
        </a>{" "}
        {t("or send feedback directly through this form.")}
      </p>

      <form id="feedback-form" onSubmit={submit} className="space-y-4">
        {/* What is being sent cannot change until the answer is in. */}
        <fieldset disabled={send.isPending} className="min-w-0 space-y-4">
          <fieldset>
            <legend className="mb-1.5 text-sm font-medium">{t.pt("feedback", "Type")}</legend>
            <div className="join flex w-full">
              {types.map(({ value, label }, i) => (
                <input
                  key={value}
                  ref={i === 0 ? firstType : undefined}
                  type="radio"
                  name="feedback-type"
                  className="btn join-item flex-1 px-2"
                  aria-label={label}
                  checked={type === value}
                  onChange={() => setType(value)}
                />
              ))}
            </div>
          </fieldset>

          <div>
            <label htmlFor="feedback-message" className="mb-1.5 block text-sm font-medium">
              {t("Message")}
            </label>
            <textarea
              id="feedback-message"
              rows={6}
              className={`textarea w-full ${tooLong ? "textarea-error" : ""}`}
              placeholder={t(
                "What happened, what did you expect, or what would make Mydia better?",
              )}
              aria-invalid={tooLong}
              value={message}
              onChange={(e) => setMessage(e.target.value)}
            />
            {size >= SHOW_SIZE_FROM && (
              <div
                className={`mt-1 text-right text-xs ${tooLong ? "text-error" : "text-base-content/60"}`}
              >
                {t("%{size} / %{limit} bytes", { size, limit: MESSAGE_LIMIT })}
              </div>
            )}
          </div>

          <div>
            <label htmlFor="feedback-contact" className="mb-1.5 block text-sm font-medium">
              {t("Contact (optional)")}
            </label>
            <input
              id="feedback-contact"
              type="text"
              className="input w-full"
              placeholder={t("Email, GitHub handle, Discord, or anything you prefer")}
              value={contact}
              onChange={(e) => setContact(e.target.value)}
            />
          </div>
        </fieldset>

        {send.error && (
          <div role="alert" className="alert alert-error text-sm">
            {failureMessage(t, send.error)}
          </div>
        )}
      </form>

      <p className="mt-4 text-xs text-base-content/60">
        {t(
          "Your message and optional contact info are sent to the Mydia developer along with this instance's UUID and Mydia version. Your library, file paths, account, and request history are NOT sent.",
        )}
      </p>
    </Dialog>
  );
}
