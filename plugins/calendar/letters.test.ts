import { describe, expect, it } from "vitest";
import type { FollowupInfo, PluginContext } from "@depesha/plugin-api";
import { row } from "../../src/lib/testing";
import { letterLabel, lettersCount, pillLabel, pillsIn, type Letter } from "./letters";

const s = (d: number, h: number, m: number, sec = 0) => new Date(2026, 11, d, h, m, sec).getTime() / 1000;
const FROM = new Date(2026, 11, 7).getTime();
const TO = new Date(2026, 11, 14).getTime();
const BOTH = { back: true, answer: true };

const wait = (deadline: number, status: FollowupInfo["status"] = "waiting") => ({ status, deadline, due: deadline }) as FollowupInfo;

const words = (lang: "en" | "ru") =>
  ({
    t: (text: { en: string; ru: string }, params: Record<string, string | number> = {}) => text[lang].replace(/\{(\w+)\}/g, (_, k: string) => String(params[k])),
    plural: (n: number, forms: { en: Record<string, string>; ru: Record<string, string> }) => {
      const set = forms[lang];
      return (set[new Intl.PluralRules(lang).select(n)] ?? set.other).replace("{n}", String(n));
    },
  }) as unknown as Pick<PluginContext, "t" | "plural">;

describe("the letters of a range", () => {
  it("keeps the moments from the range's first second up to its end, the end left out", () => {
    const rows = [row(1, { snoozed_until: FROM / 1000 - 1 }), row(2, { snoozed_until: FROM / 1000 }), row(3, { snoozed_until: TO / 1000 - 1 }), row(4, { snoozed_until: TO / 1000 })];
    expect(pillsIn(rows, FROM, TO, BOTH).flatMap((p) => p.letters.map((l) => l.id))).toEqual([2, 3]);
  });

  it("takes a snoozed letter at its return and a wait still waiting at its deadline, not an answered or closed one", () => {
    const rows = [
      row(1, { snoozed_until: s(9, 9, 12) }),
      row(2, { followup: wait(s(10, 13, 0)) }),
      row(3, { followup: wait(s(10, 14, 0), "answered") }),
      row(4, { followup: wait(s(10, 15, 0), "closed") }),
      row(5),
    ];
    expect(pillsIn(rows, FROM, TO, BOTH).map((p) => p.letters)).toEqual([[{ id: 1, kind: "back", subject: "Letter 1" }], [{ id: 2, kind: "answer", subject: "Letter 2" }]]);
  });

  it("leaves out the kind whose plugin is off", () => {
    const rows = [row(1, { snoozed_until: s(9, 9, 12) }), row(2, { followup: wait(s(10, 13, 0)) })];
    expect(pillsIn(rows, FROM, TO, { back: false, answer: true }).map((p) => p.letters[0].kind)).toEqual(["answer"]);
    expect(pillsIn(rows, FROM, TO, { back: true, answer: false }).map((p) => p.letters[0].kind)).toEqual(["back"]);
  });

  it("takes a letter that both lists give once", () => {
    const both = row(1, { snoozed_until: s(9, 9, 12), followup: wait(s(10, 13, 0)) });
    expect(pillsIn([both, both], FROM, TO, BOTH).map((p) => p.letters.length)).toEqual([1, 1]);
  });
});

describe("the pills of a range", () => {
  it("join the letters of one local minute, in time order, and part the next minute and the next day", () => {
    const rows = [
      row(1, { snoozed_until: s(11, 9, 12, 59) }),
      row(2, { snoozed_until: s(9, 23, 59, 30) }),
      row(3, { followup: wait(s(11, 9, 12, 5)) }),
      row(4, { snoozed_until: s(11, 9, 13) }),
      row(5, { snoozed_until: s(10, 0, 0, 10) }),
      row(6, { snoozed_until: s(11, 9, 12) }),
    ];
    const pills = pillsIn(rows, FROM, TO, BOTH);
    expect(pills.map((p) => [p.at, p.letters.map((l) => l.id).sort()])).toEqual([
      [s(9, 23, 59) * 1000, [2]],
      [s(10, 0, 0) * 1000, [5]],
      [s(11, 9, 12) * 1000, [1, 3, 6]],
      [s(11, 9, 13) * 1000, [4]],
    ]);
    expect(new Set(pills.map((p) => p.id)).size).toBe(4);
  });
});

describe("the words of a pill", () => {
  const back: Letter = { id: 1, kind: "back", subject: "Отчёт за ноябрь" };
  const answer: Letter = { id: 2, kind: "answer", subject: "Закупка" };

  it("name a letter by its kind and subject", () => {
    expect(letterLabel(words("ru"), back)).toBe("Вернётся: Отчёт за ноябрь");
    expect(letterLabel(words("ru"), answer)).toBe("Ответ нужен: Закупка");
    expect(letterLabel(words("en"), back)).toBe("Back: Отчёт за ноябрь");
    expect(letterLabel(words("en"), answer)).toBe("Answer due: Закупка");
  });

  it("say a letter without a subject as the list does", () => {
    expect(letterLabel(words("ru"), { ...back, subject: "" })).toBe("Вернётся: (без темы)");
    expect(letterLabel(words("en"), { ...answer, subject: "  " })).toBe("Answer due: (no subject)");
  });

  it("count the letters of several", () => {
    expect([1, 2, 5, 21].map((n) => lettersCount(words("ru"), n))).toEqual(["1 письмо", "2 письма", "5 писем", "21 письмо"]);
    expect([1, 2].map((n) => lettersCount(words("en"), n))).toEqual(["1 letter", "2 letters"]);
    expect(pillLabel(words("ru"), { id: "x", at: 0, letters: [back, answer, back] })).toBe("3 письма");
    expect(pillLabel(words("ru"), { id: "x", at: 0, letters: [answer] })).toBe("Ответ нужен: Закупка");
  });
});
