// @vitest-environment jsdom
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

import { flushSync, mount, tick, unmount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { MeetingAt, PluginContext } from "@depesha/plugin-api";
import OverlapNote from "./OverlapNote.svelte";
import type { Event, Span } from "./events";

const wall = (hour: number, minute = 0) => ({ year: 2026, month: 12, day: 9, hour, minute, all_day: false, zone: "UTC", offset: 0 });

const event = (title: string, from: number, to: number): Event => ({
  account_id: "a", id: title, change_key: null, uid: null, title, start: wall(Math.floor(from), (from % 1) * 60), end: wall(Math.floor(to), (to % 1) * 60),
  all_day: false, location: null, organizer: null, mine: "accepted", cancelled: false, calendar: null, link: null, description: null,
});

const at = (startHour: number): MeetingAt => ({
  meeting: {
    uid: "u1", sequence: 0, title: "Планёрка", cancelled: false, start: wall(startHour), end: wall(startHour + 1), all_day: false,
    location: null, link: null, organizer: null, attendees: [], repeat: null, description: null,
  },
  start: Date.UTC(2026, 11, 9, startHour) / 1000,
  end: Date.UTC(2026, 11, 9, startHour + 1) / 1000,
  account_id: "a",
});

let shown: ReturnType<typeof mount> | undefined;
let target: HTMLElement;
afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  target?.remove();
});

const line = () => target.textContent?.replace(/\s+/g, " ").trim() ?? "";

// `card` stands for the card's prop: setting its `at` hands the note another time, as a redraw does.
async function draw(backend: (command: string, args: { from: number; to: number }) => Promise<Span>, first: MeetingAt) {
  const card = new SvelteMap([["at", first]]);
  const ctx = {
    lang: () => "ru",
    t: (text: { ru: string }) => text.ru,
    plural: (n: number, forms: { ru: { other: string } }) => forms.ru.other.replace("{n}", String(n)),
    backend,
  } as unknown as PluginContext;
  target = document.createElement("div");
  document.body.append(target);
  shown = mount(OverlapNote, {
    target,
    props: {
      ctx,
      get at() {
        return card.get("at")!;
      },
    },
  });
  await tick();
  flushSync();
  return card;
}

// Answers that wait for the test to give them, in the order they were asked.
function held() {
  const answers: ((span: Span) => void)[] = [];
  const backend = vi.fn((_command: string, _args: { from: number; to: number }) => new Promise<Span>((resolve) => answers.push(resolve)));
  const give = async (n: number, span: Span) => {
    answers[n](span);
    await tick();
    flushSync();
  };
  return { backend, give };
}

describe("the line about another meeting at that time", () => {
  it("names it in bold with its time, after asking the calendar for the card's hour", async () => {
    const backend = vi.fn(async () => ({ events: [event("Отчёт по складу", 11.5, 12.5)], failed: [], calendars: [] }));
    await draw(backend, at(12));
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: at(12).start, to: at(12).end });
    expect(line()).toBe("В это время: Отчёт по складу, 14:30–15:30");
    expect(target.querySelector("b")?.textContent).toBe("Отчёт по складу");
  });

  it("draws nothing when nothing else is on", async () => {
    await draw(async () => ({ events: [event("Раньше", 10, 12)], failed: [{ account_id: "b", calendar: null, href: null, error: { kind: "network", message: "нет связи" } }], calendars: [] }), at(12));
    expect(target.innerHTML.replace(/<!---->/g, "").trim()).toBe("");
  });

  it("drops the answer for the time the card had before", async () => {
    const { backend, give } = held();
    const card = await draw(backend, at(12));
    card.set("at", at(14));
    flushSync();
    expect(backend).toHaveBeenCalledTimes(2);
    expect(backend).toHaveBeenLastCalledWith("calendar_events", { from: at(14).start, to: at(14).end });
    await give(0, { events: [event("Старое", 11, 16)], failed: [], calendars: [] });
    expect(line()).toBe("");
    await give(1, { events: [event("Новое", 14.5, 15.5)], failed: [], calendars: [] });
    expect(line()).toBe("В это время: Новое, 17:30–18:30");
  });

  it("drops an answer that comes after the card is gone", async () => {
    const { backend, give } = held();
    await draw(backend, at(12));
    unmount(shown!);
    shown = undefined;
    await give(0, { events: [event("Отчёт по складу", 11.5, 12.5)], failed: [], calendars: [] });
    expect(target.innerHTML.replace(/<!---->/g, "").trim()).toBe("");
  });
});
