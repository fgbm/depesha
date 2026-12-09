import { describe, expect, it } from "vitest";
import type { Page, PluginContext, PluginManifest } from "@depesha/plugin-api";
import plugin from "./index";
import CalendarPage from "./CalendarPage.svelte";

describe("the calendar plugin", () => {
  it("is on from the start: it keeps an Exchange user from a missed meeting", () => {
    const manifest: PluginManifest = plugin.manifest;
    expect(manifest.id).toBe("calendar");
    expect(manifest.defaultOff).toBeUndefined();
  });

  it("adds one page, «calendar», with the page component and the context", () => {
    const pages: Page[] = [];
    const ctx = { t: (text: { ru: string }) => text.ru, ui: { page: (p: Page) => pages.push(p) } } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(pages).toHaveLength(1);
    expect(pages[0]).toMatchObject({ id: "calendar", component: CalendarPage, props: { ctx } });
    expect(pages[0].title()).toBe("Календарь");
  });

  it("is there only while a mailbox is on Exchange: without one it would stay empty", () => {
    const pages: Page[] = [];
    let boxes = [{ id: "a", exchange: false }];
    const ctx = { t: (text: { ru: string }) => text.ru, ui: { page: (p: Page) => pages.push(p) }, mail: { accounts: () => boxes } } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(pages[0].shown?.()).toBe(false);
    boxes = [...boxes, { id: "b", exchange: true }];
    expect(pages[0].shown?.()).toBe(true);
  });
});
