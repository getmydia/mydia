import { useMutation } from "@tanstack/react-query";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { testSeedbox } from "./api";
import { HeroIcon } from "./heroIcons";

export type RemoteFetch = Record<string, unknown>;

export const isOn = (value: unknown) => value === true || value === "true";
const text = (value: unknown) => (value === null || value === undefined ? "" : String(value));

/**
 * `SeedboxComponents.remote_fetch_section/1`: completed torrents of a client on
 * another host are pulled over SFTP. Edits `connection_settings.remote_fetch`.
 */
export function SeedboxSection({
  value,
  onChange,
}: {
  value: RemoteFetch;
  onChange: (next: RemoteFetch) => void;
}) {
  const t = useT();
  const test = useMutation({ mutationFn: () => testSeedbox(value) });
  const authMethod = text(value.auth_method) || "password";
  const set = (key: string, next: unknown) => {
    test.reset();
    onChange({ ...value, [key]: next });
  };

  const field = (
    key: string,
    label: string,
    options: { type?: string; placeholder?: string; fallback?: string } = {},
  ) => (
    <div>
      <label htmlFor={`download-client-remote-fetch-${key}`} className="label-text mb-1 block">
        {label}
      </label>
      <input
        id={`download-client-remote-fetch-${key}`}
        type={options.type ?? "text"}
        autoComplete={options.type === "password" ? "new-password" : "off"}
        className="input input-bordered w-full"
        placeholder={options.placeholder}
        value={text(value[key] ?? options.fallback)}
        onChange={(e) => set(key, e.target.value)}
      />
    </div>
  );
  const toggle = (key: string, label: string) => (
    <label className="flex cursor-pointer items-center gap-3">
      <input
        type="checkbox"
        className="checkbox checkbox-sm"
        checked={isOn(value[key])}
        onChange={(e) => set(key, e.target.checked)}
      />
      <span className="text-sm">{label}</span>
    </label>
  );

  return (
    <details className="collapse collapse-arrow bg-base-200" id="download-client-remote-fetch">
      <summary className="collapse-title text-sm font-medium">
        {t("Remote seedbox (pull over SFTP)")}
      </summary>
      <div className="collapse-content space-y-3">
        {toggle("enabled", t("Pull completed torrents from this client's host over SFTP"))}
        <p className="text-xs text-base-content/60">
          {t(
            "Connection trust is not verified (no host-key checking) — only connect to hosts you control.",
          )}
        </p>
        {field("host", t("SFTP Host"), { placeholder: "seedbox.example.com" })}
        {field("port", t("SFTP Port"), { type: "number", fallback: "22" })}
        {field("username", t("SFTP Username"))}
        <div>
          <label
            htmlFor="download-client-remote-fetch-auth_method"
            className="label-text mb-1 block"
          >
            {t("Authentication")}
          </label>
          <select
            id="download-client-remote-fetch-auth_method"
            className="select select-bordered w-full"
            value={authMethod}
            onChange={(e) => set("auth_method", e.target.value)}
          >
            <option value="password">{t("Password")}</option>
            <option value="ssh_key">{t("SSH key")}</option>
          </select>
        </div>
        {authMethod === "ssh_key" ? (
          <>
            <div>
              <label
                htmlFor="download-client-remote-fetch-private_key"
                className="label-text mb-1 block"
              >
                {t("Private Key (PEM)")}
              </label>
              <textarea
                id="download-client-remote-fetch-private_key"
                className="textarea textarea-bordered w-full font-mono text-xs"
                rows={4}
                spellCheck={false}
                value={text(value.private_key)}
                onChange={(e) => set("private_key", e.target.value)}
              />
            </div>
            {field("passphrase", t("Passphrase (optional)"), { type: "password" })}
          </>
        ) : (
          field("password", t("SFTP Password"), { type: "password" })
        )}

        <details className="collapse collapse-arrow bg-base-100">
          <summary className="collapse-title text-xs font-medium">{t("Advanced")}</summary>
          <div className="collapse-content space-y-3">
            {field("remote_path_prefix", t("Remote Path Prefix Override"), {
              placeholder: t(
                "Leave blank unless SFTP is chrooted differently from the torrent client",
              ),
            })}
            {field("max_concurrent_transfers", t("Max Concurrent Transfers"), {
              type: "number",
              fallback: "2",
            })}
            {toggle("delete_after_transfer", t("Delete the remote copy after a verified transfer"))}
          </div>
        </details>

        <div className="flex flex-wrap items-center gap-3 pt-1">
          <button
            type="button"
            className="btn btn-sm btn-outline"
            disabled={test.isPending || text(value.host).trim() === ""}
            onClick={() => test.mutate()}
          >
            {test.isPending ? (
              <span className="loading loading-spinner loading-xs" />
            ) : (
              <HeroIcon name="signal" className="w-4 h-4" />
            )}{" "}
            {t("Test SFTP Connection")}
          </button>
          {(test.isSuccess || test.isError) && (
            <span
              role="status"
              className={`text-sm ${test.data === null ? "text-success" : "text-error"}`}
            >
              {test.data === null
                ? t("SFTP connection successful")
                : t("SFTP connection failed: %{reason}", {
                    reason: serverText(test.data ?? test.error?.message ?? ""),
                  })}
            </span>
          )}
        </div>
      </div>
    </details>
  );
}
