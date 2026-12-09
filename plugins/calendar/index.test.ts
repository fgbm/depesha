import { describe, expect, it } from "vitest";
import type { Meeting, MeetingAt, Page, PluginContext, PluginManifest, Rendered } from "@depesha/plugin-api";
import plugin from "./index";
import CalendarPage from "./CalendarPage.svelte";
import OverlapShell from "./OverlapShell.svelte";
import RemindShell from "./RemindShell.svelte";

type Note = (at: MeetingAt) => Rendered | null;
type Section = { title: () => string; component: unknown; props: unknown };

// What `activate` asks of the context besides what a test looks at.
const quiet = { settingsSection: () => {} };

describe("the calendar plugin", () => {
  it("is on from the start: it keeps an Exchange user from a missed meeting", () => {
    const manifest: PluginManifest = plugin.manifest;
    expect(manifest.id).toBe("calendar");
    expect(manifest.defaultOff).toBeUndefined();
  });

  it("adds one page, «calendar», with the page component and the context", () => {
    const pages: Page[] = [];
    const ctx = { t: (text: { ru: string }) => text.ru, ui: { ...quiet, page: (p: Page) => pages.push(p), meetingNote: () => {} }, onBackend: () => {} } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(pages).toHaveLength(1);
    expect(pages[0]).toMatchObject({ id: "calendar", component: CalendarPage, props: { ctx } });
    expect(pages[0].title()).toBe("Календарь");
  });

  it("is there only while a mailbox is on Exchange: without one it would stay empty", () => {
    const pages: Page[] = [];
    let boxes = [{ id: "a", exchange: false }];
    const ctx = { t: (text: { ru: string }) => text.ru, ui: { ...quiet, page: (p: Page) => pages.push(p), meetingNote: () => {} }, onBackend: () => {}, mail: { accounts: () => boxes } } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(pages[0].shown?.()).toBe(false);
    boxes = [...boxes, { id: "b", exchange: true }];
    expect(pages[0].shown?.()).toBe(true);
  });

  it("adds a line to the card of a timed meeting still to come while a mailbox is on Exchange", () => {
    const notes: Note[] = [];
    let boxes = [{ id: "a", exchange: false }];
    const ctx = { t: (text: { ru: string }) => text.ru, ui: { ...quiet, page: () => {}, meetingNote: (n: Note) => notes.push(n) }, onBackend: () => {}, mail: { accounts: () => boxes } } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(notes).toHaveLength(1);
    const now = Math.floor(Date.now() / 1000);
    const at = (over: Partial<Meeting> = {}, start = now + 3600, end = now + 7200) => ({ meeting: { all_day: false, ...over } as Meeting, start, end, account_id: "a" });
    expect(notes[0](at())).toBeNull();
    boxes = [{ id: "b", exchange: true }];
    expect(notes[0](at())).toEqual({ component: OverlapShell, props: { ctx, at: at() } });
    // A whole day clashes with no hour of it: the whole-day meetings of the calendar are left out too.
    expect(notes[0](at({ all_day: true }))).toBeNull();
    // A meeting that is over: Exchange is not asked about it.
    expect(notes[0](at({}, now - 7200, now - 60))).toBeNull();
    expect(notes[0](at({}, now - 3600, now + 60))).not.toBeNull();
  });

  it("adds a group of the meeting reminders to the settings and shows the reminders the backend sends", () => {
    const sections: Section[] = [];
    const events: string[] = [];
    const ctx = {
      t: (text: { ru: string }) => text.ru,
      ui: { page: () => {}, meetingNote: () => {}, settingsSection: (s: Section) => sections.push(s) },
      onBackend: (event: string) => events.push(event),
    } as unknown as PluginContext;
    plugin.activate(ctx);
    expect(sections).toHaveLength(1);
    expect(sections[0]).toMatchObject({ component: RemindShell, props: { ctx } });
    expect(sections[0].title()).toBe("Напоминания о встречах");
    expect(events).toEqual(["calendar-reminder"]);
  });
});
