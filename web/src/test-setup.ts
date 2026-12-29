import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";
import { clearFlashes } from "./components/Flash";

afterEach(() => {
  cleanup();
  // The toasts outlive the page that raised them.
  clearFlashes();
});

// jsdom has no scrolling; the router restores scroll on navigation.
window.scrollTo = () => {};

// jsdom has no layout, so nothing ever resizes.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
