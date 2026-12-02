// @vitest-environment jsdom
// The highlighted suggestion under the search box starts from none whenever the list of
// suggestions is another one: Enter then searches the text as typed, not a row the list left.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import SearchBox from "./SearchBox.svelte";
import { app } from "../lib/store.svelte";
import { recentSearches } from "../lib/recentSearches.svelte";
import { i18n } from "../lib/i18n.svelte";
import { resetFakes, settings } from "../lib/testing";
import { registry } from "../plugin-host/registry.svelte";

let view: ReturnType<typeof mount> | null = null;

beforeEach(() => {
  resetFakes();
  i18n.lang = "ru";
  app.settingsCtl.settings = settings();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  document.body.innerHTML = "";
  registry.removeOwner("test-hints");
});

describe("the highlighted suggestion", () => {
  it("goes when the text makes another list of suggestions", () => {
    const props = $state<{ input: HTMLInputElement | null }>({ input: null });
    view = mount(SearchBox, { target: document.body, props });
    flushSync();
    const input = props.input!;
    const type = (v: string) => {
      input.value = v;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      flushSync();
    };
    const lit = () => document.querySelectorAll(".sg.active").length;
    type("fr");
    expect(document.querySelectorAll(".sg").length).toBeGreaterThan(0);
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    flushSync();
    expect(lit()).toBe(1);
    type("fro");
    expect(lit()).toBe(0);
  });

  it("stays while the same text gets more suggestions", () => {
    recentSearches.remember("первый");
    const props = $state<{ input: HTMLInputElement | null }>({ input: null });
    view = mount(SearchBox, { target: document.body, props });
    flushSync();
    props.input!.dispatchEvent(new Event("focus"));
    flushSync();
    props.input!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    flushSync();
    const lit = () => [...document.querySelectorAll(".sg")].findIndex((r) => r.classList.contains("active"));
    const at = lit();
    expect(at).toBeGreaterThanOrEqual(0);
    recentSearches.remember("второй");
    flushSync();
    expect(lit()).toBe(at);
  });
});

describe("the search while an operator is typed (А2)", () => {
  function typer() {
    const props = $state<{ input: HTMLInputElement | null }>({ input: null });
    view = mount(SearchBox, { target: document.body, props });
    flushSync();
    const input = props.input!;
    return (v: string) => {
      input.value = v;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      flushSync();
      vi.advanceTimersByTime(300);
    };
  }
  beforeEach(() => {
    vi.useFakeTimers();
    app.mailboxes.folders = [{ account_id: "a", name: "INBOX", display_name: "INBOX", delimiter: "/", role: "inbox" }] as never;
  });
  afterEach(() => vi.useRealTimers());

  it("does not start for an operator without its value, nor while its values are offered", () => {
    const setView = vi.spyOn(app.selection, "setView").mockResolvedValue();
    const type = typer();
    type("в:");
    type("в:IN");
    type("от:ann в:");
    expect(setView).not.toHaveBeenCalled();
    type("от:ann");
    expect(setView).toHaveBeenLastCalledWith({ kind: "search", text: "от:ann" });
    setView.mockRestore();
  });
});

describe("the folders the box suggests (А11)", () => {
  it("show a folder with a role by the sidebar's name and keep the server's in the hint", () => {
    app.mailboxes.folders = [{ account_id: "a", name: "INBOX", display_name: "INBOX", delimiter: "/", role: "inbox" }] as never;
    const props = $state<{ input: HTMLInputElement | null }>({ input: null });
    view = mount(SearchBox, { target: document.body, props });
    flushSync();
    props.input!.value = "в:";
    props.input!.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    const row = document.querySelector<HTMLElement>(".sg")!;
    expect(row.querySelector("code")?.textContent).toBe("в:Входящие");
    expect(row.title).toBe("INBOX");
  });
});

describe("the operators a plugin offers inline", () => {
  const hints = () => [
    { id: "op:from", title: "от:", insert: "от:", mode: "token" as const, group: "Все операторы" },
    { id: "op:to", title: "кому:", insert: "кому:", mode: "token" as const, group: "Все операторы" },
    { id: "op:subject", title: "тема:", insert: "тема:", mode: "token" as const, group: "Все операторы" },
  ];

  function mountBox() {
    registry.add("searchSuggests", "test-hints", () => hints());
    const props = $state<{ input: HTMLInputElement | null }>({ input: null });
    view = mount(SearchBox, { target: document.body, props });
    flushSync();
    return props.input!;
  }

  function type(input: HTMLInputElement, v: string) {
    input.value = v;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
  }

  it("keeps every operator on screen while a query is typed", () => {
    const input = mountBox();
    type(input, "от");
    const rows = [...document.querySelectorAll(".sg")].map((r) => r.textContent ?? "");
    expect(rows.some((r) => r.includes("кому:"))).toBe(true);
    expect(rows.some((r) => r.includes("тема:"))).toBe(true);
  });

  it("says an operator once when the core already offers it", () => {
    const input = mountBox();
    type(input, "тема");
    const count = [...document.querySelectorAll(".sg")].filter((r) => r.textContent?.includes("тема:")).length;
    expect(count).toBe(1);
  });

  it("replaces the half-typed word with the chosen operator", () => {
    const input = mountBox();
    type(input, "тема");
    const to = [...document.querySelectorAll<HTMLElement>(".sg")].find((r) => r.textContent?.includes("кому:"))!;
    to.click();
    flushSync();
    expect(input.value).toBe("кому:");
  });
});
