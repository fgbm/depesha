// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { PluginContext } from "@depesha/plugin-api";
import type { Status } from "./events";
import Quiet from "./Quiet.svelte";
import { followStatus } from "./status.svelte";

const BOXES = [
  { id: "w", email: "me@work.example", display_name: "", label: "Работа" },
  { id: "y", email: "ivan@yandex.ru", display_name: "", label: "Яндекс" },
  { id: "z", email: "ivan@ya.ru", display_name: "", label: "" },
  { id: "g", email: "anna@gmail.com", display_name: "", label: "Gmail" },
];
const COLORS: Record<string, string> = { w: "#3f7cc4", y: "#c77d1a", z: "#4a9a6a", g: "#8a5cc4" };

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

async function draw(statuses: Status[], settings: Record<string, unknown> = {}) {
  const kept = new SvelteMap(Object.entries(settings));
  const openSettings = vi.fn();
  const hidden = vi.fn();
  const ctx = {
    t: (text: { ru: string }) => text.ru,
    lang: () => "ru",
    backend: async () => statuses,
    onBackend: () => {},
    fail: vi.fn(),
    mail: { accounts: () => BOXES, accountColor: (id: string) => COLORS[id] ?? "" },
    settings: { get: <T>(key: string, fallback: T) => (kept.has(key) ? (kept.get(key) as T) : fallback), set: vi.fn((key: string, value: unknown) => kept.set(key, value)) },
    ui: { openSettings },
  } as unknown as PluginContext;
  stop = followStatus(ctx);
  flushSync();
  await new Promise((done) => setTimeout(done, 0));
  target = document.createElement("div");
  document.body.append(target);
  shown = mount(Quiet, { target, props: { ctx, onhide: hidden } });
  flushSync();
  return { ctx, openSettings, hidden };
}

const status = (account_id: string, state: Status["state"], kind: Status["kind"] = "yandex"): Status => ({ account_id, kind, state });
const text = () => target.querySelector(".quiet .what")?.textContent;
const dots = () => [...target.querySelectorAll<HTMLElement>(".quiet .dot")].map((d) => d.style.getPropertyValue("--c"));
const button = (name: string) => [...target.querySelectorAll<HTMLButtonElement>(".quiet button")].find((b) => (b.getAttribute("aria-label") ?? b.textContent) === name)!;

describe("the quiet line of the mailboxes not connected (decision 1.1 А)", () => {
  it("names the one mailbox that waits, with the dot of its colour", async () => {
    await draw([status("w", "ready", "exchange"), status("y", "needs_password")]);
    expect(text()).toBe("Не подключён календарь ящика Яндекс.");
    expect(dots()).toEqual(["#c77d1a"]);
  });

  it("names a Google mailbox whose calendar waits for the user's consent", async () => {
    await draw([status("w", "ready", "exchange"), status("g", "needs_access", "google")]);
    expect(text()).toBe("Не подключён календарь ящика Gmail.");
    expect(dots()).toEqual(["#8a5cc4"]);
  });

  it("lists several in the plural, a mailbox without a label by its address", async () => {
    await draw([status("y", "needs_password"), status("z", "refused")]);
    expect(text()).toBe("Не подключены календари ящиков Яндекс и ivan@ya.ru.");
    expect(dots()).toEqual(["#c77d1a", "#4a9a6a"]);
  });

  it("opens the plugin's settings on «Подключить», having handed the focus on first", async () => {
    const { openSettings, hidden } = await draw([status("y", "needs_password")]);
    const connect = button("Подключить");
    expect(connect.type).toBe("button");
    connect.click();
    expect(openSettings).toHaveBeenCalledTimes(1);
    expect(hidden).toHaveBeenCalledTimes(1);
    expect(hidden.mock.invocationCallOrder[0]).toBeLessThan(openSettings.mock.invocationCallOrder[0]);
  });

  it("goes for good on × once a mailbox's calendar is connected, and hands the focus on", async () => {
    const { ctx, hidden } = await draw([status("w", "ready", "exchange"), status("y", "needs_password")]);
    const hide = button("Скрыть");
    hide.focus();
    hide.click();
    flushSync();
    expect(ctx.settings.set).toHaveBeenCalledWith("quietOff", true);
    expect(target.querySelector(".quiet")).toBeNull();
    expect(hidden).toHaveBeenCalledTimes(1);
  });

  it("is not there when nothing waits, or once it was hidden", async () => {
    await draw([status("w", "ready", "exchange")]);
    expect(target.querySelector(".quiet")).toBeNull();
    unmount(shown!);
    shown = undefined;
    stop?.();
    target.remove();
    await draw([status("w", "ready", "exchange"), status("y", "needs_password")], { quietOff: true });
    expect(target.querySelector(".quiet")).toBeNull();
  });
});

// With no calendar connected the line is the only word why the week is empty.
describe("the quiet line while no mailbox's calendar is connected", () => {
  const buttons = () => [...target.querySelectorAll(".quiet button")].map((b) => b.getAttribute("aria-label") ?? b.textContent);

  it("has no ×", async () => {
    await draw([status("y", "needs_password"), status("g", "needs_access", "google")]);
    expect(text()).toBe("Не подключены календари ящиков Яндекс и Gmail.");
    expect(buttons()).toEqual(["Подключить"]);
  });

  it("shows even once it was hidden", async () => {
    await draw([status("y", "needs_password")], { quietOff: true });
    expect(text()).toBe("Не подключён календарь ящика Яндекс.");
    expect(buttons()).toEqual(["Подключить"]);
  });
});
