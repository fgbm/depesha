// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../../lib/testing").then((m) => m.appModule));
vi.mock("../../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../../lib/testing")).api }));
vi.mock("../../lib/theme", async (orig) => ({ ...(await orig<object>()), applyTheme: () => {} }));

import { flushSync, mount, tick, unmount } from "svelte";
import GeneralSection from "./GeneralSection.svelte";
import Favourites from "../sidebar/Favourites.svelte";
import { app } from "../../lib/store.svelte";
import { AccountForm } from "../../lib/accountForm.svelte";
import { favourites } from "../../lib/favourites.svelte";
import { i18n } from "../../lib/i18n.svelte";
import { mailboxIndex } from "../../lib/settingsFields";
import { resetFakes } from "../../lib/testing";
import type { AccountView, FolderInfo } from "../../lib/types";

let views: ReturnType<typeof mount>[] = [];
let target: HTMLElement;
let account: AccountView;
// The favourites live as long as the app: each test has a mailbox of its own.
let n = 0;

const infos = (names: string[]) => names.map((name) => ({ account_id: account.id, name, display_name: name, delimiter: "/", role: null, selectable: true, hidden: false, unread: 0, total: 0 }) as unknown as FolderInfo);

function open(starred: string[], tree: string[] = starred) {
  app.mailboxes.folders = infos(tree);
  for (const name of starred) favourites.add(account.id, { name, display: name, delimiter: "/" });
  target = document.createElement("div");
  document.body.append(target);
  views.push(mount(GeneralSection, { target, props: { form: new AccountForm(account, () => {}), account } }));
  flushSync();
}

const block = () => target.querySelector<HTMLElement>("[data-settings='acc-favourites']");
const rows = () => [...block()!.querySelectorAll<HTMLElement>(".fav")];
const shown = () => rows().map((r) => r.querySelector(".name")!.textContent!.trim());
const arrows = (i: number) => [...rows()[i].querySelectorAll<HTMLButtonElement>(".arrow")];
const byTree = () => [...block()!.querySelectorAll<HTMLButtonElement>(".btn")].find((b) => b.textContent?.trim() === "По порядку папок")!;

async function settle() {
  await tick();
  flushSync();
}

beforeEach(() => {
  resetFakes();
  localStorage.clear();
  i18n.lang = "ru";
  const server = { host: "mail.example.com", port: 993, security: "tls" };
  account = { id: `m${++n}`, label: "", color: "", display_name: "", email: "jane@example.com", username: "jane@example.com", imap: server, smtp: server, save_sent_copy: true, attachments_dir: "", status: null } as AccountView;
  app.mailboxes.accounts = [account];
});

afterEach(async () => {
  for (const v of views) await unmount(v);
  views = [];
  document.body.innerHTML = "";
});

describe("the favourites on a mailbox's page (#199)", () => {
  it("are not there with one favourite: there is nothing to move", () => {
    open(["A"]);
    expect(block()).toBeNull();
  });

  it("move by the arrows, and the sidebar follows at once", async () => {
    open(["A", "B", "C"]);
    const side = document.createElement("div");
    document.body.append(side);
    views.push(mount(Favourites, { target: side, props: { account } }));
    flushSync();
    expect(arrows(0).map((b) => b.disabled)).toEqual([true, false]);
    expect(arrows(2).map((b) => b.disabled)).toEqual([false, true]);
    arrows(0)[1].click();
    await settle();
    expect(shown()).toEqual(["B", "A", "C"]);
    expect([...side.querySelectorAll<HTMLElement>(".fav-row")].map((r) => r.dataset.folder)).toEqual(["B", "A", "C"]);
    // The same arrow is under the finger for the next press; at the end there is none, and the row has it.
    expect(document.activeElement).toBe(arrows(1)[1]);
    arrows(1)[1].click();
    await settle();
    expect(shown()).toEqual(["B", "C", "A"]);
    expect(document.activeElement?.textContent?.trim()).toBe("A");
  });

  it("move by Alt+↑/↓, the focus on the row that moved", async () => {
    open(["A", "B", "C"]);
    const row = (i: number) => rows()[i].querySelector<HTMLElement>("[tabindex='0']")!;
    row(2).focus();
    for (const want of [["A", "C", "B"], ["C", "A", "B"], ["C", "A", "B"]]) {
      document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", altKey: true, bubbles: true, cancelable: true }));
      await settle();
      expect(shown()).toEqual(want);
      expect(document.activeElement?.textContent?.trim()).toBe("C");
    }
  });

  it("are found by the search of the settings when there is something to move", () => {
    const found = () => mailboxIndex([account]).some((e) => e.anchor === "acc-favourites");
    open(["A"]);
    expect(found()).toBe(false);
    favourites.add(account.id, { name: "B", display: "B", delimiter: "/" });
    expect(found()).toBe(true);
  });

  it("name their arrows after the favourite", () => {
    open(["A", "B"]);
    expect(arrows(1).map((b) => b.getAttribute("aria-label"))).toEqual(["Выше: B", "Ниже: B"]);
    expect(arrows(1).map((b) => b.title)).toEqual(["Выше", "Ниже"]);
  });
});

describe("the favourites by the order of the folders", () => {
  it("take the order of the sidebar's tree by the button, which then has nothing to do", async () => {
    open(["C", "A", "B"], ["A", "B", "C"]);
    expect(byTree().disabled).toBe(false);
    byTree().focus();
    byTree().click();
    await settle();
    expect(shown()).toEqual(["A", "B", "C"]);
    expect(byTree().disabled).toBe(true);
    // The button that went out of use leaves the focus in the list.
    expect(document.activeElement?.textContent?.trim()).toBe("A");
  });

  it("go back to their own order by the toast of the button", async () => {
    open(["C", "A", "B"], ["A", "B", "C"]);
    byTree().click();
    await settle();
    const toast = app.ui.toasts.at(-1)!;
    expect([toast.text, toast.action?.label]).toEqual(["Сохранено: Избранное", "Отменить"]);
    toast.action!.run();
    await settle();
    expect(shown()).toEqual(["C", "A", "B"]);
    expect(app.ui.toasts.at(-1)!.text).toBe("Отменено: Избранное");
  });
});
