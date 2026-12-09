// @vitest-environment jsdom
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";

const TZ = process.env.TZ;
process.env.TZ = "Europe/Moscow";
afterAll(() => {
  if (TZ === undefined) delete process.env.TZ;
  else process.env.TZ = TZ;
});

import { flushSync, mount, tick, unmount } from "svelte";
import type { MeetingAt, PluginContext } from "@depesha/plugin-api";
import OverlapNote from "./OverlapNote.svelte";
import type { Event, Span } from "./events";

const wall = (hour: number, minute = 0) => ({ year: 2026, month: 12, day: 9, hour, minute, all_day: false, zone: "UTC", offset: 0 });

const event = (title: string, from: number, to: number): Event => ({
  account_id: "a", id: title, change_key: null, uid: null, title, start: wall(Math.floor(from), (from % 1) * 60), end: wall(Math.floor(to), (to % 1) * 60),
  all_day: false, location: null, organizer: null, mine: "accepted", cancelled: false,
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

async function draw(span: Span, props: { at: MeetingAt }) {
  const backend = vi.fn(async () => span);
  const ctx = {
    lang: () => "ru",
    t: (text: { ru: string }) => text.ru,
    plural: (n: number, forms: { ru: { other: string } }) => forms.ru.other.replace("{n}", String(n)),
    backend,
  } as unknown as PluginContext;
  target = document.createElement("div");
  document.body.append(target);
  shown = mount(OverlapNote, { target, props: { ctx, ...props } });
  await tick();
  flushSync();
  return { backend };
}

describe("the line about another meeting at that time", () => {
  it("names it in bold with its time, after asking the calendar for the card's hour", async () => {
    const { backend } = await draw({ events: [event("Отчёт по складу", 11.5, 12.5)], failed: [] }, { at: at(12) });
    expect(backend).toHaveBeenCalledWith("calendar_events", { from: at(12).start, to: at(12).end });
    expect(target.textContent?.replace(/\s+/g, " ").trim()).toBe("В это время: Отчёт по складу, 14:30–15:30");
    expect(target.querySelector("b")?.textContent).toBe("Отчёт по складу");
  });

  it("draws nothing when nothing else is on", async () => {
    await draw({ events: [event("Раньше", 10, 12)], failed: [{ account_id: "b", error: { kind: "network", message: "нет связи" } }] }, { at: at(12) });
    expect(target.innerHTML.replace(/<!---->/g, "").trim()).toBe("");
  });
});
