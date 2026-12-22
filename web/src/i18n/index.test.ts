import { afterEach, describe, expect, it } from "vitest";
import { getLocale, npt, nt, pt, resolveLocale, setLocale, t } from "./index";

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
    expect(nt(one, many, 5)).toBe("Preostalo je 5 rezervnih kodova");
    expect(nt(one, many, 2)).toBe("Preostala su 2 rezervna koda");
    await setLocale("es");
    expect(nt(one, many, 1)).toBe("Queda 1 código de recuperación");
    expect(nt(one, many, 3)).toBe("Quedan 3 códigos de recuperación");
    await setLocale("pt_BR");
    expect(nt(one, many, 0)).toBe("0 código de recuperação restante");
    expect(nt(one, many, 1)).toBe("1 código de recuperação restante");
    expect(nt(one, many, 2)).toBe("2 códigos de recuperação restantes");
  });

  it("context_entry_differs_from_plain_entry", async () => {
    await setLocale("sr");
    expect(t("Download")).toBe("Преузимање");
    expect(pt("download speed", "Download")).toBe("Преузми");
    expect(pt("download", "Downloaded")).toBe("Преузето");
    expect(t("Downloaded")).not.toBe(pt("download", "Downloaded"));
    expect(pt("nonexistent ctx", "Hello %{n}", { n: 1 })).toBe("Hello 1");
    expect(npt("ctx", "%{count} a", "%{count} b", 2)).toBe("2 b");
  });

  it("latest_setLocale_wins", async () => {
    const slow = setLocale("sr");
    await setLocale("es");
    await slow;
    expect(getLocale()).toBe("es");
  });

  it("resolve_locale_order", () => {
    const base = { browser: [] as string[], instanceDefault: "" };
    expect(resolveLocale({ ...base, preference: "es", browser: ["pt-BR"] })).toBe("es");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt-BR"] })).toBe("pt_BR");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt-PT"] })).toBe("pt_BR");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["pt"] })).toBe("pt_BR");
    expect(
      resolveLocale({ ...base, preference: "auto", browser: ["de"], instanceDefault: "pt" }),
    ).toBe("pt_BR");
    expect(
      resolveLocale({ ...base, preference: "de", browser: ["es-MX"], instanceDefault: "sr" }),
    ).toBe("es");
    expect(
      resolveLocale({ ...base, preference: "de", browser: ["fr"], instanceDefault: "sr" }),
    ).toBe("sr");
    expect(
      resolveLocale({ ...base, preference: "auto", browser: ["de"], instanceDefault: "sr" }),
    ).toBe("sr");
    expect(resolveLocale({ ...base, preference: "auto", browser: ["fr-FR", "es-MX"] })).toBe("es");
    expect(
      resolveLocale({ ...base, preference: "auto", browser: ["fr"], instanceDefault: "xx" }),
    ).toBe("en");
  });
});
