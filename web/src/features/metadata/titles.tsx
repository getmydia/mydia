import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import { flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { AddConfigModal } from "./AddConfigModal";
import {
  DiscoverDetailModal,
  type Item,
  type ItemActionsConfig,
  refOf,
  titleOf,
} from "./DiscoverParts";
import {
  type AddMediaConfig,
  addMedia,
  type DiscoverMediaType,
  itemKey,
  requestStatusKey,
  submitRequest,
} from "./libraryApi";
import { PersonModal, type PersonStub } from "./PersonModal";

type T = ReturnType<typeof useT>;

export const discoverKey = ["metadata", "discover"] as const;

/** `DiscoverLive`'s add failure flashes (`MediaAddHelpers` / `Authorization`). */
function addErrorMessage(t: T, code: string, message: string): string {
  switch (code) {
    case "forbidden":
      return t("You do not have permission to add media items");
    case "restricted":
      return t("This title is outside what your account is allowed to access.");
    case "metadata":
      return t("Failed to fetch metadata: %{reason}", { reason: serverText(message) });
    case "invalid":
      return t("Failed to add: %{errors}", { errors: serverText(message) });
    default:
      return t("Could not add that item");
  }
}

/** `DiscoverLive.Messages.request_error_message/1` over the REST error body. */
function requestErrorMessage(
  t: T,
  status: number,
  code: string | undefined,
  message: string | undefined,
): string {
  const text = (message ?? "").toLowerCase();
  if (status === 409) {
    if (text.includes("already in the library")) {
      return t("That title is already in the library.");
    }
    if (text.includes("already pending") || text.includes("already been requested")) {
      return t("Someone has already requested that title.");
    }
    return t("Could not submit the request. Please try again.");
  }
  if (status === 403) {
    if (text.includes("outside what your account is allowed")) {
      return t("This title is outside what your account is allowed to access.");
    }
    return t("You do not have permission to request media");
  }
  if (status === 422 || code === "invalid") {
    return t("Could not submit the request: %{errors}", { errors: serverText(message ?? "") });
  }
  return t("Could not submit the request. Please try again.");
}

/** Discover's ignore list, for the popup's Ignore button. */
export type IgnoreControls = {
  isIgnored: (item: Item) => boolean;
  onIgnore: (item: Item) => void;
  onUnignore: (item: Item) => void;
};

export type ExtraActions = (close: () => void) => ReactNode;

export type Titles = {
  actions: ItemActionsConfig;
  /** An item with what was added since its list was loaded. */
  decorate: (item: Item) => Item;
  /** `actions` are extra buttons for the popup, given a way to close it. */
  openTitle: (item: Item, actions?: ExtraActions) => void;
  /** Opens the popup with `actions` in place of its add, request and ignore buttons. */
  openTitleWith: (item: Item, actions: ExtraActions) => void;
  openPerson: (person: PersonStub) => void;
  /** The popups; render them once on the page. */
  dialogs: ReactNode;
};

const without = (key: string) => (keys: Set<string>) => {
  const next = new Set(keys);
  next.delete(key);
  return next;
};

/**
 * Everything a page that shows catalogue titles needs: adding, requesting and configuring one, the
 * title popup and the person popup. Ports `MediaAddHelpers`, `DetailModal` and `PersonModal`.
 */
export function useTitles({
  ignore,
  inherit,
  onTaken,
  recommend = true,
}: {
  ignore?: IgnoreControls;
  /** Called with a title that was just added or requested. */
  onTaken?: (item: Item) => void;
  /** Whether the title popup shows what TMDB recommends for it. */
  recommend?: boolean;
  /**
   * What a one-click add takes from the title being viewed, when both are of the same type. Such an
   * add does not search for a release.
   */
  inherit?: { mediaType: DiscoverMediaType; config: AddMediaConfig };
} = {}): Titles {
  const t = useT();
  const queryClient = useQueryClient();
  const role = useMe().data?.role;
  const [opened, setOpened] = useState<{
    item: Item;
    actions?: ExtraActions;
    replaceActions?: boolean;
  } | null>(null);
  const selected = opened?.item ?? null;
  const setSelected = (item: Item | null) => setOpened(item && { item });
  const [person, setPerson] = useState<PersonStub | null>(null);
  const [configuring, setConfiguring] = useState<Item | null>(null);
  const [adding, setAdding] = useState<Set<string>>(new Set());
  const [requesting, setRequesting] = useState<Set<string>>(new Set());
  const [requested, setRequested] = useState<Set<string>>(new Set());
  const [added, setAdded] = useState<Record<string, { id: string; monitored: boolean }>>({});

  // Only the top popup closes.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") {
        return;
      }
      if (configuring) {
        setConfiguring(null);
      } else if (selected) {
        setOpened(null);
      } else {
        setPerson(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [configuring, selected]);

  const myRequests = useQuery({
    queryKey: ["requests", "me", "discover"],
    enabled: role === "guest",
    retry: false,
    queryFn: async () => {
      const { data, response } = await api.GET("/api/v1/requests/me");
      return response.ok ? (data ?? []) : [];
    },
  });
  const requestedKeys = useMemo(() => {
    const keys = new Set(requested);
    for (const request of myRequests.data ?? []) {
      const key = requestStatusKey(request);
      if (key && (request.status === "pending" || request.status === "approved")) {
        keys.add(key);
      }
    }
    return keys;
  }, [myRequests.data, requested]);

  const details = useQuery({
    ...detailsQuery(selected ?? NOTHING),
    enabled: !!selected,
  });
  const recommendations = useQuery({
    ...recommendationsQuery(selected ? refOf(selected) : "", selected?.media_type ?? "movie"),
    enabled: !!selected && recommend,
  });

  const add = useMutation({
    mutationFn: ({ item, config }: { item: Item; config?: AddMediaConfig }) =>
      addMedia(item, config),
    onMutate: ({ item }) => setAdding((keys) => new Set(keys).add(itemKey(item))),
    onSuccess: (result, { item }) => {
      if (result.kind === "error") {
        flash("error", addErrorMessage(t, result.code, result.message));
        return;
      }
      const title = result.media?.title || titleOf(item);
      const media = result.media;
      if (media) {
        setAdded((all) => ({
          ...all,
          [itemKey(item)]: { id: media.id, monitored: media.monitored ?? true },
        }));
      }
      if (result.kind !== "already") {
        onTaken?.(item);
      }
      if (result.kind === "already") {
        flash("info", t("%{title} is already in your library", { title }));
      } else if (item.media_type === "tv_show") {
        flash(
          "info",
          t("%{title} has been added. Episodes are being fetched in the background.", { title }),
        );
      } else {
        flash("info", t("%{title} has been added to your library", { title }));
      }
      void queryClient.invalidateQueries({ queryKey: discoverKey });
      void queryClient.invalidateQueries({ queryKey: ["metadata", "ignores"] });
      void queryClient.invalidateQueries({ queryKey: ["requests"] });
    },
    onSettled: (_data, _error, { item }) => setAdding(without(itemKey(item))),
  });

  const request = useMutation({
    mutationFn: (item: Item) => submitRequest(item),
    onMutate: (item) => setRequesting((keys) => new Set(keys).add(itemKey(item))),
    onSuccess: (outcome, item) => {
      if (!outcome.ok) {
        flash("error", requestErrorMessage(t, outcome.status, outcome.code, outcome.message));
        return;
      }
      setRequested((keys) => new Set(keys).add(itemKey(item)));
      onTaken?.(item);
      flash(
        "info",
        t("%{title} requested. An admin will review it soon.", {
          title: outcome.title || titleOf(item),
        }),
      );
      void queryClient.invalidateQueries({ queryKey: ["requests"] });
    },
    onSettled: (_data, _error, item) => setRequesting(without(itemKey(item))),
  });

  const actions: ItemActionsConfig = {
    role,
    isAdding: (item) => adding.has(itemKey(item)),
    isRequesting: (item) => requesting.has(itemKey(item)),
    isRequested: (item) => requestedKeys.has(itemKey(item)),
    onAdd: (item) =>
      add.mutate({
        item,
        config: inherit && inherit.mediaType === item.media_type ? inherit.config : undefined,
      }),
    onAddConfig: setConfiguring,
    onRequest: (item) => request.mutate(item),
  };

  const decorate = (item: Item): Item => {
    const media = added[itemKey(item)];
    return item.library_item_id || !media
      ? item
      : { ...item, library_item_id: media.id, library_monitored: media.monitored };
  };

  const openPerson = (stub: PersonStub) => {
    setSelected(null);
    setPerson(stub);
  };
  const shown = selected && decorate(selected);

  return {
    actions,
    decorate,
    openTitle: (item, extra) => setOpened({ item, actions: extra }),
    openTitleWith: (item, own) => setOpened({ item, actions: own, replaceActions: true }),
    openPerson,
    dialogs: (
      <>
        {person && (
          <PersonModal
            key={person.id}
            stub={person}
            decorate={decorate}
            onSelect={setSelected}
            onClose={() => setPerson(null)}
          />
        )}
        {shown && (
          <DiscoverDetailModal
            key={itemKey(shown)}
            item={shown}
            metadata={details.data ?? undefined}
            loading={details.isPending}
            error={details.isError}
            actions={actions}
            ignore={ignore}
            extraActions={opened?.actions?.(() => setSelected(null))}
            replaceActions={opened?.replaceActions}
            recommendations={(recommendations.data ?? []).map(decorate)}
            onSelect={setSelected}
            onOpenPerson={openPerson}
            onClose={() => {
              setSelected(null);
              setConfiguring(null);
            }}
          />
        )}
        {configuring && (
          <AddConfigModal
            item={configuring}
            mediaType={configuring.media_type}
            onClose={() => setConfiguring(null)}
            onSubmit={(config) => {
              setConfiguring(null);
              add.mutate({ item: configuring, config });
            }}
          />
        )}
      </>
    ),
  };
}

const NOTHING = { provider: "tmdb", provider_id: "", media_type: "movie" } as const;

/** A title's full metadata, for its popup. */
export const detailsQuery = (item: Pick<Item, "provider" | "provider_id" | "media_type">) => ({
  queryKey: ["metadata", "details", item.provider, item.provider_id, item.media_type],
  retry: false,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/metadata/details/{ref}", {
      params: {
        path: { ref: `${item.provider}:${item.provider_id}` },
        query: { type: item.media_type },
      },
    });
    if (error || !data) {
      throw new Error("details failed", { cause: error });
    }
    return data;
  },
});

/** What TMDB recommends for a title. The rail it fills is left out when the lookup fails. */
export const recommendationsQuery = (ref: string, type: DiscoverMediaType) => ({
  queryKey: ["metadata", "recommendations", ref, type],
  retry: false,
  staleTime: 3600_000,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/metadata/recommendations/{ref}", {
      params: { path: { ref }, query: { type } },
    });
    if (error || !data) {
      throw new Error("recommendations failed", { cause: error });
    }
    return data;
  },
});
