// @vitest-environment jsdom
// `ctx.plugins.enabled`: a plugin asks whether another one is on, and follows the user's switch.
// `ctx.isKey`: a plugin asks whether a press is a command's key, as the core reads it.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushSync } from "svelte";
import type { PluginContext } from "../plugin-api";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));
vi.mock("../lib/theme", () => ({ applyTheme: () => {} }));

const { contexts } = vi.hoisted(() => ({ contexts: new Map<string, PluginContext>() }));

vi.mock("../../plugins", () => ({
  BUILTIN: [
    { id: "cal", defaultOff: false },
    { id: "taste", defaultOff: true },
  ].map(({ id, defaultOff }) => ({
    manifest: { id, name: { en: id, ru: id }, description: { en: "", ru: "" }, defaultOff },
    activate: (ctx: PluginContext) => void contexts.set(id, ctx),
  })),
}));

import { host } from "./host.svelte";
import { app } from "../lib/store.svelte";
import { resetFakes, settings } from "../lib/testing";
import type { Settings } from "../lib/types";

function switchTo(over: Partial<Pick<Settings, "disabled_plugins" | "enabled_plugins" | "keybindings">>) {
  app.settingsCtl.settings = { ...settings(), ...over };
  host.sync();
}

beforeEach(() => {
  resetFakes();
  app.settingsCtl.pending = false;
  switchTo({});
});

describe("whether another plugin is on", () => {
  it("is what the host says, for a plugin on from the start and for one off until switched on", () => {
    const cal = contexts.get("cal")!;
    expect(cal.plugins.enabled("cal")).toBe(true);
    expect(cal.plugins.enabled("taste")).toBe(false);
    switchTo({ enabled_plugins: ["taste"] });
    expect(cal.plugins.enabled("taste")).toBe(host.enabled("taste"));
    expect(cal.plugins.enabled("taste")).toBe(true);
  });

  it("is false for a plugin that is not there", () => {
    expect(contexts.get("cal")!.plugins.enabled("nowhere")).toBe(false);
  });

  it("follows the switch while it is read", () => {
    const cal = contexts.get("cal")!;
    const seen: boolean[] = [];
    const stop = $effect.root(() => {
      $effect(() => {
        seen.push(cal.plugins.enabled("taste"));
      });
    });
    flushSync();
    switchTo({ enabled_plugins: ["taste"] });
    flushSync();
    switchTo({ enabled_plugins: [] });
    flushSync();
    stop();
    expect(seen).toEqual([false, true, false]);
  });
});

describe("whether a press is a command's key", () => {
  const press = (key: string, code: string) => new KeyboardEvent("keydown", { key, code });

  it("is the key the core reads for the command, on the Russian layout too, and no other", () => {
    const cal = contexts.get("cal")!;
    expect(cal.isKey(press("y", "KeyY"), "core.meeting-answer")).toBe(true);
    expect(cal.isKey(press("н", "KeyY"), "core.meeting-answer")).toBe(true);
    expect(cal.isKey(press("g", "KeyG"), "core.meeting-answer")).toBe(false);
    expect(cal.isKey(press("y", "KeyY"), "core.reply")).toBe(false);
  });

  it("is not the key with a modifier: Ctrl+y and Shift+y are other keys", () => {
    const cal = contexts.get("cal")!;
    expect(cal.isKey(new KeyboardEvent("keydown", { key: "y", code: "KeyY", ctrlKey: true }), "core.meeting-answer")).toBe(false);
    expect(cal.isKey(new KeyboardEvent("keydown", { key: "Y", code: "KeyY", shiftKey: true }), "core.meeting-answer")).toBe(false);
  });

  it("follows a key the user gave the command", () => {
    switchTo({ keybindings: { custom: { "core.meeting-answer": ["g"] }, dismissed: [] } });
    const cal = contexts.get("cal")!;
    expect(cal.isKey(press("g", "KeyG"), "core.meeting-answer")).toBe(true);
    expect(cal.isKey(press("п", "KeyG"), "core.meeting-answer")).toBe(true);
    expect(cal.isKey(press("y", "KeyY"), "core.meeting-answer")).toBe(false);
  });
});
