import { expect, test } from "vitest";
import { dropIndex, moveTo } from "./useRowDrag";

// Four 60px rows, 8px apart.
const boxes = [0, 68, 136, 204].map((top) => ({ top, height: 60 }));

test("a_row_passes_another_once_it_covers_half_of_it", () => {
  expect(dropIndex(boxes, 1, 0)).toBe(1);
  expect(dropIndex(boxes, 1, 37)).toBe(1);
  expect(dropIndex(boxes, 1, 39)).toBe(2);
  expect(dropIndex(boxes, 1, 136)).toBe(3);
  expect(dropIndex(boxes, 1, -37)).toBe(1);
  expect(dropIndex(boxes, 1, -39)).toBe(0);
});

test("moving_a_key_keeps_the_others_in_order", () => {
  expect(moveTo(["a", "b", "c", "d"], 0, 2)).toEqual(["b", "c", "a", "d"]);
  expect(moveTo(["a", "b", "c", "d"], 3, 1)).toEqual(["a", "d", "b", "c"]);
});
