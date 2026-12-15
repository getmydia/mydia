import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { HealthPage } from "./HealthPage";

afterEach(() => vi.unstubAllGlobals());

test("shows_server_version", async () => {
  const fetchMock = vi.fn(async (input: Request | string | URL) => {
    const url = input instanceof Request ? input.url : String(input);
    expect(new URL(url, "http://localhost").pathname).toBe("/api/v1/health");
    return new Response(JSON.stringify({ status: "ok", version: "0.1.0" }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  });
  vi.stubGlobal("fetch", fetchMock);

  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <HealthPage />
    </QueryClientProvider>,
  );

  expect(await screen.findByText(/0\.1\.0/)).toBeInTheDocument();
  expect(screen.getByText(/Server OK/)).toBeInTheDocument();
});
