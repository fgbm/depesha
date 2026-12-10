// @vitest-environment jsdom
// The host's rule for a page that is not there is an effect: only the browser build of Svelte runs it.
// A plugin page (`ui.page`) stands in place of the list and the reader: the host keeps it,
// opens it, offers it in the palette, and takes the window home when the page is not there.
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Page, PluginContext } from "../plugin-api";
import type { AccountView } from "../lib/types";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", () => ({ applyTheme: () => {} }));

const { contexts } = vi.hoisted(() => ({ contexts: new Map<string, PluginContext>() }));

vi.mock("../../plugins", () => ({
  BUILTIN: ["cal", "board"].map((id) => ({
    manifest: { id, name: { en: id, ru: id }, description: { en: "", ru: "" } },
    activate: (ctx: PluginContext) => void contexts.set(id, ctx),
  })),
}));

import { allCommands, host } from "./host.svelte";
import { registry } from "./registry.svelte";
import { app } from "../lib/store.svelte";
import { i18n } from "../lib/i18n.svelte";
import { api, flush, resetFakes, settings } from "../lib/testing";

const week: Page = { id: "cal.week", title: () => "Календарь", icon: {} as never, component: {} as never };

/** Switches plugins off as the Plugins page does: by the settings, then the host follows. */
function switchOff(...ids: string[]) {
  app.settingsCtl.settings = { ...settings(), disabled_plugins: ids };
  host.sync();
}

const ctx = (id: string) => contexts.get(id)!;

beforeEach(async () => {
  resetFakes();
  vi.spyOn(console, "error").mockImplementation(() => {});
  i18n.lang = "ru";
  app.settingsCtl.pending = false;
  app.mailboxes.accounts = [];
  // Each test starts with both plugins started afresh, nothing of theirs registered yet.
  switchOff("cal", "board");
  switchOff();
  await app.selection.setView({ kind: "unified", role: "inbox" });
  api.messages.mockClear();
});

describe("a plugin page", () => {
  it("is opened by `showPage` of its plugin, with no letters behind it", async () => {
    ctx("cal").ui.page(week);
    ctx("cal").mail.showPage("cal.week");
    await flush();
    expect(app.list.view).toEqual({ kind: "page", id: "cal.week" });
    // The keys of the list (j/k, Enter, the row's actions) find no rows and no open letter.
    expect(api.messages).not.toHaveBeenCalled();
    expect(app.list.messages).toEqual([]);
    expect(app.reader.opened).toBeNull();
  });

  it("is offered in the palette right after «Контакты», and the command opens it", async () => {
    ctx("cal").ui.page(week);
    ctx("board").ui.page({ ...week, id: "board.all", title: () => "Доска" });
    const ids = allCommands().map((c) => c.id);
    const people = ids.indexOf("core.people");
    expect(ids.slice(people + 1, people + 3)).toEqual(["core.go.cal.week", "core.go.board.all"]);
    expect(allCommands()[people + 1].title()).toBe("Перейти: календарь");
    allCommands()[people + 1].run();
    await flush();
    expect(app.list.view).toEqual({ kind: "page", id: "cal.week" });
  });

  it("whose title throws is named by its id, and the console names the plugin", () => {
    const boom = () => {
      throw new Error("boom");
    };
    ctx("cal").ui.page({ ...week, title: boom });
    expect(registry.page("cal.week")?.item.title()).toBe("cal.week");
    expect(console.error).toHaveBeenCalledWith("plugin cal: title of page cal.week failed:", expect.any(Error));
  });
});

describe("a page that says when it is there (`shown`)", () => {
  const ews = { url: "https://mail.example.com/EWS/Exchange.asmx" };

  it("has no palette command while it does not hold, and `showPage` takes the window home", async () => {
    ctx("cal").ui.page({ ...week, shown: () => false });
    expect(allCommands().map((c) => c.id)).not.toContain("core.go.cal.week");
    ctx("cal").mail.showPage("cal.week");
    await flush();
    expect(app.list.view).toEqual(app.mailboxes.home());
  });

  it("counts as there when its `shown` throws, and the console names the plugin", () => {
    const boom = () => {
      throw new Error("boom");
    };
    ctx("cal").ui.page({ ...week, shown: boom });
    expect(allCommands().map((c) => c.id)).toContain("core.go.cal.week");
    expect(console.error).toHaveBeenCalledWith("plugin cal: shown of page cal.week failed:", expect.any(Error));
  });

  it("takes the window home when it stops holding while the page is shown", async () => {
    app.mailboxes.accounts = [{ id: "a", email: "a@example.com", ews }] as AccountView[];
    const mail = ctx("cal").mail;
    ctx("cal").ui.page({ ...week, shown: () => mail.accounts().some((a) => a.id === "a") });
    await app.selection.setView({ kind: "page", id: "cal.week" });
    await flush();
    expect(app.list.view).toEqual({ kind: "page", id: "cal.week" });
    app.mailboxes.accounts = [{ id: "b", email: "b@example.com", ews: null }] as AccountView[];
    await flush();
    expect(app.list.view).toEqual(app.mailboxes.home());
  });
});

describe("a plugin switched off while its page is shown", () => {
  it("takes the main window back to the home list", async () => {
    ctx("cal").ui.page(week);
    await app.selection.setView({ kind: "page", id: "cal.week" });
    switchOff("cal");
    await flush();
    expect(registry.page("cal.week")).toBeUndefined();
    expect(app.list.view).toEqual(app.mailboxes.home());
    expect(api.messages).toHaveBeenCalled();
  });

  it("leaves the page of another plugin where it is", async () => {
    ctx("cal").ui.page(week);
    ctx("board").ui.page({ ...week, id: "board.all" });
    await app.selection.setView({ kind: "page", id: "board.all" });
    switchOff("cal");
    await flush();
    expect(app.list.view).toEqual({ kind: "page", id: "board.all" });
  });
});

describe("a page that is not there", () => {
  it("asked by `showPage` with an unknown id takes the main window to the home list", async () => {
    ctx("cal").ui.page(week);
    ctx("cal").mail.showPage("cal.month");
    await flush();
    expect(app.list.view).toEqual(app.mailboxes.home());
  });

  it("asked after its plugin went off, as a letter window's late request, takes the window home", async () => {
    ctx("cal").ui.page(week);
    switchOff("cal");
    await app.selection.setView({ kind: "page", id: "cal.week" });
    await flush();
    expect(app.list.view).toEqual(app.mailboxes.home());
  });
});

describe("without a plugin page", () => {
  it("offers no page in the palette and keeps the list where it is when a plugin goes", async () => {
    const flagged = { kind: "unified", role: "inbox", flagged: true } as const;
    await app.selection.setView(flagged);
    const go = vi.spyOn(app.selection, "setView");
    expect(registry.items("pages")).toEqual([]);
    expect(allCommands().filter((c) => c.id.startsWith("core.go.") && !/^core\.go\.(inboxes|unread|flagged|drafts|outbox)$/.test(c.id))).toEqual([]);
    switchOff("cal");
    await flush();
    expect(go).not.toHaveBeenCalled();
    expect(app.list.view).toEqual(flagged);
  });
});
