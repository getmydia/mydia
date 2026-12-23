import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "../accounts/kit";
import { DownloadTiles } from "../remote_access/DownloadTiles";
import { PairingPanel, usePairing } from "../remote_access/PairingPanel";
import { statusQuery } from "../remote_access/queries";
import { StepFrame, type StepProps } from "./StepFrame";

/** Pair a device, while this step is open; mounting it creates the code. */
function Pair() {
  const t = useT();
  const [paired, setPaired] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const pairing = usePairing({
    active: !paired,
    onPaired: () => setPaired(true),
    onNotice: setNotice,
  });
  const { claim, error, generating } = pairing;
  const stopped = !paired && !claim && !generating && (error !== null || notice !== null);

  return (
    <section className="rounded-box border border-base-300 p-4">
      <h2 className="font-semibold">{t("Connect a player")}</h2>
      <p className="mt-1 text-sm text-base-content/70">
        {t("Open the Mydia app on your device, then scan this or type the code.")}
      </p>
      {!paired && (!stopped || error) && <PairingPanel pairing={pairing} />}
      {notice && (
        <p
          role="status"
          className={`mt-4 flex items-center justify-center gap-2 text-sm ${paired ? "font-medium text-success" : ""}`}
        >
          {paired && <HeroIcon name="check-circle" className="size-5" />}
          {notice}
        </p>
      )}
      {stopped && (
        <div className="mt-3 text-center">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => {
              setNotice(null);
              pairing.generate();
            }}
          >
            {t("New Code")}
          </button>
        </div>
      )}
    </section>
  );
}

/** The player: pairing when remote access is on, the apps, and this browser. */
export function PlayerStep({ nav }: StepProps) {
  const t = useT();
  const status = useQuery({ ...statusQuery, retry: false });
  return (
    <StepFrame
      nav={nav}
      title={t("Watch anywhere")}
      intro={t("Get the Mydia player for your phone, TV or computer, or watch right here.")}
    >
      {status.data?.remote_access_enabled && <Pair />}
      <section>
        <h2 className="mb-3 font-semibold">{t("Get the app")}</h2>
        <DownloadTiles onWeb={() => void nav.finish("/player")} />
      </section>
    </StepFrame>
  );
}
