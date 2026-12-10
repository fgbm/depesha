// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import Question from "./Question.svelte";
import { mcp, type McpView, type Question as Asked } from "./state.svelte";
import { say } from "./fixtures";
import { i18n } from "../../src/lib/i18n.svelte";

let view: ReturnType<typeof mount> | null = null;
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => true);
const fail = vi.fn();
const toast = vi.fn();
const draftToSend = vi.fn();
let stored: Record<string, unknown> = {};
const settings = { get: <T>(key: string, fallback: T): T => (key in stored ? (stored[key] as T) : fallback), set: () => {} };

type Drafts = Extract<Asked, { kind: "delete_drafts" }>;
type Forever = Extract<Asked, { kind: "delete_forever" }>;
const ask = (patch: Partial<Drafts> = {}): Drafts => ({ id: 1, client: "Codex", kind: "delete_drafts", count: 1, subjects: ["Договор"], at: 0, until: 300, ...patch });
const LETTERS = [
  { subject: "Счёт за ноябрь", from: "Иван Смирнов" },
  { subject: "", from: "Анна Петрова" },
  { subject: "Планёрка в четверг", from: "" },
];
const forever = (patch: Partial<Forever> = {}): Forever => ({ id: 1, client: "Codex", kind: "delete_forever", count: 14, account_id: "a", folder: "INBOX", letters: LETTERS, at: 0, until: 300, ...patch });
const ACCOUNTS = [
  { id: "a", email: "ivan@example.com", display_name: "Работа" },
  { id: "b", email: "home@example.org", display_name: "" },
];
// As the core gives them: a folder with a role keeps the server's name in `display_name`.
const FOLDERS = [
  { account_id: "a", name: "INBOX", display_name: "INBOX", role: "inbox" },
  { account_id: "a", name: "&BB8EQAQ+BDUEOgRCBEs-", display_name: "Проекты", role: null },
];
type Removing = Extract<Asked, { kind: "remove_mailbox" }>;
const removing = (patch: Partial<Removing> = {}): Removing => ({ id: 1, client: "Codex", kind: "remove_mailbox", account_id: "a", email: "ivan@example.com", outbox: 0, at: 0, until: 300, ...patch });
type Signing = Extract<Asked, { kind: "change_sign_in" }>;
const CHANGES: Signing["changes"] = [
  { what: "imap", before: "imap.example.com:993 tls", after: "mail.example.net:993 tls" },
  { what: "smtp", before: "smtp.example.com:465 tls", after: "mail.example.net:587 starttls" },
  { what: "username", before: "ivan@example.com", after: "ivan" },
  { what: "password", before: "", after: "" },
];
const signing = (patch: Partial<Signing> = {}): Signing => ({ id: 1, client: "Codex", kind: "change_sign_in", account_id: "a", email: "ivan@example.com", changes: CHANGES, at: 0, until: 300, ...patch });
type Sending = Extract<Asked, { kind: "send_draft" }>;
const sending = (patch: Partial<Sending> = {}): Sending => ({ id: 1, client: "Claude Code", kind: "send_draft", account_id: "a", copy: { id: 9, message_id: "m9" }, at: 0, until: 300, ...patch });
const DRAFT = {
  from: { name: "Работа", email: "ivan@example.com" },
  to: [{ name: "Анна Петрова", email: "anna@example.org" }] as { name: string | null; email: string }[],
  cc: [{ name: null, email: "petr@example.com" }],
  bcc: [] as { name: string | null; email: string }[],
  subject: "Re: Договор",
  text: "Анна, добрый день!\n\nПравки посмотрел.\nИван",
  in_reply_to: null,
  references: [],
  attachments: [{ kind: "file", path: "/tmp/a.pdf", name: "Договор-правки.pdf", size: 240 * 1024 }],
};
// What `draftToSend` answers.
const letter = (patch: Partial<typeof DRAFT> = {}, warnings: string[] = []) => ({ account_id: "a", draft: { ...DRAFT, ...patch }, warnings });
const state = (questions: Asked[]) => ({ status: "running", error: null, port: 25143, url: "", clients: [], journal: [], questions }) as McpView;

// The button that had the focus before the question.
let outside: HTMLButtonElement;

const HOLD = 400;
const wait = (ms: number) => {
  vi.advanceTimersByTime(ms);
  flushSync();
};

// The question as it comes, its buttons still held.
async function open(...questions: Asked[]) {
  mcp.view = state(questions);
  const ctx = { ...say, lang: () => "ru", backend, fail, toast, settings, mail: { accounts: () => ACCOUNTS, folders: () => FOLDERS, draftToSend } } as unknown as PluginContext;
  view = mount(Question, { target: document.body, props: { ctx } });
  flushSync();
  await tick();
}

async function show(...questions: Asked[]) {
  await open(...questions);
  wait(HOLD);
}

const settle = async () => {
  for (let i = 0; i < 4; i++) await tick();
};
const dialog = () => document.querySelector<HTMLElement>('[role="alertdialog"]');
const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === text) as HTMLButtonElement;
const focused = () => document.activeElement?.textContent?.trim() ?? "";
const key = (name: string, init: KeyboardEventInit = {}) => {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true, ...init }));
  flushSync();
};
const answers = () => backend.mock.calls.filter((c) => c[0] === "mcp_answer").map((c) => c[1]);
const held = () => [button("Отклонить"), button("Разрешить")].map((b) => b.getAttribute("aria-disabled"));

beforeEach(() => {
  i18n.lang = "ru";
  vi.useFakeTimers();
  backend.mockReset();
  backend.mockResolvedValue(true);
  fail.mockClear();
  toast.mockClear();
  draftToSend.mockReset();
  stored = {};
  outside = document.createElement("button");
  outside.textContent = "снаружи";
  document.body.append(outside);
  outside.focus();
});

afterEach(() => {
  if (view) unmount(view);
  view = null;
  mcp.view = null;
  document.body.innerHTML = "";
  vi.useRealTimers();
});

describe("the words of the question", () => {
  it("names one draft by its subject and says the agent waits", async () => {
    await show(ask());
    const box = dialog()!;
    expect(box.getAttribute("aria-modal")).toBe("true");
    expect(document.getElementById(box.getAttribute("aria-labelledby")!)?.textContent).toBe("Codex хочет удалить ваш черновик «Договор»");
    expect(box.querySelector(".note")?.textContent).toBe("Codex ждёт ответа.");
    expect(box.querySelector("ul")).toBeNull();
  });

  it("names a draft without a subject as the core does", async () => {
    await show(ask({ subjects: [""] }));
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Codex хочет удалить ваш черновик «(без темы)»");
  });

  it("counts several drafts and lists the first ones", async () => {
    await show(ask({ count: 7, subjects: ["Смета", "", "Отчёт", "План", "Счёт"] }));
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Codex хочет удалить ваши черновики: 7");
    expect([...dialog()!.querySelectorAll("li")].map((li) => li.textContent)).toEqual(["Смета", "(без темы)", "Отчёт", "План", "Счёт", "и ещё 2"]);
  });

  it("does not say «и ещё» when every draft is listed", async () => {
    await show(ask({ count: 2, subjects: ["Смета", "План"] }));
    expect([...dialog()!.querySelectorAll("li")].map((li) => li.textContent)).toEqual(["Смета", "План"]);
  });
});

describe("the question about deleting letters permanently", () => {
  const rows = () => [...dialog()!.querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling?.textContent]);
  const items = () => [...dialog()!.querySelectorAll("li")].map((li) => li.textContent);

  it("counts the letters with the right form", async () => {
    await show(forever());
    const said = (count: number) => {
      mcp.view = state([forever({ id: count, count })]);
      flushSync();
      return `${dialog()!.querySelector("h3")?.textContent} / ${dialog()!.querySelector(".note")?.textContent}`;
    };
    expect([1, 3, 14].map(said)).toEqual([
      "Codex хочет удалить насовсем 1 письмо / Вернуть его будет нельзя. Codex ждёт ответа.",
      "Codex хочет удалить насовсем 3 письма / Вернуть их будет нельзя. Codex ждёт ответа.",
      "Codex хочет удалить насовсем 14 писем / Вернуть их будет нельзя. Codex ждёт ответа.",
    ]);
  });

  it("names the mailbox and the folder as the user sees them", async () => {
    await show(forever());
    expect(rows()).toEqual([
      ["Ящик", "Работа · ivan@example.com"],
      ["Папка", "Входящие"],
    ]);
    mcp.view = state([forever({ id: 2, folder: "&BB8EQAQ+BDUEOgRCBEs-" })]);
    flushSync();
    expect(rows()[1]).toEqual(["Папка", "Проекты"]);
    mcp.view = state([forever({ id: 3, account_id: "b", folder: "Work/2024" })]);
    flushSync();
    expect(rows()).toEqual([
      ["Ящик", "home@example.org"],
      ["Папка", "Work/2024"],
    ]);
  });

  it("lists the first letters by subject and sender, and counts the rest", async () => {
    await show(forever());
    expect(items()).toEqual(["Счёт за ноябрь · Иван Смирнов", "(без темы) · Анна Петрова", "Планёрка в четверг", "и ещё 11"]);
    mcp.view = state([forever({ id: 2, count: 1, letters: LETTERS.slice(0, 1) })]);
    flushSync();
    expect(items()).toEqual(["Счёт за ноябрь · Иван Смирнов"]);
  });

  it("keeps the keys of the other question", async () => {
    await open(forever({ id: 21 }));
    expect(focused()).toBe("Отклонить");
    key("Enter");
    await settle();
    expect(answers()).toEqual([]);
    wait(HOLD);
    key("Tab");
    expect(focused()).toBe("Разрешить");
    key("Tab");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 21, allow: false }]);
    expect(document.activeElement).toBe(outside);
  });
});

describe("the question about removing a mailbox", () => {
  const notes = () => [...dialog()!.querySelectorAll(".note")].map((p) => p.textContent);
  const described = () => dialog()!.getAttribute("aria-describedby")!.split(" ").map((id) => document.getElementById(id)?.textContent);

  it("names the mailbox, says the mail on the server stays, and counts the letters of the Outbox", async () => {
    await show(removing());
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Codex хочет удалить ящик ivan@example.com из Депеши");
    expect(notes()).toEqual(["Письма на сервере останутся. Codex ждёт ответа."]);
    expect(described()).toEqual(["Письма на сервере останутся. Codex ждёт ответа."]);
    const lost = (outbox: number) => {
      mcp.view = state([removing({ id: outbox + 1, outbox })]);
      flushSync();
      return notes()[0];
    };
    expect([1, 3, 5].map(lost)).toEqual(["В «Исходящих» 1 письмо — оно пропадёт.", "В «Исходящих» 3 письма — они пропадут.", "В «Исходящих» 5 писем — они пропадут."]);
    expect(described()).toEqual(["В «Исходящих» 5 писем — они пропадут.", "Письма на сервере останутся. Codex ждёт ответа."]);
  });

  it("asks with «Удалить ящик» and keeps the keys and the focus of the other questions", async () => {
    await open(removing({ id: 41 }));
    expect(focused()).toBe("Отклонить");
    expect(button("Разрешить")).toBeUndefined();
    key("Enter");
    await settle();
    expect(answers()).toEqual([]);
    wait(HOLD);
    key("Tab");
    expect(focused()).toBe("Удалить ящик");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 41, allow: true }]);
    expect(document.activeElement).toBe(outside);
  });
});

describe("the question about changing how a mailbox signs in", () => {
  const lines = () => [...dialog()!.querySelectorAll("li")].map((li) => li.textContent);
  const described = () => dialog()!.getAttribute("aria-describedby")!.split(" ").map((id) => document.getElementById(id)?.textContent);

  it("names the mailbox and each change, the password without a value, and ends with the waiting line", async () => {
    await show(signing());
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Codex хочет изменить вход в ящик ivan@example.com");
    const shown = [
      "Сервер IMAP: imap.example.com:993 tls → mail.example.net:993 tls",
      "Сервер SMTP: smtp.example.com:465 tls → mail.example.net:587 starttls",
      "Логин: ivan@example.com → ivan",
      "Пароль: новый",
    ];
    expect(lines()).toEqual(shown);
    const note = "Письма будут приходить и уходить через новый сервер. Codex ждёт ответа.";
    expect(dialog()!.querySelector(".note")?.textContent).toBe(note);
    expect(described()).toEqual([shown.join(""), note]);
    mcp.view = state([signing({ id: 2, changes: [{ what: "exchange", before: "https://a.example.com/EWS/Exchange.asmx", after: "https://b.example.com/EWS/Exchange.asmx" }] })]);
    flushSync();
    expect(lines()).toEqual(["Сервер Exchange: https://a.example.com/EWS/Exchange.asmx → https://b.example.com/EWS/Exchange.asmx"]);
  });

  it("keeps each server and login in its own bdi", async () => {
    await show(signing());
    const isolated = [...dialog()!.querySelectorAll("li bdi")].map((b) => b.textContent);
    expect(isolated).toEqual(["imap.example.com:993 tls", "mail.example.net:993 tls", "smtp.example.com:465 tls", "mail.example.net:587 starttls", "ivan@example.com", "ivan"]);
  });

  it("asks with «Изменить вход» and keeps the keys and the focus of the other questions", async () => {
    await open(signing({ id: 51 }));
    expect(focused()).toBe("Отклонить");
    expect(button("Разрешить")).toBeUndefined();
    key("Enter");
    await settle();
    expect(answers()).toEqual([]);
    wait(HOLD);
    key("Tab");
    expect(focused()).toBe("Изменить вход");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 51, allow: true }]);
    expect(document.activeElement).toBe(outside);
  });
});

describe("the note under a sign-in question", () => {
  const note = () => dialog()!.querySelector("#mcp-ask-note")?.textContent;
  const server = (what: "imap" | "smtp" | "exchange") => ({ what, before: "a.example.com", after: "b.example.com" });

  it("says which way the mail goes through the new server", async () => {
    await show(signing({ changes: [server("imap"), { what: "password", before: "", after: "" }] }));
    expect(note()).toBe("Письма будут приходить через новый сервер. Codex ждёт ответа.");
    const shown = (id: number, changes: Signing["changes"]) => {
      mcp.view = state([signing({ id, changes })]);
      flushSync();
      return note();
    };
    expect(shown(2, [server("smtp"), { what: "username", before: "ivan@example.com", after: "ivan" }])).toBe("Письма будут уходить через новый сервер. Codex ждёт ответа.");
    expect(shown(3, [server("imap"), server("smtp")])).toBe("Письма будут приходить и уходить через новый сервер. Codex ждёт ответа.");
    expect(shown(4, [server("exchange")])).toBe("Письма будут приходить и уходить через новый сервер. Codex ждёт ответа.");
  });
});

describe("what a screen reader hears when the question opens", () => {
  const described = () => dialog()!.getAttribute("aria-describedby")!.split(" ").map((id) => document.getElementById(id)?.tagName);

  it("is the mailbox, the folder and the letters with the note, and only the note about drafts", async () => {
    await show(forever());
    expect(described()).toEqual(["DL", "UL", "P"]);
    mcp.view = state([ask({ id: 2, count: 3, subjects: ["Смета", "План", "Счёт"] })]);
    flushSync();
    expect(described()).toEqual(["P"]);
  });

  it("is the letter to send with its warnings, and the note", async () => {
    draftToSend.mockResolvedValue(letter({}, ["Тема пустая"]));
    await show(sending());
    await settle();
    expect(described()).toEqual(["DIV", "P"]);
    const body = document.getElementById(dialog()!.getAttribute("aria-describedby")!.split(" ")[0])!;
    expect([body.querySelector("dl"), body.querySelector(".text"), body.querySelector(".warn")].every(Boolean)).toBe(true);
  });
});

describe("the keys of the question", () => {
  it("starts the focus on «Отклонить» and declines on the first Enter", async () => {
    await show(ask({ id: 4 }));
    expect(focused()).toBe("Отклонить");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 4, allow: false }]);
  });

  it("declines on Esc and gives the focus back", async () => {
    await show(ask({ id: 5 }));
    key("Escape");
    await settle();
    expect(answers()).toEqual([{ id: 5, allow: false }]);
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(outside);
  });

  it("goes round the two buttons with Tab, and Enter on «Разрешить» allows", async () => {
    await show(ask({ id: 6 }));
    key("Tab");
    expect(focused()).toBe("Разрешить");
    key("Tab");
    expect(focused()).toBe("Отклонить");
    key("Tab", { shiftKey: true });
    expect(focused()).toBe("Разрешить");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 6, allow: true }]);
  });

  it("lets no key reach the app underneath", async () => {
    const heard = vi.fn();
    document.body.addEventListener("keydown", heard);
    await show(ask());
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "e", bubbles: true, cancelable: true }));
    expect(heard).not.toHaveBeenCalled();
    document.body.removeEventListener("keydown", heard);
  });

  it("keeps the keys from a capture listener of a dialog under it, and lets them go when it closes", async () => {
    await show(ask({ id: 3 }));
    const heard = vi.fn();
    window.addEventListener("keydown", heard, true);
    for (const name of ["e", "Enter"]) document.body.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
    flushSync();
    await settle();
    expect(answers()).toEqual([{ id: 3, allow: false }]);
    expect(heard).not.toHaveBeenCalled();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(heard).toHaveBeenCalledTimes(1);
    window.removeEventListener("keydown", heard, true);
  });
});

describe("answering the question", () => {
  it("allows with «Разрешить»", async () => {
    await show(ask({ id: 7 }));
    button("Разрешить").click();
    await settle();
    expect(answers()).toEqual([{ id: 7, allow: true }]);
    expect(dialog()).toBeNull();
  });

  it("declines on a press outside the dialog", async () => {
    await show(ask({ id: 8 }));
    document.querySelector(".ask-backdrop")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    await settle();
    expect(answers()).toEqual([{ id: 8, allow: false }]);
  });

  it("holds the buttons while the answer goes, and reports a failure", async () => {
    let refuse: (e: unknown) => void = () => {};
    backend.mockImplementationOnce(() => new Promise((_, no) => (refuse = no)));
    await show(ask());
    button("Разрешить").click();
    flushSync();
    expect(held()).toEqual(["true", "true"]);
    key("Escape");
    expect(answers()).toHaveLength(1);
    const boom = new Error("gone");
    refuse(boom);
    await settle();
    expect(fail).toHaveBeenCalledWith(boom);
    expect(held()).toEqual(["false", "false"]);
  });

  it("closes with a word when the question was gone before the answer", async () => {
    backend.mockResolvedValueOnce(false);
    await show(ask({ id: 9 }));
    button("Разрешить").click();
    await settle();
    expect(answers()).toEqual([{ id: 9, allow: true }]);
    expect(dialog()).toBeNull();
    expect(toast).toHaveBeenCalledWith("Вопрос уже закрыт: агент не дождался ответа.");
    expect(fail).not.toHaveBeenCalled();
  });

  it("says nothing when the answer is taken", async () => {
    await show(ask({ id: 10 }));
    button("Отклонить").click();
    await settle();
    expect(toast).not.toHaveBeenCalled();
  });

  it("moves to the next question and closes when the state has none", async () => {
    await show(ask({ id: 1 }), ask({ id: 2, subjects: ["План"] }));
    key("Escape");
    await settle();
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Codex хочет удалить ваш черновик «План»");
    expect(focused()).toBe("Отклонить");
    mcp.view = state([]);
    flushSync();
    await settle();
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(outside);
  });
});

describe("a press meant for what stood there before", () => {
  it("does not answer a question that has just come", async () => {
    await open(ask({ id: 11 }));
    expect(focused()).toBe("Отклонить");
    expect(held()).toEqual(["true", "true"]);
    button("Разрешить").click();
    key("Enter");
    document.querySelector(".ask-backdrop")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    await settle();
    expect(answers()).toEqual([]);
    wait(HOLD);
    expect(held()).toEqual(["false", "false"]);
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 11, allow: false }]);
  });

  it("does not answer the question that took the place of a gone one, and keeps the focus on «Отклонить»", async () => {
    await show(ask({ id: 12 }));
    expect(held()).toEqual(["false", "false"]);
    key("Tab");
    expect(focused()).toBe("Разрешить");
    mcp.view = state([ask({ id: 13, subjects: ["План"] })]);
    flushSync();
    await settle();
    expect(focused()).toBe("Отклонить");
    expect(held()).toEqual(["true", "true"]);
    button("Разрешить").click();
    key("Enter");
    document.querySelector(".ask-backdrop")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    await settle();
    wait(HOLD - 1);
    expect(held()).toEqual(["true", "true"]);
    expect(answers()).toEqual([]);
    wait(1);
    expect(held()).toEqual(["false", "false"]);
    expect(focused()).toBe("Отклонить");
    button("Разрешить").click();
    await settle();
    expect(answers()).toEqual([{ id: 13, allow: true }]);
  });

  it("holds the next question after an answer too", async () => {
    await show(ask({ id: 14 }), ask({ id: 15 }));
    button("Отклонить").click();
    await settle();
    expect(answers()).toEqual([{ id: 14, allow: false }]);
    button("Разрешить").click();
    await settle();
    expect(answers()).toHaveLength(1);
    wait(HOLD);
    button("Разрешить").click();
    await settle();
    expect(answers()).toEqual([
      { id: 14, allow: false },
      { id: 15, allow: true },
    ]);
  });
});

describe("the question about sending a letter", () => {
  const rows = () => [...dialog()!.querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling?.textContent]);
  const note = () => dialog()!.querySelector(".note")?.textContent;

  it("reads the letter once and shows who gets it, the subject, the files and the whole text", async () => {
    draftToSend.mockResolvedValue(letter());
    await show(sending());
    await settle();
    expect(draftToSend).toHaveBeenCalledWith({ id: 9, message_id: "m9" });
    expect(dialog()!.querySelector("h3")?.textContent).toBe("Claude Code хочет отправить письмо");
    expect(rows()).toEqual([
      ["От", "Работа · ivan@example.com"],
      ["Кому", "Анна Петрова <anna@example.org>"],
      ["Копия", "petr@example.com"],
      ["Тема", "Re: Договор"],
      ["Вложение", "Договор-правки.pdf · 240 КБ"],
    ]);
    expect(dialog()!.querySelector(".text")?.textContent).toBe("Анна, добрый день!\n\nПравки посмотрел.\nИван");
    expect(note()).toBe("Claude Code ждёт ответа. После «Разрешить» письмо уйдёт через 60 с, до этого его можно отменить.");
    mcp.view = state([sending()]);
    flushSync();
    await settle();
    expect(draftToSend).toHaveBeenCalledTimes(1);
  });

  it("names the hidden copy, the missing subject and several files, and says the delay set", async () => {
    stored = { sendDelay: 90 };
    const files = [DRAFT.attachments[0], { kind: "message", id: 3, index: 1, name: "Смета.xlsx", size: 1.5 * 1024 * 1024 }];
    draftToSend.mockResolvedValue(letter({ cc: [], bcc: [{ name: "Пётр", email: "petr@example.com" }], subject: "", attachments: files as typeof DRAFT.attachments }));
    await show(sending());
    await settle();
    expect(rows().slice(2)).toEqual([
      ["Скрытая копия", "Пётр <petr@example.com>"],
      ["Тема", "(без темы)"],
      ["Вложения", "Договор-правки.pdf · 240 КБСмета.xlsx · 1,5 МБ"],
    ]);
    expect(note()).toBe("Claude Code ждёт ответа. После «Разрешить» письмо уйдёт через 90 с, до этого его можно отменить.");
  });

  it("lists the warnings of the checks before the note", async () => {
    draftToSend.mockResolvedValue(letter({}, ["Тема пустая", "Упомянуто вложение, но его нет"]));
    await show(sending());
    await settle();
    const warn = dialog()!.querySelector(".warn")!;
    expect(warn.querySelector("b")?.textContent).toBe("Проверки перед отправкой:");
    expect([...warn.querySelectorAll("li")].map((li) => li.textContent)).toEqual(["Тема пустая", "Упомянуто вложение, но его нет"]);
    expect(warn.compareDocumentPosition(dialog()!.querySelector(".note")!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

});

describe("a long letter to send", () => {
  it("scrolls by a line with the arrows and by its height with the page keys, the focus staying on the buttons", async () => {
    draftToSend.mockResolvedValue(letter());
    await show(sending());
    await settle();
    const box = dialog()!.querySelector<HTMLElement>(".text")!;
    Object.defineProperty(box, "clientHeight", { value: 200 });
    const press = (name: string) => {
      const ev = new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true });
      window.dispatchEvent(ev);
      return ev.defaultPrevented;
    };
    expect([press("ArrowDown"), box.scrollTop]).toEqual([true, 40]);
    expect([press("PageDown"), box.scrollTop]).toEqual([true, 240]);
    expect([press("ArrowUp"), box.scrollTop]).toEqual([true, 200]);
    expect([press("PageUp"), box.scrollTop]).toEqual([true, 0]);
    expect(focused()).toBe("Отклонить");
    expect(press("e")).toBe(false);
    expect(answers()).toEqual([]);
  });

  it("leaves the arrows alone on another question", async () => {
    await show(ask());
    const ev = new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true });
    window.dispatchEvent(ev);
    expect(ev.defaultPrevented).toBe(false);
  });
});

describe("«Разрешить» on a letter not shown yet", () => {
  it("does nothing while the letter loads, and allows once it is there", async () => {
    let come: (v: unknown) => void = () => {};
    draftToSend.mockReturnValue(new Promise((done) => (come = done)));
    await show(sending({ id: 31 }));
    expect(dialog()!.textContent).toContain("Загружаю письмо…");
    expect(held()).toEqual(["false", "true"]);
    button("Разрешить").click();
    key("Tab");
    expect(focused()).toBe("Разрешить");
    key("Enter");
    await settle();
    expect(answers()).toEqual([]);
    come(letter());
    await settle();
    expect(held()).toEqual(["false", "false"]);
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 31, allow: true }]);
  });

  it("shows why the letter did not load, keeps «Разрешить» off and declines", async () => {
    draftToSend.mockRejectedValue({ kind: "not-found", message: "Черновик изменён или удалён" });
    await show(sending({ id: 32 }));
    await settle();
    expect(dialog()!.querySelector('[role="alert"]')?.textContent).toBe("Черновик изменён или удалён");
    expect(held()).toEqual(["false", "true"]);
    button("Разрешить").click();
    key("Tab");
    key("Enter");
    await settle();
    expect(answers()).toEqual([]);
    key("Escape");
    await settle();
    expect(answers()).toEqual([{ id: 32, allow: false }]);
  });

  it("waits for its own letter after another one was allowed", async () => {
    draftToSend.mockResolvedValueOnce(letter()).mockReturnValueOnce(new Promise(() => {}));
    await show(sending({ id: 33 }), sending({ id: 34, copy: { id: 10, message_id: "m10" } }));
    await settle();
    button("Разрешить").click();
    await settle();
    wait(HOLD);
    expect(draftToSend.mock.calls.map((c) => c[0])).toEqual([
      { id: 9, message_id: "m9" },
      { id: 10, message_id: "m10" },
    ]);
    expect(held()).toEqual(["false", "true"]);
    button("Разрешить").click();
    await settle();
    expect(answers()).toEqual([{ id: 33, allow: true }]);
  });
});

describe("a name that turns the text", () => {
  const isolated = (el: Element) => [...el.querySelectorAll("bdi")].map((b) => b.textContent);
  const row = (term: string) => [...dialog()!.querySelectorAll("dt")].find((dt) => dt.textContent === term)!.nextElementSibling!;

  it("keeps each name and address of the letter to send in its own bdi", async () => {
    draftToSend.mockResolvedValue(letter({ to: [{ name: "\u202Eанна", email: "anna@example.org" }, { name: null, email: "petr@example.com" }] }));
    await show(sending());
    await settle();
    expect([isolated(row("От")), isolated(row("Кому"))]).toEqual([
      ["Работа", "ivan@example.com"],
      ["\u202Eанна", "anna@example.org", "petr@example.com"],
    ]);
    expect(row("Кому").textContent).toBe("\u202Eанна <anna@example.org>, petr@example.com");
  });

  it("keeps the mailbox, the folder and each letter's subject and sender in their own bdi", async () => {
    await show(forever({ letters: [{ subject: "\u202Eсчёт", from: "\u202EИван" }] }));
    expect([isolated(row("Ящик")), isolated(row("Папка"))]).toEqual([["Работа", "ivan@example.com"], ["Входящие"]]);
    expect(isolated(dialog()!.querySelector("li")!)).toEqual(["\u202Eсчёт", "\u202EИван"]);
  });
});

describe("a letter that comes after its question went", () => {
  it("leaves «Разрешить» of the next question on", async () => {
    let late: (v: unknown) => void = () => {};
    draftToSend.mockReturnValueOnce(new Promise((done) => (late = done))).mockResolvedValueOnce(letter());
    await show(sending({ id: 35 }));
    mcp.view = state([sending({ id: 36, copy: { id: 10, message_id: "m10" } })]);
    flushSync();
    await settle();
    wait(HOLD);
    expect(held()).toEqual(["false", "false"]);
    late(letter());
    await settle();
    expect(held()).toEqual(["false", "false"]);
    key("Tab");
    key("Enter");
    await settle();
    expect(answers()).toEqual([{ id: 36, allow: true }]);
  });
});
