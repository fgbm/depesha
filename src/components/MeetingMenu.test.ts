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
import { i18n } from "../lib/i18n.svelte";
import { api, resetFakes, row } from "../lib/testing";

let view: ReturnType<typeof mount> | null = null;

function open() {
  view = mount(MeetingMenu, { target: document.body });
  meetingAnswers.menu = { at: { x: 10, y: 10 }, row: row(7) };
  flushSync();
}

const items = () => [...document.querySelectorAll<HTMLButtonElement>("button.mi")];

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

  it("closes on Escape without answering", () => {
    open();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    flushSync();
    expect(api.meetingAnswer).not.toHaveBeenCalled();
    expect(meetingAnswers.menu).toBeNull();
  });
});
