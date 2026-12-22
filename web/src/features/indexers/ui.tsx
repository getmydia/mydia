import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";

export function ConfirmDialog({
  id,
  title,
  confirmLabel,
  destructive = true,
  pending = false,
  onConfirm,
  onClose,
}: {
  id: string;
  title: string;
  confirmLabel: string;
  destructive?: boolean;
  pending?: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <Modal id={id} title={title} onClose={onClose}>
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          type="button"
          className={`btn ${destructive ? "btn-error" : "btn-primary"}`}
          disabled={pending}
          onClick={onConfirm}
        >
          {confirmLabel}
        </button>
      </div>
    </Modal>
  );
}
