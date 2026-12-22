import { type ErrorComponentProps, useRouter } from "@tanstack/react-router";
import { useT } from "../i18n";

/** A page that could not load (the session check failed), with a retry. */
export function LoadError({ retry, busy = false }: { retry: () => void; busy?: boolean }) {
  const t = useT();
  return (
    <div className="flex min-h-screen items-center justify-center bg-base-200 p-4">
      <div role="alert" className="alert alert-error max-w-md">
        <span>{t("Something went wrong")}</span>
        <button type="button" className="btn btn-sm" onClick={retry} disabled={busy}>
          {t("Retry")}
        </button>
      </div>
    </div>
  );
}

/** The signed-in layout's error page: a failed session check, retried. */
export function RouteLoadError({ reset }: ErrorComponentProps) {
  const router = useRouter();
  return (
    <LoadError
      retry={() => {
        reset();
        void router.invalidate();
      }}
    />
  );
}
