import { useMutation, useQueryClient } from "@tanstack/react-query";
import QRCode from "qrcode";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { Hero } from "../small_admin/Hero";
import { Dialog } from "../small_admin/kit";
import { type Claim, devicesKey, statusKey } from "./queries";

/** Mirrors the claim lifetime of `Claims::generate`; the countdown ring is a share of it. */
const CLAIM_LIFETIME_SECONDS = 300;

const countdownPercent = (seconds: number) =>
  seconds <= 0 ? 0 : Math.min(100, Math.round((seconds / CLAIM_LIFETIME_SECONDS) * 100));

function formatCountdown(t: ReturnType<typeof useT>, seconds: number): string {
  if (seconds <= 0) {
    return t("Expired");
  }
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The QR of the claim's `qr` JSON. A payload too big for a QR code leaves it out; the code still shows. */
function Qr({ claim }: { claim: Claim }) {
  const t = useT();
  const [svg, setSvg] = useState<string | null>(null);
  const content = JSON.stringify(claim.qr);
  useEffect(() => {
    let live = true;
    QRCode.toString(content, { type: "svg", width: 180, margin: 0 }).then(
      (s) => live && setSvg(s),
      () => live && setSvg(null),
    );
    return () => {
      live = false;
    };
  }, [content]);
  if (!svg) {
    return null;
  }
  return (
    <div className="flex flex-col items-center gap-2">
      <div
        role="img"
        aria-label={t("Pairing QR code")}
        data-testid="pairing-qr"
        data-content={content}
        className="rounded-box bg-white p-3 shadow-md"
        // biome-ignore lint/security/noDangerouslySetInnerHtml: the SVG is generated locally by the qrcode library from the claim JSON, not taken from user or server HTML
        dangerouslySetInnerHTML={{ __html: svg }}
      />
    </div>
  );
}

function errorText(t: ReturnType<typeof useT>, status: number): string {
  if (status === 403) {
    return t("Remote access is turned off on this server. Ask an administrator to turn it on.");
  }
  if (status === 503) {
    return t("P2P service is still starting up. Please try again in a moment.");
  }
  if (status === 429) {
    return t("Too many requests. Please wait a minute and try again.");
  }
  return t("Could not connect to the relay service. Check your connection and try again.");
}

/**
 * The pairing dialog (`PairingComponents.pairing_card/1`), mounted once by the
 * shell and opened through `PairingContext`. The claim
 * outlives closing the modal, as in Elixir, until it expires or is consumed.
 */
export function PairingModal({
  open,
  onClose,
  onNotice,
}: {
  open: boolean;
  onClose: () => void;
  onNotice: (text: string) => void;
}) {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const [claim, setClaim] = useState<Claim | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());

  const generate = useMutation({
    mutationFn: async () => {
      const { data, response } = await api.POST("/api/v1/remote-access/claims");
      if (!data) {
        throw new Error(String(response.status));
      }
      return data;
    },
    onMutate: () => setError(null),
    onSuccess: (c) => {
      setNow(Date.now());
      setClaim(c);
    },
    onError: (e) => {
      setClaim(null);
      setError(errorText(t, Number(e.message)));
      if (e.message === "403") {
        void queryClient.invalidateQueries({ queryKey: statusKey });
      }
    },
  });

  // Opening without a live claim generates one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: generate a claim only when the modal opens
  useEffect(() => {
    if (open && !claim && !generate.isPending) {
      generate.mutate();
    }
  }, [open]);

  const remaining = claim
    ? Math.max(0, Math.ceil((new Date(claim.expires_at).getTime() - now) / 1000))
    : 0;
  useEffect(() => {
    if (!claim) {
      return;
    }
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [claim]);
  useEffect(() => {
    if (claim && remaining <= 0) {
      setClaim(null);
      // Shown in the dialog only: the shell keeps this mounted on every page,
      // and a code nobody is looking at expires silently.
      setError(t("Pairing code expired"));
    }
  }, [claim, remaining, t]);

  // The event carries the owner, not the code: this user's one open claim is the one used.
  useEventPayload("remote_access.claim_consumed", (payload) => {
    if (!claim || (payload as { user_id?: string }).user_id !== me.data?.id) {
      return;
    }
    setClaim(null);
    onClose();
    onNotice(t("Device connected."));
    void queryClient.invalidateQueries({ queryKey: devicesKey });
  });

  if (!open) {
    return null;
  }
  const warm = remaining > 60;
  return (
    <Dialog
      id="pairing-modal"
      onCancel={onClose}
      title={
        <span className="flex items-center gap-3">
          <span className="w-10 h-10 rounded-xl bg-primary/10 flex items-center justify-center">
            <Hero name="device-phone-mobile" className="w-5 h-5 text-primary" />
          </span>
          <span>
            <span className="block text-lg font-semibold">{t("Pair a player")}</span>
            <span className="block text-sm font-normal text-base-content/50">
              {t("Open the Mydia app to connect")}
            </span>
          </span>
        </span>
      }
    >
      {claim ? (
        <div className="space-y-5 pt-4">
          {/* The QR carries the node address, so it keeps working when relay registration failed. */}
          <Qr claim={claim} />
          {claim.relay_registered && (
            <div className="flex items-center gap-3">
              <div className="h-px flex-1 bg-base-300" />
              <span className="text-xs uppercase tracking-wider text-base-content/40">
                {t("or enter code")}
              </span>
              <div className="h-px flex-1 bg-base-300" />
            </div>
          )}
          <div className="text-center">
            {claim.relay_registered ? (
              <>
                <div className="inline-flex items-center gap-2 rounded-box bg-base-200 px-5 py-3">
                  <code id="claim-code" className="font-mono text-2xl font-bold tracking-[0.25em]">
                    {claim.code}
                  </code>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm btn-square"
                    title={t("Copy code")}
                    onClick={() => {
                      void navigator.clipboard?.writeText(claim.code);
                      onNotice(t("Code copied to clipboard"));
                    }}
                  >
                    <Hero name="clipboard-document" className="w-4 h-4 opacity-50" />
                  </button>
                </div>
                <div className="mt-2 flex items-center justify-center gap-1.5 text-xs">
                  <Hero name="check-circle" className="w-4 h-4 text-success" />
                  <span className="text-success">{t("Ready for pairing")}</span>
                </div>
                <p className="mt-2 text-xs text-base-content/50">
                  {t(
                    "Typing the code needs a recent player. On an older one, scan the QR instead.",
                  )}
                </p>
              </>
            ) : (
              <div
                id="pairing-relay-warning"
                role="alert"
                className="alert alert-warning alert-soft alert-vertical mx-auto max-w-sm gap-2"
              >
                <div className="flex items-center gap-2">
                  <Hero name="exclamation-triangle" className="w-5 h-5" />
                  <span className="text-sm font-medium">{t("Typed code unavailable")}</span>
                </div>
                <p className="text-center text-xs text-base-content/70">
                  {t(
                    "The relay could not be reached, so entering a code by hand will not work. Scan the QR code above instead, or try again in a moment.",
                  )}
                </p>
              </div>
            )}
          </div>
          <div className="flex items-center justify-center gap-4">
            <div className="flex items-center gap-3">
              <div
                className={`radial-progress text-xs ${warm ? "text-success" : "text-warning"}`}
                style={
                  {
                    "--value": countdownPercent(remaining),
                    "--size": "2.5rem",
                    "--thickness": "3px",
                  } as React.CSSProperties
                }
                role="progressbar"
                aria-valuenow={countdownPercent(remaining)}
                aria-label={t("Expires in")}
              >
                <Hero name="clock" className="w-4 h-4" />
              </div>
              <div className="text-sm">
                <span className="text-base-content/60">{t("Expires in")}</span>
                <span
                  id="claim-countdown"
                  className={`ml-1 font-mono font-semibold ${warm ? "" : "text-warning"}`}
                >
                  {formatCountdown(t, remaining)}
                </span>
              </div>
            </div>
            <span className="text-base-content/20">•</span>
            <button
              type="button"
              id="regenerate-pairing-code-btn"
              className="link link-hover text-sm text-base-content/60"
              disabled={generate.isPending}
              onClick={() => generate.mutate()}
            >
              {t("New Code")}
            </button>
          </div>
        </div>
      ) : (
        <div className="space-y-4 py-8 text-center">
          {error ? (
            <>
              <div id="pairing-error" role="alert" className="alert alert-error text-left text-sm">
                <Hero name="exclamation-circle" className="w-4 h-4" />
                <span>{error}</span>
              </div>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => generate.mutate()}
              >
                {t("New Code")}
              </button>
            </>
          ) : (
            <>
              <div className="flex justify-center">
                <span className="loading loading-spinner loading-lg text-primary/50" />
              </div>
              <p className="text-sm text-base-content/50">{t("Generating pairing code...")}</p>
            </>
          )}
        </div>
      )}
    </Dialog>
  );
}
