import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ago, mailboxName, result, what, type Entry } from "./journal";
import { say, sayIn } from "./fixtures";

const entry = (tool: string, letters = 0): Entry => ({ id: 1, at: 0, client: "Codex", tool, mailbox: "a", letters, outcome: "done", undo: null, to: null, set: null });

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

describe("what an agent did with the settings", () => {
  const changed = (tool: string, set: Entry["set"], lang = say) => what({ ...entry(tool), set }, lang);
  const settings = (keys: string[], plugins: { id: string; on: boolean }[] = []): Entry["set"] => ({ what: "settings", settings: keys, plugins });
  const signature = (change: "added" | "changed" | "deleted"): Entry["set"] => ({ what: "signature", mailbox: "ivan@example.com", name: "Работа", change });

  it("says it read them", () => {
    expect([what(entry("read_settings"), say), what(entry("read_settings"), sayIn("en") as unknown as typeof say)]).toEqual(["прочитал настройки", "read the settings"]);
  });

  it("names the settings and plugins it changed", () => {
    expect(changed("change_settings", settings(["threads"]))).toBe("изменил настройку: «Собирать переписку в цепочки»");
    expect(changed("change_settings", settings(["threads", "dnd_until"], [{ id: "typography", on: true }]))).toBe(
      "изменил настройки: «Собирать переписку в цепочки», «Не беспокоить», плагин «Типографика» включён",
    );
    expect(changed("change_settings", settings([], [{ id: "snooze", on: false }]))).toBe("изменил настройку: плагин «Отложить» выключен");
    expect(changed("change_settings", settings(["no_such"], [{ id: "nope", on: true }]))).toBe("изменил настройки: «no_such», плагин «nope» включён");
  });

  it("words a change of the settings that did not happen", () => {
    expect([changed("change_settings", null), changed("change_settings", null, sayIn("en") as unknown as typeof say)]).toEqual(["менял настройки", "tried to change settings"]);
  });

  it("names the signature it added, changed or deleted", () => {
    expect([changed("write_signature", signature("added")), changed("write_signature", signature("changed")), changed("delete_signature", signature("deleted"))]).toEqual([
      "добавил подпись «Работа»",
      "изменил подпись «Работа»",
      "удалил подпись «Работа»",
    ]);
    expect([changed("write_signature", null), changed("delete_signature", null)]).toEqual(["менял подпись", "удалял подпись"]);
  });

  it("names the contact whose rule it changed", () => {
    expect([changed("set_contact_rule", { what: "rule", email: "anna@example.org" }), changed("set_contact_rule", null)]).toEqual([
      "изменил правило контакта anna@example.org",
      "менял правило контакта",
    ]);
  });

  it("speaks English", () => {
    const en = sayIn("en") as unknown as typeof say;
    expect(changed("change_settings", settings(["threads"], [{ id: "typography", on: false }]), en)).toBe("changed settings: “Group mail into conversations”, plugin “Typography” switched off");
    expect([changed("write_signature", signature("added"), en), changed("set_contact_rule", { what: "rule", email: "anna@example.org" }, en)]).toEqual([
      "added the signature “Работа”",
      "changed the contact rule for anna@example.org",
    ]);
  });
});

describe("what an agent did with its mailboxes", () => {
  const en = sayIn("en") as unknown as typeof say;
  const did = (tool: string, set: Entry["set"], outcome: Entry["outcome"] = "done", lang = say) => what({ ...entry(tool), set, outcome }, lang);
  const own = (fields: string[]): Entry["set"] => ({ what: "mailbox", mailbox: "ivan@example.com", fields });
  const signIn: Entry["set"] = { what: "mailbox_sign_in", mailbox: "ivan@example.com", fields: ["password", "username", "imap", "smtp", "exchange_server"] };

  it("names the fields it changed as the mailbox's page does, or by their ids", () => {
    expect(did("change_mailbox", own(["label", "color"]))).toBe("изменил ящик ivan@example.com: «Название ящика», «Цвет»");
    expect(did("change_mailbox", own(["quota_x"]))).toBe("изменил ящик ivan@example.com: «quota_x»");
    expect(did("change_mailbox", own(["label", "color"]), "done", en)).toBe("changed the mailbox ivan@example.com: “Mailbox name”, “Colour”");
  });

  it("names the mailbox it added or removed", () => {
    expect([did("add_mailbox", { what: "mailbox_added", mailbox: "new@example.org" }), did("remove_mailbox", { what: "mailbox_removed", mailbox: "ivan@example.com" }, "allowed")]).toEqual([
      "добавил ящик new@example.org",
      "удалил ящик ivan@example.com",
    ]);
    expect([did("add_mailbox", { what: "mailbox_added", mailbox: "new@example.org" }, "done", en), did("remove_mailbox", { what: "mailbox_removed", mailbox: "ivan@example.com" }, "allowed", en)]).toEqual([
      "added the mailbox new@example.org",
      "removed the mailbox ivan@example.com",
    ]);
  });

  it("names the parts of a sign-in it changed in words of its own", () => {
    expect(did("change_mailbox_sign_in", signIn, "allowed")).toBe("изменил вход в ящик ivan@example.com: пароль, логин, сервер IMAP, сервер SMTP, сервер Exchange");
    expect(did("change_mailbox_sign_in", signIn, "done", en)).toBe("changed how ivan@example.com signs in: password, login, IMAP server, SMTP server, Exchange server");
    expect(did("change_mailbox_sign_in", { what: "mailbox_sign_in", mailbox: "ivan@example.com", fields: ["token"] })).toBe("изменил вход в ящик ivan@example.com: token");
  });

  it("words a read, and a change that did not happen", () => {
    expect(["read_mailbox", "change_mailbox", "add_mailbox"].map((t) => did(t, null))).toEqual(["прочитал настройки ящика", "менял ящик", "добавлял ящик"]);
    expect(["read_mailbox", "change_mailbox", "add_mailbox"].map((t) => did(t, null, "refused", en))).toEqual(["read the mailbox settings", "tried to change a mailbox", "tried to add a mailbox"]);
  });

  it("says it wanted to remove a mailbox or change its sign-in when the user said no or did not answer, and tried to otherwise", () => {
    const unmade = (tool: string, lang = say) => ["declined", "unanswered", "refused", "failed", "no_right"].map((o) => did(tool, null, o as Entry["outcome"], lang));
    expect(unmade("remove_mailbox")).toEqual([...Array(2).fill("хотел удалить ящик"), ...Array(3).fill("удалял ящик")]);
    expect(unmade("change_mailbox_sign_in")).toEqual([...Array(2).fill("хотел изменить вход в ящик"), ...Array(3).fill("менял вход в ящик")]);
    expect([...unmade("remove_mailbox", en).slice(1, 3), ...unmade("change_mailbox_sign_in", en).slice(1, 3)]).toEqual([
      "wanted to remove a mailbox",
      "tried to remove a mailbox",
      "wanted to change how a mailbox signs in",
      "tried to change how a mailbox signs in",
    ]);
    expect(`${did("remove_mailbox", null, "declined")}: ${result("declined", say)}`).toBe("хотел удалить ящик: вы отклонили");
  });
});

describe("what an agent did with the keys", () => {
  const en = sayIn("en") as unknown as typeof say;
  const keys = (list: string[], lang = say) => what({ ...entry("change_keys"), set: { what: "keys", command: "core.archive", title: "Архив", keys: list } }, lang);

  it("names the command and the keys it has now, or says it has none", () => {
    expect([keys(["e", "Mod+Shift+a"]), keys([])]).toEqual(["изменил клавиши «Архив»: e/у, Ctrl+Shift+A", "изменил клавиши «Архив»: без клавиши"]);
    expect([keys(["g"], en), keys([], en)]).toEqual(["changed the keys of “Архив”: g", "changed the keys of “Архив”: no key"]);
  });

  it("words a read, and a change that did not happen", () => {
    expect([what(entry("read_keys"), say), what(entry("change_keys"), say)]).toEqual(["прочитал клавиши", "менял клавиши"]);
    expect([what(entry("read_keys"), en), what(entry("change_keys"), en)]).toEqual(["read the keys", "tried to change keys"]);
  });
});

describe("the tools of the agent server", () => {
  it("each has words of its own in the journal", () => {
    const source = readFileSync(new URL("../../crates/depesha-mcp/src/tools.rs", import.meta.url), "utf-8");
    const tools = [...source.matchAll(/#\[tool\([\s\S]*?\)\]\s*async fn (\w+)/g)].map((m) => m[1]!);
    expect(tools).toContain("remove_mailbox");
    expect(tools.filter((tool) => what(entry(tool), say) === tool)).toEqual([]);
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
