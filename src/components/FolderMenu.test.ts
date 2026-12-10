// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { flushSync, mount, tick, unmount } from "svelte";
import FolderMenu from "./FolderMenu.svelte";
import { i18n } from "../lib/i18n.svelte";
import { trackInput } from "../lib/inputMode";
import type { AccountView, FolderInfo } from "../lib/types";

const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));
const key = (key: string) => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const account = { id: "a", label: "Я", display_name: "Я", email: "me@x" } as unknown as AccountView;
const inbox = { account_id: "a", name: "INBOX", display_name: "Входящие", delimiter: "/", role: null, selectable: true, hidden: false, total: 0, unread: 0 } as unknown as FolderInfo;

let view: ReturnType<typeof mount> | null = null;
let stopTracking = () => {};
beforeEach(() => {
  i18n.lang = "ru";
  stopTracking = trackInput();
  // The engine gives no focus to an element under `visibility: hidden`, as a menu not yet placed is; jsdom does.
  const focus = HTMLElement.prototype.focus;
  vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement, options?: FocusOptions) {
    if (!this.closest("[style*='visibility: hidden']")) focus.call(this, options);
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  if (view) unmount(view);
  view = null;
  stopTracking();
  delete document.documentElement.dataset.input;
  document.body.innerHTML = "";
});

const press = (on: Element) => on.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
const newFolder = () => [...document.querySelectorAll<HTMLElement>(".pop button.mi")].find((b) => b.textContent?.includes("Новая папка"))!;

/** The folder's row, holding the focus, and its menu opened from it by the menu key or a right click. */
async function openMenu(by: "key" | "pointer") {
  const folderRow = document.createElement("button");
  document.body.append(folderRow);
  folderRow.focus();
  if (by === "key") key("ContextMenu");
  else press(folderRow);
  const target = document.createElement("div");
  document.body.append(target);
  // The sidebar drops the menu once it is closed.
  const menu = { folderRow, closed: false };
  view = mount(FolderMenu, { target, props: { at: { x: 10, y: 10 }, account, folder: inbox, onclose: () => (menu.closed = true) } });
  flushSync();
  await frame();
  return menu;
}

/** «Новая папка» chosen by Enter or by a click, and the step of the name once shown. */
async function nameStep(by: "key" | "pointer") {
  const item = newFolder();
  if (by === "key") {
    item.focus();
    key("Enter");
  } else press(item);
  item.click();
  await tick();
  flushSync();
  await frame();
}

const nameField = () => document.querySelector<HTMLInputElement>(".pop input[aria-label='Название папки']");

describe("the step of a new folder's name", () => {
  it("takes the focus once shown after Enter, takes the typed text, and Esc gives the focus back to the folder", async () => {
    const menu = await openMenu("key");
    await nameStep("key");
    expect(document.activeElement).toBe(nameField());
    const field = document.activeElement as HTMLInputElement;
    field.value = "Проекты";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(document.querySelector<HTMLButtonElement>(".pop button.primary")?.disabled).toBe(false);
    key("Escape");
    flushSync();
    expect(menu.closed).toBe(true);
    unmount(view!);
    view = null;
    expect(document.activeElement).toBe(menu.folderRow);
  });

  it("takes the focus once shown after a click on «Новая папка»", async () => {
    await openMenu("pointer");
    await nameStep("pointer");
    expect(document.activeElement).toBe(nameField());
  });

  it("stands in place of the folder's menu", async () => {
    await openMenu("key");
    await nameStep("key");
    expect(document.querySelectorAll(".pop")).toHaveLength(1);
    expect(document.querySelector(".pop button.mi")).toBeNull();
    expect(nameField()).not.toBeNull();
  });
});

describe("the folder's properties opened from its menu", () => {
  /** The menu opened by a key, «Свойства папки» chosen by Enter; the card once shown. */
  async function openProps() {
    const menu = await openMenu("key");
    const item = [...document.querySelectorAll<HTMLElement>(".pop button.mi")].find((b) => b.textContent?.includes("Свойства папки"))!;
    item.focus();
    key("Enter");
    item.click();
    await tick();
    flushSync();
    await frame();
    expect(document.querySelector(".fcard")).not.toBeNull();
    return menu;
  }

  /** Esc closes the card, and the sidebar drops the menu. */
  function closeByEsc(menu: { closed: boolean }) {
    key("Escape");
    flushSync();
    expect(menu.closed).toBe(true);
    unmount(view!);
    view = null;
  }

  it("give the focus back to the folder on Esc", async () => {
    const menu = await openProps();
    closeByEsc(menu);
    expect(document.activeElement).toBe(menu.folderRow);
  });

  it("give the focus back to the folder on Esc after a click inside the card took it", async () => {
    const menu = await openProps();
    const details = [...document.querySelectorAll<HTMLElement>(".fcard button")].find((b) => b.textContent?.trim() === "Подробности")!;
    details.focus();
    details.click();
    flushSync();
    closeByEsc(menu);
    expect(document.activeElement).toBe(menu.folderRow);
  });
});
