// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import McpSettings from "./McpSettings.svelte";
import { mcp, rightNames, type McpView, type Right } from "./state.svelte";
import { say, sayIn } from "./fixtures";

const ACCOUNTS = [
  { id: "a", email: "ivan@example.com", display_name: "Работа" },
  { id: "b", email: "home@example.org", display_name: "Личная" },
];
const CLIENT = { id: "c1", name: "Claude Code", rights: ["read", "order", "drafts"] as Right[], accounts: ["a", "b"], created_at: 1, seen_at: null };
const base: McpView = { status: "running", error: null, port: 25143, url: "http://127.0.0.1:25143/mcp", clients: [CLIENT], journal: [], questions: [] };

let view: ReturnType<typeof mount> | null = null;
let current: McpView = base;
const backend = vi.fn(async (command: string, _args?: unknown): Promise<unknown> => {
  if (command === "mcp_state") return current;
  if (command === "mcp_connect") return { id: "c2", token: "dpsh_secret" };
  return undefined;
});
const toast = vi.fn();
let stored: Record<string, unknown> = {};
const settings = {
  get: <T>(key: string, fallback: T): T => (key in stored ? (stored[key] as T) : fallback),
  set: vi.fn((key: string, value: unknown) => (stored[key] = value)),
};

function open(state: McpView) {
  current = state;
  mcp.view = state;
  const ctx = { ...say, lang: () => "ru", backend, toast, fail: vi.fn(), onBackend: () => {}, settings, mail: { accounts: () => ACCOUNTS } } as unknown as PluginContext;
  view = mount(McpSettings, { target: document.body, props: { ctx } });
  flushSync();
}

const settle = async () => {
  for (let i = 0; i < 4; i++) await tick();
};
const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === text) as HTMLButtonElement;
const type = (el: HTMLInputElement, value: string) => {
  el.value = value;
  el.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
};

beforeEach(() => {
  backend.mockClear();
  settings.set.mockClear();
  stored = {};
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  mcp.view = null;
  document.body.innerHTML = "";
});

describe("the page of the agents", () => {
  it("lists the connections with rights and mailboxes", async () => {
    open(base);
    expect(document.querySelector(".ag")?.textContent).toContain("Claude Code");
    expect(document.querySelector(".ag small")?.textContent).toBe("Чтение, порядок, черновики · Работа, Личная");
    expect(document.body.textContent).toContain("с запуска не обращался");
    expect(document.body.textContent).toContain("Журнал · записей нет");
    await settle();
  });

  it("shows the empty state with a main button", async () => {
    open({ ...base, clients: [] });
    expect(document.body.textContent).toContain("Агентов пока нет.");
    expect(button("Подключить агента").classList.contains("primary")).toBe(true);
    await settle();
  });

  it("asks for another port when this one is busy", async () => {
    open({ ...base, status: "busy" });
    expect(document.body.textContent).toContain("Порт 25143 занят другой программой");
    const input = document.querySelector<HTMLInputElement>("#mcp-port")!;
    expect(input.value).toBe("25144");
    type(input, "80");
    expect(button("Применить").disabled).toBe(true);
    type(input, "25200");
    button("Применить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_port", { port: 25200 });
    expect(toast).toHaveBeenCalledWith("Порт изменён. Поправьте адрес у подключённых агентов.");
  });

  it("offers the port also when the listener failed", () => {
    open({ ...base, status: "failed", error: "denied" });
    expect(document.querySelector("#mcp-port")).not.toBeNull();
    expect(button("Применить")).toBeDefined();
  });

  it("puts the focus on «Подключить агента» when the port field goes away", async () => {
    open({ ...base, status: "busy" });
    const input = document.querySelector<HTMLInputElement>("#mcp-port")!;
    input.focus();
    type(input, "25200");
    current = base;
    button("Применить").click();
    await settle();
    expect(document.querySelector("#mcp-port")).toBeNull();
    expect(document.activeElement).toBe(button("Подключить агента"));
  });

  it("revokes at once and says so", async () => {
    open(base);
    button("Отозвать").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_revoke", { id: "c1" });
    expect(toast).toHaveBeenCalledWith("Доступ «Claude Code» отозван");
  });
});

describe("the journal", () => {
  const row = (undo: number | null, id = 1) => ({ id, at: 1, client: "Claude Code", tool: "move_letters", mailbox: "a", letters: 12, outcome: "done" as const, undo, to: null, set: null });
  const undoButtons = () => [...document.querySelectorAll<HTMLButtonElement>("[data-undo]")];

  it("has the button only for a call that can be taken back", () => {
    open({ ...base, journal: [row(4), row(null, 2)] });
    expect(undoButtons()).toHaveLength(1);
    expect(undoButtons()[0]!.getAttribute("aria-label")).toBe("Отменить: перенёс 12 писем");
  });

  it("takes the call back and moves the focus to the next button, then to the summary", async () => {
    open({ ...base, journal: [row(4), row(5, 2)] });
    document.querySelector("details")!.open = true;
    current = { ...base, journal: [row(5, 2)] };
    undoButtons()[0]!.focus();
    undoButtons()[0]!.click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_undo", { id: 4 });
    await vi.waitFor(() => expect(document.activeElement).toBe(undoButtons()[0]));
    expect(undoButtons()).toHaveLength(1);
    current = { ...base, journal: [{ ...row(null, 2), outcome: "undone" as const }] };
    // jsdom does not make a summary focusable.
    const focus = vi.spyOn(document.querySelector("summary")!, "focus");
    undoButtons()[0]!.click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("отменено"));
    await vi.waitFor(() => expect(focus).toHaveBeenCalled());
  });
});

describe("connecting an agent", () => {
  it("is not possible without a mailbox, and then shows the token once", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const submit = button("Подключить");
    expect(submit.disabled).toBe(true);
    expect(document.body.textContent).not.toContain("Агентов пока нет.");
    expect(document.body.textContent).toContain("Выберите хотя бы один ящик");
    expect((document.querySelector("#mcp-name") as HTMLInputElement).value).toBe("Claude Code");
    const box = document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!;
    box.click();
    flushSync();
    expect(submit.disabled).toBe(false);
    submit.click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read"], accounts: ["a"] });
    expect(document.querySelector<HTMLInputElement>('input[aria-label="Токен"]')?.value).toBe("dpsh_secret");
    expect(document.body.textContent).toContain("Агент «Claude Code» подключён");
    expect(document.querySelectorAll('[role="tab"]')).toHaveLength(5);
    button("Готово").click();
    await settle();
    expect(document.body.textContent).not.toContain("dpsh_secret");
  });
});

describe("the rights of an agent", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;
  const on = (id: Right) => right(id).getAttribute("aria-checked");

  it("gives reading always and another group only when it is switched on", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    expect([on("read"), right("read").disabled]).toEqual(["true", true]);
    expect([on("order"), on("drafts")]).toEqual(["false", "false"]);
    expect(document.querySelector("fieldset .shut")?.textContent).toContain("«Спам» и «Корзина» агенту не видны");
    right("order").click();
    flushSync();
    right("drafts").click();
    right("order").click();
    flushSync();
    expect([on("order"), on("drafts")]).toEqual(["false", "true"]);
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "drafts"], accounts: ["a"] });
    expect(document.body.textContent).toContain("Чтение, черновики · Работа");
  });

  it("shows only reading for an agent that reads", () => {
    open({ ...base, clients: [{ ...CLIENT, rights: ["read"], accounts: ["a"] }] });
    expect(document.querySelector(".ag small")?.textContent).toBe("Чтение · Работа");
  });

  it("lists them in English with only the first one capitalised", () => {
    const ctx = { ...sayIn("en") } as unknown as PluginContext;
    const names = rightNames(ctx, ["read", "order", "drafts", "others_drafts", "send", "delete_forever", "settings", "mailboxes"]);
    expect(names.map((r) => r.name).join(", ")).toBe("Read, tidy up, drafts, others’ drafts, sending, permanent deletion, Depesha settings, mailboxes");
    expect(names.filter((r) => r.danger).map((r) => r.id)).toEqual(["others_drafts", "send", "delete_forever", "settings", "mailboxes"]);
  });
});

describe("the dangerous rights", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;

  it("stand after the «Опасное» line with its warning, switched off", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const group = document.querySelector<HTMLElement>('[role="group"][aria-labelledby="mcp-danger"]')!;
    expect(group.querySelector(".dz")?.textContent).toBe("Опасное");
    expect(group.querySelector(".dzt")?.textContent).toMatch(/^Письма пишут посторонние.*«С вопросом» — Депеша спросит вас в окне, агент ждёт ответа\.$/);
    expect([...group.querySelectorAll('[role="switch"]')].map((b) => b.getAttribute("value"))).toEqual(["others_drafts", "send", "delete_forever", "settings", "mailboxes"]);
    expect(right("others_drafts").getAttribute("aria-checked")).toBe("false");
    expect(document.getElementById("mcp-right-others_drafts")?.textContent).toBe("Править и удалять любые черновики, в том числе ваши. Удаление — с вопросом.");
    expect(document.getElementById("mcp-right-drafts")?.textContent).toBe("Писать ответы, пересылки и новые письма; править и удалять свои черновики.");
    right("others_drafts").click();
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "drafts", "others_drafts"], accounts: ["a"] });
    expect(document.querySelector("p.first .wn")?.textContent).toBe("чужие черновики");
  });

  it("come with the group they need and go with it", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const on = () => [right("drafts"), right("others_drafts")].map((b) => b.getAttribute("aria-checked"));
    right("others_drafts").click();
    flushSync();
    expect(on()).toEqual(["true", "true"]);
    right("drafts").click();
    flushSync();
    expect(on()).toEqual(["false", "false"]);
    right("drafts").click();
    flushSync();
    expect(on()).toEqual(["true", "false"]);
    right("others_drafts").click();
    right("others_drafts").click();
    flushSync();
    expect(on()).toEqual(["true", "false"]);
    expect([right("drafts").disabled, right("others_drafts").disabled]).toEqual([false, false]);
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    right("others_drafts").click();
    flushSync();
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "drafts", "others_drafts"], accounts: ["a"] });
  });

  it("are in the warning colour in the row of an agent", () => {
    open({ ...base, clients: [{ ...CLIENT, rights: ["read", "drafts", "others_drafts", "delete_forever"] }] });
    expect(document.querySelector(".ag small")?.textContent).toBe("Чтение, черновики, чужие черновики, удаление насовсем · Работа, Личная");
    expect([...document.querySelectorAll(".ag small .wn")].map((e) => e.textContent)).toEqual(["чужие черновики", "удаление насовсем"]);
  });
});

describe("the right to delete letters permanently", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;

  it("stands after «Отправка» among the dangerous ones, switched off, and needs no other group", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    expect([...document.querySelectorAll('[role="switch"]')].map((b) => b.getAttribute("value"))).toEqual(["read", "order", "drafts", "others_drafts", "send", "delete_forever", "settings", "mailboxes"]);
    expect([right("delete_forever").getAttribute("aria-label"), right("delete_forever").getAttribute("aria-checked")]).toEqual(["Удаление насовсем", "false"]);
    expect(document.getElementById("mcp-right-delete_forever")?.textContent).toBe("Стирать письма без возврата. Каждый раз — с вопросом.");
    right("delete_forever").click();
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    expect(document.querySelectorAll('[role="switch"][aria-checked="true"]')).toHaveLength(2);
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "delete_forever"], accounts: ["a"] });
    expect(document.querySelector("p.first .wn")?.textContent).toBe("удаление насовсем");
  });
});

describe("the right to the settings", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;

  it("stands before «Ящики» among the dangerous ones, switched off, with its note", () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const group = document.querySelector<HTMLElement>('[role="group"][aria-labelledby="mcp-danger"]')!;
    expect([...group.querySelectorAll('[role="switch"]')].at(-2)).toBe(right("settings"));
    expect([right("settings").getAttribute("aria-label"), right("settings").getAttribute("aria-checked")]).toEqual(["Настройки Депеши", "false"]);
    expect(document.getElementById("mcp-right-settings")?.textContent).toBe("Настройки, правила, подписи, клавиши и плагины, кроме «ИИ-агентов». Правила контактов общие для всех ящиков.");
  });

  it("needs no other group, and the summary keeps «Депеши» capitalised", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    right("settings").click();
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    expect(document.querySelectorAll('[role="switch"][aria-checked="true"]')).toHaveLength(2);
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "settings"], accounts: ["a"] });
    expect(document.querySelector("p.first")?.textContent).toBe("Чтение, настройки Депеши · Работа");
    expect(document.querySelector("p.first .wn")?.textContent).toBe("настройки Депеши");
  });

  it("is in the warning colour in the row of an agent", () => {
    open({ ...base, clients: [{ ...CLIENT, rights: ["read", "settings"], accounts: ["a"] }] });
    expect(document.querySelector(".ag small")?.textContent).toBe("Чтение, настройки Депеши · Работа");
    expect([...document.querySelectorAll(".ag small .wn")].map((e) => e.textContent)).toEqual(["настройки Депеши"]);
  });
});

describe("the right to the mailboxes", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;

  it("stands last among the dangerous ones, switched off, with its note", () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const group = document.querySelector<HTMLElement>('[role="group"][aria-labelledby="mcp-danger"]')!;
    expect([...group.querySelectorAll('[role="switch"]')].at(-1)).toBe(right("mailboxes"));
    expect([right("mailboxes").getAttribute("aria-label"), right("mailboxes").getAttribute("aria-checked")]).toEqual(["Ящики", "false"]);
    expect(document.getElementById("mcp-right-mailboxes")?.textContent).toBe("Добавлять, править и удалять ящики. Удаление и смена сервера — с вопросом.");
  });

  it("needs no other group, and is in the warning colour in the summary", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    right("mailboxes").click();
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    expect(document.querySelectorAll('[role="switch"][aria-checked="true"]')).toHaveLength(2);
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "mailboxes"], accounts: ["a"] });
    expect(document.querySelector("p.first")?.textContent).toBe("Чтение, ящики · Работа");
    expect(document.querySelector("p.first .wn")?.textContent).toBe("ящики");
  });

  it("is in the warning colour in the row of an agent, after the settings", () => {
    open({ ...base, clients: [{ ...CLIENT, rights: ["read", "settings", "mailboxes"], accounts: ["a"] }] });
    expect(document.querySelector(".ag small")?.textContent).toBe("Чтение, настройки Депеши, ящики · Работа");
    expect([...document.querySelectorAll(".ag small .wn")].map((e) => e.textContent)).toEqual(["настройки Депеши", "ящики"]);
  });
});

describe("the right to send letters", () => {
  const right = (id: Right) => document.querySelector<HTMLButtonElement>(`button[role="switch"][value="${id}"]`)!;
  const on = (id: Right) => right(id).getAttribute("aria-checked");

  it("stands after «Чужие черновики», switched off, and says the delay", async () => {
    stored = { sendDelay: 90 };
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    const order = [...document.querySelectorAll('[role="switch"]')].map((b) => b.getAttribute("value"));
    expect(order.indexOf("send")).toBe(order.indexOf("others_drafts") + 1);
    expect([right("send").getAttribute("aria-label"), on("send")]).toEqual(["Отправка", "false"]);
    expect(document.getElementById("mcp-right-send")?.textContent).toBe("Письма уходят от вашего имени через 90 с. Каждое — с вопросом.");
    await settle();
  });

  it("comes with «Черновики» and goes with them", async () => {
    open({ ...base, clients: [] });
    button("Подключить агента").click();
    flushSync();
    right("send").click();
    flushSync();
    expect([on("drafts"), on("send")]).toEqual(["true", "true"]);
    right("drafts").click();
    flushSync();
    expect([on("drafts"), on("send")]).toEqual(["false", "false"]);
    right("send").click();
    document.querySelector<HTMLInputElement>('input[name="mcp-box"]')!.click();
    flushSync();
    button("Подключить").click();
    await settle();
    expect(backend).toHaveBeenCalledWith("mcp_connect", { name: "Claude Code", rights: ["read", "drafts", "send"], accounts: ["a"] });
    expect(document.querySelector("p.first .wn")?.textContent).toBe("отправка");
  });
});

describe("the delay of an agent's letter", () => {
  const field = () => document.querySelector<HTMLInputElement>("#mcp-delay")!;
  const commit = (value: string) => {
    field().value = value;
    field().dispatchEvent(new Event("change", { bubbles: true }));
    flushSync();
  };

  it("stands under the server with its note, a minute by default", () => {
    open(base);
    const label = document.querySelector<HTMLLabelElement>('label[for="mcp-delay"]');
    expect(label?.textContent).toBe("Задержка отправки письма агента");
    expect(document.getElementById(field().getAttribute("aria-describedby")!)?.textContent).toBe("Не меньше 60 с. Пока письмо ждёт в «Исходящих», его можно отменить.");
    expect(document.querySelector(".srv")?.nextElementSibling?.contains(field())).toBe(true);
    expect(field().value).toBe("60");
  });

  it("keeps what is typed", () => {
    open(base);
    commit("90");
    expect(settings.set).toHaveBeenLastCalledWith("sendDelay", 90);
    expect(field().value).toBe("90");
  });

  it("raises a shorter delay to a minute, and the field shows it", () => {
    stored = { sendDelay: 90 };
    open(base);
    commit("10");
    expect(settings.set).toHaveBeenLastCalledWith("sendDelay", 60);
    expect(field().value).toBe("60");
  });

  it("lowers a delay above a day to a day", () => {
    open(base);
    commit("1e12");
    expect(settings.set).toHaveBeenLastCalledWith("sendDelay", 86400);
    expect(field().value).toBe("86400");
  });

  it("reads a stored delay below a minute, or not a number, as a minute", () => {
    for (const bad of [10, "90", null]) {
      stored = { sendDelay: bad };
      open(base);
      expect(field().value).toBe("60");
      unmount(view!);
      view = null;
    }
  });

  it("saves on Enter, and a slip of the keys keeps the delay", () => {
    stored = { sendDelay: 120 };
    open(base);
    expect(field().value).toBe("120");
    field().value = "abc";
    field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    flushSync();
    expect(settings.set).not.toHaveBeenCalled();
    expect(field().value).toBe("120");
    field().value = "300";
    field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    expect(settings.set).toHaveBeenLastCalledWith("sendDelay", 300);
  });
});
