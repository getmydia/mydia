import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { ApiFailure, check, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { AdminList, AdminPage, AdminRow, RowAction, RowActions } from "./adminChrome";
import { HeroIcon } from "./HeroIcon";

type Translate = ReturnType<typeof useT>;
type Backend = components["schemas"]["BackendView"];
type Input = components["schemas"]["BackendInput"];

export const storageBackendsKey = ["admin", "storage-backends"] as const;

const storageBackendsQuery = {
  queryKey: storageBackendsKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/library/storage-backends");
    if (error || !data) {
      throw new Error("could not load storage backends", { cause: error });
    }
    return data;
  },
};

const FIELDS = [
  "name",
  "endpoint",
  "region",
  "bucket",
  "access_key_id",
  "secret_access_key",
] as const;
type Field = (typeof FIELDS)[number];
type FieldErrors = Partial<Record<Field, string>>;

/** A changeset message as Elixir words it. */
function fieldMessage(t: Translate, message: string): string {
  switch (message) {
    case "can't be blank":
      return t("can't be blank");
    case "has already been taken":
      return t("has already been taken");
    case "use letters, digits, dot, dash or underscore":
      return t("use letters, digits, dot, dash or underscore");
    case "must be http(s)://host[:port]":
      return t("must be http(s)://host[:port]");
    default: {
      const max = /^should be at most (\d+) character\(s\)$/.exec(message);
      if (max) {
        const count = Number(max[1]);
        return t.nt(
          "should be at most %{count} character(s)",
          "should be at most %{count} character(s)",
          count,
          {
            count,
          },
        );
      }
      return message;
    }
  }
}

/** The `errors` map of a 422, first message per field. */
function fieldErrors(t: Translate, e: unknown): FieldErrors | null {
  const cause =
    e instanceof ApiFailure
      ? (e.cause as { errors?: Record<string, string[]> } | undefined)
      : undefined;
  if (!cause?.errors) {
    return null;
  }
  const out: FieldErrors = {};
  for (const field of FIELDS) {
    const first = cause.errors[field]?.[0];
    if (first) {
      out[field] = fieldMessage(t, first);
    }
  }
  return out;
}

function sentence(t: Translate, message: string): string {
  switch (message) {
    case "That storage backend cannot be edited":
      return t("That storage backend cannot be edited");
    case "That storage backend cannot be deleted":
      return t("That storage backend cannot be deleted");
    case "That storage backend no longer exists":
      return t("That storage backend no longer exists");
    default:
      return message || t("it could not be deleted");
  }
}

function endpointLabel(t: Translate, b: Backend): string {
  return b.endpoint ? b.endpoint : t("AWS (%{region})", { region: b.region });
}

const idParam = (id: string) => ({ params: { path: { id } } });

/** `/admin/storage-backends`: S3-compatible buckets a library can live in (`AdminStorageBackendsLive`). */
export function AdminStorageBackendsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const backends = useQuery(storageBackendsQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<Backend | "new" | null>(null);
  const [deleting, setDeleting] = useState<Backend | null>(null);
  const [testing, setTesting] = useState<Set<string>>(new Set());

  useEffect(() => {
    document.title = `${t("Configuration - Storage")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: storageBackendsKey });

  const remove = useMutation({
    mutationFn: async (b: Backend) => {
      const { error, response } = await api.DELETE(
        "/api/v1/library/storage-backends/{id}",
        idParam(b.id),
      );
      check(response.ok, error);
    },
    onSuccess: (_, b) => {
      setFlash({ kind: "info", text: t("Storage backend %{name} deleted", { name: b.name }) });
      setDeleting(null);
      void refresh();
    },
    onError: (e, b) => {
      const message = e instanceof ApiFailure ? e.message : "";
      const text =
        message === "That storage backend cannot be deleted" ||
        message === "That storage backend no longer exists"
          ? sentence(t, message)
          : t("Cannot delete storage backend %{name}: %{reason}", {
              name: b.name,
              reason: sentence(t, message),
            });
      setFlash({ kind: "error", text });
      setDeleting(null);
      void refresh();
    },
  });

  const test = async (b: Backend) => {
    setTesting((s) => new Set(s).add(b.name));
    try {
      const { data, error } = await api.POST(
        "/api/v1/library/storage-backends/{id}/test",
        idParam(b.id),
      );
      if (error || !data) {
        setFlash({ kind: "error", text: t("That storage backend no longer exists") });
      } else if (data.ok) {
        setFlash({ kind: "info", text: t("%{name}: connected", { name: data.name }) });
      } else {
        setFlash({
          kind: "error",
          text: t("%{name}: %{message}", { name: data.name, message: data.error ?? "" }),
        });
      }
    } catch {
      setFlash({
        kind: "error",
        text: t("%{name}: the connection test crashed", { name: b.name }),
      });
    } finally {
      setTesting((s) => {
        const next = new Set(s);
        next.delete(b.name);
        return next;
      });
    }
  };

  const editTip = t("Cannot edit a backend defined by environment or YAML");
  const deleteTip = t("Cannot delete a backend defined by environment or YAML");

  const addButton = (
    <button
      type="button"
      id="new-storage-backend"
      className="btn btn-sm btn-primary"
      onClick={() => setEditing("new")}
    >
      <HeroIcon name="hero-plus" className="h-4 w-4" /> {t("Add storage backend")}
    </button>
  );

  return (
    <AdminPage page="storage_backends" count={backends.data?.length ?? null} actions={addButton}>
      <FlashBanner flash={flash} />
      {backends.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {backends.data && (
        <AdminList
          id="storage-backends"
          items={backends.data}
          empty={t(
            "No storage backends yet. Add one to keep a library in an S3-compatible bucket.",
          )}
          row={(b) => (
            <AdminRow
              key={b.id}
              id={`storage-backend-${b.name}`}
              title={
                <>
                  {b.name}
                  {b.runtime && (
                    <span
                      className="tooltip badge badge-primary badge-xs gap-1"
                      data-tip={t("Defined by environment or YAML (read-only)")}
                    >
                      <HeroIcon name="hero-lock-closed" className="h-3 w-3" /> ENV
                    </span>
                  )}
                </>
              }
              descriptor={
                <span className="font-mono">
                  {endpointLabel(t, b)} / {b.bucket}
                </span>
              }
              actions={
                <RowActions>
                  <RowAction
                    id={`test-storage-backend-${b.name}`}
                    icon="hero-signal"
                    title={t("Test connection")}
                    loading={testing.has(b.name)}
                    onClick={() => void test(b)}
                  />
                  <RowAction
                    id={`edit-storage-backend-${b.name}`}
                    icon="hero-pencil"
                    title={t("Edit")}
                    disabled={b.runtime}
                    disabledReason={b.runtime ? editTip : undefined}
                    onClick={() => setEditing(b)}
                  />
                  <RowAction
                    id={`delete-storage-backend-${b.name}`}
                    icon="hero-trash"
                    title={t("Delete")}
                    destructive
                    disabled={b.runtime}
                    disabledReason={b.runtime ? deleteTip : undefined}
                    onClick={() => setDeleting(b)}
                  />
                </RowActions>
              }
            />
          )}
        />
      )}
      <p id="storage-backends-help" className="text-sm text-base-content/60">
        {t("Use %{url} as a library path.", { url: "s3://<name>/<prefix>" })}
      </p>

      {editing && (
        <BackendModal
          existing={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={(b) => {
            setEditing(null);
            setFlash({ kind: "info", text: t("Storage backend %{name} saved", { name: b.name }) });
            void refresh();
          }}
        />
      )}
      {deleting && (
        <Modal
          id="storage-backend-delete"
          icon="hero-trash"
          tone="error"
          title={t("Delete storage backend %{name}?", { name: deleting.name })}
          onClose={() => setDeleting(null)}
        >
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(deleting)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </AdminPage>
  );
}

function BackendModal({
  existing,
  onClose,
  onSaved,
}: {
  existing: Backend | null;
  onClose: () => void;
  onSaved: (b: Backend) => void;
}) {
  const t = useT();
  const [name, setName] = useState(existing?.name ?? "");
  const [endpoint, setEndpoint] = useState(existing?.endpoint ?? "");
  const [region, setRegion] = useState(existing?.region ?? "us-east-1");
  const [bucket, setBucket] = useState(existing?.bucket ?? "");
  const [accessKey, setAccessKey] = useState(existing?.access_key_id ?? "");
  const [secret, setSecret] = useState("");
  const [pathStyle, setPathStyle] = useState(existing?.path_style ?? true);
  const [errors, setErrors] = useState<FieldErrors | null>(null);
  const [general, setGeneral] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: async () => {
      const body: Input = {
        name: name.trim(),
        endpoint: endpoint.trim() === "" ? null : endpoint.trim(),
        region: region.trim(),
        bucket: bucket.trim(),
        access_key_id: accessKey.trim(),
        secret_access_key: secret,
        path_style: pathStyle,
      };
      const res = existing
        ? await api.PATCH("/api/v1/library/storage-backends/{id}", {
            ...idParam(existing.id),
            body,
          })
        : await api.POST("/api/v1/library/storage-backends", { body });
      check(res.response.ok, res.error);
      return res.data as Backend;
    },
    onSuccess: onSaved,
    onError: (e) => {
      const fields = fieldErrors(t, e);
      setErrors(fields);
      setGeneral(fields ? null : sentence(t, e instanceof ApiFailure ? e.message : ""));
    },
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setErrors(null);
    setGeneral(null);
    save.mutate();
  };

  const fieldError = (f: Field) =>
    errors?.[f] && (
      <p role="alert" className="mt-1 text-sm text-error">
        {errors[f]}
      </p>
    );
  const input = (
    f: Field,
    label: string,
    value: string,
    set: (v: string) => void,
    extra: Record<string, unknown> = {},
  ) => (
    <div>
      <label className="form-control w-full">
        <span className="label-text mb-1 block">{label}</span>
        <input
          className="input input-bordered w-full"
          value={value}
          onChange={(e) => set(e.target.value)}
          {...extra}
        />
      </label>
      {fieldError(f)}
    </div>
  );

  return (
    <Modal
      id="storage-backend-modal"
      icon={existing ? "hero-pencil-square" : "hero-plus-circle"}
      title={existing ? t("Edit storage backend") : t("Add storage backend")}
      subtitle={t("An S3-compatible bucket a library can live in")}
      onClose={onClose}
    >
      {general && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{general}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        {input("name", t("Name"), name, setName, { placeholder: "media" })}
        {input("endpoint", t("Endpoint"), endpoint, setEndpoint, {
          placeholder: t("https://minio.local:9000 (blank for AWS)"),
        })}
        <div className="grid grid-cols-2 gap-3">
          {input("region", t("Region"), region, setRegion)}
          {input("bucket", t("Bucket"), bucket, setBucket)}
        </div>
        {input("access_key_id", t("Access key ID"), accessKey, setAccessKey, {
          autoComplete: "off",
        })}
        {input("secret_access_key", t("Secret access key"), secret, setSecret, {
          type: "password",
          autoComplete: "new-password",
          placeholder: existing ? t("Leave blank to keep") : undefined,
        })}
        <label className="flex cursor-pointer items-center gap-2">
          <input
            type="checkbox"
            className="checkbox checkbox-sm"
            checked={pathStyle}
            onChange={(e) => setPathStyle(e.target.checked)}
          />
          <span className="text-sm">{t("Path-style addressing")}</span>
        </label>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {save.isPending ? t("Saving...") : t("Save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
