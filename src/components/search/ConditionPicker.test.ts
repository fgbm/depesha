// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import ConditionPicker from "./ConditionPicker.svelte";
import { app } from "../../lib/store.svelte";
import { i18n } from "../../lib/i18n.svelte";
import { blankPerson } from "../../lib/people";
import { api, settings } from "../../lib/testing";
import type { CondKey } from "../../lib/searchQuery";
import { book, click, frame, irina, key, oleg, type } from "./testkit";

let view: ReturnType<typeof mount> | null = null;
const onpick = vi.fn();
const onclose = vi.fn();

function draw(cond: CondKey) {
  view = mount(ConditionPicker, { target: document.body, props: { cond, onpick, onclose } });
  flushSync();
}
const rows = () => [...document.querySelectorAll<HTMLElement>("[role='option']")];
const lit = () => rows().findIndex((r) => r.getAttribute("aria-selected") === "true");
const field = () => document.querySelector("input")!;

beforeEach(() => {
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
  book();
  onpick.mockClear();
  onclose.mockClear();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
});

describe("choosing the value of a condition", () => {
  it("focuses a named filter and lights the first row", async () => {
    draw("from");
    await frame();
    expect(document.activeElement).toBe(field());
    expect(field().getAttribute("aria-label")).toBe("От");
    expect(field().placeholder).toBeTruthy();
    expect(lit()).toBe(0);
    expect(field().getAttribute("aria-activedescendant")).toBe(rows()[0].id);
  });

  it("moves with the arrows and picks by Enter", async () => {
    draw("from");
    await frame();
    key("ArrowDown");
    expect(lit()).toBe(1);
    key("ArrowUp");
    key("ArrowUp");
    expect(lit()).toBe(rows().length - 1);
    type(field(), "ири");
    expect(lit()).toBe(0);
    key("Enter");
    expect(onpick).toHaveBeenCalledWith("от:irina@example.com");
  });

  it("picks by a click", () => {
    draw("from");
    click(rows()[1]);
    expect(onpick).toHaveBeenCalledWith("от:oleg@example.com");
  });

  it("closes by Escape and lets no key out", async () => {
    const outer = vi.fn();
    window.addEventListener("keydown", outer);
    draw("from");
    await frame();
    key("Escape");
    expect(onclose).toHaveBeenCalledOnce();
    expect(outer).not.toHaveBeenCalled();
    window.removeEventListener("keydown", outer);
  });

  it("says that nothing is there", () => {
    draw("label");
    expect(rows()).toHaveLength(0);
    expect(document.body.textContent).toContain("Ничего нет");
  });

  it("tells the date format", () => {
    draw("when");
    expect(field().placeholder).toBe("Год или дата: 2025, 01.03.2026");
  });

  it("has no field for a size and takes the keys itself", async () => {
    draw("size");
    await frame();
    expect(document.querySelector("input")).toBeNull();
    expect(document.activeElement?.getAttribute("role")).toBe("listbox");
    key("ArrowDown");
    key("Enter");
    expect(onpick).toHaveBeenCalledWith("больше:10М");
  });
});

describe("the contacts to choose from", () => {
  it("offers a contact who wrote after the book was read", async () => {
    api.people.mockResolvedValue([irina, oleg, { ...blankPerson("new@example.com"), name: "Новый" }]);
    draw("from");
    await vi.waitFor(() => expect(document.body.textContent).toContain("Новый"));
  });
});

describe("a folder with a role", () => {
  afterEach(() => (app.mailboxes.folders = []));

  it("keeps the server's name in the row's hint", () => {
    app.mailboxes.folders = [{ account_id: "a", name: "INBOX", display_name: "INBOX", delimiter: "/", role: "inbox" }] as never;
    draw("folder");
    expect(rows()[0].textContent).toContain("Входящие");
    expect(rows()[0].title).toBe("INBOX");
  });
});
