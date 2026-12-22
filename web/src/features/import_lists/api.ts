import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { ApiFailure, check } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";

export type ImportList = components["schemas"]["ImportListView"];
export type Preset = components["schemas"]["PresetView"];
export type ImportListItem = components["schemas"]["ImportListItemView"];
export type ImportListItemCounts = components["schemas"]["ImportListItemCounts"];
export type CreateImportListInput = components["schemas"]["CreateImportListInput"];
export type UpdateImportListInput = components["schemas"]["UpdateImportListInput"];
export type TestConnectionInput = components["schemas"]["TestConnectionInput"];
export type TestConnectionResult = components["schemas"]["TestConnectionResult"];
export type AddPendingStats = components["schemas"]["AddPendingStats"];
export type QualityProfile = components["schemas"]["QualityProfileView"];
export type ItemFilter = "to_add" | "in_library" | "all";

export class StatusFailure extends ApiFailure {
  constructor(
    readonly status: number,
    message: string | undefined,
    cause: unknown,
  ) {
    super(message, cause);
  }
}

export const importListsKey = ["admin", "import-lists"] as const;
export const presetsKey = [...importListsKey, "presets"] as const;
export const qualityProfilesKey = [...importListsKey, "quality-profiles"] as const;

registerEventInvalidations("import_lists.sync_completed", [[...importListsKey]]);

export const importListsQuery = queryOptions({
  queryKey: importListsKey,
  queryFn: async (): Promise<ImportList[]> => {
    const { data, error, response } = await api.GET("/api/v1/import-lists");
    if (!response.ok || !data) {
      throw new StatusFailure(response.status, errorMessage(error), error);
    }
    return data;
  },
});

export const importListPresetsQuery = queryOptions({
  queryKey: presetsKey,
  queryFn: async (): Promise<Preset[]> => {
    const { data, error, response } = await api.GET("/api/v1/import-lists/presets");
    if (!response.ok || !data) {
      throw new StatusFailure(response.status, errorMessage(error), error);
    }
    return data;
  },
});

export const importListsQualityProfilesQuery = queryOptions({
  queryKey: qualityProfilesKey,
  queryFn: async (): Promise<QualityProfile[]> => {
    const { data, error, response } = await api.GET("/api/v1/quality/profiles");
    check(response.ok, error);
    return data ?? [];
  },
  retry: false,
});

export const importListItemsQuery = (listId: string, filter: ItemFilter) =>
  queryOptions({
    queryKey: [...importListsKey, "items", listId, filter],
    queryFn: async (): Promise<ImportListItem[]> => {
      const { data, error, response } = await api.GET("/api/v1/import-lists/{id}/items", {
        params: { path: { id: listId }, query: { status: filter } },
      });
      if (!response.ok || !data) {
        throw new StatusFailure(response.status, errorMessage(error), error);
      }
      return data;
    },
  });

export const importListItemsCountQuery = (listId: string) =>
  queryOptions({
    queryKey: [...importListsKey, "items", listId, "count", "all"],
    queryFn: async (): Promise<number> => {
      const { data, error, response } = await api.GET("/api/v1/import-lists/{id}/items/count", {
        params: { path: { id: listId } },
      });
      if (!response.ok || !data) {
        throw new StatusFailure(response.status, errorMessage(error), error);
      }
      return data.count;
    },
  });

const listParam = (id: string) => ({ params: { path: { id } } });
const itemParam = (id: string, itemId: string) => ({ params: { path: { id, item_id: itemId } } });

export async function createImportList(body: CreateImportListInput): Promise<ImportList> {
  const { data, error, response } = await api.POST("/api/v1/import-lists", { body });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not create import list");
  }
  return data;
}

export async function updateImportList(
  id: string,
  body: UpdateImportListInput,
): Promise<ImportList> {
  const { data, error, response } = await api.PATCH("/api/v1/import-lists/{id}", {
    ...listParam(id),
    body,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not update import list");
  }
  return data;
}

export async function deleteImportList(id: string): Promise<void> {
  const { error, response } = await api.DELETE("/api/v1/import-lists/{id}", listParam(id));
  check(response.ok, error);
}

export async function toggleImportList(id: string): Promise<ImportList> {
  const { data, error, response } = await api.POST(
    "/api/v1/import-lists/{id}/toggle",
    listParam(id),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not toggle import list");
  }
  return data;
}

export async function syncImportList(id: string): Promise<void> {
  const { error, response } = await api.POST("/api/v1/import-lists/{id}/sync", listParam(id));
  check(response.ok, error);
}

export async function syncAllImportLists(): Promise<number> {
  const { data, error, response } = await api.POST("/api/v1/import-lists/sync");
  check(response.ok, error);
  return data?.count ?? 0;
}

export async function createImportListFromPreset(
  presetId: string,
  autoAdd: boolean,
): Promise<ImportList> {
  const { data, error, response } = await api.POST("/api/v1/import-lists/presets/{preset_id}", {
    params: { path: { preset_id: presetId } },
    body: { auto_add: autoAdd },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not enable preset");
  }
  return data;
}

export async function testImportListConnection(
  input: TestConnectionInput,
): Promise<TestConnectionResult> {
  const { data, error, response } = await api.POST("/api/v1/import-lists/test-connection", {
    body: input,
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test import list");
  }
  return data;
}

export async function addImportListItem(listId: string, itemId: string): Promise<ImportListItem> {
  const { data, error, response } = await api.POST(
    "/api/v1/import-lists/{id}/items/{item_id}/add",
    itemParam(listId, itemId),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not add item");
  }
  return data;
}

export async function resetImportListItem(listId: string, itemId: string): Promise<ImportListItem> {
  const { data, error, response } = await api.POST(
    "/api/v1/import-lists/{id}/items/{item_id}/reset",
    itemParam(listId, itemId),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not reset item");
  }
  return data;
}

export async function ignoreImportListItem(
  listId: string,
  itemId: string,
): Promise<ImportListItem> {
  const { data, error, response } = await api.POST(
    "/api/v1/import-lists/{id}/items/{item_id}/ignore",
    itemParam(listId, itemId),
  );
  check(response.ok, error);
  if (!data) {
    throw new Error("could not ignore item");
  }
  return data;
}

export async function addAllPendingImportListItems(listId: string): Promise<AddPendingStats> {
  const { data, error, response } = await api.POST(
    "/api/v1/import-lists/{id}/items/add-pending",
    listParam(listId),
  );
  check(response.ok, error);
  return data ?? { added: 0, failed: 0 };
}
