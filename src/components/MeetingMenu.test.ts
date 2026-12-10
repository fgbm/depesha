// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { flushSync, mount, tick, unmount } from "svelte";
import MeetingMenu from "./MeetingMenu.svelte";
import { meetingAnswers } from "../lib/meetingAnswers.svelte";
import { openAnswerMenu } from "../plugin-api";
import { i18n } from "../lib/i18n.svelte";
import { api, resetFakes, row } from "../lib/testing";

let view: ReturnType<typeof mount> | null = null;

function open() {
  view = mount(MeetingMenu, { target: document.body });
  meetingAnswers.openFor(row(7), { x: 10, y: 10 });
  flushSync();
}

const items = () => [...document.querySelectorAll<HTMLButtonElement>("button.mi")];
const press = (key: string) => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const shown = () => new Promise((r) => requestAnimationFrame(() => r(null)));

beforeEach(() => {
  resetFakes();
  // The fakes stand a bare object in for the window; the menu listens on the real one.
  vi.unstubAllGlobals();
  i18n.lang = "ru";
  api.meetingAnswer.mockResolvedValue(0);
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  meetingAnswers.close();
  document.body.innerHTML = "";
});

describe("the menu of the key «y»", () => {
  it("offers the three answers with their digits, and focuses the first once it is shown", async () => {
    open();
    expect(items().map((b) => b.textContent?.trim())).toEqual(["Принять1", "Под вопросом2", "Отклонить3"]);
    await new Promise((r) => requestAnimationFrame(() => r(null)));
    expect(document.activeElement).toBe(items()[0]);
  });

  it("answers by a digit, and nothing else hears the key", () => {
    const heard = vi.fn();
    document.addEventListener("keydown", heard);
    open();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "2", bubbles: true, cancelable: true }));
    document.removeEventListener("keydown", heard);
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", "<7@example.com>", "tentative");
    expect(meetingAnswers.menu).toBeNull();
    expect(heard).not.toHaveBeenCalled();
  });

  it("keeps the keys of the list from changing the letter under it", () => {
    const heard = vi.fn();
    window.addEventListener("keydown", heard);
    open();
    for (const key of ["j", "e", "/", "о"]) document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    window.removeEventListener("keydown", heard);
    expect(heard).not.toHaveBeenCalled();
    expect(meetingAnswers.menu).not.toBeNull();
  });

  it("gives way to a key with a modifier: what it opens takes the digits typed into it", () => {
    const heard = vi.fn();
    window.addEventListener("keydown", heard);
    open();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "1", bubbles: true }));
    window.removeEventListener("keydown", heard);
    expect(heard).toHaveBeenCalledTimes(2);
    expect(meetingAnswers.menu).toBeNull();
    expect(api.meetingAnswer).not.toHaveBeenCalled();
  });

  it("answers by a click", async () => {
    open();
    items()[2]!.click();
    await tick();
    expect(api.meetingAnswer).toHaveBeenCalledWith("a", "<7@example.com>", "declined");
    expect(items()).toEqual([]);
  });

  it("closes on Escape without answering, and gives the focus back", async () => {
    const row = document.createElement("button");
    document.body.append(row);
    row.focus();
    open();
    await shown();
    press("Escape");
    flushSync();
    expect(api.meetingAnswer).not.toHaveBeenCalled();
    expect(meetingAnswers.menu).toBeNull();
    expect(document.activeElement).toBe(row);
  });
});

describe("the menu of the key «y» for a letter a plugin shows", () => {
  it("opens by the anchor given, and answers through that letter", async () => {
    view = mount(MeetingMenu, { target: document.body });
    openAnswerMenu({ letter: { account_id: "b", message_id: "<r1@example.org>" }, at: { x: 116, y: 200, h: 40 } });
    flushSync();
    expect(items().map((b) => b.textContent?.trim())).toEqual(["Принять1", "Под вопросом2", "Отклонить3"]);
    expect(document.querySelector<HTMLElement>(".pop")!.style.top).toBe("244px");
    await shown();
    press("3");
    expect(api.meetingAnswer).toHaveBeenCalledWith("b", "<r1@example.org>", "declined");
  });

  it("opens nothing for a letter without a Message-ID: no answer could go", () => {
    view = mount(MeetingMenu, { target: document.body });
    openAnswerMenu({ letter: { account_id: "b", message_id: "" }, at: { x: 116, y: 200 } });
    flushSync();
    expect(meetingAnswers.menu).toBeNull();
    expect(items()).toEqual([]);
  });
});

describe("the focus as the menu goes", () => {
  const letter = { account_id: "b", message_id: "<r1@example.org>" };
  const at = { x: 10, y: 10 };
  const key = (init: KeyboardEventInit) => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));

  // The engine moves the focus after the pointerdown: to the element pressed when it takes the
  // focus, otherwise to the body.
  function pressOn(el: HTMLElement) {
    el.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
    if (el.tabIndex >= 0) el.focus();
    else (document.activeElement as HTMLElement | null)?.blur();
  }

  // Enter on a button clicks it: `click` stands for it.
  const WAYS: Record<string, () => void> = {
    digit: () => press("2"),
    click: () => items()[2]!.click(),
    Escape: () => press("Escape"),
    "a lone Ctrl": () => key({ key: "Control", ctrlKey: true }),
    "a key with Alt": () => key({ key: "x", altKey: true }),
    Tab: () => press("Tab"),
    wheel: () => document.body.dispatchEvent(new WheelEvent("wheel", { bubbles: true })),
    "a press on nothing that takes the focus": () => pressOn(document.body.appendChild(document.createElement("div"))),
  };

  async function openAt(from: HTMLElement, onclose: () => void) {
    from.focus();
    openAnswerMenu({ letter, at, onclose });
    flushSync();
    await shown();
    expect(document.activeElement).toBe(items()[0]);
  }

  it("goes back to where it was, whatever the way, and the opener hears once that the menu went", async () => {
    view = mount(MeetingMenu, { target: document.body });
    const opener = document.body.appendChild(document.createElement("button"));
    for (const [way, close] of Object.entries(WAYS)) {
      const onclose = vi.fn();
      await openAt(opener, onclose);
      close();
      flushSync();
      await shown();
      expect(items(), way).toEqual([]);
      expect(document.activeElement, way).toBe(opener);
      expect(onclose, way).toHaveBeenCalledTimes(1);
    }
    expect(api.meetingAnswer).toHaveBeenCalledTimes(2);
  });

  it("stays on the control a press outside gave it to", async () => {
    view = mount(MeetingMenu, { target: document.body });
    const opener = document.body.appendChild(document.createElement("button"));
    const other = document.body.appendChild(document.createElement("button"));
    const onclose = vi.fn();
    await openAt(opener, onclose);
    pressOn(other);
    flushSync();
    await shown();
    expect(items()).toEqual([]);
    expect(document.activeElement).toBe(other);
    expect(onclose).toHaveBeenCalledTimes(1);
  });
});
