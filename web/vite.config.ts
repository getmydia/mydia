/// <reference types="vitest/config" />
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    // The API plus the server's browser routes (sign-out, form login,
    // auto-login); every other path is the SPA.
    proxy: Object.fromEntries(
      ["/api", "/auth/logout", "/auth/local", "/auth/auto-login", "/preferences"].map((p) => [
        p,
        "http://localhost:4000",
      ]),
    ),
  },
  build: { outDir: "dist", emptyOutDir: true },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test-setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
