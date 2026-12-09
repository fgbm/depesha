// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import Question from "./Question.svelte";
import { mcp, type McpView, type Question as Asked } from "./state.svelte";
import { say } from "./fixtures";

let view: ReturnType<typeof mount> | null = null;
const backend = vi.fn(async (_command: string, _args?: unknown): Promise<unknown> => undefined);
const fail = vi.fn();

const ask = (patch: Partial<Asked> = {}): Asked => ({ id: 1, client: "Codex", kind: "delete_drafts", count: 1, subjects: ["Договор"], at: 0, until: 300, ...patch });
const state = (questions: Asked[]) => ({ status: "running", error: null, port: 25143, url: "", clients: [], journal: [], questions }) as McpView;

// The button that had the focus before the question.
let outside: HTMLButtonElement;

async function show(...questions: Asked[]) {
  mcp.view = state(questions);
  const ctx = { ...say, lang: () => "ru", backend, fail } as unknown as PluginContext;
  view = mount(Question, { target: document.body, props: { ctx } });
  flushSync();
  await tick();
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

beforeEach(() => {
  backend.mockReset();
  backend.mockResolvedValue(undefined);
  fail.mockClear();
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
    document.querySelector(".modal-backdrop")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    await settle();
    expect(answers()).toEqual([{ id: 8, allow: false }]);
  });

  it("holds the buttons while the answer goes, and reports a failure", async () => {
    let refuse: (e: unknown) => void = () => {};
    backend.mockImplementationOnce(() => new Promise((_, no) => (refuse = no)));
    await show(ask());
    button("Разрешить").click();
    flushSync();
    expect([button("Отклонить").disabled, button("Разрешить").disabled]).toEqual([true, true]);
    key("Escape");
    expect(answers()).toHaveLength(1);
    const boom = new Error("gone");
    refuse(boom);
    await settle();
    expect(fail).toHaveBeenCalledWith(boom);
    expect(button("Разрешить").disabled).toBe(false);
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
