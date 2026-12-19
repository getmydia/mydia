import { afterEach, expect, test, vi } from "vitest";
import { api, setUnauthorizedHandler } from "./client";

afterEach(() => {
  vi.unstubAllGlobals();
  setUnauthorizedHandler(null);
});

function stub(status: number) {
  const seen: Request[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (request: Request) => {
      seen.push(request);
      return new Response(JSON.stringify({}), {
        status,
        headers: { "content-type": "application/json" },
      });
    }),
  );
  return seen;
}

test("client_sends_csrf_header", async () => {
  const seen = stub(200);
  await api.GET("/api/v1/health");
  await api.POST("/api/v1/accounts/session", { body: { username: "a", password: "b" } });
  await api.DELETE("/api/v1/accounts/session");
  expect(seen).toHaveLength(3);
  for (const request of seen) {
    expect(request.headers.get("x-mydia-csrf")).toBe("1");
  }
});

test("client_reports_401_except_for_me", async () => {
  stub(401);
  const handler = vi.fn();
  setUnauthorizedHandler(handler);
  await api.GET("/api/v1/accounts/me");
  expect(handler).not.toHaveBeenCalled();
  await api.GET("/api/v1/accounts/api-keys");
  expect(handler).toHaveBeenCalledTimes(1);
});
