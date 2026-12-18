import { afterEach, describe, expect, it } from "vitest";
import { i18n, locale, t, tn, usePack } from "./i18n.svelte";
import { accept } from "./langpacks.svelte";
import { en } from "./locales/en";
import type { LanguagePack } from "./generated/types";

function pack(strings: LanguagePack["strings"]): LanguagePack {
  return { format: 1, id: "de", name: "Deutsch", locale: "de-DE", version: "1.0", strings };
}

afterEach(() => {
  usePack(null);
  i18n.lang = "en";
});

describe("a language pack as the interface takes it", () => {
  it("keeps the known keys and leaves out the others", () => {
    const p = accept(pack({ "toast.sent": "Gesendet: {subject}", "no.such.key": "x" }));
    expect(p.strings["toast.sent"]).toBe("Gesendet: {subject}");
    expect("no.such.key" in p.strings).toBe(false);
  });

  it("leaves out a string with a placeholder English does not have", () => {
    const p = accept(pack({ "toast.sent": "Gesendet: {betreff}" }));
    expect("toast.sent" in p.strings).toBe(false);
  });

  it("takes no key from the prototype of an object", () => {
    const p = accept(pack(JSON.parse('{"constructor": "x", "toString": "y", "__proto__": {"other": "z"}}')));
    expect(p.translated).toBe(0);
    expect(Object.getPrototypeOf(p.strings)).toBe(Object.prototype);
  });

  it("falls back to English dates and plural rules for a locale Intl refuses", () => {
    expect(accept({ ...pack({}), locale: "de-1" }).locale).toBe("en-GB");
    expect(accept(pack({})).locale).toBe("de-DE");
  });

  it("keeps plural forms and counts how much is translated", () => {
    const p = accept(pack({ "count.messages": { one: "{n} Nachricht", other: "{n} Nachrichten" }, "toast.sent": "Gesendet" }));
    expect(p.strings["count.messages"]).toEqual({ one: "{n} Nachricht", other: "{n} Nachrichten" });
    expect(p.translated).toBe(2);
    expect(p.total).toBe(Object.keys(en).length);
  });
});

describe("the packs in the repo", () => {
  const packs = Object.entries(import.meta.glob<LanguagePack>("../../languages/*.json", { eager: true, import: "default" }));

  it("exist", () => {
    expect(packs.length).toBeGreaterThan(0);
  });

  it.each(packs)("%s loses no string to an unknown key or placeholder", (_, p) => {
    expect(accept(p).translated).toBe(Object.keys(p.strings).length);
  });
});

describe("the interface with a language pack", () => {
  it("shows the pack's text and English where the pack has none", () => {
    usePack(pack({ "toast.sent": "Gesendet: {subject}" }));
    expect(t("toast.sent", { subject: "Budget" })).toBe("Gesendet: Budget");
    expect(t("noSubject")).toBe(en.noSubject);
  });

  it("takes plural rules, dates and numbers from the pack's locale", () => {
    usePack(pack({ "count.messages": { one: "{n} Nachricht", other: "{n} Nachrichten" } }));
    expect(tn("count.messages", 1)).toBe("1 Nachricht");
    expect(tn("count.messages", 5)).toBe("5 Nachrichten");
    expect(locale()).toBe("de-DE");
  });

  it("leaves the built-in language tables on English", () => {
    i18n.lang = "ru";
    usePack(pack({}));
    expect(i18n.lang).toBe("en");
    usePack(null);
    expect(locale()).toBe("en-GB");
  });
});
