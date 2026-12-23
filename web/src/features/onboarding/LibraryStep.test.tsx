import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import type { Call } from "../../test/app";
import { openWelcome, sent, stubServer } from "./testing";

afterEach(() => vi.unstubAllGlobals());

const PATHS = "/api/v1/settings/library-paths";
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const type = (label: string, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
const home = () => screen.findByRole("heading", { name: "Make it yours" });

async function open(refuse?: (body: { path: string; type: string }) => string | undefined) {
  const added: object[] = [];
  const calls = stubServer({
    extra: {
      [`GET ${PATHS}`]: () => ({ body: added }),
      [`POST ${PATHS}`]: (call: Call) => {
        const body = call.body as { path: string; type: string };
        const message = refuse?.(body);
        if (message) {
          return { status: 422, body: { error: { code: "invalid", message } } };
        }
        added.push({ id: `lib-${added.length}`, ...body });
        return { status: 201, body: added.at(-1) };
      },
    },
  });
  openWelcome("library");
  await screen.findByRole("heading", { name: "Add your library" });
  return calls;
}

test("adds_both_folders", async () => {
  const calls = await open();
  type("Movies folder", " /media/movies ");
  type("TV folder", "/media/tv");
  click("Continue");
  await home();
  expect(sent(calls, "POST", PATHS)).toEqual([
    { path: "/media/movies", type: "movies" },
    { path: "/media/tv", type: "series" },
  ]);
});

test("one_saved_one_refused", async () => {
  let tvExists = false;
  const calls = await open((b) =>
    b.type === "series" && !tvExists ? "path directory does not exist" : undefined,
  );
  type("Movies folder", "/media/movies");
  type("TV folder", "/media/tv");
  click("Continue");
  expect(await screen.findByRole("alert")).toHaveTextContent("directory does not exist");
  expect(screen.getByLabelText("TV folder")).toHaveAccessibleDescription(
    /directory does not exist/,
  );
  expect(screen.getByLabelText("Movies folder")).toBeDisabled();
  expect(screen.getByText("Added")).toBeInTheDocument();

  tvExists = true;
  click("Continue");
  await home();
  expect(sent(calls, "POST", PATHS).map((b) => (b as { type: string }).type)).toEqual([
    "movies",
    "series",
    "series",
  ]);
});

test("same_folder_twice", async () => {
  await open((b) => (b.type === "series" ? "path has already been taken" : undefined));
  type("Movies folder", "/media");
  type("TV folder", "/media");
  click("Continue");
  await waitFor(() =>
    expect(screen.getByLabelText("TV folder")).toHaveAccessibleDescription(
      /has already been taken/,
    ),
  );
});

test("continue_with_no_folder", async () => {
  const calls = await open();
  click("Continue");
  await home();
  expect(sent(calls, "POST", PATHS)).toEqual([]);
});

test("added_folders_survive_back", async () => {
  const calls = await open();
  type("Movies folder", "/media/movies");
  click("Continue");
  await home();
  click("Back");
  expect(await screen.findByLabelText("Movies folder")).toBeDisabled();
  expect(screen.getByLabelText("Movies folder")).toHaveValue("/media/movies");
  click("Continue");
  await home();
  expect(sent(calls, "POST", PATHS)).toHaveLength(1);
});

test("another_failure_shows_in_the_alert", async () => {
  await open(() => "Something else went wrong");
  type("Movies folder", "/media/movies");
  click("Continue");
  expect(await screen.findByRole("alert")).toHaveTextContent("Something else went wrong");
  expect(screen.getByLabelText("Movies folder")).toBeEnabled();
});

test("a_folder_cannot_be_edited_while_it_is_saving", async () => {
  let finish = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      finish = () => {
        controller.enqueue(
          new TextEncoder().encode('{"id":"lib-0","path":"/media/movies","type":"movies"}'),
        );
        controller.close();
      };
    },
  });
  stubServer({ extra: { [`POST ${PATHS}`]: { status: 201, stream } } });
  openWelcome("library");
  await screen.findByRole("heading", { name: "Add your library" });
  type("Movies folder", "/media/movies");
  click("Continue");
  await waitFor(() => expect(screen.getByLabelText("Movies folder")).toHaveAttribute("readonly"));
  expect(screen.getByLabelText("TV folder")).toHaveAttribute("readonly");
  finish();
  await home();
});
