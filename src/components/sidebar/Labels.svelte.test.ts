// @vitest-environment jsdom
// A label of the sidebar is a search for it: the whole name, in the interface's language.
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import Labels from "./Labels.svelte";
import { app } from "../../lib/store.svelte";
import { labels } from "../../lib/labels.svelte";
import { i18n } from "../../lib/i18n.svelte";

let view: ReturnType<typeof mount> | null = null;
afterEach(() => {
  if (view) unmount(view);
  view = null;
  labels.all = {};
  i18n.lang = "en";
  app.list.view = { kind: "unified", role: "inbox" };
  vi.restoreAllMocks();
});

describe("a label of the sidebar", () => {
  it("searches its whole name and stays lit after the language changes", () => {
    labels.all = { a: [{ name: "Клиент Север", keyword: "kw", color: "" }] as never };
    const setView = vi.spyOn(app.selection, "setView").mockResolvedValue();
    i18n.lang = "ru";
    view = mount(Labels, { target: document.body, props: { account: { id: "a" } as never } });
    flushSync();
    const row = document.querySelector<HTMLButtonElement>("button.item")!;
    row.click();
    expect(setView).toHaveBeenLastCalledWith({ kind: "search", text: 'метка:"Клиент Север"' });
    app.list.view = { kind: "search", text: 'метка:"Клиент Север"' };
    i18n.lang = "en";
    flushSync();
    expect(row.classList.contains("active")).toBe(true);
    row.click();
    expect(setView).toHaveBeenLastCalledWith({ kind: "search", text: 'label:"Клиент Север"' });
  });
});
