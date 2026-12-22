import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { type Activation, installSideload, pluginErrorMessage, pluginsKeys } from "./api";

function bytesToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary);
}

// SIMPLIFIED(page:/admin/plugins): Elixir sideloads only through the CLI (mydia-cli plugin install); this modal exposes POST /api/v1/plugins/sideload (manifest JSON and optional .wasm bytes) with SPA-authored controls and messages.
export function SideloadModal({
  onClose,
  onSideloaded,
}: {
  onClose: () => void;
  onSideloaded: (activation: Activation) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [manifest, setManifest] = useState("");
  const [wasmBase64, setWasmBase64] = useState<string | null>(null);
  const [approve, setApprove] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const mutation = useMutation({
    mutationFn: (input: { manifest: unknown; wasm_base64?: string; approve: boolean }) =>
      installSideload(input),
    onSuccess: (activation) => {
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.installed });
      onSideloaded(activation);
    },
    onError: (err) => {
      setError(pluginErrorMessage(err, t("An error occurred")));
    },
  });

  const onSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setError(null);
    let parsed: unknown;
    try {
      parsed = JSON.parse(manifest);
    } catch {
      setError(t("The manifest is not valid JSON"));
      return;
    }
    mutation.mutate({
      manifest: parsed,
      approve,
      ...(wasmBase64 ? { wasm_base64: wasmBase64 } : {}),
    });
  };

  return (
    <Modal id="plugin-sideload-modal" title={t("Sideload plugin")} onClose={onClose}>
      <form id="plugin-sideload-form" onSubmit={onSubmit}>
        <label className="label" htmlFor="sideload-manifest">
          <span className="label-text">{t("Manifest JSON")}</span>
        </label>
        <textarea
          id="sideload-manifest"
          className="textarea textarea-bordered h-40 w-full font-mono text-xs"
          value={manifest}
          onChange={(event) => setManifest(event.target.value)}
        />
        <label className="label" htmlFor="sideload-wasm">
          <span className="label-text">{t("Component (.wasm)")}</span>
        </label>
        <input
          id="sideload-wasm"
          type="file"
          accept=".wasm,application/wasm"
          className="file-input file-input-bordered w-full"
          onChange={async (event) => {
            const file = event.target.files?.[0];
            setWasmBase64(file ? bytesToBase64(await file.arrayBuffer()) : null);
          }}
        />
        <label className="label mt-2 flex items-center gap-2">
          <input
            type="checkbox"
            className="checkbox checkbox-sm"
            checked={approve}
            onChange={(event) => setApprove(event.target.checked)}
          />
          <span className="label-text">{t("Approve the declared capabilities now")}</span>
        </label>
        {error && (
          <div role="alert" className="alert alert-error mt-3 text-sm">
            <span>{error}</span>
          </div>
        )}
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={mutation.isPending}>
            {t("Sideload")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
