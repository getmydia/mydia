import { act, render, renderHook, screen } from "@testing-library/react";
import { expect, test } from "vitest";
import { FlashGroup, showFlash, useFlash } from "./Flash";

test("a_retry_that_succeeds_replaces_the_failure", () => {
  render(<FlashGroup />);
  act(() => showFlash({ kind: "error", text: "Connection failed" }));
  act(() => showFlash({ kind: "info", text: "Connection successful!" }));
  expect(screen.getAllByRole("alert")).toHaveLength(1);
  expect(screen.getByRole("alert")).toHaveTextContent("Connection successful!");
});

test("a_component_takes_back_only_its_own_toast", () => {
  render(<FlashGroup />);
  const { result } = renderHook(() => useFlash());
  act(() => showFlash({ kind: "error", text: "Could not revoke the device" }));
  act(() => result.current(null));
  expect(screen.getByRole("alert")).toHaveTextContent("Could not revoke the device");
  act(() => result.current({ kind: "info", text: "Subtitle uploaded" }));
  act(() => result.current(null));
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});
