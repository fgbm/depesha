// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import SearchChips, { MENU_CHIPS } from "./SearchChips.svelte";
import MessageList from "../MessageList.svelte";
import { app } from "../../lib/store.svelte";
import { i18n } from "../../lib/i18n.svelte";
import { settings } from "../../lib/testing";
import { book, click, frame, key, type } from "./testkit";

// jsdom has no layout: `bind:clientHeight` listens through a ResizeObserver.
(globalThis as { ResizeObserver?: unknown }).ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let view: ReturnType<typeof mount> | null = null;
const onchange = vi.fn();

function draw(place: "menu" | "bar", text: string, extra: { active?: number; optionId?: (i: number) => string } = {}) {
  const chips = mount(SearchChips, { target: document.body, props: { text, place, onchange, ...extra } });
  view = chips;
  flushSync();
  return chips;
}
const main = () => [...document.querySelectorAll<HTMLButtonElement>("button[data-chip]")];
const said = () => main().map((b) => b.textContent!.replace(/[▾×]/g, "").replace(/\s+/g, " ").trim());
const chip = (name: string) => main()[said().indexOf(name)];
const removers = () => [...document.querySelectorAll<HTMLButtonElement>("button.drop")];
const items = () => [...document.querySelectorAll<HTMLButtonElement>(".pop button.mi")];
const item = (name: string) => items().find((b) => b.textContent!.trim() === name)!;

beforeEach(() => {
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  book();
  onchange.mockClear();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
  app.list.view = { kind: "unified", role: "inbox" };
  vi.restoreAllMocks();
});

describe("the conditions in the search menu", () => {
  it("always stand in the same seven buttons", () => {
    draw("menu", "");
    expect(said()).toEqual(["От кого", "Кому", "Когда", "С вложением", "Непрочитанные", "Папка", "Ещё"]);
    expect(main()).toHaveLength(MENU_CHIPS);
  });

  it("show the value of a condition that is set", () => {
    draw("menu", "от:irina@example.com договор");
    expect(said()[0]).toBe("От: Ирина Петрова");
    expect(chip("От: Ирина Петрова").title).toBe("От: Ирина Петрова");
    expect(main()).toHaveLength(MENU_CHIPS);
  });

  it("set a flag and take it off", () => {
    draw("menu", "договор");
    click(chip("С вложением"));
    expect(onchange).toHaveBeenLastCalledWith("есть:вложение договор");
    unmount(view!);
    draw("menu", "есть:вложение договор");
    expect(chip("С вложением").getAttribute("aria-pressed")).toBe("true");
    click(chip("С вложением"));
    expect(onchange).toHaveBeenLastCalledWith("договор");
  });

  it("keep the focus in the box on a press of the mouse", () => {
    draw("menu", "от:irina@example.com");
    for (const b of [...main(), ...removers()]) {
      const press = new MouseEvent("pointerdown", { bubbles: true, cancelable: true });
      b.dispatchEvent(press);
      expect(press.defaultPrevented).toBe(true);
    }
  });

  it("name the lit button and press it for the box", async () => {
    const chips = draw("menu", "договор", { active: 3, optionId: (i) => `o${i}` }) as unknown as { press(i: number): void };
    expect(main()[3].id).toBe("o3");
    expect(main()[3].closest(".lit")).not.toBeNull();
    chips.press(3);
    expect(onchange).toHaveBeenLastCalledWith("есть:вложение договор");
    chips.press(0);
    flushSync();
    await frame();
    expect(document.activeElement?.getAttribute("aria-label")).toBe("От");
  });

});

describe("choosing from the buttons of the menu", () => {
  it("take a contact from the keyboard, the words kept", async () => {
    draw("menu", "это:непрочитанное договор поставка");
    click(chip("От кого"));
    await frame();
    type(document.querySelector<HTMLInputElement>(".pop input")!, "ири");
    key("Enter");
    expect(onchange).toHaveBeenCalledWith("это:непрочитанное от:irina@example.com договор поставка");
    expect(document.querySelector(".pop")).toBeNull();
  });

  it("close only the choice by Escape", async () => {
    const under = vi.fn();
    window.addEventListener("keydown", under);
    draw("menu", "договор");
    click(chip("Когда"));
    await frame();
    key("Escape");
    expect(document.querySelector(".pop")).toBeNull();
    expect(main()).toHaveLength(MENU_CHIPS);
    expect(under).not.toHaveBeenCalled();
    window.removeEventListener("keydown", under);
  });

  it("offer the rest under «Ещё», a size in the same popover", async () => {
    draw("menu", "договор");
    click(chip("Ещё"));
    expect(items().map((b) => b.textContent!.trim())).toEqual(["Тема", "С флагом", "Важное", "Размер", "Ящик", "Метка"]);
    const pop = document.querySelector(".pop");
    click(item("Размер"));
    expect(document.querySelector(".pop")).toBe(pop);
    await frame();
    key("Enter");
    expect(onchange).toHaveBeenCalledWith("больше:25М договор");
  });

  it("set a flag of «Ещё» at once", () => {
    draw("menu", "договор");
    click(chip("Ещё"));
    click(item("Важное"));
    expect(onchange).toHaveBeenCalledWith("это:важное договор");
    expect(document.querySelector(".pop")).toBeNull();
  });
});

describe("the conditions over the results", () => {
  it("put the set ones first, in the order of the query", () => {
    draw("bar", "есть:вложение от:irina@example.com договор");
    expect(said()).toEqual(["С вложением", "От: Ирина Петрова", "Когда", "Везде", "Ещё"]);
  });

  it("offer four conditions for words alone", () => {
    draw("bar", "договор");
    expect(said()).toEqual(["От кого", "Когда", "С вложением", "Везде", "Ещё"]);
  });

  it("take off one condition of two", () => {
    draw("bar", "после:2025-01-01 до:2025-02-01 договор");
    expect(removers()).toHaveLength(2);
    expect(removers()[0].getAttribute("aria-label")).toContain("с 1 янв 2025");
    click(removers()[0]);
    expect(onchange).toHaveBeenCalledWith("до:2025-02-01 договор");
  });

  it("replace only the condition of the button, in its place", async () => {
    draw("bar", "после:2025-01-01 до:2025-02-01 договор");
    click(main()[1]);
    await frame();
    key("Enter");
    expect(onchange).toHaveBeenCalledWith("после:2025-01-01 новее:7д договор");
  });

  it("offer «Когда» under «Ещё» to a date with one bound, and add the other", async () => {
    draw("bar", "после:2025-01-01 договор");
    click(chip("Ещё"));
    click(item("Когда"));
    await frame();
    type(document.querySelector<HTMLInputElement>(".pop input")!, "01.03.2025");
    key("ArrowDown");
    key("Enter");
    expect(onchange).toHaveBeenCalledWith("после:2025-01-01 до:01.03.2025 договор");
  });

  it("offer no second date to a year or two bounds", () => {
    for (const text of ["год:2025", "после:2025-01-01 до:2025-02-01"]) {
      draw("bar", text);
      click(chip("Ещё"));
      expect(item("Когда")).toBeUndefined();
      unmount(view!);
      view = null;
      document.body.innerHTML = "";
    }
  });

  it("leave out of «Ещё» what is shown", () => {
    draw("bar", "тема:счёт");
    click(chip("Ещё"));
    expect(items().map((b) => b.textContent!.trim())).toEqual(["Кому", "Непрочитанные", "С флагом", "Важное", "Размер", "Ящик", "Метка"]);
  });
});

describe("the bar of the list", () => {
  function list(text: string) {
    app.list.view = { kind: "search", text };
    app.list.messages = [];
    view = mount(MessageList, { target: document.body, props: { searchInput: null } });
    flushSync();
  }
  const bar = () => document.querySelector("[data-place='bar']");

  it("stands over a search only", () => {
    list("");
    expect(bar()).toBeNull();
    app.list.view = { kind: "search", text: "договор" };
    flushSync();
    expect(bar()).not.toBeNull();
  });

  it("searches by the new query", () => {
    const set = vi.spyOn(app.selection, "setView").mockResolvedValue();
    list("договор");
    click(chip("С вложением"));
    expect(set).toHaveBeenCalledWith({ kind: "search", text: "есть:вложение договор" });
  });

  it("leaves the search with the last condition", () => {
    const leave = vi.spyOn(app.selection, "leaveSearch").mockResolvedValue();
    list("есть:вложение");
    click(chip("С вложением"));
    expect(leave).toHaveBeenCalledOnce();
  });
});
