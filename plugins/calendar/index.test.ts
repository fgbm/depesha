// @vitest-environment jsdom
// The plugin follows the calendars in an effect: only the browser build of Svelte runs it.
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync } from "svelte";
import type { KeyBinding, Meeting, MeetingAt, MeetingCardAt, Notice, Page, PluginContext, PluginManifest, Rendered } from "@depesha/plugin-api";
import plugin from "./index";
import CalendarPage from "./CalendarPage.svelte";
import CalendarsShell from "./CalendarsShell.svelte";
import OverlapShell from "./OverlapShell.svelte";
import RemindShell from "./RemindShell.svelte";
import type { Status } from "./events";

type Note = (at: MeetingAt) => Rendered | null;
type Section = { title: () => string; component: unknown; props: unknown };

let stop: (() => void) | void;
afterEach(() => {
  stop?.();
  stop = undefined;
});

const settled = async () => {
  flushSync();
  await new Promise((done) => setTimeout(done, 0));
};

// What `activate` asks of the context besides what a test looks at. The backend tells the calendars
// of the mailboxes as `statuses` holds them, and `changed` is its word that they changed.
function fakeContext(ui: Record<string, unknown>, first: Status[] = []) {
  let statuses = first;
  const heard = new Map<string, (payload: unknown) => void>();
  const ctx = {
    t: (text: { ru: string }) => text.ru,
    ui: { page: () => {}, meetingNote: () => {}, meetingAction: () => {}, settingsSection: () => {}, keybinding: () => {}, ...ui },
    onBackend: (event: string, run: (payload: unknown) => void) => heard.set(event, run),
    backend: vi.fn(async () => statuses),
    fail: () => {},
    mail: { accounts: () => [{ id: "y" }] },
  } as unknown as PluginContext;
  const changed = async (next: Status[]) => {
    statuses = next;
    heard.get("calendar-changed")?.({});
    await settled();
  };
  return { ctx, heard, changed, backend: ctx.backend as ReturnType<typeof vi.fn> };
}

async function activate(ctx: PluginContext) {
  stop = plugin.activate(ctx);
  await settled();
}

const yandex = (state: Status["state"]): Status => ({ account_id: "y", kind: "yandex", state });

describe("the calendar plugin", () => {
  it("is on from the start: it keeps an Exchange user from a missed meeting", () => {
    const manifest: PluginManifest = plugin.manifest;
    expect(manifest.id).toBe("calendar");
    expect(manifest.defaultOff).toBeUndefined();
  });

  it("adds one page, «calendar», with the page component and the context", async () => {
    const pages: Page[] = [];
    const { ctx } = fakeContext({ page: (p: Page) => pages.push(p) });
    await activate(ctx);
    expect(pages).toHaveLength(1);
    expect(pages[0]).toMatchObject({ id: "calendar", component: CalendarPage, props: { ctx } });
    expect(pages[0].title()).toBe("Календарь");
  });

  it("adds a line to the card of a timed meeting still to come while a mailbox's calendar is connected", async () => {
    const notes: Note[] = [];
    const { ctx, changed } = fakeContext({ meetingNote: (n: Note) => notes.push(n) }, [yandex("needs_password")]);
    await activate(ctx);
    expect(notes).toHaveLength(1);
    const now = Math.floor(Date.now() / 1000);
    const at = (over: Partial<Meeting> = {}, start = now + 3600, end = now + 7200) => ({ meeting: { all_day: false, ...over } as Meeting, start, end, account_id: "a" });
    expect(notes[0](at())).toBeNull();
    await changed([yandex("ready")]);
    expect(notes[0](at())).toEqual({ component: OverlapShell, props: { ctx, at: at() } });
    // A whole day clashes with no hour of it: the whole-day meetings of the calendar are left out too.
    expect(notes[0](at({ all_day: true }))).toBeNull();
    // A meeting that is over: the calendar is not asked about it.
    expect(notes[0](at({}, now - 7200, now - 60))).toBeNull();
    expect(notes[0](at({}, now - 3600, now + 60))).not.toBeNull();
  });

  it("adds the mailbox calendars first, for openSettings() lights the first group, then the meeting reminders, and shows the reminders the backend sends", async () => {
    const sections: Section[] = [];
    const { ctx, heard } = fakeContext({ settingsSection: (s: Section) => sections.push(s) });
    await activate(ctx);
    expect(sections).toHaveLength(2);
    expect(sections[0]).toMatchObject({ component: CalendarsShell, props: { ctx } });
    expect(sections[0].title()).toBe("Календари ящиков");
    expect(sections[1]).toMatchObject({ component: RemindShell, props: { ctx } });
    expect(sections[1].title()).toBe("Напоминания о встречах");
    expect([...heard.keys()]).toContain("calendar-reminder");
  });
});

describe("the button of a cancelled meeting's card", () => {
  it("is added once, and asks nothing while no mailbox can remove a meeting", async () => {
    const actions: ((card: MeetingCardAt) => Rendered | null)[] = [];
    const { ctx, backend } = fakeContext({ meetingAction: (a: (card: MeetingCardAt) => Rendered | null) => actions.push(a) }, [yandex("needs_password")]);
    await activate(ctx);
    expect(actions).toHaveLength(1);
    const notice = { cancelled: true, events: [{ uid: "u", cancelled: true } as Meeting] } as Notice;
    expect(actions[0]({ notice, row: { account_id: "y", message_id: "" } })).toBeNull();
    await settled();
    expect(backend.mock.calls.map(([command]) => command)).not.toContain("calendar_events");
  });
});

describe("the key of the toggle «Рабочие часы»", () => {
  it("is Ctrl+0, on the «Keys» page from the start under a name that says the action, and acts only while the page is shown", async () => {
    const keys: KeyBinding[] = [];
    const { ctx } = fakeContext({ keybinding: (b: KeyBinding) => keys.push(b) });
    await activate(ctx);
    expect(keys[0]).toMatchObject({ id: "calendar.work-hours", key: "Mod+0" });
    expect(keys[0].title()).toBe("Рабочие часы вкл./выкл.");
    expect(keys[0].when?.()).toBe(false);
  });
});

describe("the key of the menu «Календари»", () => {
  it("is v, on the «Keys» page from the start under a name that says the action, and acts only while the page is shown", async () => {
    const keys: KeyBinding[] = [];
    const { ctx } = fakeContext({ keybinding: (b: KeyBinding) => keys.push(b) });
    await activate(ctx);
    expect(keys.map((k) => k.id)).toEqual(["calendar.work-hours", "calendar.calendars"]);
    expect(keys[1]).toMatchObject({ key: "v" });
    expect(keys[1].title()).toBe("Показать календари");
    expect(keys[1].when?.()).toBe(false);
  });
});

describe("the entry of the calendar page", () => {
  it("is there while a mailbox can have a calendar, a Yandex one waiting for its password or refused too", async () => {
    const pages: Page[] = [];
    const { ctx, changed } = fakeContext({ page: (p: Page) => pages.push(p) }, [yandex("needs_password")]);
    await activate(ctx);
    expect(pages[0].shown?.()).toBe(true);
    await changed([yandex("refused")]);
    expect(pages[0].shown?.()).toBe(true);
    await changed([yandex("ready")]);
    expect(pages[0].shown?.()).toBe(true);
  });

  it("is there while only a Google mailbox waits for the consent, and not while no mailbox can have a calendar", async () => {
    const pages: Page[] = [];
    const google = (state: Status["state"]): Status => ({ account_id: "y", kind: "google", state });
    const { ctx, changed } = fakeContext({ page: (p: Page) => pages.push(p) });
    await activate(ctx);
    expect(pages[0].shown?.()).toBe(false);
    await changed([google("needs_access")]);
    expect(pages[0].shown?.()).toBe(true);
    await changed([]);
    expect(pages[0].shown?.()).toBe(false);
  });
});
