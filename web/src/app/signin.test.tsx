import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { api } from "../api/client";
import { BOOTSTRAP, renderApp, stubApi, UNAUTHORIZED, user } from "../test/app";

afterEach(() => vi.unstubAllGlobals());

const row = (id: string, title: string) => ({
  id,
  title,
  original_title: null,
  year: 1988,
  category: "anime_movie",
  content_rating: null,
  monitored: true,
  poster_path: null,
  resolutions: [],
  status: { state: "downloaded", monitored: true },
  total_size: 0,
  added_at: "2026-08-18T21:01:36Z",
  episode_count: null,
  show_status: null,
  last_air_date: null,
  next_air_date: null,
});

const page = (rows: unknown[]) => ({
  rows,
  total: rows.length,
  total_size: 0,
  letter_offsets: {},
  description_match_start: null,
});

test("signing_in_as_another_user_never_shows_the_previous_users_data", async () => {
  let phase: "admin" | "expired" | "kid" = "admin";
  const kid = { ...user("user"), id: "00000000-0000-4000-8000-000000000002", username: "kid" };
  const signedIn = (body: unknown) => () => (phase === "expired" ? UNAUTHORIZED : { body });
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": () =>
      phase === "admin" ? { body: user("admin") } : phase === "kid" ? { body: kid } : UNAUTHORIZED,
    "GET /api/v1/library/counts": signedIn({ movies: 1, tv_shows: 0 }),
    "GET /api/v1/settings/library-paths/options": signedIn([]),
    "GET /api/v1/library/items": signedIn(
      page([row("00000000-0000-4000-8000-00000000a002", "Akira")]),
    ),
    "POST /api/v1/accounts/session": () => {
      phase = "kid";
      return { body: { totp_required: false, user: kid } };
    },
  });
  // The second user's listing never answers, so only a cached listing
  // could show rows.
  const stubbed = globalThis.fetch;
  vi.stubGlobal("fetch", (input: Request) =>
    phase === "kid" && new URL(input.url).pathname === "/api/v1/library/items"
      ? new Promise<Response>(() => {})
      : stubbed(input),
  );

  const { router } = renderApp("/movies");
  expect(await screen.findByText("Akira")).toBeInTheDocument();

  // The session expires: the next call's 401 sends the user to sign in.
  phase = "expired";
  await api.GET("/api/v1/library/counts");
  await screen.findByRole("heading", { name: "Sign In" });

  fireEvent.change(screen.getByLabelText("Username"), { target: { value: "kid" } });
  fireEvent.change(screen.getByLabelText("Password"), { target: { value: "password123" } });
  fireEvent.click(screen.getByRole("button", { name: "Log In" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/movies"));
  await screen.findByRole("navigation", { name: "Sidebar" });
  await new Promise((r) => setTimeout(r, 50));
  expect(screen.queryByText("Akira")).not.toBeInTheDocument();
});
