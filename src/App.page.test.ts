// @vitest-environment jsdom
// A plugin page (`ui.page`) takes the place of the list and the letter in the main window. A page
// that fails costs only that area: the sidebar, here the real one, goes on working.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("./lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => new Proxy({}, { get: (_, name: string) => async () => (name.startsWith("on") ? () => {} : false) }),
}));
vi.mock("@tauri-apps/api/app", () => import("./lib/testing").then((m) => m.appModule));
vi.mock("@tauri-apps/api/webview", () => import("./lib/testing").then((m) => m.webviewModule));
vi.mock("./lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("./lib/testing")).api }));
vi.mock("./components/Reader.svelte", () => ({ default: () => {} }));
vi.mock("./components/Dock.svelte", () => ({ default: () => {} }));
vi.mock("./components/WindowControls.svelte", () => ({ default: () => {} }));
vi.mock("./components/Wizard.svelte", () => ({ default: () => {} }));
vi.mock("./components/Preferences.svelte", () => ({ default: () => {} }));
vi.mock("./components/Tasks.svelte", () => ({ default: () => {} }));

import { flushSync, mount, tick, unmount, type Component } from "svelte";
import CalendarDays from "@lucide/svelte/icons/calendar-days";
import App from "./App.svelte";
import ThrowsInEffect from "./App.page.fixture.svelte";
import { app } from "./lib/store.svelte";
import { layout } from "./lib/layout.svelte";
import { i18n } from "./lib/i18n.svelte";
import { shortcuts } from "./lib/shortcuts.svelte";
import { meetingAnswers } from "./lib/meetingAnswers.svelte";
import { api, flush, opened, row, settings } from "./lib/testing";
import { registry } from "./plugin-host/registry.svelte";
import type { Page } from "./plugin-api";
import type { KeySettings, Notice } from "./lib/types";

(globalThis as { CSS?: unknown }).CSS ??= { escape: (s: string) => s };
vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });

const week: Page = { id: "cal.week", title: () => "Неделя", icon: CalendarDays, component: CalendarDays, props: { class: "week" } };
const broken = (() => {
  throw new Error("boom");
}) as unknown as Component;

let view: ReturnType<typeof mount> | null = null;

beforeEach(async () => {
  i18n.lang = "ru";
  shortcuts.use(() => ({ custom: {}, dismissed: [] }) as KeySettings);
  app.settingsCtl.settings = settings();
  app.reader.opened = null;
  app.selection.selected = new Set();
  api.settings.mockResolvedValue(settings());
  api.language.mockResolvedValue("ru");
  api.accounts.mockResolvedValue([]);
  api.folders.mockResolvedValue([]);
  api.outbox.mockResolvedValue([]);
  api.messages.mockResolvedValue([]);
  api.tasks.mockResolvedValue([]);
  api.extensions.mockResolvedValue([]);
  api.hints.mockResolvedValue([]);
  api.people.mockResolvedValue([]);
  const target = document.createElement("div");
  document.body.append(target);
  const init = vi.spyOn(app, "init");
  try {
    view = mount(App, { target });
    flushSync();
    await init.mock.results[0].value;
  } finally {
    init.mockRestore();
  }
  app.ui.wizard = null;
  // The shell measures the window on its first paint (1024 px in jsdom): the full sidebar needs a wide one.
  layout.width = 1280;
  flushSync();
});

afterEach(() => {
  meetingAnswers.close();
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
  registry.removeOwner("cal");
});

async function show(page: Page) {
  registry.add("pages", "cal", page);
  await app.selection.setView({ kind: "page", id: page.id });
  await flush();
  flushSync();
}

describe("a plugin page in the main window", () => {
  it("draws its component with its props in place of the list and the letter", async () => {
    await show(week);
    expect(document.querySelector("section.wide svg.week")).not.toBeNull();
    expect(document.querySelector(".pane")).toBeNull();
    expect(document.querySelector(".unibar-search")).toBeNull();
  });

  it("takes the whole width beside the sidebar in a narrow window, as «Контакты» does", async () => {
    layout.width = 640;
    await show(week);
    expect(document.querySelector("section.wide svg.week")).not.toBeNull();
    expect(document.querySelector<HTMLElement>(".layout")!.style.gridTemplateColumns).toBe(`${layout.sideWidth}px 1fr`);
  });

  it("that fails shows one quiet line, names its plugin in the console, and the sidebar goes on", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await show({ ...week, component: broken });
    expect(document.querySelector("section.wide")!.textContent!.trim()).toBe("Страница «Неделя» не открылась");
    expect(document.querySelector("section.wide [role=status]")).not.toBeNull();
    expect(logged).toHaveBeenCalledWith("plugin cal: page cal.week failed:", expect.any(Error));
    const unread = [...document.querySelectorAll<HTMLButtonElement>("nav.side button.item")].find((b) => b.textContent!.trim() === "Непрочитанные")!;
    unread.click();
    await flush();
    flushSync();
    expect(app.list.view).toEqual({ kind: "unified", role: "inbox", unread: true });
    expect(document.querySelector("section.wide")).toBeNull();
    expect(document.querySelector(".pane")).not.toBeNull();
    logged.mockRestore();
  });
});

describe("a plugin page that fails late, and the next one", () => {
  it("that throws in its effect after it rendered shows the same line", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await show({ ...week, component: ThrowsInEffect });
    await tick();
    expect(document.querySelector("section.wide .drawn")).toBeNull();
    expect(document.querySelector("section.wide [role=status]")!.textContent!.trim()).toBe("Страница «Неделя» не открылась");
    expect(logged).toHaveBeenCalledWith("plugin cal: page cal.week failed:", expect.any(Error));
    logged.mockRestore();
  });

  it("is drawn after a broken page: the boundary starts anew", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    await show({ ...week, id: "cal.broken", component: broken });
    expect(document.querySelector("section.wide [role=status]")).not.toBeNull();
    await show(week);
    expect(document.querySelector("section.wide svg.week")).not.toBeNull();
    expect(document.querySelector("section.wide [role=status]")).toBeNull();
    logged.mockRestore();
  });

  it("takes the focus when opened from the sidebar: the row it was on is gone", async () => {
    registry.add("pages", "cal", week);
    flushSync();
    const entry = [...document.querySelectorAll<HTMLButtonElement>("nav.side button.item")].find((b) => b.textContent!.trim() === "Неделя")!;
    entry.click();
    await flush();
    flushSync();
    await tick();
    expect(app.list.view).toEqual({ kind: "page", id: "cal.week" });
    expect(document.activeElement).toBe(document.querySelector("section.wide"));
  });
});

describe("the main window without a plugin page open", () => {
  it("shows the list and the letter, and the pages' entries follow «Контакты»", () => {
    registry.add("pages", "cal", week);
    flushSync();
    expect(document.querySelector("section.wide")).toBeNull();
    expect(document.querySelectorAll(".pane")).toHaveLength(2);
    const smart = [...document.querySelectorAll<HTMLButtonElement>("nav.side button.item")].map((b) => b.textContent!.trim());
    const pages = registry.items("pages").map((p) => p.title());
    const after = smart.slice(smart.indexOf("Контакты") + 1);
    expect(after).toContain("Неделя");
    expect(after.every((name) => pages.includes(name))).toBe(true);
  });
});

describe("the key of the answer to an invitation", () => {
  // The reader keeps a letter that is chosen and open: the letter of an invitation it can answer.
  function holdInvitation() {
    const msg = opened(row(7));
    msg.view.calendar = { answerable: true } as Notice;
    app.reader.opened = msg;
    app.reader.opening = false;
    app.reader.openingRow = null;
    app.reader.openError = null;
    app.selection.selected = new Set([msg.row.id]);
  }
  const pressY = (el: Element) => el.dispatchEvent(new KeyboardEvent("keydown", { key: "y", code: "KeyY", bubbles: true, cancelable: true }));

  it("opens the menu for the letter the pane shows", () => {
    holdInvitation();
    pressY(document.body);
    expect(meetingAnswers.menu?.row.message_id).toBe("<7@example.com>");
  });

  it("opens nothing on a plugin page: the letter the reader holds is not on screen", async () => {
    await show(week);
    holdInvitation();
    pressY(document.querySelector("section.wide")!);
    expect(meetingAnswers.menu).toBeNull();
  });
});
