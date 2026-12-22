/// <reference types="vitest/config" />
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { i18nCatalogs } from "./i18n/plugin.ts";

export default defineConfig({
  plugins: [react(), tailwindcss(), i18nCatalogs()],
  // The devenv shell sets VITE_PORT and PORT per worktree (devenv.nix).
  server: {
    port: Number(process.env.VITE_PORT ?? 5173),
    // The API plus the server's browser routes (sign-out, form login,
    // auto-login); every other path is the SPA.
    proxy: Object.fromEntries(
      [
        "/api",
        "/auth/logout",
        "/auth/local",
        "/auth/auto-login",
        "/auth/passkey",
        "/auth/login/totp/passkey",
        "/preferences",
      ].map((p) => [p, `http://127.0.0.1:${process.env.PORT ?? 4000}`]),
    ),
  },
  build: { outDir: "dist", emptyOutDir: true },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test-setup.ts"],
    include: ["src/**/*.test.{ts,tsx}", "i18n/**/*.test.ts", "visual/**/*.test.mjs"],
  },
});
