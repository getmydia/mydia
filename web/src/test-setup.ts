import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";
import { showFlash } from "./components/Flash";

afterEach(() => {
  cleanup();
  // The toasts outlive the page that raised them.
  showFlash(null);
});

// jsdom has no scrolling; the router restores scroll on navigation.
window.scrollTo = () => {};
