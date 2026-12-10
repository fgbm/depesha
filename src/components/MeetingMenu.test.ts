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
  meetingAnswers.menu = { at: { x: 10, y: 10 }, row: row(7) };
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
  meetingAnswers.menu = null;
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
    openAnswerMenu({ account_id: "b", message_id: "<r1@example.org>" }, { x: 116, y: 200, h: 40 });
    flushSync();
    expect(items().map((b) => b.textContent?.trim())).toEqual(["Принять1", "Под вопросом2", "Отклонить3"]);
    expect(document.querySelector<HTMLElement>(".pop")!.style.top).toBe("244px");
    await shown();
    press("3");
    expect(api.meetingAnswer).toHaveBeenCalledWith("b", "<r1@example.org>", "declined");
  });
});

describe("the focus after an answer", () => {
  // Enter on a button clicks it.
  it("goes back to where it was before the menu opened, after a digit or a click", async () => {
    const row = document.createElement("button");
    const picks = [() => press("2"), () => items()[0]!.click(), () => items()[2]!.click()];
    for (const pick of picks) {
      document.body.append(row);
      row.focus();
      open();
      await shown();
      expect(document.activeElement).toBe(items()[0]);
      pick();
      flushSync();
      expect(items()).toEqual([]);
      expect(document.activeElement).toBe(row);
      if (view) unmount(view);
      view = null;
    }
    expect(api.meetingAnswer).toHaveBeenCalledTimes(3);
  });
});
