import { describe, expect, it } from "vitest";
import { ago, mailboxName, result, what, type Entry } from "./journal";
import { say } from "./fixtures";

const entry = (tool: string, letters = 0): Entry => ({ at: 0, client: "Codex", tool, mailbox: "a", letters, outcome: "done" });

describe("what an agent did", () => {
  it("names each tool in words", () => {
    expect(what(entry("list_mailboxes"), say)).toBe("посмотрел ящики");
    expect(what(entry("read_letter", 1), say)).toBe("прочёл письмо");
    expect(what(entry("read_attachment", 1), say)).toBe("открыл вложение");
  });

  it("counts the letters found with the right form", () => {
    expect(what(entry("search_letters", 0), say)).toBe("искал письма, не нашёл");
    expect(what(entry("search_letters", 1), say)).toBe("нашёл 1 письмо");
    expect(what(entry("search_letters", 3), say)).toBe("нашёл 3 письма");
    expect(what(entry("search_letters", 12), say)).toBe("нашёл 12 писем");
    expect(what(entry("search_letters", 21), say)).toBe("нашёл 21 письмо");
  });

  it("counts the letters of a thread", () => {
    expect(what(entry("read_thread", 5), say)).toBe("прочёл цепочку (5 писем)");
    expect(what(entry("read_thread", 2), say)).toBe("прочёл цепочку (2 письма)");
  });

  it("keeps the name of a tool it does not know", () => {
    expect(what(entry("move_letters", 4), say)).toBe("move_letters");
  });
});

describe("the rest of a row", () => {
  it("words the result", () => {
    expect(["done", "refused", "failed"].map((o) => result(o as Entry["outcome"], say))).toEqual(["готово", "отказано", "не вышло"]);
  });

  it("says how long ago", () => {
    expect(ago(1000, 1010, say)).toBe("только что");
    expect(ago(1000, 1000 + 300, say)).toBe("5 мин назад");
    expect(ago(1000, 1000 + 7200, say)).toBe("2 ч назад");
    expect(ago(1000, 1000 + 3 * 86400, say)).toBe("3 дн назад");
  });

  it("names a mailbox by its label, then its name, then its address", () => {
    const a = { id: "1", email: "a@x.org", display_name: "Работа" };
    expect(mailboxName({ ...a, label: "Личная" })).toBe("Личная");
    expect(mailboxName(a)).toBe("Работа");
    expect(mailboxName({ ...a, display_name: "" })).toBe("a@x.org");
  });
});
