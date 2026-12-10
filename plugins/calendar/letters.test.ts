import { describe, expect, it, vi } from "vitest";
import type { FollowupInfo, ListQuery, PluginContext } from "@depesha/plugin-api";
import { row, rows } from "../../src/lib/testing";
import { letterLabel, lettersAsked, lettersCount, lettersKey, lettersOf, pillLabel, pillsIn, type Letter } from "./letters";

const ms = (d: number, h: number, m: number, sec = 0) => new Date(2026, 11, d, h, m, sec).getTime();
const s = (d: number, h: number, m: number, sec = 0) => ms(d, h, m, sec) / 1000;
const FROM = new Date(2026, 11, 7).getTime();
const TO = new Date(2026, 11, 14).getTime();
const BOTH = { back: true, answer: true };

const wait = (deadline: number, status: FollowupInfo["status"] = "waiting") => ({ status, deadline, due: deadline }) as FollowupInfo;
const back = (id: number, at: number, subject = `Letter ${id}`): Letter => ({ id, kind: "back", subject, at });

const words = (lang: "en" | "ru") =>
  ({
    t: (text: { en: string; ru: string }, params: Record<string, string | number> = {}) => text[lang].replace(/\{(\w+)\}/g, (_, k: string) => String(params[k])),
    plural: (n: number, forms: { en: Record<string, string>; ru: Record<string, string> }) => {
      const set = forms[lang];
      return (set[new Intl.PluralRules(lang).select(n)] ?? set.other).replace("{n}", String(n));
    },
  }) as unknown as Pick<PluginContext, "t" | "plural">;

describe("the letters of the two lists", () => {
  it("are a snoozed letter at its return and a wait still waiting at its deadline, not an answered or closed one", () => {
    const waits = [row(2, { followup: wait(s(10, 13, 0)) }), row(3, { followup: wait(s(10, 14, 0), "answered") }), row(4, { followup: wait(s(10, 15, 0), "closed") })];
    expect(lettersOf([row(1, { snoozed_until: s(9, 9, 12) })], waits)).toEqual([back(1, ms(9, 9, 12)), { id: 2, kind: "answer", subject: "Letter 2", at: ms(10, 13, 0) }]);
  });

  it("take each kind from its own list: a snoozed letter that also waits is only back", () => {
    const both = row(1, { snoozed_until: s(9, 9, 12), followup: wait(s(10, 13, 0)) });
    expect(lettersOf([both], []).map((l) => l.kind)).toEqual(["back"]);
    expect(lettersOf([], [both]).map((l) => l.kind)).toEqual(["answer"]);
  });

  it("count a letter a list gives twice once", () => {
    const one = row(1, { snoozed_until: s(9, 9, 12) });
    expect(lettersOf([one, one], [])).toHaveLength(1);
  });

  it("have a key that changes only with what the grid shows of them", () => {
    const one = lettersOf([row(1, { snoozed_until: s(9, 9, 12) })], []);
    expect(lettersKey(lettersOf([row(1, { snoozed_until: s(9, 9, 12), size: 99 })], []))).toBe(lettersKey(one));
    expect(lettersKey(lettersOf([row(1, { snoozed_until: s(9, 9, 13) })], []))).not.toBe(lettersKey(one));
    expect(lettersKey(lettersOf([row(1, { snoozed_until: s(9, 9, 12), subject: "Другая" })], []))).not.toBe(lettersKey(one));
  });
});

describe("asking for the lists", () => {
  it("goes on page by page until a page is not full, and asks only for the kinds on", async () => {
    const snoozed = rows(1, 2500).map((r) => ({ ...r, snoozed_until: s(9, 9, 0) }));
    const backend = vi.fn(async (_c: string, args: { query: ListQuery }) => {
      const { offset = 0, limit = 0 } = args.query;
      return args.query.snoozed_only ? snoozed.slice(offset, offset + limit) : [];
    });
    const ctx = { backend } as unknown as PluginContext;
    expect(await lettersAsked(ctx, { back: true, answer: false })).toHaveLength(2500);
    expect(backend.mock.calls.map(([, a]) => a.query.offset)).toEqual([0, 1000, 2000]);
    expect(backend.mock.calls.every(([c, a]) => c === "messages" && a.query.snoozed_only && a.query.threads === false)).toBe(true);
    backend.mockClear();
    expect(await lettersAsked(ctx, { back: false, answer: false })).toEqual([]);
    expect(backend).not.toHaveBeenCalled();
  });
});

describe("the pills of a range", () => {
  it("keep the letters from the range's first second up to its end, the end left out", () => {
    const list = [back(1, FROM - 1000), back(2, FROM), back(3, TO - 1000), back(4, TO)];
    expect(pillsIn(list, FROM, TO, BOTH).flatMap((p) => p.letters.map((l) => l.id))).toEqual([2, 3]);
  });

  it("leave out the kind whose plugin is off", () => {
    const list = [back(1, ms(9, 9, 12)), { id: 2, kind: "answer" as const, subject: "", at: ms(10, 13, 0) }];
    expect(pillsIn(list, FROM, TO, { back: false, answer: true }).map((p) => p.letters[0].kind)).toEqual(["answer"]);
    expect(pillsIn(list, FROM, TO, { back: true, answer: false }).map((p) => p.letters[0].kind)).toEqual(["back"]);
  });

  it("join the letters whose pills would overlap, one after another, at the first one's time", () => {
    const pills = pillsIn([back(3, ms(9, 14, 12)), back(1, ms(9, 14, 3)), back(2, ms(9, 14, 7))], FROM, TO, BOTH);
    expect(pills.map((p) => [p.at, p.letters.map((l) => l.id)])).toEqual([[ms(9, 14, 3), [1, 2, 3]]]);
  });

  it("part letters half an hour apart, and those of two days", () => {
    expect(pillsIn([back(1, ms(9, 14, 0)), back(2, ms(9, 14, 30))], FROM, TO, BOTH).map((p) => p.letters.length)).toEqual([1, 1]);
    expect(pillsIn([back(1, ms(9, 23, 59, 30)), back(2, ms(10, 0, 0, 10))], FROM, TO, BOTH).map((p) => p.letters.length)).toEqual([1, 1]);
  });

  it("join a letter only within the drawn pill of the first one, not along a chain", () => {
    const pills = pillsIn([back(1, ms(9, 9, 0)), back(2, ms(9, 9, 20)), back(3, ms(9, 9, 40))], FROM, TO, BOTH);
    expect(pills.map((p) => [p.at, p.letters.map((l) => l.id)])).toEqual([
      [ms(9, 9, 0), [1, 2]],
      [ms(9, 9, 40), [3]],
    ]);
  });

  it("join two letters late in the evening whose pills rise to stay in the day", () => {
    expect(pillsIn([back(1, ms(9, 23, 20)), back(2, ms(9, 23, 59))], FROM, TO, BOTH).map((p) => p.letters.length)).toEqual([2]);
  });

  // A pill is 20 px: 25 minutes in slots of 24 px, 15 minutes in slots of 40 px.
  it("join by the drawn pill at the height of a slot given", () => {
    const list = [back(1, ms(9, 9, 0)), back(2, ms(9, 9, 20)), back(3, ms(9, 23, 30)), back(4, ms(9, 23, 59))];
    expect(pillsIn(list, FROM, TO, BOTH).map((p) => p.letters.length)).toEqual([2, 2]);
    expect(pillsIn(list, FROM, TO, BOTH, 40).map((p) => p.letters.length)).toEqual([1, 1, 1, 1]);
  });

  it("have ids of their own", () => {
    const pills = pillsIn([back(1, ms(9, 9, 0)), back(2, ms(9, 10, 0)), back(3, ms(10, 9, 0))], FROM, TO, BOTH);
    expect(new Set(pills.map((p) => p.id)).size).toBe(3);
  });
});

describe("the words of a pill", () => {
  const report = back(1, 0, "Отчёт за ноябрь");
  const purchase: Letter = { id: 2, kind: "answer", subject: "Закупка", at: 0 };

  it("name a letter by its kind and subject", () => {
    expect(letterLabel(words("ru"), report)).toBe("Вернётся: Отчёт за ноябрь");
    expect(letterLabel(words("ru"), purchase)).toBe("Ответ нужен: Закупка");
    expect(letterLabel(words("en"), report)).toBe("Back: Отчёт за ноябрь");
    expect(letterLabel(words("en"), purchase)).toBe("Reply needed: Закупка");
  });

  it("say a letter without a subject as the list does", () => {
    expect(letterLabel(words("ru"), { ...report, subject: "" })).toBe("Вернётся: (без темы)");
    expect(letterLabel(words("en"), { ...purchase, subject: "  " })).toBe("Reply needed: (no subject)");
  });

  it("count the letters of several", () => {
    expect([1, 2, 5, 21].map((n) => lettersCount(words("ru"), n))).toEqual(["1 письмо", "2 письма", "5 писем", "21 письмо"]);
    expect([1, 2].map((n) => lettersCount(words("en"), n))).toEqual(["1 message", "2 messages"]);
    expect(pillLabel(words("ru"), { id: "x", at: 0, letters: [report, purchase, report] })).toBe("3 письма");
    expect(pillLabel(words("ru"), { id: "x", at: 0, letters: [purchase] })).toBe("Ответ нужен: Закупка");
  });
});
