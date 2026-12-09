// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import RemindSettings from "./RemindSettings.svelte";

const rules = new Intl.PluralRules("ru");
let shown: ReturnType<typeof mount> | undefined;

function open(own: Record<string, unknown> = {}) {
  const set = vi.fn();
  const ctx = {
    t: (text: { ru: string }) => text.ru,
    plural: (n: number, forms: { ru: Record<string, string> }) => (forms.ru[rules.select(n)] ?? forms.ru.other).replace("{n}", String(n)),
    settings: { get: (key: string, fallback: unknown) => (key in own ? own[key] : fallback), set },
  } as unknown as PluginContext;
  shown = mount(RemindSettings, { target: document.body, props: { ctx } });
  flushSync();
  return set;
}

const box = () => document.querySelector<HTMLInputElement>("input[type=checkbox]")!;
const list = () => document.querySelector<HTMLButtonElement>("button[aria-haspopup=listbox]")!;

afterEach(() => {
  if (shown) unmount(shown);
  shown = undefined;
  document.body.innerHTML = "";
});

describe("the settings of the meeting reminders", () => {
  it("remind 10 minutes before when nothing is saved", () => {
    open();
    expect(box().checked).toBe(true);
    expect(box().closest("label")?.textContent?.trim()).toBe("Напоминать о встречах");
    expect(list().textContent?.trim()).toBe("10 минут");
    expect(list().getAttribute("aria-label")).toBe("За сколько минут");
    expect(list().disabled).toBe(false);
  });

  it("write «remind» when the switch is turned", () => {
    const set = open();
    box().click();
    flushSync();
    expect(set).toHaveBeenCalledWith("remind", false);
  });

  it("write «lead» chosen from the list of 5, 10, 15 and 30 minutes", () => {
    const set = open({ lead: 5 });
    expect(list().textContent?.trim()).toBe("5 минут");
    list().click();
    flushSync();
    const options = [...document.querySelectorAll<HTMLButtonElement>("[role=option]")];
    expect(options.map((o) => o.textContent?.trim())).toEqual(["5 минут", "10 минут", "15 минут", "30 минут"]);
    options[2].click();
    flushSync();
    expect(set).toHaveBeenCalledWith("lead", 15);
  });

  it("offer no lead while reminders are off", () => {
    open({ remind: false });
    expect(box().checked).toBe(false);
    expect(list().disabled).toBe(true);
  });
});
