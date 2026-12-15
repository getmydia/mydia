import { afterEach, describe, expect, it } from "vitest";
import { nt, resolveLocale, setLocale, t } from "./index";

afterEach(async () => {
  await setLocale("en");
});

describe("i18n", () => {
  it("interpolates_vars", () => {
    expect(t("Hello %{name}, %{n} items", { name: "Ana", n: 3 })).toBe("Hello Ana, 3 items");
  });

  it("falls_back_to_msgid_when_untranslated", async () => {
    await setLocale("es");
    expect(t("Definitely not a real msgid %{x}", { x: 1 })).toBe("Definitely not a real msgid 1");
  });

  it("plural_uses_locale_rules", async () => {
    const one = "%{count} recovery code left";
    const many = "%{count} recovery codes left";
    expect(nt(one, many, 1)).toBe("1 recovery code left");
    expect(nt(one, many, 2)).toBe("2 recovery codes left");
    await setLocale("sr");
    const s = (n: number) => nt(one, many, n);
    expect(s(1)).toBe("Преостао је 1 резервни код");
    expect(s(3)).toBe("Преостала су 3 резервна кода");
    expect(s(5)).toBe("Преостало је 5 резервних кодова");
    expect(s(21)).toBe("Преостао је 21 резервни код");
    await setLocale("cnr");
    expect(nt(one, many, 5)).toContain("5");
    await setLocale("pt_BR");
    expect(nt(one, many, 0)).toBe(nt(one, many, 1).replace("1", "0"));
  });

  it("resolve_locale_order", () => {
    const base = { browser: [] as string[], instanceDefault: "" };
    expect(resolveLocale({ ...base, preference: "es", browser: ["pt-BR"] })).toBe("es");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt-BR"] })).toBe("pt_BR");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt-PT"] })).toBe("en");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt-PT", "de"], instanceDefault: "sr" })).toBe("sr");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["fr-FR", "es-MX"] })).toBe("es");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["fr"], instanceDefault: "xx" })).toBe("en");
  });
});
