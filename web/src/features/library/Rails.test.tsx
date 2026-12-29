import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { PosterRail } from "./Rails";

const CARD = 100;
const WIDTH = 374;
let width = WIDTH;
let scrollLeft = 0;

/** Ten 100px cards with 12px gaps in a rail that shows three whole ones: jsdom has no layout. */
beforeEach(() => {
  scrollLeft = 0;
  width = WIDTH;
  const isRail = (el: Element) => el.hasAttribute("data-scroll-rail");
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => width);
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (
    this: HTMLElement,
  ) {
    return 12 + this.children.length * (CARD + 12);
  });
  vi.spyOn(Element.prototype, "scrollLeft", "get").mockImplementation(() => scrollLeft);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (isRail(this)) {
      return new DOMRect(0, 0, width, 100);
    }
    const index = [...(this.parentElement?.children ?? [])].indexOf(this);
    return new DOMRect(12 + index * (CARD + 12) - scrollLeft, 0, CARD, 100);
  });
  Element.prototype.scrollBy = function (this: Element, options?: ScrollToOptions | number) {
    const by = typeof options === "object" ? (options.left ?? 0) : 0;
    const max = 12 + this.children.length * (CARD + 12) - width;
    scrollLeft = Math.min(max, Math.max(0, scrollLeft + by));
    fireEvent.scroll(this);
  } as typeof Element.prototype.scrollBy;
});

afterEach(() => {
  vi.restoreAllMocks();
  Reflect.deleteProperty(Element.prototype, "scrollBy");
});

const cards = (count: number) =>
  Array.from({ length: count }, (_, i) => <div key={String(i)}>Card {i}</div>);
const arrow = (name: string) => screen.queryByRole("button", { name });

test("rail_arrows_turn_pages_of_whole_cards", () => {
  render(<PosterRail id="rail">{cards(10)}</PosterRail>);
  expect(arrow("Previous")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  expect(scrollLeft).toBe(3 * 112);
  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  expect(scrollLeft).toBe(6 * 112);
  fireEvent.click(screen.getByRole("button", { name: "Previous" }));
  expect(scrollLeft).toBe(3 * 112);

  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  expect(arrow("Next")).toBeNull();
  expect(arrow("Previous")).not.toBeNull();
});

test("rail_arrows_show_the_rest_of_a_card_wider_than_the_rail", () => {
  width = 80;
  render(<PosterRail id="rail">{cards(1)}</PosterRail>);
  fireEvent.click(screen.getByRole("button", { name: "Next" }));
  expect(scrollLeft).toBe(12 + CARD + 12 - 80);
  expect(arrow("Next")).toBeNull();
});

test("rail_arrows_follow_the_cards", () => {
  const { rerender } = render(<PosterRail id="rail">{cards(3)}</PosterRail>);
  expect(arrow("Next")).toBeNull();
  rerender(<PosterRail id="rail">{cards(4)}</PosterRail>);
  expect(arrow("Next")).not.toBeNull();
});

test("a_loading_rail_has_no_arrows", () => {
  render(
    <PosterRail id="rail" role="status" label="Loading titles">
      {cards(10)}
    </PosterRail>,
  );
  expect(arrow("Next")).toBeNull();
});
