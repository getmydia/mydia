import { render } from "@testing-library/react";
import { expect, test } from "vitest";
import { HeroIcon as AccountsIcon } from "../features/accounts/kit";
import { HeroIcon as IndexersIcon } from "../features/indexers/heroicon";
import { HeroIcon } from "./HeroIcon";

test("hero_icon_leaves_display_to_a_responsive_class", () => {
  for (const Icon of [HeroIcon, AccountsIcon, IndexersIcon]) {
    const { container } = render(
      <>
        <Icon name="key" className="size-4" />
        <Icon name="key" className="size-4 hidden 2xl:inline-block" />
      </>,
    );
    const [shown, responsive] = container.querySelectorAll("span");
    expect(shown.style.display).toBe("inline-block");
    expect(responsive.style.display).toBe("");
  }
});
