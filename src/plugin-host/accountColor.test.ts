// What a plugin knows of a mailbox besides its name: the colour the sidebar gives it. And the way
// to its own page of Settings.
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "../plugin-api";
import type { AccountView } from "../lib/types";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", () => ({ applyTheme: () => {} }));

const { contexts } = vi.hoisted(() => ({ contexts: new Map<string, PluginContext>() }));

vi.mock("../../plugins", () => ({
  BUILTIN: [{ manifest: { id: "cal", name: { en: "cal", ru: "cal" }, description: { en: "", ru: "" } }, activate: (ctx: PluginContext) => void contexts.set("cal", ctx) }],
}));

import { host } from "./host.svelte";
import { app } from "../lib/store.svelte";
import { resetFakes, settings } from "../lib/testing";

beforeEach(() => {
  resetFakes();
  app.settingsCtl.pending = false;
  app.settingsCtl.settings = settings();
  host.sync();
  app.mailboxes.accounts = [
    { id: "a", email: "a@example.com", color: "#d0658f" },
    { id: "b", email: "b@example.com" },
  ] as AccountView[];
});

describe("a mailbox's colour for a plugin", () => {
  it("is the one the sidebar marks the mailbox with: its own, else the palette's by its place", () => {
    const mail = contexts.get("cal")!.mail;
    expect(mail.accountColor("a")).toBe("#d0658f");
    expect(mail.accountColor("b")).toBe("#c77d1a");
    expect(mail.accountColor("b")).toBe(app.mailboxes.accountColor("b"));
  });
});

describe("the mailboxes a plugin is given", () => {
  it("carry no more of the core's account than the contract", () => {
    app.mailboxes.accounts = [
      { id: "a", email: "a@example.com", display_name: "Анна", label: "Работа", ews: { url: "https://mail.example.com/EWS/Exchange.asmx" } },
      { id: "b", email: "b@example.com", display_name: "", ews: null },
    ] as AccountView[];
    const list = contexts.get("cal")!.mail.accounts();
    expect(list.map((a) => a.id)).toEqual(["a", "b"]);
    expect(list[0]).toEqual({ id: "a", email: "a@example.com", display_name: "Анна", label: "Работа" });
  });
});

describe("Settings opened by a plugin", () => {
  it("open on the plugin's own page, at its first group", () => {
    app.ui.settingsOpen = false;
    contexts.get("cal")!.ui.openSettings();
    expect([app.ui.settingsOpen, app.ui.settingsPage, app.ui.settingsSection]).toEqual([true, "plugin:cal", "plugin:cal"]);
  });

  it("stay closed for a plugin switched off, as its other points do", () => {
    app.ui.settingsOpen = false;
    const ctx = contexts.get("cal")!;
    app.settingsCtl.settings = { ...settings(), disabled_plugins: ["cal"] };
    host.sync();
    ctx.ui.openSettings();
    expect(app.ui.settingsOpen).toBe(false);
  });
});
