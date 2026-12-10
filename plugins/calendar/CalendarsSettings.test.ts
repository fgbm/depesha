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
  { id: "g", email: "anna@gmail.com", display_name: "", label: "" },
  { id: "h", email: "boris@gmail.com", display_name: "", label: "" },
];
const COLORS: Record<string, string> = { w: "#3f7cc4", y: "#c77d1a", g: "#4a9a6a" };
const LINK = "https://id.yandex.ru/security/app-passwords";
const HOME: CalendarOf = { account_id: "y", href: "/home/", name: "Дом" };
const WORK: CalendarOf = { account_id: "y", href: "/work/", name: "Работа" };
const MAIN: CalendarOf = { account_id: "g", href: "/caldav/v2/anna%40gmail.com/events/", name: "Анна" };
const BIRTHDAYS: CalendarOf = { account_id: "g", href: "/caldav/v2/birthdays/events/", name: "Дни рождения" };
// Exchange's calendar folders by their EWS folder ids, the default one first.
const OWN: CalendarOf = { account_id: "w", href: "AAMkADc0=", name: "Календарь" };
const TEAM: CalendarOf = { account_id: "w", href: "AAMkADt1=", name: "Команда" };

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
  list?: (accountId?: string) => Promise<CalendarOf[]>;
  connect?: () => Promise<CalendarOf[]>;
  /** Google's page in the browser; it fails as the user or Google ends it. */
  consent?: () => Promise<void>;
  /** The calendars asked with the token just kept. */
  allowed?: () => Promise<CalendarOf[]>;
  cancel?: () => void;
  /** Holds the backend's answer on the statuses, which may come after another answer. */
  told?: () => Promise<void>;
}

// The backend as the real one answers: a password that works and a token Google gave are kept, so
// the mailbox's calendar is ready, and `calendar-changed` is said before the answer.
async function draw(fake: Fake) {
  let statuses = fake.statuses;
  const heard = new Map<string, () => void>();
  const kept = new SvelteMap(Object.entries(fake.settings ?? {}));
  const set = vi.fn((key: string, value: unknown) => kept.set(key, value));
  const openLink = vi.fn();
  const fail = vi.fn();
  const tell = (next: Status[]) => {
    statuses = next;
    heard.get("calendar-changed")?.();
  };
  const connected = (id?: string) => tell(statuses.map((s) => (s.account_id === id ? { ...s, state: "ready" } : s)));
  const backend = vi.fn(async (command: string, args?: { accountId?: string }) => {
    if (command === "calendar_status") {
      const now = statuses;
      await fake.told?.();
      return now;
    }
    if (command === "calendar_list") return (fake.list ?? (async (id) => (id === "w" ? [OWN, TEAM] : [HOME, WORK])))(args?.accountId);
    if (command === "calendar_connect") {
      const calendars = await (fake.connect ?? (async () => [HOME, WORK]))();
      connected(args?.accountId);
      return calendars;
    }
    if (command === "calendar_allow") {
      await (fake.consent ?? (async () => {}))();
      connected(args?.accountId);
      return (fake.allowed ?? (async () => [MAIN, BIRTHDAYS]))();
    }
    if (command === "oauth_cancel") return fake.cancel?.();
    throw new Error(command);
  });
  const ctx = {
    t: (text: { ru: string }, params: Record<string, string> = {}) => text.ru.replace(/\{(\w+)\}/g, (_, k: string) => params[k] ?? ""),
    lang: () => "ru",
    backend,
    onBackend: (event: string, run: () => void) => heard.set(event, run),
    fail,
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
  return { backend, set, openLink, tell, fail };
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
  let fail!: (e: unknown) => void;
  const promise = new Promise<T>((r, f) => ((done = r), (fail = f)));
  return { promise, done, fail };
};

describe("the rows of the mailbox calendars", () => {
  it("follow the statuses in the order of the mailboxes: Exchange connected with its calendars, Yandex waiting for its password", async () => {
    const { backend } = await draw({ statuses: [status("y", "needs_password"), EXCHANGE] });
    expect(rows().map((r) => r.getAttribute("aria-label"))).toEqual(["Работа", "ivan@yandex.ru"]);
    const exchange = row("Работа");
    expect(exchange.tabIndex).toBe(0);
    expect(exchange.querySelector(".h")?.textContent).toBe("me@work.example · Exchange");
    expect(exchange.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(field(exchange)).toBeNull();
    expect(tickNames(exchange)).toEqual(["Календарь", "Команда"]);
    const yandex = row("ivan@yandex.ru");
    expect(yandex.querySelector(".h")?.textContent).toBe("ivan@yandex.ru");
    expect(yandex.querySelector(".state")?.textContent?.trim()).toBe("Нужен пароль приложения");
    expect(field(yandex)?.placeholder).toBe("Пароль приложения");
    expect(field(yandex)?.autocomplete).toBe("off");
    expect(button(yandex, "Проверить")).toBeDefined();
    expect(button(yandex, "Как получить пароль")).toBeDefined();
    expect(hint(yandex)).toBeUndefined();
    expect(backend).not.toHaveBeenCalledWith("calendar_list", { accountId: "y" });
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
    expect(backend).not.toHaveBeenCalledWith("calendar_list", { accountId: "y" });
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

  it("drop the refusal of a typed password when the saved one works again, and tick the calendars", async () => {
    const { tell } = await draw({ statuses: [status("y", "refused")], connect: () => Promise.reject({ kind: "auth", message: "401" }) });
    const yandex = row("ivan@yandex.ru");
    type(field(yandex)!, "mail-password");
    button(yandex, "Проверить")!.click();
    await settle();
    expect(yandex.querySelector("[role=alert]")).not.toBeNull();
    tell([status("y", "ready")]);
    await settle();
    expect(yandex.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(tickNames(yandex)).toEqual(["Дом", "Работа"]);
    expect(yandex.querySelector("[role=alert]")).toBeNull();
    tell([status("y", "refused")]);
    await settle();
    expect(hint(yandex)).toBe("Яндекс больше не принимает сохранённый пароль.");
  });
});

describe("the ticks of a connected Exchange mailbox", () => {
  it("list its calendar folders in the mailbox's shades, and hide an unticked one by its folder id as for Yandex", async () => {
    const { set, backend } = await draw({ statuses: [EXCHANGE], settings: { hidden: { y: ["/work/"] } } });
    expect(backend).toHaveBeenCalledWith("calendar_list", { accountId: "w" });
    const exchange = row("Работа");
    expect(tickNames(exchange)).toEqual(["Календарь", "Команда"]);
    expect(ticks(exchange).every((t) => t.checked)).toBe(true);
    const dots = [...exchange.querySelectorAll<HTMLElement>("label .dot")].map((d) => d.style.getPropertyValue("--c"));
    expect(dots).toEqual([shade(COLORS.w, 0), shade(COLORS.w, 1)]);
    ticks(exchange)[1].click();
    flushSync();
    expect(set).toHaveBeenLastCalledWith("hidden", { y: ["/work/"], w: [TEAM.href] });
    expect(ticks(exchange).map((t) => t.checked)).toEqual([true, false]);
  });

  it("follow a calendar shown again and another hidden from the menu «Календари» of the page", async () => {
    const { set } = await draw({ statuses: [EXCHANGE], settings: { hidden: { w: [TEAM.href] } } });
    const exchange = row("Работа");
    expect(ticks(exchange).map((t) => t.checked)).toEqual([true, false]);
    set("hidden", { w: [OWN.href] });
    await settle();
    expect(ticks(exchange).map((t) => t.checked)).toEqual([false, true]);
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

// A cancel, a refusal in the browser and ten minutes without an answer, in the backend's words
// (src-tauri/src/localize.rs). All three are of the kind `auth`.
const CANCELLED = { kind: "auth", message: "сервер отклонил вход: вход отменён" };
const DENIED = { kind: "auth", message: "сервер отклонил вход: провайдер отказал: доступ не разрешён" };
const TIMED_OUT = { kind: "auth", message: "сервер отклонил вход: браузер не вернулся за десять минут" };
const ALLOW = "Разрешить доступ к календарю";
const google = (state: Status["state"]) => status("g", state, "google");
const waitingLine = (r: HTMLElement) => r.textContent?.includes("Ждём ответа Google из браузера…");

describe("the row of a Google mailbox (3.1 А)", () => {
  it("asks for access with a button and a word on the browser, with no password field", async () => {
    const { backend } = await draw({ statuses: [google("needs_access")] });
    const g = row("anna@gmail.com");
    expect(g.querySelector(".h")?.textContent).toBe("anna@gmail.com");
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Нужен доступ к календарю");
    expect(button(g, ALLOW)).toBeDefined();
    expect(g.textContent).toContain("Google спросит в браузере, как при входе.");
    expect(field(g)).toBeNull();
    expect(hint(g)).toBeUndefined();
    expect(backend).not.toHaveBeenCalledWith("calendar_list", expect.anything());
  });

  it("says that Google no longer gives access, with the same button", async () => {
    await draw({ statuses: [google("refused")] });
    const g = row("anna@gmail.com");
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Нужен доступ к календарю");
    expect(button(g, ALLOW)).toBeDefined();
    expect(hint(g)).toBe("Google больше не даёт доступ к календарю.");
  });

  it("ticks the calendars of a connected one as of a Yandex one", async () => {
    const { set, backend } = await draw({ statuses: [google("ready")], settings: { hidden: { g: [BIRTHDAYS.href] } }, list: async () => [MAIN, BIRTHDAYS] });
    expect(backend).toHaveBeenCalledWith("calendar_list", { accountId: "g" });
    const g = row("anna@gmail.com");
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    expect(ticks(g).map((t) => t.checked)).toEqual([true, false]);
    ticks(g)[1].click();
    flushSync();
    expect(set).toHaveBeenLastCalledWith("hidden", { g: [] });
  });
});

describe("Google's consent from the row (3.1 А)", () => {
  it("waits for Google with a line and «Отмена» under the focus, then ticks the calendars it gave", async () => {
    const consent = deferred<void>();
    const { backend } = await draw({ statuses: [EXCHANGE, google("needs_access")], consent: () => consent.promise });
    const g = row("anna@gmail.com");
    const allow = button(g, ALLOW)!;
    allow.focus();
    allow.click();
    await settle();
    expect(backend).toHaveBeenCalledWith("calendar_allow", { accountId: "g" });
    expect(waitingLine(g)).toBe(true);
    expect(g.querySelector(".state")).toBeNull();
    expect(button(g, ALLOW)).toBeUndefined();
    const cancel = button(g, "Отмена")!;
    expect(document.activeElement).toBe(cancel);
    expect(document.getElementById(cancel.getAttribute("aria-describedby") ?? "")?.textContent).toBe("Ждём ответа Google из браузера…");
    expect(g.getAttribute("aria-busy")).toBe("true");
    expect(g.querySelector("[aria-busy]")).toBeNull();
    expect(g.querySelector("button:disabled")).toBeNull();
    consent.done();
    await settle();
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    expect(ticks(g).every((t) => t.checked)).toBe(true);
    expect(backend).not.toHaveBeenCalledWith("calendar_list", { accountId: "g" });
    expect(g.getAttribute("aria-busy")).toBeNull();
    expect(document.activeElement).toBe(g);
  });

  it("stops the wait on «Отмена» and goes back quietly, with the focus on the row", async () => {
    const consent = deferred<void>();
    const { backend } = await draw({ statuses: [google("needs_access")], consent: () => consent.promise, cancel: () => consent.fail(CANCELLED) });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    button(g, "Отмена")!.click();
    await settle();
    expect(backend).toHaveBeenCalledWith("oauth_cancel");
    expect(waitingLine(g)).toBe(false);
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Нужен доступ к календарю");
    expect(button(g, ALLOW)).toBeDefined();
    expect(hint(g)).toBeUndefined();
    expect(g.querySelector("[role=alert]")).toBeNull();
    expect(document.activeElement).toBe(g);
  });
});

describe("Google's wait until the call returns (3.1 А)", () => {
  it("keeps the line and «Отмена» while the calendars are asked with the kept token, then ticks them", async () => {
    const calendars = deferred<CalendarOf[]>();
    const { backend } = await draw({ statuses: [google("needs_access")], allowed: () => calendars.promise });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    expect(backend.mock.calls.filter(([c]) => c === "calendar_status")).toHaveLength(2);
    expect(waitingLine(g)).toBe(true);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(button(g, "Отмена"));
    calendars.done([MAIN, BIRTHDAYS]);
    await settle();
    expect(waitingLine(g)).toBe(false);
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    expect(document.activeElement).toBe(g);
  });

  it("stops on Esc after the token was kept too, and ticks the calendars the answer brings", async () => {
    const calendars = deferred<CalendarOf[]>();
    const { backend } = await draw({ statuses: [google("needs_access")], allowed: () => calendars.promise });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    expect(key(document.activeElement as HTMLElement, "Escape").defaultPrevented).toBe(true);
    expect(backend).toHaveBeenCalledWith("oauth_cancel");
    calendars.done([MAIN, BIRTHDAYS]);
    await settle();
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    expect(document.activeElement).toBe(g);
  });

  it("leaves the focus where the user moved it meanwhile", async () => {
    const consent = deferred<void>();
    await draw({ statuses: [EXCHANGE, google("needs_access")], consent: () => consent.promise });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    const exchange = row("Работа");
    exchange.focus();
    consent.done();
    await settle();
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    expect(document.activeElement).toBe(exchange);
  });
});

describe("the end of Google's consent (3.1 А)", () => {
  const ended = async (failure: unknown) => {
    await draw({ statuses: [google("needs_access")], consent: () => Promise.reject(failure) });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    expect(waitingLine(g)).toBe(false);
    expect(button(g, ALLOW)).toBeDefined();
    expect(document.activeElement).not.toBe(document.body);
    return g;
  };

  it("says a refusal in the browser in the backend's words", async () => {
    const g = await ended(DENIED);
    expect(hint(g)).toBe("Не удалось получить доступ: сервер отклонил вход: провайдер отказал: доступ не разрешён");
    expect(g.querySelector("[role=alert]")).not.toBeNull();
  });

  it("says ten minutes without an answer in the backend's words", async () => {
    expect(hint(await ended(TIMED_OUT))).toBe("Не удалось получить доступ: сервер отклонил вход: браузер не вернулся за десять минут");
  });

  it("says a cancel started elsewhere, as the wizard's, in the backend's words", async () => {
    expect(hint(await ended(CANCELLED))).toBe("Не удалось получить доступ: сервер отклонил вход: вход отменён");
  });

  it("says another account in the backend's words", async () => {
    const other = "доступ разрешил другой аккаунт Google: выберите в браузере аккаунт этого ящика";
    expect(hint(await ended({ kind: "bad-request", message: other }))).toBe(other);
  });

  it("says any other failure with its message", async () => {
    expect(hint(await ended({ kind: "network", message: "нет сети" }))).toBe("Не удалось получить доступ: нет сети");
  });
});

describe("a failure after Google's token was kept (3.1 А)", () => {
  const FORBIDDEN = { kind: "other", message: "сервер календаря отказал (HTTP 403)" };
  const LIST_FAILED = "Не удалось получить список календарей: сервер календаря отказал (HTTP 403)";

  it("says the list that did not come under «Подключён», not the access, and does not ask the list again", async () => {
    const calendars = deferred<CalendarOf[]>();
    const { backend } = await draw({ statuses: [google("needs_access")], allowed: () => calendars.promise });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    calendars.fail(FORBIDDEN);
    await settle();
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(ticks(g)).toEqual([]);
    expect(g.textContent).toContain(LIST_FAILED);
    expect(g.textContent).not.toContain("Не удалось получить доступ");
    expect(backend).not.toHaveBeenCalledWith("calendar_list", expect.anything());
    expect(document.activeElement).toBe(g);
  });

  it("puts the failure in place of the calendars ticked before", async () => {
    const calendars = deferred<CalendarOf[]>();
    const { tell } = await draw({ statuses: [google("ready")], list: async () => [MAIN, BIRTHDAYS], allowed: () => calendars.promise });
    const g = row("anna@gmail.com");
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    tell([google("refused")]);
    await settle();
    button(g, ALLOW)!.click();
    await settle();
    calendars.fail(FORBIDDEN);
    await settle();
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(ticks(g)).toEqual([]);
    expect(g.textContent).toContain(LIST_FAILED);
    expect(g.textContent).not.toContain("Не удалось получить доступ");
  });

  it("drops the calendars ticked before, so a 403 told before the status does not hide behind them", async () => {
    let late: Promise<void> | undefined;
    const lists = [async () => [MAIN, BIRTHDAYS], () => Promise.reject(FORBIDDEN)];
    const { tell } = await draw({ statuses: [google("ready")], list: () => lists.shift()!(), allowed: () => Promise.reject(FORBIDDEN), told: () => late ?? Promise.resolve() });
    const g = row("anna@gmail.com");
    expect(tickNames(g)).toEqual(["Анна", "Дни рождения"]);
    tell([google("refused")]);
    await settle();
    const status = deferred<void>();
    late = status.promise;
    button(g, ALLOW)!.click();
    await settle();
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Нужен доступ к календарю");
    late = undefined;
    status.done();
    await settle();
    expect(g.querySelector(".state")?.textContent?.trim()).toBe("Подключён");
    expect(ticks(g)).toEqual([]);
    expect(g.textContent).toContain(LIST_FAILED);
  });
});

describe("one Google consent at a time (3.1 А)", () => {
  const BORIS = "boris@gmail.com";
  const allows = (backend: Awaited<ReturnType<typeof draw>>["backend"]) => backend.mock.calls.filter(([c]) => c === "calendar_allow");

  it("sends «Разрешить» and Enter of another mailbox to the running «Отмена», and starts nothing", async () => {
    const { backend } = await draw({ statuses: [google("needs_access"), status("h", "needs_access", "google")], consent: () => new Promise(() => {}) });
    const g = row("anna@gmail.com");
    const h = row(BORIS);
    button(g, ALLOW)!.click();
    await settle();
    button(h, ALLOW)!.focus();
    button(h, ALLOW)!.click();
    await settle();
    expect(document.activeElement).toBe(button(g, "Отмена"));
    h.focus();
    expect(key(h, "Enter").defaultPrevented).toBe(true);
    await settle();
    expect(document.activeElement).toBe(button(g, "Отмена"));
    expect(allows(backend)).toHaveLength(1);
    expect(waitingLine(h)).toBe(false);
  });

  it("stops the wait when the page goes, quietly", async () => {
    const { backend, fail } = await draw({ statuses: [google("needs_access")], consent: () => new Promise(() => {}), cancel: () => Promise.reject(new Error("gone")) });
    button(row("anna@gmail.com"), ALLOW)!.click();
    await settle();
    unmount(shown!);
    shown = undefined;
    await settle();
    expect(backend).toHaveBeenCalledWith("oauth_cancel");
    expect(fail).not.toHaveBeenCalled();
  });

  it("asks nothing of the backend when the page goes without a wait", async () => {
    const { backend } = await draw({ statuses: [google("needs_access")] });
    unmount(shown!);
    shown = undefined;
    expect(backend).not.toHaveBeenCalledWith("oauth_cancel");
  });
});

describe("Google's row from the keyboard (3.1 А, 4.1 А)", () => {
  it("starts the consent on Enter on the row, with the focus on «Отмена»", async () => {
    const { backend } = await draw({ statuses: [google("needs_access")], consent: () => new Promise(() => {}) });
    const g = row("anna@gmail.com");
    g.focus();
    expect(key(g, "Enter").defaultPrevented).toBe(true);
    await settle();
    expect(backend).toHaveBeenCalledWith("calendar_allow", { accountId: "g" });
    expect(document.activeElement).toBe(button(g, "Отмена"));
  });

  it("stops the wait on Esc too, and leaves the window open", async () => {
    const consent = deferred<void>();
    const { backend } = await draw({ statuses: [google("needs_access")], consent: () => consent.promise, cancel: () => consent.fail(CANCELLED) });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    const outside = vi.fn();
    document.addEventListener("keydown", outside);
    expect(key(document.activeElement as HTMLElement, "Escape").defaultPrevented).toBe(true);
    document.removeEventListener("keydown", outside);
    expect(outside).not.toHaveBeenCalled();
    expect(backend).toHaveBeenCalledWith("oauth_cancel");
    await settle();
    expect(button(g, ALLOW)).toBeDefined();
    expect(hint(g)).toBeUndefined();
    expect(document.activeElement).toBe(g);
  });

  it("goes to «Отмена» on Enter on the row during the wait", async () => {
    await draw({ statuses: [google("needs_access")], consent: () => new Promise(() => {}) });
    const g = row("anna@gmail.com");
    button(g, ALLOW)!.click();
    await settle();
    g.focus();
    expect(key(g, "Enter").defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(button(g, "Отмена"));
  });

  it("goes to the first tick on Enter on a connected row", async () => {
    await draw({ statuses: [google("ready")], list: async () => [MAIN, BIRTHDAYS] });
    const g = row("anna@gmail.com");
    g.focus();
    key(g, "Enter");
    expect(document.activeElement).toBe(ticks(g)[0]);
  });
});
