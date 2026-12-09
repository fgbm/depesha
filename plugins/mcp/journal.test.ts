import { describe, expect, it } from "vitest";
import { ago, mailboxName, result, what, type Entry } from "./journal";
import { say, sayIn } from "./fixtures";

const entry = (tool: string, letters = 0): Entry => ({ id: 1, at: 0, client: "Codex", tool, mailbox: "a", letters, outcome: "done", undo: null, to: null });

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

  it("words what a writing agent did, with the count", () => {
    expect(what(entry("mark_letters", 1), say)).toBe("пометил 1 письмо");
    expect(what(entry("move_letters", 12), say)).toBe("перенёс 12 писем");
    expect(what(entry("snooze_letters", 3), say)).toBe("отложил 3 письма");
    expect(what(entry("undo", 1), say)).toBe("отменял своё действие");
    expect(what(entry("write_draft", 1), say)).toBe("подготовил черновик");
  });

  it("words a call that touched no letter", () => {
    expect(what(entry("mark_letters"), say)).toBe("помечал письма");
    expect(what(entry("move_letters"), say)).toBe("переносил письма");
    expect(what(entry("snooze_letters"), say)).toBe("откладывал письма");
    expect(what(entry("write_draft"), say)).toBe("готовил черновик");
  });

  it("speaks English", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect(what(entry("move_letters", 1), en)).toBe("moved 1 letter");
    expect(what(entry("mark_letters", 4), en)).toBe("changed 4 letters");
    expect(what(entry("snooze_letters"), en)).toBe("tried to snooze letters");
    expect(what(entry("write_draft", 1), en)).toBe("prepared a draft");
    expect(what(entry("write_draft"), en)).toBe("tried to prepare a draft");
  });

  it("counts the drafts deleted, and words a deletion that did not happen", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([1, 3, 5, 21].map((n) => what(entry("delete_drafts", n), say))).toEqual(["удалил 1 черновик", "удалил 3 черновика", "удалил 5 черновиков", "удалил 21 черновик"]);
    expect([what(entry("delete_drafts", 1), en), what(entry("delete_drafts", 2), en)]).toEqual(["deleted 1 draft", "deleted 2 drafts"]);
    const asked = (outcome: Entry["outcome"]) => what({ ...entry("delete_drafts", 2), outcome }, say);
    expect(["declined", "unanswered", "failed", "refused", "no_right"].map((o) => asked(o as Entry["outcome"]))).toEqual(Array(5).fill("удалял черновики"));
    expect([asked("allowed"), what({ ...entry("delete_drafts", 1), outcome: "allowed" }, en)]).toEqual(["удалил 2 черновика", "deleted 1 draft"]);
    expect(what(entry("delete_drafts", 0), say)).toBe("удалял черновики");
    expect(what({ ...entry("delete_drafts", 0), outcome: "declined" }, en)).toBe("tried to delete drafts");
  });

  it("counts the letters deleted permanently, and words a deletion that did not happen", () => {
    const en = sayIn("en") as unknown as typeof say;
    const asked = (outcome: Entry["outcome"], lang = say) => what({ ...entry("delete_forever", 3), outcome }, lang);
    expect([1, 3, 14].map((n) => what(entry("delete_forever", n), say))).toEqual(["удалил насовсем 1 письмо", "удалил насовсем 3 письма", "удалил насовсем 14 писем"]);
    expect(["refused", "failed", "no_right"].map((o) => asked(o as Entry["outcome"]))).toEqual(Array(3).fill("удалял письма насовсем"));
    expect(what(entry("delete_forever", 0), say)).toBe("удалял письма насовсем");
    expect([what(entry("delete_forever", 1), en), asked("refused", en)]).toEqual(["deleted 1 letter permanently", "tried to delete letters permanently"]);
  });

  it("keeps the name of a tool it does not know", () => {
    expect(what(entry("send_letter", 4), say)).toBe("send_letter");
  });
});

describe("what an agent did with letters to delete permanently", () => {
  const asked = (outcome: Entry["outcome"], letters: number, lang = say) => what({ ...entry("delete_forever", letters), outcome }, lang);

  it("says the deletion the user allowed as done", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([asked("allowed", 1), asked("allowed", 14), asked("allowed", 2, en)]).toEqual(["удалил насовсем 1 письмо", "удалил насовсем 14 писем", "deleted 2 letters permanently"]);
  });

  it("counts what was asked for when the user said no or did not answer", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([asked("declined", 14), asked("unanswered", 1), asked("declined", 3)]).toEqual(["хотел удалить насовсем 14 писем", "хотел удалить насовсем 1 письмо", "хотел удалить насовсем 3 письма"]);
    expect([asked("declined", 0), asked("declined", 14, en)]).toEqual(["удалял письма насовсем", "wanted to delete 14 letters permanently"]);
  });
});

describe("what an agent did with a letter to send", () => {
  const sent = (outcome: Entry["outcome"], to: Entry["to"] = null, lang = say) => what({ ...entry("send_draft", 1), outcome, to }, lang);

  it("says whom it sent the letter to when it went", () => {
    expect([sent("allowed", { first: "anna@example.org", more: 1 }), sent("done", { first: "anna@example.org", more: 0 })]).toEqual([
      "отправил письмо для anna@example.org и ещё 1",
      "отправил письмо для anna@example.org",
    ]);
    expect([sent("allowed"), sent("done")]).toEqual(["отправил письмо", "отправил письмо"]);
  });

  it("says it wanted to when the user said no or did not answer, and tried to when it was refused or failed", () => {
    expect(["declined", "unanswered"].map((o) => sent(o as Entry["outcome"]))).toEqual(Array(2).fill("хотел отправить письмо"));
    expect(["refused", "failed", "no_right"].map((o) => sent(o as Entry["outcome"]))).toEqual(Array(3).fill("пробовал отправить письмо"));
    expect(`${sent("declined")}: ${result("declined", say)}`).toBe("хотел отправить письмо: вы отклонили");
  });

  it("speaks English", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([sent("allowed", { first: "anna@example.org", more: 2 }, en), sent("done", null, en), sent("declined", null, en), sent("no_right", null, en)]).toEqual([
      "sent a letter to anna@example.org and 2 more",
      "sent a letter",
      "wanted to send a letter",
      "tried to send a letter",
    ]);
  });
});

describe("the rest of a row", () => {
  it("words the result", () => {
    expect(["done", "refused", "failed", "undone"].map((o) => result(o as Entry["outcome"], say))).toEqual(["готово", "отказано", "не вышло", "отменено"]);
  });

  it("words the answer to a question, or its absence", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([result("declined", say), result("unanswered", say)]).toEqual(["вы отклонили", "не дождался ответа"]);
    expect([result("declined", en), result("unanswered", en)]).toEqual(["you declined", "no answer"]);
    expect([result("allowed", say), result("allowed", en)]).toEqual(["вы разрешили", "you allowed"]);
  });

  it("tells a call without the right from one the server refused", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect([result("no_right", say), result("refused", say), result("no_right", en)]).toEqual(["отказано: нет прав", "отказано", "refused: no right"]);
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
