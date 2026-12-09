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
  const ctx = { ...say, lang: () => "ru", backend, fail, toast, mail: { accounts: () => ACCOUNTS, folders: () => FOLDERS } } as unknown as PluginContext;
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

describe("what a screen reader hears when the question opens", () => {
  const described = () => dialog()!.getAttribute("aria-describedby")!.split(" ").map((id) => document.getElementById(id)?.tagName);

  it("is the mailbox, the folder and the letters with the note, and only the note about drafts", async () => {
    await show(forever());
    expect(described()).toEqual(["DL", "UL", "P"]);
    mcp.view = state([ask({ id: 2, count: 3, subjects: ["Смета", "План", "Счёт"] })]);
    flushSync();
    expect(described()).toEqual(["P"]);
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
