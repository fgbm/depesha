// @vitest-environment jsdom
// The search menu: typing changes nothing in the list until Enter, a row or a condition.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import SearchBox from "./SearchBox.svelte";
import { app } from "../lib/store.svelte";
import { arrivals } from "../lib/arrivals.svelte";
import { recentSearches } from "../lib/recentSearches.svelte";
import { i18n } from "../lib/i18n.svelte";
import { api, resetFakes, row, settings } from "../lib/testing";
import { book, click, frame, irina, key, type } from "./search/testkit";
import { blankPerson } from "../lib/people";
import { peopleBook } from "../lib/peopleBook.svelte";

let view: ReturnType<typeof mount> | null = null;
let input: HTMLInputElement;

beforeEach(async () => {
  resetFakes();
  vi.unstubAllGlobals();
  book();
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  recentSearches.list = [];
  api.search.mockResolvedValue([]);
  app.mailboxes.folders = [
    { account_id: "a", name: "INBOX", display_name: "INBOX", delimiter: "/", role: "inbox" },
    { account_id: "a", name: "Projects", display_name: "Проекты", delimiter: "/", role: null },
  ] as never;
  await app.selection.setView({ kind: "unified", role: "inbox" });
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
  arrivals.focus = null;
  app.selection.anchor = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function open() {
  const props = $state<{ input: HTMLInputElement | null }>({ input: null });
  view = mount(SearchBox, { target: document.body, props });
  flushSync();
  input = props.input!;
  input.focus();
  flushSync();
}
const press = (name: string) => key(name, input);
const rows = () => [...document.querySelectorAll<HTMLElement>(".suggest [role=option]")];
const said = () => rows().map((r) => r.textContent!.replace(/\s+/g, " ").trim());
const row_ = (part: string) => rows().find((r) => r.textContent!.includes(part))!;
const lit = () => {
  const id = input.getAttribute("aria-activedescendant");
  return id ? document.getElementById(id)!.textContent!.replace(/[▾]/g, "").replace(/\s+/g, " ").trim() : null;
};
const menu = () => document.querySelector<HTMLElement>(".suggest:not([hidden])");
const settle = async () => {
  for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0));
  flushSync();
};
const spy = () => vi.spyOn(app.selection, "setView");
const searched = (text: string) => ({ kind: "search", text });

describe("typing", () => {
  it("leaves the list alone", () => {
    const setView = spy();
    vi.useFakeTimers();
    open();
    type(input, "договор");
    type(input, "договор от:ann");
    vi.advanceTimersByTime(1000);
    expect(setView).not.toHaveBeenCalled();
  });

  it("is searched by Enter with the conditions that are set", async () => {
    await app.selection.setView(searched("есть:вложение договор") as never);
    const setView = spy();
    open();
    expect(input.value).toBe("договор");
    type(input, "счёт");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("есть:вложение счёт"));
  });

  it("repeats the same search by Enter, and does nothing with nothing", async () => {
    const setView = spy();
    open();
    press("Enter");
    expect(setView).not.toHaveBeenCalled();
    await app.selection.setView(searched("от:ann договор") as never);
    flushSync();
    setView.mockClear();
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("от:ann договор"));
  });

  it("empties the box of an operator pasted whole", () => {
    open();
    type(input, "от:ann ");
    expect(input.value).toBe("");
  });

  it("turns a finished operator into a condition on a space", () => {
    const setView = spy();
    open();
    type(input, "договор от:ann");
    expect(setView).not.toHaveBeenCalled();
    type(input, "договор от:ann ");
    expect(setView).toHaveBeenLastCalledWith(searched("от:ann договор"));
    expect(input.value).toBe("договор ");
    expect(menu()).toBeNull();
  });
});

describe("the values of an operator", () => {
  it("are contacts after «от:», and the choice is a condition", () => {
    const setView = spy();
    open();
    type(input, "договор от:");
    expect(said()[0]).toContain("Ирина Петрова");
    expect(said().join()).not.toContain("Найти");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("от:irina@example.com договор"));
    expect(input.value).toBe("договор ");
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(input);
  });

  it("are folders by the sidebar's name", () => {
    open();
    type(input, "в:");
    expect(said()[0]).toContain("Входящие");
    expect(rows()[0].title).toBe("INBOX");
  });

});

describe("the contacts of the menu", () => {
  it("include one who wrote after the book was read", async () => {
    api.people.mockResolvedValue([irina, { ...blankPerson("new@example.com"), name: "Новый" }]);
    open();
    type(input, "нов");
    await vi.waitFor(() => expect(said().join()).toContain("Новый"));
  });
});

describe("an operator being finished", () => {
  it("light the name typed, not a longer one above it", () => {
    peopleBook.list = [irina, { ...blankPerson("i@example.com"), name: "Ирина", uses: 1 }];
    const setView = spy();
    open();
    type(input, "от:ирина");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("от:i@example.com"));
  });

  it("are the flags after «это:» and the attachment after «есть:»", () => {
    const setView = spy();
    open();
    type(input, "есть:");
    expect(said()).toEqual(["С вложением"]);
    type(input, "это:");
    expect(said()).toEqual(["Непрочитанные", "С флагом", "Важное"]);
    press("ArrowDown");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("это:флаг"));
  });

  it("are a format to follow while there is nothing to offer", () => {
    const setView = spy();
    open();
    for (const [typed, hint] of [
      ["тема:", "Слово из темы"],
      ["после:", "Дата: 2025-03-01 или 01.03.2026"],
      ["до:2025-0", "Дата: 2025-03-01 или 01.03.2026"],
      ["старше:", "Срок: 7д, 2н, 1м, 1г"],
      ["новее:", "Срок: 7д, 2н, 1м, 1г"],
    ]) {
      type(input, typed);
      expect(menu()!.textContent!.trim()).toBe(hint);
      expect(lit()).toBeNull();
      press("Enter");
    }
    expect(setView).not.toHaveBeenCalled();
    type(input, "после:2025-03-01");
    expect(said()[0]).toContain("Найти");
  });

  it("lights the value typed whole, not the first of the list", () => {
    app.mailboxes.folders = [
      { account_id: "a", name: "Work", display_name: "Работа", delimiter: "/", role: null },
      { account_id: "a", name: "Work/Plans", display_name: "Планы", delimiter: "/", role: null },
    ] as never;
    const setView = spy();
    open();
    type(input, "в:Работа/*");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("в:Работа/*"));
  });

  it("are completed by Tab while the operator is typed", () => {
    open();
    type(input, "of");
    type(input, "от");
    expect(row_("От кого").querySelector("code")!.textContent).toBe("от:");
    press("Tab");
    expect(input.value).toBe("от:");
  });
});

describe("the rows of a typed query", () => {
  it("search everywhere first, then in the folder the search started from", async () => {
    await app.selection.setView({ kind: "folder", account_id: "a", folder: "Projects" });
    const setView = spy();
    open();
    type(input, "договор");
    expect(lit()).toContain("Найти «договор» везде");
    expect(said()[1]).toBe("Найти в папке «Проекты»");
    click(row_("в папке"));
    expect(setView).toHaveBeenLastCalledWith(searched("в:Проекты договор"));
    type(input, "акт");
    expect(app.selection.searchedFrom).toMatchObject({ folder: "Projects" });
    expect(said()[0]).toContain("Найти «акт»");
    expect(said()[0]).toContain("Проекты");
    expect(said()[0]).not.toContain("везде");
    expect(said().join()).not.toContain("Найти в папке");
  });

  it("offer the contacts whose letters may be meant", () => {
    const setView = spy();
    open();
    type(input, "ирина");
    click(row_("Письма от: Ирина Петрова"));
    expect(setView).toHaveBeenLastCalledWith(searched("от:irina@example.com"));
    expect(input.value).toBe("");
  });

});

describe("the letters of a typed query", () => {
  it("show the letters found after a pause and drop a late answer", async () => {
    vi.useFakeTimers();
    let late: (rows: never) => void = () => {};
    api.search.mockImplementationOnce(() => new Promise((r) => (late = r as never)));
    open();
    type(input, "дог");
    await vi.advanceTimersByTimeAsync(199);
    expect(api.search).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(api.search).toHaveBeenLastCalledWith("дог", []);
    api.search.mockResolvedValue([row(1, { subject: "Договор поставки" })]);
    type(input, "договор");
    await vi.advanceTimersByTimeAsync(200);
    flushSync();
    expect(said().join()).toContain("Договор поставки");
    late([row(2, { subject: "Дога" })] as never);
    await vi.advanceTimersByTimeAsync(0);
    flushSync();
    expect(said().join()).toContain("Договор поставки");
    expect(said().join()).not.toContain("Дога");
    type(input, "договоры");
    expect(said().join()).not.toContain("Договор поставки");
  });

  it("open a chosen letter in the search", async () => {
    api.search.mockResolvedValue([row(7, { subject: "Договор поставки" })]);
    const setView = spy();
    const select = vi.spyOn(app.selection, "select").mockResolvedValue();
    open();
    type(input, "договор");
    await new Promise((r) => setTimeout(r, 220));
    flushSync();
    click(row_("Договор поставки"));
    await settle();
    expect(setView).toHaveBeenLastCalledWith(searched("договор"));
    expect(select).toHaveBeenCalledWith(7);
    expect(recentSearches.list).toEqual(["договор"]);
  });
});

describe("the keyboard after a search", () => {
  it("goes to the first letter found, which is not opened", async () => {
    api.search.mockResolvedValue([row(3), row(4)]);
    const select = vi.spyOn(app.selection, "select");
    open();
    type(input, "letter");
    press("Enter");
    await settle();
    expect(arrivals.focus).toBe(3);
    expect([...app.selection.selected]).toEqual([3]);
    expect(select).not.toHaveBeenCalled();
    expect(api.open).not.toHaveBeenCalled();
    expect(menu()).toBeNull();
  });

  it("stays in the box when nothing is found", async () => {
    open();
    type(input, "letter");
    press("Enter");
    await settle();
    expect(arrivals.focus).toBeNull();
    expect(document.activeElement).toBe(input);
  });

  it("goes to the list by ↓ when the menu is closed", async () => {
    api.search.mockResolvedValue([row(3)]);
    await app.selection.setView(searched("letter") as never);
    open();
    press("Escape");
    expect(menu()).toBeNull();
    press("ArrowDown");
    expect(arrivals.focus).toBe(3);
  });

  it("opens the menu by ↓ outside a search", () => {
    open();
    press("Escape");
    press("ArrowDown");
    expect(menu()).not.toBeNull();
  });
});

describe("the letters of a contact", () => {
  it("take the keyboard to the list like any other search", async () => {
    api.search.mockResolvedValue([row(1), row(2)]);
    open();
    type(input, "ирина");
    click(row_("Письма от: Ирина Петрова"));
    await settle();
    expect(arrivals.focus).toBe(1);
  });
});

describe("leaving the search", () => {
  it("is Enter on an emptied box", async () => {
    await app.selection.setView(searched("letter") as never);
    const leave = vi.spyOn(app.selection, "leaveSearch");
    open();
    type(input, "");
    press("Enter");
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it("is Escape with the menu closed", async () => {
    await app.selection.setView(searched("letter") as never);
    const leave = vi.spyOn(app.selection, "leaveSearch");
    open();
    press("Escape");
    expect(leave).not.toHaveBeenCalled();
    expect(menu()).toBeNull();
    press("Escape");
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it("is the «×»", async () => {
    await app.selection.setView(searched("есть:вложение") as never);
    const leave = vi.spyOn(app.selection, "leaveSearch");
    open();
    click(document.querySelector(".clear")!);
    expect(leave).toHaveBeenCalledTimes(1);
  });
});

describe("the menu of an untouched box", () => {
  const long = "от:irina@example.com есть:вложение";

  it("says the recent searches in words", () => {
    recentSearches.list = [long];
    open();
    expect(said()).toEqual(["от: Ирина Петрова, с вложением"]);
    expect(rows()[0].title).toBe(long);
    expect(menu()!.textContent).toContain("Искать");
  });

  it("is walked by the arrows: the buttons, then the recent", () => {
    recentSearches.list = ["первый", "второй"];
    open();
    expect(lit()).toBeNull();
    press("ArrowDown");
    expect(lit()).toBe("От кого");
    press("ArrowRight");
    expect(lit()).toBe("Кому");
    press("ArrowLeft");
    press("ArrowLeft");
    expect(lit()).toBe("Ещё");
    press("ArrowDown");
    expect(lit()).toBe("первый");
    press("ArrowDown");
    expect(lit()).toBe("второй");
    press("ArrowUp");
    press("ArrowUp");
    expect(lit()).toBe("Ещё");
    press("ArrowUp");
    expect(lit()).toBeNull();
  });

  it("runs a recent search by Enter", () => {
    recentSearches.list = ["первый"];
    const setView = spy();
    open();
    press("ArrowDown");
    press("ArrowDown");
    press("Enter");
    expect(setView).toHaveBeenLastCalledWith(searched("первый"));
  });

});

describe("the buttons of an untouched box", () => {
  it("opens a button's choice by Enter and lives while the focus is there", async () => {
    const setView = spy();
    open();
    press("ArrowDown");
    press("Enter");
    await frame();
    await frame();
    const picker = document.querySelector<HTMLInputElement>(".pop input")!;
    expect(document.activeElement).toBe(picker);
    expect(menu()).not.toBeNull();
    key("Escape");
    await frame();
    await frame();
    expect(document.querySelector(".pop")).toBeNull();
    expect(document.activeElement).toBe(input);
    expect(menu()).not.toBeNull();
    press("Enter");
    await frame();
    key("Enter");
    await frame();
    await frame();
    expect(setView).toHaveBeenLastCalledWith(searched("от:irina@example.com"));
    expect(document.activeElement).toBe(input);
    expect(menu()).toBeNull();
  });

  it("takes a set condition off by Delete or Backspace on its button", async () => {
    const setView = spy();
    for (const name of ["Delete", "Backspace"]) {
      await app.selection.setView(searched("есть:вложение договор") as never);
      open();
      for (let i = 0; i < 4; i++) press(i ? "ArrowRight" : "ArrowDown");
      expect(lit()).toContain("С вложением");
      press(name);
      expect(setView).toHaveBeenLastCalledWith(searched("договор"));
      unmount(view!);
      view = null;
    }
  });

  it("closes by Escape from anywhere inside, the focus back in the box", () => {
    open();
    const chip = document.querySelector<HTMLButtonElement>("button[data-chip]")!;
    chip.focus();
    key("Escape", chip);
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(input);
  });

});

describe("the menu and the words", () => {
  it("is not come back to by a space after the words searched", async () => {
    await app.selection.setView(searched("счёт") as never);
    open();
    type(input, "счёт ");
    expect(said()[0]).toContain("Найти «счёт»");
  });

  it("closes when the focus leaves the box", async () => {
    open();
    input.blur();
    await frame();
    await frame();
    expect(menu()).toBeNull();
  });
});
