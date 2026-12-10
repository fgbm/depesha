// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { PluginContext } from "@depesha/plugin-api";
import CalendarsSettings from "./CalendarsSettings.svelte";
import type { CalendarOf, Status } from "./events";
import { shade } from "./map";
import { followStatus } from "./status.svelte";

const BOXES = [
  { id: "w", email: "me@work.example", display_name: "", label: "Работа" },
  { id: "y", email: "ivan@yandex.ru", display_name: "", label: "" },
];
const COLORS: Record<string, string> = { w: "#3f7cc4", y: "#c77d1a" };
const LINK = "https://id.yandex.ru/security/app-passwords";
const HOME: CalendarOf = { account_id: "y", href: "/home/", name: "Дом" };
const WORK: CalendarOf = { account_id: "y", href: "/work/", name: "Работа" };

let shown: ReturnType<typeof mount> | undefined;
let target: HTMLElement;
let stop: (() => void) | undefined;
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  stop?.();
  stop = undefined;
  target?.remove();
});

const settle = async () => {
  for (let i = 0; i < 4; i++) {
    flushSync();
    await new Promise((done) => setTimeout(done, 0));
  }
};

interface Fake {
  statuses: Status[];
  settings?: Record<string, unknown>;
  list?: () => Promise<CalendarOf[]>;
  connect?: () => Promise<CalendarOf[]>;
}

// The backend as the real one answers: a password that works is kept, so the mailbox's calendar is
// ready, and `calendar-changed` is said before the answer.
async function draw(fake: Fake) {
  let statuses = fake.statuses;
  const heard = new Map<string, () => void>();
  const kept = new SvelteMap(Object.entries(fake.settings ?? {}));
  const set = vi.fn((key: string, value: unknown) => kept.set(key, value));
  const openLink = vi.fn();
  const backend = vi.fn(async (command: string, args?: { accountId?: string }) => {
    if (command === "calendar_status") return statuses;
    if (command === "calendar_list") return (fake.list ?? (async () => [HOME, WORK]))();
    if (command === "calendar_connect") {
      const calendars = await (fake.connect ?? (async () => [HOME, WORK]))();
      statuses = statuses.map((s) => (s.account_id === args?.accountId ? { ...s, state: "ready" } : s));
      heard.get("calendar-changed")?.();
      return calendars;
    }
    throw new Error(command);
  });
  const ctx = {
    t: (text: { ru: string }, params: Record<string, string> = {}) => text.ru.replace(/\{(\w+)\}/g, (_, k: string) => params[k] ?? ""),
    lang: () => "ru",
    backend,
    onBackend: (event: string, run: () => void) => heard.set(event, run),
    fail: vi.fn(),
    openLink,
    mail: { accounts: () => BOXES, accountColor: (id: string) => COLORS[id] ?? "" },
    settings: { get: <T>(key: string, fallback: T) => (kept.has(key) ? (kept.get(key) as T) : fallback), set },
  } as unknown as PluginContext;
  stop = followStatus(ctx);
  await settle();
  target = document.createElement("div");
  document.body.append(target);
  shown = mount(CalendarsSettings, { target, props: { ctx } });
  await settle();
  return { backend, set, openLink };
}

const status = (account_id: string, state: Status["state"], kind: Status["kind"] = "yandex"): Status => ({ account_id, kind, state });
const EXCHANGE = status("w", "ready", "exchange");

const rows = () => [...target.querySelectorAll<HTMLElement>("[role=group]")];
const row = (name: string) => rows().find((r) => r.getAttribute("aria-label") === name)!;
const field = (r: HTMLElement) => r.querySelector<HTMLInputElement>("input[type=password]");
const button = (r: HTMLElement, text: string) => [...r.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === text);
const ticks = (r: HTMLElement) => [...r.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
const tickNames = (r: HTMLElement) => ticks(r).map((t) => t.closest("label")?.textContent?.trim());
const hint = (r: HTMLElement) => r.querySelector(".warn:not(.state)")?.textContent?.trim();
const key = (el: HTMLElement, name: string) => {
  const e = new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true });
  el.dispatchEvent(e);
  flushSync();
  return e;
};
const type = (el: HTMLInputElement, value: string) => {
  el.value = value;
  el.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
};
const deferred = <T>() => {
  let done!: (v: T) => void;
  const promise = new Promise<T>((r) => (done = r));
  return { promise, done };
};

describe("the rows of the mailbox calendars", () => {
  it("follow the statuses in the order of the mailboxes: Exchange connected as it is, Yandex waiting for its password", async () => {
    const { backend } = await draw({ statuses: [status("y", "needs_password"), EXCHANGE] });
    expect(rows().map((r) => r.getAttribute("aria-label"))).toEqual(["Работа", "ivan@yandex.ru"]);
    const exchange = row("Работа");
    expect(exchange.tabIndex).toBe(0);
    expect(exchange.querySelector(".h")?.textContent).toBe("me@work.example · Exchange");
    expect(exchange.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(field(exchange)).toBeNull();
    expect(ticks(exchange)).toEqual([]);
    const yandex = row("ivan@yandex.ru");
    expect(yandex.querySelector(".h")?.textContent).toBe("ivan@yandex.ru");
    expect(yandex.querySelector(".state")?.textContent?.trim()).toBe("Нужен пароль приложения");
    expect(field(yandex)?.placeholder).toBe("Пароль приложения");
    expect(field(yandex)?.autocomplete).toBe("off");
    expect(button(yandex, "Проверить")).toBeDefined();
    expect(button(yandex, "Как получить пароль")).toBeDefined();
    expect(hint(yandex)).toBeUndefined();
    expect(backend).not.toHaveBeenCalledWith("calendar_list", expect.anything());
  });

  it("say that Yandex no longer takes the saved password, with the same field", async () => {
    await draw({ statuses: [status("y", "refused")] });
    const yandex = row("ivan@yandex.ru");
    expect(yandex.querySelector(".state")?.textContent?.trim()).toBe("Нужен пароль приложения");
    expect(field(yandex)).not.toBeNull();
    expect(button(yandex, "Проверить")).toBeDefined();
    expect(hint(yandex)).toBe("Яндекс больше не принимает сохранённый пароль.");
  });

  it("open the page of Yandex's app passwords through the core's question", async () => {
    const { openLink } = await draw({ statuses: [status("y", "needs_password")] });
    button(row("ivan@yandex.ru"), "Как получить пароль")!.click();
    expect(openLink).toHaveBeenCalledWith(LINK);
  });

  it("say in one muted line which mailboxes have a calendar when none of them has one", async () => {
    await draw({ statuses: [] });
    expect(rows()).toEqual([]);
    const line = target.querySelector(".boxes > p.muted");
    expect(line?.textContent).toBe("Календарь подключается к ящикам Exchange, Яндекса и Google.");
    unmount(shown!);
    shown = undefined;
    stop?.();
    target.remove();
    await draw({ statuses: [EXCHANGE] });
    expect(target.querySelector(".boxes > p.muted")).toBeNull();
  });
});

describe("the check of a Yandex app password", () => {
  it("check a good password, clear the field and tick the calendars it gave without asking again", async () => {
    const answer = deferred<CalendarOf[]>();
    const { backend } = await draw({ statuses: [EXCHANGE, status("y", "needs_password")], connect: () => answer.promise });
    const yandex = row("ivan@yandex.ru");
    type(field(yandex)!, "abcdabcdabcdabcd");
    const check = button(yandex, "Проверить")!;
    check.click();
    flushSync();
    expect(backend).toHaveBeenCalledWith("calendar_connect", { accountId: "y", password: "abcdabcdabcdabcd" });
    expect(check.textContent?.trim()).toBe("Проверяю…");
    expect(check.getAttribute("aria-busy")).toBe("true");
    expect(check.disabled).toBe(false);
    answer.done([HOME, WORK]);
    await settle();
    expect(field(yandex)).toBeNull();
    expect(yandex.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(tickNames(yandex)).toEqual(["Дом", "Работа"]);
    expect(ticks(yandex).every((t) => t.checked)).toBe(true);
    const dots = [...yandex.querySelectorAll<HTMLElement>("label .dot")].map((d) => d.style.getPropertyValue("--c"));
    expect(dots).toEqual([shade(COLORS.y, 0), shade(COLORS.y, 1)]);
    expect(backend).not.toHaveBeenCalledWith("calendar_list", expect.anything());
  });

  it("keep the field and say what Yandex wants when it refuses the password", async () => {
    await draw({ statuses: [status("y", "needs_password")], connect: () => Promise.reject({ kind: "auth", message: "401" }) });
    const yandex = row("ivan@yandex.ru");
    type(field(yandex)!, "mail-password");
    button(yandex, "Проверить")!.click();
    await settle();
    expect(field(yandex)?.value).toBe("mail-password");
    expect(hint(yandex)).toBe("Яндекс не принял пароль. Нужен пароль приложения с типом «Календарь»: пароль для почты сюда не подходит.");
    expect(button(yandex, "Проверить")?.getAttribute("aria-busy")).not.toBe("true");
  });

  it("say any other failure of the check with its message", async () => {
    await draw({ statuses: [status("y", "needs_password")], connect: () => Promise.reject({ kind: "network", message: "нет сети" }) });
    const yandex = row("ivan@yandex.ru");
    type(field(yandex)!, "abcdabcdabcdabcd");
    button(yandex, "Проверить")!.click();
    await settle();
    expect(hint(yandex)).toBe("Не удалось проверить: нет сети");
    expect(field(yandex)).not.toBeNull();
  });
});

describe("the ticks of a connected Yandex mailbox (4.1 А)", () => {
  it("hide an unticked calendar of that mailbox only, and show it again when ticked", async () => {
    const { set, backend } = await draw({ statuses: [EXCHANGE, status("y", "ready")], settings: { hidden: { other: ["/x/"], y: ["/work/"] } } });
    expect(backend).toHaveBeenCalledWith("calendar_list", { accountId: "y" });
    const yandex = row("ivan@yandex.ru");
    expect(tickNames(yandex)).toEqual(["Дом", "Работа"]);
    expect(ticks(yandex).map((t) => t.checked)).toEqual([true, false]);
    ticks(yandex)[0].click();
    flushSync();
    expect(set).toHaveBeenLastCalledWith("hidden", { other: ["/x/"], y: ["/work/", "/home/"] });
    ticks(yandex)[1].click();
    flushSync();
    expect(set).toHaveBeenLastCalledWith("hidden", { other: ["/x/"], y: ["/home/"] });
    expect(ticks(yandex).map((t) => t.checked)).toEqual([false, true]);
  });

  it("say a list that did not come, without ticks", async () => {
    await draw({ statuses: [status("y", "ready")], list: () => Promise.reject({ kind: "network", message: "нет сети" }) });
    const yandex = row("ivan@yandex.ru");
    expect(ticks(yandex)).toEqual([]);
    expect(yandex.textContent).toContain("Не удалось получить список календарей: нет сети");
  });
});

describe("the mailbox calendars from the keyboard (2.1 А, 4.1 А)", () => {
  it("put the caret in the field on Enter on the row, and check on Enter in the field", async () => {
    const { backend } = await draw({ statuses: [status("y", "needs_password")] });
    const yandex = row("ivan@yandex.ru");
    yandex.focus();
    key(yandex, "Enter");
    expect(document.activeElement).toBe(field(yandex));
    type(field(yandex)!, "abcdabcdabcdabcd");
    expect(key(field(yandex)!, "Enter").defaultPrevented).toBe(true);
    expect(backend).toHaveBeenCalledWith("calendar_connect", { accountId: "y", password: "abcdabcdabcdabcd" });
    await settle();
    expect(document.activeElement).toBe(yandex);
  });

  it("go back to the row on Esc in the field, and leave the window open", async () => {
    await draw({ statuses: [status("y", "needs_password")] });
    const outside = vi.fn();
    document.addEventListener("keydown", outside);
    const yandex = row("ivan@yandex.ru");
    field(yandex)!.focus();
    key(field(yandex)!, "Escape");
    document.removeEventListener("keydown", outside);
    expect(document.activeElement).toBe(yandex);
    expect(outside).not.toHaveBeenCalled();
  });

  it("go to the first tick on Enter on a connected row", async () => {
    await draw({ statuses: [status("y", "ready")] });
    const yandex = row("ivan@yandex.ru");
    yandex.focus();
    key(yandex, "Enter");
    expect(document.activeElement).toBe(ticks(yandex)[0]);
  });
});
