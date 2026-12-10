// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { flushSync, mount, tick, unmount } from "svelte";
import FolderMenu from "./FolderMenu.svelte";
import { i18n } from "../lib/i18n.svelte";
import { trackInput } from "../lib/inputMode";
import type { AccountView, FolderInfo } from "../lib/types";

const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));
const key = (key: string) => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
const account = { id: "a", label: "Я", display_name: "Я", email: "me@x" } as unknown as AccountView;
const inbox = { account_id: "a", name: "INBOX", display_name: "Входящие", delimiter: "/", role: null, selectable: true, hidden: false, total: 0, unread: 0 } as unknown as FolderInfo;

let view: ReturnType<typeof mount> | null = null;
let stopTracking = () => {};
beforeEach(() => {
  i18n.lang = "ru";
  stopTracking = trackInput();
});
afterEach(() => {
  if (view) unmount(view);
  view = null;
  stopTracking();
  delete document.documentElement.dataset.input;
  document.body.innerHTML = "";
});

describe("the menu of a folder opened by a key", () => {
  it("gives the focus back to the folder from the new folder's name: Enter on «Новая папка», then Esc", async () => {
    const folderRow = document.createElement("button");
    document.body.append(folderRow);
    folderRow.focus();
    key("ContextMenu");
    const target = document.createElement("div");
    document.body.append(target);
    // The sidebar drops the menu once it is closed.
    let closed = false;
    view = mount(FolderMenu, { target, props: { at: { x: 10, y: 10 }, account, folder: inbox, onclose: () => (closed = true) } });
    flushSync();
    await frame();
    const create = [...document.querySelectorAll<HTMLElement>(".pop button.mi")].find((b) => b.textContent?.includes("Новая папка"))!;
    create.focus();
    key("Enter");
    create.click();
    await tick();
    flushSync();
    await frame();
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Название папки");
    key("Escape");
    flushSync();
    expect(closed).toBe(true);
    unmount(view);
    view = null;
    expect(document.activeElement).toBe(folderRow);
  });
});
