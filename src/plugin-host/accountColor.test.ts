// A plugin marks a mailbox's meetings or letters with the colour the sidebar gives that mailbox.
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
