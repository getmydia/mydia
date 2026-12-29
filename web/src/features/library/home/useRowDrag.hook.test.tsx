import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { useRowDrag } from "./useRowDrag";

function List({ keys, onDrop }: { keys: string[]; onDrop: (keys: string[]) => void }) {
  const { listRef, handleProps, rowProps } = useRowDrag(keys, onDrop);
  return (
    <div ref={listRef}>
      {keys.map((key, i) => (
        <div key={key} data-testid={key} style={rowProps(key, i).style}>
          <button type="button" {...handleProps(key)}>
            {key}
          </button>
        </div>
      ))}
    </div>
  );
}

// jsdom lays nothing out: 60px rows, 8px apart.
beforeEach(() => {
  HTMLElement.prototype.setPointerCapture = vi.fn();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
    this: HTMLElement,
  ) {
    const index = [...(this.parentElement?.children ?? [])].indexOf(this);
    return new DOMRect(0, index * 68, 300, 60);
  });
});

afterEach(() => vi.restoreAllMocks());

const pointer = (clientY: number, pointerId = 1) => ({
  clientY,
  pointerId,
  isPrimary: true,
  button: 0,
});

test("a_drop_saves_the_new_order", () => {
  const onDrop = vi.fn();
  render(<List keys={["a", "b", "c", "d"]} onDrop={onDrop} />);
  const handle = screen.getByRole("button", { name: "b" });
  fireEvent.pointerDown(handle, pointer(100));
  fireEvent.pointerMove(handle, pointer(168));
  expect(screen.getByTestId("c").style.transform).toBe("translateY(-68px)");
  fireEvent.pointerUp(handle, pointer(168));
  expect(onDrop).toHaveBeenCalledExactlyOnceWith(["a", "c", "b", "d"]);
  expect(screen.getByTestId("c").style.transform).toBe("");
});

test("only_the_pointer_that_started_the_drag_moves_or_ends_it", () => {
  const onDrop = vi.fn();
  render(<List keys={["a", "b", "c", "d"]} onDrop={onDrop} />);
  const handle = screen.getByRole("button", { name: "b" });
  fireEvent.pointerDown(handle, pointer(100));
  fireEvent.pointerMove(handle, pointer(168));
  fireEvent.pointerMove(handle, pointer(0, 2));
  fireEvent.pointerUp(handle, pointer(0, 2));
  fireEvent.pointerCancel(handle, pointer(0, 2));
  expect(onDrop).not.toHaveBeenCalled();
  fireEvent.pointerUp(handle, pointer(168));
  expect(onDrop).toHaveBeenCalledExactlyOnceWith(["a", "c", "b", "d"]);
});

test("a_drag_is_dropped_when_the_order_changes_under_it", () => {
  const onDrop = vi.fn();
  const { rerender } = render(<List keys={["a", "b", "c", "d"]} onDrop={onDrop} />);
  const handle = screen.getByRole("button", { name: "b" });
  fireEvent.pointerDown(handle, pointer(100));
  fireEvent.pointerMove(handle, pointer(168));
  act(() => rerender(<List keys={["b", "a", "c", "d"]} onDrop={onDrop} />));
  expect(screen.getByTestId("c").style.transform).toBe("");
  fireEvent.pointerUp(handle, pointer(168));
  expect(onDrop).not.toHaveBeenCalled();
});
