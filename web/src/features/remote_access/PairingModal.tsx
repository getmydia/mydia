import { useT } from "../../i18n";
import { Hero } from "../small_admin/Hero";
import { Dialog } from "../small_admin/kit";
import { PairingPanel, usePairing } from "./PairingPanel";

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
  const pairing = usePairing({ active: open, onPaired: onClose, onNotice });
  if (!open) {
    return null;
  }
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
      <PairingPanel pairing={pairing} />
    </Dialog>
  );
}
