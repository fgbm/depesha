import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "@depesha/plugin-api";
import { sayIn } from "./fixtures";
import { i18n } from "../../src/lib/i18n.svelte";
import { follow, undo, type Changed, type Moved } from "./toasts";

// As the core gives them: a folder with a role keeps the server's name in `display_name`.
const FOLDERS = [
  { account_id: "a", name: "INBOX", display_name: "INBOX", role: "inbox" },
  { account_id: "a", name: "Work/2024", display_name: "Проекты", role: null },
];
let handlers: Record<string, (p: unknown) => void> = {};
const backend = vi.fn(async (command: string, _args?: unknown): Promise<unknown> => (command === "mcp_state" ? { journal: [] } : undefined));
const toast = vi.fn();
const fail = vi.fn();
let main = true;

const ctxOf = (lang: "ru" | "en" = "ru") =>
  ({
    ...sayIn(lang),
    backend,
    toast,
    fail,
    onBackend: (e: string, run: (p: unknown) => void) => (handlers[e] = run),
    mail: { main: () => main, folders: () => FOLDERS },
  }) as unknown as PluginContext;

const moved = (patch: Partial<Moved> = {}): Moved => ({ action: 5, client: "Claude Code", letters: 12, to: "archive", folder: null, until: null, drafts: false, ...patch });
const tell = (m: Moved, lang: "ru" | "en" = "ru") => {
  follow(ctxOf(lang));
  handlers["mcp-moved"]!(m);
  return toast.mock.calls.at(-1)!;
};

beforeEach(() => {
  i18n.lang = "ru";
  handlers = {};
  main = true;
  backend.mockClear();
  toast.mockClear();
  fail.mockClear();
});

describe("the toast about a move", () => {
  it("names each place and counts the letters", () => {
    expect(tell(moved())[0]).toBe("Claude Code перенёс 12 писем в «Архив»");
    expect(tell(moved({ to: "inbox", letters: 1 }))[0]).toBe("Claude Code перенёс 1 письмо в «Входящие»");
    expect(tell(moved({ to: "trash", letters: 2 }))[0]).toBe("Claude Code перенёс 2 письма в «Корзину»");
    expect(tell(moved({ to: "spam", letters: 5 }))[0]).toBe("Claude Code перенёс 5 писем в «Спам»");
  });

  it("speaks English", () => {
    expect(tell(moved({ letters: 1 }), "en")[0]).toBe("Claude Code moved 1 letter to Archive");
    expect(tell(moved({ to: "trash", letters: 5 }), "en")[0]).toBe("Claude Code moved 5 letters to Trash");
  });

  it("names a folder as the user sees it, or as the server does", () => {
    expect(tell(moved({ to: "folder", folder: { account_id: "a", name: "Work/2024" } }))[0]).toContain("в «Проекты»");
    expect(tell(moved({ to: "folder", folder: { account_id: "b", name: "Other" } }))[0]).toContain("в «Other»");
  });

  it("names a folder with a role as the sidebar does", () => {
    expect(tell(moved({ to: "folder", folder: { account_id: "a", name: "INBOX" } }))[0]).toBe("Claude Code перенёс 12 писем в «Входящие»");
  });

  it("says until when a snooze lasts", () => {
    const until = Date.UTC(2026, 11, 10, 9, 30) / 1000;
    const text = tell(moved({ to: "snoozed", letters: 3, until }))[0] as string;
    expect(text).toMatch(/^Claude Code отложил 3 письма до .*дек.*\d{2}:\d{2}$/);
  });

  it("offers to undo only an action that can be undone", () => {
    expect(tell(moved())[1].action.label).toBe("Отменить");
    expect(tell(moved({ action: null }))[1]).toBeUndefined();
  });

  it("is not made in the window of a letter", () => {
    main = false;
    follow(ctxOf());
    expect(handlers).toEqual({});
  });
});

describe("the toast about deleted drafts", () => {
  const deleted = (letters: number) => moved({ to: "trash", drafts: true, letters });

  it("counts the drafts with the right form", () => {
    expect([1, 3, 5, 21].map((n) => tell(deleted(n))[0])).toEqual([
      "Claude Code удалил 1 черновик",
      "Claude Code удалил 3 черновика",
      "Claude Code удалил 5 черновиков",
      "Claude Code удалил 21 черновик",
    ]);
  });

  it("speaks English", () => {
    expect([1, 2].map((n) => tell(deleted(n), "en")[0])).toEqual(["Claude Code deleted 1 draft", "Claude Code deleted 2 drafts"]);
  });

  it("offers to undo as a move does", () => {
    expect(tell(deleted(2))[1].action.label).toBe("Отменить");
  });
});

describe("the toast about letters deleted permanently", () => {
  const erased = (letters: number, lang: "ru" | "en" = "ru") => {
    follow(ctxOf(lang));
    handlers["mcp-erased"]!({ client: "Codex", letters });
    return toast.mock.calls.at(-1)!;
  };

  it("counts the letters with the right form, without a way back", () => {
    expect([1, 3, 5, 21].map((n) => erased(n))).toEqual([
      ["Codex удалил насовсем 1 письмо"],
      ["Codex удалил насовсем 3 письма"],
      ["Codex удалил насовсем 5 писем"],
      ["Codex удалил насовсем 21 письмо"],
    ]);
  });

  it("speaks English", () => {
    expect([1, 2].map((n) => erased(n, "en")[0])).toEqual(["Codex deleted 1 letter permanently", "Codex deleted 2 letters permanently"]);
  });
});

describe("the toast about a change of the settings", () => {
  const told = (c: Changed, lang: "ru" | "en" = "ru") => {
    follow(ctxOf(lang));
    handlers["mcp-set"]!(c);
    return toast.mock.calls.at(-1)!;
  };
  const settings = (keys: string[], plugins: { id: string; on: boolean }[] = [], action: number | null = 3): Changed => ({ action, client: "Codex", what: "settings", settings: keys, plugins });
  const signature = (change: "added" | "changed" | "deleted"): Changed => ({ action: 3, client: "Codex", what: "signature", mailbox: "ivan@example.com", name: "Работа", change });

  it("names one setting, or several with the plugins switched", () => {
    expect(told(settings(["threads"]))[0]).toBe("Codex изменил настройку: «Собирать переписку в цепочки»");
    expect(told(settings(["threads", "dnd_until"], [{ id: "typography", on: true }]))[0]).toBe(
      "Codex изменил настройки: «Собирать переписку в цепочки», «Не беспокоить», плагин «Типографика» включён",
    );
    expect(told(settings([], [{ id: "snooze", on: false }]))[0]).toBe("Codex изменил настройку: плагин «Отложить» выключен");
  });

  it("shows a setting or plugin without a name as its key or id", () => {
    expect(told(settings(["no_such"]))[0]).toBe("Codex изменил настройку: «no_such»");
    expect(told(settings([], [{ id: "nope", on: true }]))[0]).toBe("Codex изменил настройку: плагин «nope» включён");
  });

  it("names the signature and how it changed", () => {
    expect((["added", "changed", "deleted"] as const).map((c) => told(signature(c))[0])).toEqual([
      "Codex добавил подпись «Работа»",
      "Codex изменил подпись «Работа»",
      "Codex удалил подпись «Работа»",
    ]);
  });

  it("names the contact whose rule changed", () => {
    expect(told({ action: 3, client: "Codex", what: "rule", email: "anna@example.org" })[0]).toBe("Codex изменил правило контакта anna@example.org");
  });

  it("speaks English", () => {
    expect(told(settings(["threads"], [{ id: "typography", on: true }]), "en")[0]).toBe("Codex changed settings: “Group mail into conversations”, plugin “Typography” switched on");
    expect(told(signature("deleted"), "en")[0]).toBe("Codex deleted the signature “Работа”");
  });

  it("takes the change back with «Отменить», and has no button without an action", async () => {
    const [, options] = told(settings(["threads"], [], 11));
    expect(options.action.label).toBe("Отменить");
    options.action.run();
    await vi.waitFor(() => expect(backend).toHaveBeenCalledWith("mcp_undo", { id: 11 }));
    expect(told(settings(["threads"], [], null))[1]).toBeUndefined();
  });

  it("is not made in the window of a letter", () => {
    main = false;
    follow(ctxOf());
    expect(handlers["mcp-set"]).toBeUndefined();
  });
});

describe("the toast about a change of a mailbox or the keys", () => {
  const shown = (c: Changed, lang: "ru" | "en" = "ru") => {
    follow(ctxOf(lang));
    handlers["mcp-set"]!(c);
    return toast.mock.calls.at(-1)!;
  };
  const own: Changed = { action: 4, client: "Codex", what: "mailbox", mailbox: "ivan@example.com", fields: ["label", "color"] };
  const keys = (list: string[]): Changed => ({ action: 6, client: "Codex", what: "keys", command: "core.archive", title: "Архив", keys: list });
  const once: Changed[] = [
    { action: null, client: "Codex", what: "mailbox_added", mailbox: "new@example.org" },
    { action: null, client: "Codex", what: "mailbox_sign_in", mailbox: "ivan@example.com", fields: ["password", "imap"] },
    { action: null, client: "Codex", what: "mailbox_removed", mailbox: "ivan@example.com" },
  ];

  it("names the fields of the mailbox, with «Отменить»", async () => {
    const [text, options] = shown(own);
    expect(text).toBe("Codex изменил ящик ivan@example.com: «Название ящика», «Цвет»");
    expect(options.action.label).toBe("Отменить");
    options.action.run();
    await vi.waitFor(() => expect(backend).toHaveBeenCalledWith("mcp_undo", { id: 4 }));
  });

  it("names the command and its keys, or says it has none, with «Отменить»", () => {
    expect([shown(keys(["e", "g"])), shown(keys([]))].map(([text, options]) => [text, options.action.label])).toEqual([
      ["Codex изменил клавиши «Архив»: e/у, g/п", "Отменить"],
      ["Codex изменил клавиши «Архив»: без клавиши", "Отменить"],
    ]);
  });

  it("names the mailbox added, signing in anew or removed, with no way back", () => {
    expect(once.map((c) => shown(c))).toEqual([
      ["Codex добавил ящик new@example.org", undefined],
      ["Codex изменил вход в ящик ivan@example.com: пароль, сервер IMAP", undefined],
      ["Codex удалил ящик ivan@example.com", undefined],
    ]);
  });

  it("speaks English", () => {
    expect([shown(own, "en")[0], shown(keys(["g"]), "en")[0], shown(keys([]), "en")[0], ...once.map((c) => shown(c, "en")[0])]).toEqual([
      "Codex changed the mailbox ivan@example.com: “Mailbox name”, “Colour”",
      "Codex changed the keys of “Архив”: g",
      "Codex changed the keys of “Архив”: no key",
      "Codex added the mailbox new@example.org",
      "Codex changed how ivan@example.com signs in: password, IMAP server",
      "Codex removed the mailbox ivan@example.com",
    ]);
  });
});

describe("taking back from the toast", () => {
  it("asks the backend once, says so, and reads the journal again", async () => {
    tell(moved({ action: 7 }))[1].action.run();
    tell(moved({ action: 7 }))[1].action.run();
    await vi.waitFor(() => expect(toast).toHaveBeenCalledWith("Отменено"));
    expect(backend.mock.calls.filter((c) => c[0] === "mcp_undo")).toEqual([["mcp_undo", { id: 7 }]]);
    expect(backend).toHaveBeenCalledWith("mcp_state");
  });

  it("reports a refusal", async () => {
    const boom = new Error("no");
    backend.mockRejectedValueOnce(boom);
    await undo(ctxOf(), 9);
    expect(fail).toHaveBeenCalledWith(boom);
    expect(backend).toHaveBeenCalledWith("mcp_state");
  });
});
