import { afterEach, beforeEach, describe as suite, expect, it } from "vitest";
import { i18n } from "./i18n.svelte";
import { blankPerson, type Person } from "./people";
import { addTyped, condLabel, condOptions, condToken, describe, joinQuery, splitQuery, typedOperator, withCond, type CondContext } from "./searchQuery";

beforeEach(() => {
  i18n.lang = "ru";
});
afterEach(() => {
  i18n.lang = "en";
});

const irina: Person = {
  ...blankPerson("irina@example.com"),
  name: "Ирина Петрова",
  uses: 5,
  emails: [
    { email: "irina@example.com", primary: true, uses: 4, name: "" },
    { email: "ip@example.org", primary: false, uses: 1, name: "" },
  ],
};
const oleg: Person = { ...blankPerson("oleg@example.com"), name: "Олег", uses: 9 };
const hidden: Person = { ...blankPerson("robot@example.com"), name: "Ирина Робот", hidden: true };

const folder = (name: string, display_name = name) => ({ name, display_name, delimiter: "/" });
const ctx = (over: Partial<CondContext> = {}): CondContext => ({
  lang: "ru",
  now: new Date(2026, 9, 5),
  folders: [{ ...folder("INBOX"), role: "inbox" }, folder("Работа"), folder("Работа/Проекты"), folder("Мои папки")],
  accounts: [{ email: "carol@example.com" }],
  labels: ["Срочно", "Клиент Север"],
  people: [irina, oleg, hidden],
  threshold: 25,
  ...over,
});

const tokens = (text: string) => splitQuery(text).conds.map((c) => c.token);
const keys = (text: string) => splitQuery(text).conds.map((c) => c.key);

suite("splitQuery", () => {
  it("keeps the order of the words among conditions", () => {
    const q = splitQuery('акт от:ivan "два слова" есть:вложение счёт');
    expect(q.words).toBe('акт "два слова" счёт');
    expect(q.conds).toEqual([
      { key: "from", token: "от:ivan", value: "ivan" },
      { key: "files", token: "есть:вложение", value: "вложение" },
    ]);
  });

  it("unwraps quotes but keeps those of an address", () => {
    expect(splitQuery('от:"Ирина П"').conds).toEqual([{ key: "from", token: 'от:"Ирина П"', value: "Ирина П" }]);
    expect(splitQuery('from:"a b"@x.example док').conds[0].value).toBe('"a b"@x.example');
    // A phrase quoted whole is still an operator to the core.
    expect(splitQuery('"from:ivan petrov"').conds[0]).toMatchObject({ key: "from", value: "ivan petrov" });
  });

  it("knows both languages", () => {
    const en = "from:a to:b subject:c has:attachment is:unread is:starred is:important after:2026-01-02 older:1y year:2025 larger:25M smaller:1.5G in:Work account:w label:x";
    const ru = "от:a кому:b тема:c есть:вложения это:непрочитанные это:флаг это:важное после:02.01.2026 старше:2г год:2025 больше:25МБ меньше:1,5гб в:Работа ящик:w метки:x";
    const want = ["from", "to", "subject", "files", "unread", "flagged", "important", "when", "when", "when", "size", "size", "folder", "account", "label"];
    expect(keys(en)).toEqual(want);
    expect(keys(ru)).toEqual(want);
    expect(keys("с:2026-01-01 до:2026-02-01 новее:7д моложе:3мес newer:2w аккаунт:x")).toEqual(["when", "when", "when", "when", "when", "account"]);
  });

  it("leaves what the core does not understand as words", () => {
    const text = "http://x.example тема: :x is:whatever has:virus до:завтра после:2026-02-30 older:soon newer:7x год:24 larger:huge больше:-1M больше:1.2.3 foo:bar \"\"";
    const q = splitQuery(text);
    expect(q.conds).toEqual([]);
    expect(q.words).toBe(text);
  });

  it("is rejoined into the same query", () => {
    for (const text of ['акт от:"Ирина П" x "два слова" в:"Мои папки/*"', 'слово от:"ivan ', '"abc from:x', 'в:"a b', 'from:"a b"@x.org "c']) {
      const q = splitQuery(text);
      const again = splitQuery(joinQuery(q.words, q.conds));
      const bare = (s: typeof q) => ({ words: s.words, conds: s.conds.map(({ key, value }) => ({ key, value })) });
      expect(bare(again), text).toEqual(bare(q));
    }
    expect(joinQuery("a b", splitQuery("x от:y").conds)).toBe("от:y a b");
    expect(joinQuery("", [])).toBe("");
  });
});

suite("withCond and condToken", () => {
  it("replaces every condition of the key at the place of the first", () => {
    expect(withCond("a после:2026-01-01 от:x до:2026-02-01 b", "when", "год:2025")).toBe("год:2025 от:x a b");
    expect(withCond("от:x a", "when", "новее:7д")).toBe("от:x новее:7д a");
    expect(withCond("от:x есть:вложение a", "from", null)).toBe("есть:вложение a");
  });

  it("writes operators in the interface language and quotes spaces", () => {
    expect(condToken("from", "Ирина П", "ru")).toBe('от:"Ирина П"');
    expect(condToken("folder", 'Мои "папки"/*', "en")).toBe('in:"Мои папки/*"');
    expect(condToken("files", "", "ru")).toBe("есть:вложение");
    expect(condToken("unread", "", "en")).toBe("is:unread");
    expect(condToken("flagged", "", "ru")).toBe("это:флаг");
    expect(condToken("important", "", "ru")).toBe("это:важное");
    expect(condToken("when", "2025", "ru", "year")).toBe("год:2025");
    expect(condToken("when", "2026-03-01", "en")).toBe("after:2026-03-01");
    expect(condToken("size", "25M", "en")).toBe("larger:25M");
    for (const key of ["from", "to", "subject", "files", "unread", "flagged", "important", "folder", "account", "label"] as const) {
      for (const lang of ["ru", "en"] as const) expect(keys(condToken(key, "v", lang)), key).toEqual([key]);
    }
  });
});

suite("condLabel and describe", () => {
  const label = (text: string, c = ctx()) => condLabel(splitQuery(text).conds[0], c);

  it("names a contact by any of their addresses", () => {
    expect(label("от:ip@example.org")).toEqual({ name: "От", value: "Ирина Петрова" });
    expect(label("кому:IRINA@example.com|ip@example.org")).toEqual({ name: "Кому", value: "Ирина Петрова" });
    expect(label("от:irina@example.com|oleg@example.com").value).toBe("irina@example.com|oleg@example.com");
    expect(label("от:ирина").value).toBe("ирина");
  });

  it("names folders as the sidebar does", () => {
    expect(label("в:INBOX").value).toBe("Входящие");
    expect(label("в:inbox").value).toBe("Входящие");
    expect(label("в:Работа/*")).toEqual({ name: "Папка", value: "Работа и подпапки" });
    expect(label("в:Нет").value).toBe("Нет");
  });

  it("words dates and sizes", () => {
    expect(label("новее:7д").value).toBe("за неделю");
    expect(label("newer:1m").value).toBe("за месяц");
    expect(label("новее:1г").value).toBe("за год");
    expect(label("новее:3д").value).toBe("новее 3д");
    expect(label("старше:1г").value).toBe("старше 1г");
    expect(label("год:2025")).toEqual({ name: "Когда", value: "2025" });
    expect(label("после:2026-03-01").value).toBe("с 1 мар 2026");
    expect(label("до:01.03.2026").value).toBe("до 1 мар 2026");
    expect(label("больше:25М")).toEqual({ name: "Размер", value: "больше 25 МБ" });
    expect(label("smaller:500K").value).toBe("меньше 500 КБ");
    expect(label("есть:вложение")).toEqual({ name: "С вложением", value: "" });
  });

  it("describes a query in words", () => {
    expect(describe("договор от:ip@example.org есть:вложение год:2025", ctx())).toBe("договор, от: Ирина Петрова, с вложением, 2025");
    i18n.lang = "en";
    expect(describe("in:Работа is:unread", ctx({ lang: "en" }))).toBe("folder: Работа, unread");
  });
});

suite("condOptions", () => {
  const rows = (...a: Parameters<typeof condOptions>) => condOptions(...a).map((o) => [o.title, o.token]);

  it("offers contacts with all their addresses, then the typed text", () => {
    expect(condOptions("from", "", ctx()).map((o) => o.title)).toEqual(["Олег", "Ирина Петрова"]);
    expect(condOptions("from", "ip@", ctx())).toEqual([
      { token: "от:irina@example.com|ip@example.org", title: "Ирина Петрова", detail: "irina@example.com" },
      { token: "от:ip@", title: "ip@", detail: "", literal: true },
    ]);
    expect(rows("to", "ирина петрова", ctx())).toEqual([["Ирина Петрова", "кому:irina@example.com|ip@example.org"]]);
    const many = Array.from({ length: 12 }, (_, i) => blankPerson(`p${i}@x.example`));
    expect(condOptions("from", "", ctx({ people: many }))).toHaveLength(8);
  });

  it("offers periods and years", () => {
    expect(rows("when", "", ctx())).toEqual([
      ["За неделю", "новее:7д"],
      ["За месяц", "новее:1м"],
      ["За год", "новее:1г"],
      ["2026", "год:2026"],
      ["2025", "год:2025"],
      ["2024", "год:2024"],
      ["2023", "год:2023"],
    ]);
    expect(rows("when", "мес", ctx())).toEqual([["За месяц", "новее:1м"]]);
  });

  it("reads the filter as a date or a year", () => {
    expect(rows("when", "01.03.2026", ctx())).toEqual([
      ["С 1 мар 2026", "после:01.03.2026"],
      ["До 1 мар 2026", "до:01.03.2026"],
    ]);
    expect(rows("when", "2019", ctx())).toEqual([["2019", "год:2019"]]);
  });

  it("offers the threshold and the usual sizes once each", () => {
    expect(rows("size", "", ctx()).map((r) => r[1])).toEqual(["больше:25М", "больше:10М", "больше:50М", "больше:100М"]);
    expect(rows("size", "", ctx({ threshold: 7 }))[0]).toEqual(["Больше 7 МБ", "больше:7М"]);
  });

  it("offers folders, mailboxes and labels, an exact filter included", () => {
    expect(condOptions("folder", "Работа", ctx())).toEqual([
      { token: "в:Работа", title: "Работа", detail: "только папка" },
      { token: "в:Работа/*", title: "Работа", detail: "папка и 1 подпапка" },
      { token: "в:Работа/Проекты", title: "Работа/Проекты", detail: "только папка" },
    ]);
    expect(rows("folder", "мои п", ctx())).toEqual([["Мои папки", 'в:"Мои папки"']]);
    expect(rows("account", "carol@example.com", ctx())).toEqual([["carol@example.com", "ящик:carol@example.com"]]);
    expect(rows("label", "Срочно", ctx())).toEqual([["Срочно", "метка:Срочно"]]);
    expect(rows("label", "клиент с", ctx())).toEqual([["Клиент Север", 'метка:"Клиент Север"']]);
  });

  it("offers the typed subject", () => {
    expect(rows("subject", "акт сверки", ctx())).toEqual([["акт сверки", 'тема:"акт сверки"']]);
    expect(condOptions("subject", " ", ctx())).toEqual([]);
    expect(condOptions("unread", "", ctx())).toEqual([]);
  });
});

suite("tokens", () => {
  it("keeps a condition as typed", () => {
    expect(tokens('ОТ:"Ирина П" Year:2025')).toEqual(['ОТ:"Ирина П"', "Year:2025"]);
  });
});

suite("what is typed over the search shown", () => {
  it("replaces the condition of its key and keeps the others", () => {
    expect(addTyped("от:ann есть:вложение договор", "from:bob счёт")).toBe("есть:вложение from:bob счёт");
    expect(addTyped("от:ann договор", "")).toBe("от:ann");
    expect(addTyped("после:2025-01-01", "до:2025-02-01")).toBe("после:2025-01-01 до:2025-02-01");
    expect(addTyped("после:2025-01-01", "после:2025-02-01")).toBe("после:2025-02-01");
  });

  it("names the operator being typed", () => {
    expect(typedOperator('в:"Мои')).toEqual({ key: "folder", value: "Мои" });
    expect(typedOperator("год:20")).toEqual({ key: "when", value: "20" });
    expect(typedOperator("has:")).toEqual({ key: "files", value: "" });
    expect(typedOperator("http://x")).toBeNull();
    expect(typedOperator("договор")).toBeNull();
  });
});
