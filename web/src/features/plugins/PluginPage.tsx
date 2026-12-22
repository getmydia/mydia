import { useMutation, useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useParams } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  confirmPending,
  denyPending,
  getPending,
  type PluginPendingWrite,
  pageSession,
  pluginErrorCode,
  pluginsKeys,
  refreshFrameToken,
} from "./api";
import { pageWriteSurface } from "./presentation";

const MAX_IDS = 50;
/** Well inside the frame token's one hour lifetime. */
const TOKEN_REFRESH_MS = 45 * 60 * 1000;

function themeMessage(root: Element | null): { mydia: "theme"; theme: string } | null {
  const scheme = root?.getAttribute("data-color-scheme");
  if (scheme === "dark") {
    return { mydia: "theme", theme: "mydia-dark" };
  }
  if (scheme === "light") {
    return { mydia: "theme", theme: "mydia-light" };
  }
  return null;
}

// SIMPLIFIED(page:/plugins/:slug): a plugin page that is missing, disabled or not granted surfaces:page renders an in-page unavailable notice (Elixir redirects to `/`).
export function PluginPage() {
  const t = useT();
  const navigate = useNavigate();
  const { slug } = useParams({ strict: false }) as { slug: string };
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const [pending, setPending] = useState<PluginPendingWrite[] | null>(null);

  const sessionQuery = useQuery({
    queryKey: pluginsKeys.pageSession(slug),
    queryFn: () => pageSession(slug),
    staleTime: Infinity,
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });
  const session = sessionQuery.data;

  useEffect(() => {
    document.title = session ? `${session.title} · Mydia` : `${t("Plugins")} · Mydia`;
  }, [session, t]);

  const sessionId = session?.session_id;
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    const id = setInterval(() => {
      refreshFrameToken(slug, sessionId).then(
        (token) => frameRef.current?.contentWindow?.postMessage({ mydia: "token", token }, "*"),
        // The frame keeps its token, and the next round tries again.
        () => undefined,
      );
    }, TOKEN_REFRESH_MS);
    return () => clearInterval(id);
  }, [slug, sessionId]);

  const postToFrame = (message: unknown) => {
    frameRef.current?.contentWindow?.postMessage(message, "*");
  };

  const postTheme = () => {
    const message = themeMessage(document.documentElement);
    if (message) {
      frameRef.current?.contentWindow?.postMessage(message, "*");
    }
  };

  const pendingQuery = useMutation({
    mutationFn: (vars: { ids: string[]; sessionId: string }) =>
      getPending(slug, vars.sessionId, vars.ids),
    onSuccess: (rows) => {
      if (rows.length > 0) {
        setPending(rows);
      }
    },
    onError: (_error, vars) => {
      postToFrame({ mydia: "expired", ids: vars.ids });
    },
  });

  const deny = useMutation({
    mutationFn: (vars: { ids: string[]; sessionId: string }) =>
      denyPending(slug, vars.sessionId, vars.ids),
    onSettled: (_result, _error, vars) => {
      setPending(null);
      postToFrame({ mydia: "denied", ids: vars.ids });
    },
  });

  const confirm = useMutation({
    mutationFn: (vars: { ids: string[]; choice: string; sessionId: string }) =>
      confirmPending(slug, vars.sessionId, vars.ids, vars.choice),
    onSuccess: (results) => {
      setPending(null);
      postToFrame({
        mydia: "confirmed",
        results: results.map((row) => ({
          id: row.id,
          ok: row.ok,
          result: row.result,
          error: row.error ?? null,
        })),
      });
    },
    onError: (error, vars) => {
      setPending(null);
      const message = error instanceof Error ? error.message.toLowerCase() : "";
      if (
        pluginErrorCode(error) === "capability_denied" ||
        message.includes("choice not allowed")
      ) {
        void denyPending(slug, vars.sessionId, vars.ids)
          .catch(() => undefined)
          .finally(() => postToFrame({ mydia: "denied", ids: vars.ids }));
      } else {
        postToFrame({ mydia: "expired", ids: vars.ids });
      }
    },
  });

  const frameApi = useRef({
    pendingOpen: false,
    onConfirm: (_ids: string[]) => {},
    postTheme: () => {},
  });
  frameApi.current = {
    pendingOpen: pending !== null && pending.length > 0,
    onConfirm: (ids) => {
      if (!session) {
        return;
      }
      pendingQuery.mutate({ ids, sessionId: session.session_id });
    },
    postTheme,
  };

  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const onMessage = (event: MessageEvent) => {
      const frame = frameRef.current;
      if (!frame || event.source !== frame.contentWindow) {
        return;
      }
      const data = event.data as { mydia?: unknown; ids?: unknown } | null | undefined;
      if (data?.mydia !== "confirm" || !Array.isArray(data.ids)) {
        return;
      }
      if (frameApi.current.pendingOpen) {
        return;
      }
      const ids = data.ids.filter((id): id is string => typeof id === "string").slice(0, MAX_IDS);
      if (ids.length > 0) {
        frameApi.current.onConfirm(ids);
      }
    };
    window.addEventListener("message", onMessage);
    const observer =
      typeof MutationObserver === "function"
        ? new MutationObserver(() => frameApi.current.postTheme())
        : null;
    observer?.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "data-color-scheme"],
    });
    return () => {
      window.removeEventListener("message", onMessage);
      observer?.disconnect();
    };
  }, []);

  if (sessionQuery.isPending) {
    return (
      <div className="flex items-center justify-center p-10">
        {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      </div>
    );
  }

  if (sessionQuery.isError || !session) {
    const unavailable = pluginErrorCode(sessionQuery.error) === "not_found";
    if (unavailable) {
      return (
        <div
          id="plugin-page-unavailable"
          className="rounded-lg border border-base-300 bg-base-200 p-8 text-center"
        >
          <h1 className="text-xl font-semibold">{t("This plugin page is not available.")}</h1>
          <p className="mt-2 text-sm text-base-content/70">
            {t("The plugin may be disabled, removed or not allowed to show a page.")}
          </p>
          <button
            type="button"
            className="btn btn-primary btn-sm mt-4"
            onClick={() => void navigate({ to: "/" })}
          >
            {t("Home")}
          </button>
        </div>
      );
    }
    return (
      <div role="alert" className="alert alert-error">
        <span>{t("An error occurred")}</span>
        <button type="button" className="btn btn-sm" onClick={() => void sessionQuery.refetch()}>
          {t("Retry")}
        </button>
      </div>
    );
  }

  const choices = session.choices;
  const pendingRows = pending ?? [];

  return (
    <div className="flex h-[calc(100dvh-10rem)] flex-col gap-3 lg:h-[calc(100dvh-6rem)]">
      <div className="flex items-center justify-between gap-3">
        <h1 className="text-xl font-semibold">{session.title}</h1>
        <Link
          to="/plugins/$slug/activity"
          params={{ slug }}
          id="plugin-activity-link"
          className="btn btn-ghost btn-sm"
        >
          <Icon name="clock" className="h-4 w-4" />
          {t("Activity")}
        </Link>
      </div>
      <div id="plugin-frame-host" className="min-h-0 flex-1 overflow-hidden">
        <iframe
          ref={frameRef}
          id={`plugin-frame-${session.session_id}`}
          src={session.frame_url}
          sandbox="allow-scripts allow-forms"
          referrerPolicy="no-referrer"
          className="h-full w-full bg-transparent"
          title={session.title}
          onLoad={postTheme}
        />
      </div>
      {pendingRows.length > 0 && (
        <Modal
          id="plugin-confirm-modal"
          title={t("%{title} wants to make changes", { title: session.title })}
          onClose={() =>
            deny.mutate({ ids: pendingRows.map((row) => row.id), sessionId: session.session_id })
          }
        >
          {[...groupBySurface(pendingRows)].map(([surface, rows]) => (
            <div key={surface} className="mb-4">
              <p className="text-sm font-medium text-base-content/70">
                {pageWriteSurface(surface)}
              </p>
              <ul className="mt-1 space-y-1">
                {rows.map((row) => (
                  <li key={row.id} className="flex gap-2 text-sm">
                    <Icon
                      name="chevron-right"
                      className="mt-0.5 h-4 w-4 shrink-0 text-base-content/50"
                    />
                    <span>{row.description}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
          <p className="text-xs text-base-content/60">
            {t("Every change is listed under Activity and can be undone there.")}
          </p>
          <div className="mt-6 flex flex-wrap justify-end gap-2">
            <button
              id="plugin-confirm-deny"
              type="button"
              className="btn btn-ghost"
              onClick={() =>
                deny.mutate({
                  ids: pendingRows.map((row) => row.id),
                  sessionId: session.session_id,
                })
              }
            >
              {t("Deny")}
            </button>
            {choices.includes("once") && (
              <button
                id="plugin-confirm-once"
                type="button"
                className="btn"
                onClick={() =>
                  confirm.mutate({
                    ids: pendingRows.map((row) => row.id),
                    choice: "once",
                    sessionId: session.session_id,
                  })
                }
              >
                {t("Allow once")}
              </button>
            )}
            {choices.includes("session") && (
              <button
                id="plugin-confirm-session"
                type="button"
                className="btn"
                onClick={() =>
                  confirm.mutate({
                    ids: pendingRows.map((row) => row.id),
                    choice: "session",
                    sessionId: session.session_id,
                  })
                }
              >
                {t("Allow for this session")}
              </button>
            )}
            {choices.includes("always") && (
              <button
                id="plugin-confirm-always"
                type="button"
                className="btn btn-primary"
                onClick={() =>
                  confirm.mutate({
                    ids: pendingRows.map((row) => row.id),
                    choice: "always",
                    sessionId: session.session_id,
                  })
                }
              >
                {t("Always allow")}
              </button>
            )}
          </div>
        </Modal>
      )}
    </div>
  );
}

function groupBySurface(rows: PluginPendingWrite[]): Map<string, PluginPendingWrite[]> {
  const groups = new Map<string, PluginPendingWrite[]>();
  for (const row of rows) {
    const list = groups.get(row.surface) ?? [];
    list.push(row);
    groups.set(row.surface, list);
  }
  return groups;
}
