/// <reference types="vitest/config" />
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  // The Nix dev shell sets VITE_PORT and PORT per worktree (scripts/dev-env).
  server: {
    port: Number(process.env.VITE_PORT ?? 5173),
    // The API plus the server's browser routes (sign-out, form login,
    // auto-login); every other path is the SPA.
    proxy: Object.fromEntries(
      ["/api", "/auth/logout", "/auth/local", "/auth/auto-login", "/preferences"].map((p) => [
        p,
        `http://127.0.0.1:${process.env.PORT ?? 4000}`,
      ]),
    ),
  },
  build: { outDir: "dist", emptyOutDir: true },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test-setup.ts"],
    include: ["src/**/*.test.{ts,tsx}", "visual/**/*.test.mjs"],
  },
});
