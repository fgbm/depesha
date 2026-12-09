// @vitest-environment jsdom
// A plugin page has an entry of its own right after «Контакты», in the full sidebar and in the strip.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));
vi.mock("../../lib/theme", () => ({ applyTheme: () => {} }));

import { flushSync, mount, unmount } from "svelte";
import CalendarDays from "@lucide/svelte/icons/calendar-days";
import SmartSections from "./SmartSections.svelte";
import { app } from "../../lib/store.svelte";
import { i18n } from "../../lib/i18n.svelte";
import { api, flush } from "../../lib/testing";
import { registry } from "../../plugin-host/registry.svelte";
import type { Page } from "../../plugin-api";

const week: Page = { id: "cal.week", title: () => "Календарь", icon: CalendarDays, component: {} as never };
const board: Page = { ...week, id: "board.all", title: () => "Доска" };

let view: ReturnType<typeof mount> | null = null;

function draw(variant: "full" | "strip"): HTMLButtonElement[] {
  const target = document.createElement("div");
  document.body.append(target);
  view = mount(SmartSections, { target, props: { variant } });
  flushSync();
  return [...target.querySelectorAll("button")];
}

const named = (b: HTMLButtonElement) => b.getAttribute("aria-label") ?? b.textContent!.trim();

beforeEach(async () => {
  i18n.lang = "ru";
  api.messages.mockResolvedValue([]);
  await app.selection.setView({ kind: "unified", role: "inbox" });
});

afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
  registry.removeOwner("cal");
  registry.removeOwner("board");
});

describe("the entry of a plugin page", () => {
  it("follows «Контакты» in the full sidebar, in the order of registration, and opens on a click", async () => {
    registry.add("pages", "cal", week);
    registry.add("pages", "board", board);
    const buttons = draw("full");
    expect(buttons.slice(-3).map(named)).toEqual(["Контакты", "Календарь", "Доска"]);
    buttons.at(-2)!.click();
    await flush();
    flushSync();
    expect(app.list.view).toEqual({ kind: "page", id: "cal.week" });
    expect(buttons.at(-2)!.classList.contains("active")).toBe(true);
    expect(buttons.at(-3)!.classList.contains("active")).toBe(false);
  });

  it("is a tile after «Контакты» in the strip, named for the reader of the screen, current while its page is shown", async () => {
    registry.add("pages", "cal", week);
    await app.selection.setView({ kind: "page", id: "cal.week" });
    const buttons = draw("strip");
    expect(buttons.slice(-2).map(named)).toEqual(["Контакты", "Календарь"]);
    expect(buttons.at(-1)!.title).toBe("Календарь");
    expect(buttons.at(-1)!.classList.contains("active")).toBe(true);
  });

  it("is not there while the page's `shown` does not hold, in the full sidebar and in the strip", () => {
    registry.add("pages", "cal", { ...week, shown: () => false });
    expect(draw("full").at(-1)!.textContent!.trim()).toBe("Контакты");
    unmount(view!);
    expect(named(draw("strip").at(-1)!)).toBe("Контакты");
  });

  it("is not there without a page: «Контакты» stays the last entry", () => {
    expect(draw("full").at(-1)!.textContent!.trim()).toBe("Контакты");
    unmount(view!);
    expect(named(draw("strip").at(-1)!)).toBe("Контакты");
  });
});
