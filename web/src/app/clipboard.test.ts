import { afterEach, expect, test, vi } from "vitest";
import { copyText } from "./clipboard";

function stub(target: object, name: string, value: unknown) {
  Object.defineProperty(target, name, { configurable: true, value });
}

afterEach(() => {
  Reflect.deleteProperty(navigator, "clipboard");
  Reflect.deleteProperty(document, "execCommand");
});

/** An `execCommand("copy")` that records what was selected. */
function stubExecCommand(result: boolean) {
  const copied: string[] = [];
  stub(document, "execCommand", () => {
    const area = document.activeElement as HTMLTextAreaElement;
    copied.push(area.value.slice(area.selectionStart, area.selectionEnd));
    return result;
  });
  return copied;
}

test("uses_the_clipboard_api_when_there_is_one", async () => {
  const writeText = vi.fn(async () => undefined);
  stub(navigator, "clipboard", { writeText });
  expect(await copyText("secret")).toBe(true);
  expect(writeText).toHaveBeenCalledWith("secret");
});

test("copies_over_plain_http_where_there_is_no_clipboard_api", async () => {
  const copied = stubExecCommand(true);
  expect(await copyText("secret")).toBe(true);
  expect(copied).toEqual(["secret"]);
  expect(document.querySelector("textarea")).toBeNull();
});

test("falls_back_when_the_clipboard_api_refuses", async () => {
  stub(navigator, "clipboard", { writeText: () => Promise.reject(new Error("denied")) });
  const copied = stubExecCommand(true);
  expect(await copyText("secret")).toBe(true);
  expect(copied).toEqual(["secret"]);
});

test("says_so_when_nothing_was_copied", async () => {
  stubExecCommand(false);
  expect(await copyText("secret")).toBe(false);
});
