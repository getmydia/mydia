import { type QueryClient, useQueryClient } from "@tanstack/react-query";
import { libraryKey } from "../ListingPage";

/** The data of an API answer; throws the error body otherwise. */
export async function answer<T>(
  request: Promise<{ data?: T; error?: unknown; response: Response }>,
): Promise<T> {
  const { data, error, response } = await request;
  if (error || !response.ok) {
    throw new Error("the request failed", { cause: error });
  }
  return data as T;
}

/** The `code` of the API error `answer` threw, if any. */
export function errorCode(e: unknown): string | undefined {
  const body = (e as { cause?: { error?: { code?: unknown } } } | undefined)?.cause;
  const code = body?.error?.code;
  return typeof code === "string" ? code : undefined;
}

export const refreshLibrary = (queryClient: QueryClient) =>
  queryClient.invalidateQueries({ queryKey: [...libraryKey] });

export function useRefreshLibrary() {
  const queryClient = useQueryClient();
  return () => void refreshLibrary(queryClient);
}
