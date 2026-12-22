import { afterEach, beforeEach, expect, it } from "vitest";
import { setLocale } from "./index";
import { serverText } from "./serverMessages";

beforeEach(() => setLocale("es"));
afterEach(() => setLocale("en"));

it("translates a known sentence and shows any other as it came", () => {
  expect(serverText("is invalid")).toBe("no es válido");
  expect(serverText("upstream said no; try later")).toBe("upstream said no; try later");
});

it("fills the numbers back in", () => {
  expect(serverText("must be greater than 0")).toBe("debe ser mayor que 0");
  expect(serverText("should be at least 8 character(s)")).toBe("debe tener al menos 8 caracteres");
});

it("translates a validation after its field's name", () => {
  expect(serverText("host can't be blank")).toBe("host no puede estar en blanco");
  expect(serverText("host can't be blank; port is invalid")).toBe(
    "host no puede estar en blanco; port no es válido",
  );
  // Prose is no field name.
  expect(serverText("The host is invalid")).toBe("The host is invalid");
});

it("translates account errors", () => {
  expect(serverText("Current password is incorrect")).toBe("La contraseña actual no es correcta");
  expect(serverText("must be at least 8 characters")).toBe("debe tener al menos 8 caracteres");
});

it("shows a very long message as it came, without matching it", () => {
  const long = " has an unsupported value: ".repeat(40_000);
  const start = performance.now();
  expect(serverText(long)).toBe(long);
  expect(performance.now() - start).toBeLessThan(1000);
});
