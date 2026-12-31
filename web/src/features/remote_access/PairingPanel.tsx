import { useMutation, useQueryClient } from "@tanstack/react-query";
import QRCode from "qrcode";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import { copyText } from "../../app/clipboard";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { Hero } from "../small_admin/Hero";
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
    return t("Player access is turned off on this server. Ask an administrator to turn it on.");
  }
  if (status === 503) {
    return t("P2P service is still starting up. Please try again in a moment.");
  }
  if (status === 429) {
    return t("Too many requests. Please wait a minute and try again.");
  }
  return t("Could not connect to the relay service. Check your connection and try again.");
}

export type Pairing = {
  claim: Claim | null;
  /** Seconds left on the claim. */
  remaining: number;
  error: string | null;
  generating: boolean;
  generate: () => void;
  onNotice: (text: string) => void;
};

/**
 * One pairing claim: created when `active` turns true and none is live, and
 * kept until it expires or is consumed, so closing a dialog does not drop it.
 */
export function usePairing({
  active,
  onPaired,
  onNotice,
}: {
  active: boolean;
  onPaired: () => void;
  onNotice: (text: string) => void;
}): Pairing {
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

  // Becoming active without a live claim generates one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: generate a claim only when pairing becomes active
  useEffect(() => {
    if (active && !claim && !generate.isPending) {
      generate.mutate();
    }
  }, [active]);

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
      // Shown where the code was only: the shell keeps its dialog mounted on
      // every page, and a code nobody is looking at expires silently.
      setError(t("Pairing code expired"));
    }
  }, [claim, remaining, t]);

  // The event carries the owner, not the code: this user's one open claim is the one used.
  useEventPayload("remote_access.claim_consumed", (payload) => {
    if (!claim || (payload as { user_id?: string }).user_id !== me.data?.id) {
      return;
    }
    setClaim(null);
    onPaired();
    onNotice(t("Device connected."));
    void queryClient.invalidateQueries({ queryKey: devicesKey });
  });

  return {
    claim,
    remaining,
    error,
    generating: generate.isPending,
    generate: () => generate.mutate(),
    onNotice,
  };
}

/** The claim's QR and typed code with their countdown, or why there is none. */
export function PairingPanel({ pairing }: { pairing: Pairing }) {
  const t = useT();
  const { claim, remaining, error, onNotice } = pairing;
  const warm = remaining > 60;
  return claim ? (
    <div className="space-y-5 pt-4">
      {/* The QR carries the node address, so it works even when the code could not be published. */}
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
                onClick={async () => {
                  if (await copyText(claim.code)) {
                    onNotice(t("Code copied to clipboard"));
                  }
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
              {t("Typing the code needs a recent player. On an older one, scan the QR instead.")}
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
                "This server could not publish the code, so entering it by hand will not work. Scan the QR code above instead, or check the server's internet connection and try again.",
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
          disabled={pairing.generating}
          onClick={pairing.generate}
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
          <button type="button" className="btn btn-primary btn-sm" onClick={pairing.generate}>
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
  );
}
