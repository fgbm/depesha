import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PluginContext } from "../plugin-api";

const { settings, applied } = vi.hoisted(() => ({
  settings: { disabled_plugins: [] as string[], enabled_plugins: [] as string[] },
  applied: [] as Record<string, unknown>[],
}));
const { callMock } = vi.hoisted(() => ({ callMock: vi.fn(async () => ({})) }));
const { table } = vi.hoisted(() => ({
  table: [
    { from: "--", to: "\u2014" },
    { from: "...", to: "\u2026" },
  ],
}));

vi.mock("../lib/api", () => ({ call: callMock }));
// The palette's commands of the core read the whole app; the «Keys» page here has the core's keys and the plugins' alone.
vi.mock("../lib/commands", () => ({ coreCommands: () => [] }));

vi.mock("../../plugins", () => ({
  BUILTIN: [
    { manifest: { id: "always-on", name: { en: "A", ru: "А" }, description: { en: "", ru: "" } }, activate: vi.fn() },
    {
      manifest: { id: "off-by-default", name: { en: "B", ru: "Б" }, description: { en: "", ru: "" }, defaultOff: true },
      activate: vi.fn((ctx: PluginContext) => ctx.ui.composeReplacements(table)),
    },
  ],
}));

// The host reads and writes the settings through the store; here they are a plain object,
// and every patch is kept so a test can see it carries only the list that changed.
vi.mock("../lib/store.svelte", () => ({
  app: {
    windowOf: null as number | null,
    // A plugin that goes takes the window home only from a page of its own (page.test.ts).
    list: { view: { kind: "unified", role: "inbox" } },
    actions: { offer: vi.fn(() => () => {}) },
    ui: { fail: vi.fn() },
    settingsCtl: {
      settings,
      pending: false,
      patchSettings: (patch: { disabled_plugins?: string[]; enabled_plugins?: string[] }) => {
        applied.push(patch);
        if (patch.disabled_plugins) settings.disabled_plugins = patch.disabled_plugins;
        if (patch.enabled_plugins) settings.enabled_plugins = patch.enabled_plugins;
      },
    },
  },
}));

vi.mock("./registry.svelte", () => ({ registry: { removeOwner: vi.fn(), add: vi.fn(), items: () => [], lists: { keybindings: [] as unknown[] } } }));

import { host } from "./host.svelte";
import { registry } from "./registry.svelte";
import { app } from "../lib/store.svelte";
import { BUILTIN } from "../../plugins";
import { i18n } from "../lib/i18n.svelte";
import { shortcuts } from "../lib/shortcuts.svelte";

const offByDefault = BUILTIN.find((p) => p.manifest.id === "off-by-default")!;

beforeEach(() => {
  settings.disabled_plugins = [];
  settings.enabled_plugins = [];
  applied.length = 0;
  vi.clearAllMocks();
});

describe("a plugin off until the user switches it on", () => {
  it("is off by default, with nothing in the settings", () => {
    expect(host.enabled("off-by-default")).toBe(false);
    expect(settings.enabled_plugins).toEqual([]);
    expect(settings.disabled_plugins).toEqual([]);
  });

  it("switches on, stays on, then switches off again", () => {
    host.setEnabled("off-by-default", true);
    expect(host.enabled("off-by-default")).toBe(true);
    // On a restart the host reads the same settings back.
    expect(settings.enabled_plugins).toEqual(["off-by-default"]);
    expect(settings.disabled_plugins).toEqual([]);

    host.setEnabled("off-by-default", false);
    expect(host.enabled("off-by-default")).toBe(false);
    expect(settings.enabled_plugins).toEqual([]);
  });

  it("saves only the list it changed, as a patch", () => {
    host.setEnabled("off-by-default", true);
    expect(applied.at(-1)).toEqual({ enabled_plugins: ["off-by-default"] });
    host.setEnabled("always-on", false);
    expect(applied.at(-1)).toEqual({ disabled_plugins: ["always-on"] });
  });
});

describe("a plugin on from the start", () => {
  it("is on until it is switched off", () => {
    expect(host.enabled("always-on")).toBe(true);
    expect(settings.disabled_plugins).toEqual([]);
  });

  it("switches off and back on, remembering the state", () => {
    host.setEnabled("always-on", false);
    expect(host.enabled("always-on")).toBe(false);
    expect(settings.disabled_plugins).toEqual(["always-on"]);
    expect(settings.enabled_plugins).toEqual([]);

    host.setEnabled("always-on", true);
    expect(host.enabled("always-on")).toBe(true);
    expect(settings.disabled_plugins).toEqual([]);
  });
});

describe("activation follows the settings", () => {
  it("starts a default-off plugin when it is switched on, and stops it when off", () => {
    host.setEnabled("off-by-default", true);
    host.sync();
    expect(offByDefault.activate).toHaveBeenCalledTimes(1);

    host.setEnabled("off-by-default", false);
    host.sync();
    expect(registry.removeOwner).toHaveBeenCalledWith("off-by-default");
  });
});

describe("activation waits for the settings (#158)", () => {
  it("starts nothing on the defaults while they are pending, and only what the read settings leave on after", () => {
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    host.setEnabled("always-on", false);
    host.sync();
    vi.clearAllMocks();
    // A start: the defaults list nothing as switched off, the user's settings have not come yet.
    settings.disabled_plugins = [];
    app.settingsCtl.pending = true;
    host.sync();
    expect(alwaysOn.activate).not.toHaveBeenCalled();
    // The settings come: this plugin is off in them, so it never starts.
    settings.disabled_plugins = ["always-on"];
    app.settingsCtl.pending = false;
    host.sync();
    expect(alwaysOn.activate).not.toHaveBeenCalled();
  });

  it("starts the plugins the read settings leave on", () => {
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    vi.clearAllMocks();
    app.settingsCtl.pending = true;
    host.sync();
    expect(alwaysOn.activate).not.toHaveBeenCalled();
    settings.disabled_plugins = [];
    app.settingsCtl.pending = false;
    host.sync();
    expect(alwaysOn.activate).toHaveBeenCalledTimes(1);
  });
});

describe("the counters of the plugins", () => {
  it("are read once per burst and shared by every plugin", async () => {
    vi.useFakeTimers();
    callMock.mockResolvedValue({ snoozed: 1, followups: 2 });
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    host.setEnabled("always-on", false);
    host.sync();
    host.setEnabled("always-on", true);
    host.sync();
    const ctx = vi.mocked(alwaysOn.activate).mock.calls.at(-1)![0];
    const first = ctx.backend("counters");
    const second = ctx.backend("counters");
    // Held back for the burst, then read once for both.
    expect(callMock).not.toHaveBeenCalled();
    vi.advanceTimersByTime(300);
    const [a, b] = await Promise.all([first, second]);
    expect(callMock).toHaveBeenCalledTimes(1);
    expect(callMock).toHaveBeenCalledWith("counters");
    expect(a).toBe(b);
    vi.useRealTimers();
  });
});

describe("keys of plugins", () => {
  it("are commands with an id and a title, shown on the «Keys» page", () => {
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    host.setEnabled("always-on", false);
    host.sync();
    host.setEnabled("always-on", true);
    host.sync();
    const ctx = vi.mocked(alwaysOn.activate).mock.calls.at(-1)![0];
    const run = vi.fn();
    ctx.ui.keybinding({ id: "always-on.go", title: () => "Go", key: "g", run });
    expect(registry.add).toHaveBeenCalledWith("keybindings", "always-on", { id: "always-on.go", title: expect.any(Function), key: "g", run: expect.any(Function) });
    // The registry holds the host's guard around the plugin's own `run`.
    (vi.mocked(registry.add).mock.calls.at(-1)![2] as { run: () => void }).run();
    expect(run).toHaveBeenCalledOnce();
  });

  it("without an id, as before, are named by the plugin and the key", () => {
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    host.setEnabled("always-on", false);
    host.sync();
    host.setEnabled("always-on", true);
    host.sync();
    const ctx = vi.mocked(alwaysOn.activate).mock.calls.at(-1)![0];
    const run = () => {};
    ctx.ui.keybinding("g", run);
    const item = vi.mocked(registry.add).mock.calls.at(-1)![2] as { id: string; title: () => string; key: string };
    expect(item.id).toBe("always-on.key.g");
    expect(item.key).toBe("g");
    expect(item.title()).toBe("A");
  });
});

describe("the replacement table of a compose plugin", () => {
  it("goes to the registry whole, both entries in the order the plugin gave them", () => {
    const alwaysOn = BUILTIN.find((p) => p.manifest.id === "always-on")!;
    host.setEnabled("always-on", false);
    host.sync();
    host.setEnabled("always-on", true);
    host.sync();
    const ctx = vi.mocked(alwaysOn.activate).mock.calls.at(-1)![0];
    ctx.ui.composeReplacements(table);
    expect(registry.add).toHaveBeenCalledWith("composeReplacements", "always-on", table);
  });

  it("is left out while its plugin stays off, and an unrelated plugin adds none", () => {
    host.sync();
    expect(offByDefault.activate).not.toHaveBeenCalled();
    expect(vi.mocked(registry.add).mock.calls.filter((c) => c[0] === "composeReplacements")).toEqual([]);
  });
});

// The settings an agent may change through the MCP plugin: it names each in its toast and journal.
const OFFERED = [
  "threads", "list_avatars", "offline_attachments", "sender_logos", "quota_warn", "tray_count", "hints", "markdown_parts_note", "notify",
  "language", "theme", "look", "offline", "compose_format", "letter_view", "meeting_letter", "quota_repeat", "undo_send_secs",
  "bulk_ask_above", "large_mb", "image_max_px", "quota_levels", "day_start", "evening_start", "work_days", "dnd_until", "default_account_id",
];

/** The context of the plugin on from the start, started afresh. */
const ctxOf = () => {
  host.setEnabled("always-on", false);
  host.sync();
  host.setEnabled("always-on", true);
  host.sync();
  return vi.mocked(BUILTIN.find((p) => p.manifest.id === "always-on")!.activate).mock.calls.at(-1)![0];
};

describe("names of settings and plugins for a plugin to show", () => {
  afterEach(() => void (i18n.lang = "en"));

  it.each(["ru", "en"] as const)("give every setting on offer a name of its own in %s", (lang) => {
    i18n.lang = lang;
    const ctx = ctxOf();
    for (const key of OFFERED) {
      const name = ctx.settingName(key);
      expect(name, key).toBeTruthy();
      expect(name, key).not.toBe(key);
    }
  });

  it("name a setting as Settings does, in the user's language, and «Do not disturb» by its button", () => {
    const ctx = ctxOf();
    expect(ctx.settingName("threads")).toBe("Group mail into conversations");
    expect(ctx.settingName("dnd_until")).toBe("Do not disturb");
    i18n.lang = "ru";
    expect(ctx.settingName("threads")).toBe("Собирать переписку в цепочки");
    expect(ctx.settingName("dnd_until")).toBe("Не беспокоить");
  });

  it("name a dependent row after the row it hangs under", () => {
    const ctx = ctxOf();
    expect(ctx.settingName("quota_levels")).toBe("Warn when a mailbox fills up: levels");
    i18n.lang = "ru";
    expect(ctx.settingName("quota_repeat")).toBe("Предупреждать, когда ящик заполнен: повторять");
    expect(ctx.settingName("offline_attachments")).toBe("Скачивать письма целиком: письма с вложениями тоже");
  });

  it("give no name for a key Settings does not name", () => {
    const ctx = ctxOf();
    expect(ctx.settingName("no_such_setting")).toBeUndefined();
    expect(ctx.settingName("plugin_settings")).toBeUndefined();
  });

  it("name a built-in plugin by its manifest, and none for an unknown id", () => {
    const ctx = ctxOf();
    expect(ctx.pluginName("off-by-default")).toBe("B");
    i18n.lang = "ru";
    expect(ctx.pluginName("off-by-default")).toBe("Б");
    expect(ctx.pluginName("no-such-plugin")).toBeUndefined();
  });
});

describe("names of a mailbox's fields for a plugin to show", () => {
  afterEach(() => void (i18n.lang = "en"));

  it("name each field as the mailbox's page does, in the user's language", () => {
    const ctx = ctxOf();
    i18n.lang = "ru";
    const names = ["label", "color", "display_name", "save_sent_copy", "compose_format", "letter_view", "waiting", "trust_by_address", "quota_warn", "quota_limit_mb"].map((k) => ctx.mailboxFieldName(k));
    expect(names).toEqual([
      "Название ящика",
      "Цвет",
      "Имя отправителя",
      "Сохранять копию отправленных писем",
      "Формат писем",
      "Показывать письма",
      "Убирать письмо из входящих после ответа",
      "Доверять по адресу, если проверить нельзя",
      "Предупреждения",
      "Свой лимит",
    ]);
    i18n.lang = "en";
    expect(ctx.mailboxFieldName("label")).toBe("Mailbox name");
  });

  it("give no name for a field the page does not name", () => {
    const ctx = ctxOf();
    expect(ctx.mailboxFieldName("password")).toBeUndefined();
    expect(ctx.mailboxFieldName("toString")).toBeUndefined();
  });
});

describe("the «Keys» page for a plugin", () => {
  const palette = { owner: "command-palette", item: { id: "palette.open", title: () => "Palette", key: "Mod+k", run: () => {} } };
  let custom: Record<string, string[]> = {};
  beforeEach(() => {
    custom = {};
    shortcuts.use(() => ({ custom, dismissed: [] }));
    registry.lists.keybindings.splice(0, Infinity, palette as never);
  });
  afterEach(() => {
    app.windowOf = null;
    registry.lists.keybindings.length = 0;
  });

  it("lists every command as the page shows it, with the keys in force and the user's own", () => {
    custom = { "core.archive": ["Mod+e"] };
    const list = ctxOf().keys.list();
    expect(list.find((k) => k.id === "core.reply")).toEqual({
      id: "core.reply",
      title: "Reply",
      keys: ["r"],
      defaults: ["r"],
      scope: "main",
      group: "list",
      owner: "core",
      locked: false,
      changed: false,
    });
    expect(list.find((k) => k.id === "core.archive")).toMatchObject({ keys: ["Mod+e"], defaults: ["e"], changed: true });
    expect(list.find((k) => k.id === "palette.open")).toMatchObject({ owner: "command-palette", locked: true, scope: "all" });
  });

  it("checks keys without saving: the entry, the user's keys it was checked against, the title of a command in conflict", () => {
    custom = { "core.sync": ["Mod+y"] };
    const ctx = ctxOf();
    expect(ctx.keys.check("core.archive", ["ctrl-e", "у"])).toEqual({ ok: { keys: ["Mod+e", "e"], entry: ["Mod+e", "e"], base: { "core.sync": ["Mod+y"] } } });
    expect(ctx.keys.check("core.archive", ["r"])).toEqual({ conflict: { key: "r", other: "core.reply", otherTitle: "Reply" } });
    expect(ctx.keys.check("palette.open", ["Mod+p"])).toEqual({ locked: true });
    expect(ctx.keys.check("compose.send", ["s"])).toEqual({ problem: { key: "s", kind: "letter" } });
    expect(ctx.keys.check("no.such", [])).toEqual({ unknown: true });
    expect(custom).toEqual({ "core.sync": ["Mod+y"] });
  });

  it("has no commands in a letter's window", () => {
    const ctx = ctxOf();
    app.windowOf = 7;
    expect(ctx.keys.list()).toEqual([]);
    expect(ctx.keys.check("core.reply", ["r"])).toEqual({ unknown: true });
  });
});

describe("an action in a meeting card and the end of an undo offer", () => {
  it("puts the card's action in the registry under the plugin's name", () => {
    const ctx = ctxOf();
    const provider = () => null;
    ctx.ui.meetingAction(provider);
    expect(registry.add).toHaveBeenCalledWith("meetingActions", "always-on", provider);
  });

  it("offers the undo as before without `done`", () => {
    const run = async () => {};
    ctxOf().mail.offerUndo("Удалена", run);
    const call = vi.mocked(app.actions.offer).mock.lastCall!;
    expect(call.slice(0, 2)).toEqual(["Удалена", run]);
    expect(call[3]).toBeUndefined();
  });

  it("hands `done` to the offer, and a throw in it is the plugin's failure, logged and shown", () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    const done = vi.fn(() => {
      throw new Error("boom");
    });
    ctxOf().mail.offerUndo("Удалена", async () => {}, done);
    const ended = vi.mocked(app.actions.offer).mock.lastCall![3]!;
    expect(() => ended()).not.toThrow();
    expect(done).toHaveBeenCalledTimes(1);
    expect(logged).toHaveBeenCalledWith(expect.stringContaining("plugin always-on"), expect.any(Error));
    expect(app.ui.fail).toHaveBeenCalledWith(expect.any(Error));
    logged.mockRestore();
  });
});

describe("the end of an undo offer as a closing window waits for it", () => {
  it("settles with the plugin's promise, and a refusal in it is the plugin's failure, not a rejection", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    let answer = () => {};
    ctxOf().mail.offerUndo("Удалена", async () => {}, () => new Promise<void>((r) => (answer = r)));
    let through = false;
    const waiting = Promise.resolve(vi.mocked(app.actions.offer).mock.lastCall![3]!()).then(() => (through = true));
    await Promise.resolve();
    await Promise.resolve();
    expect(through).toBe(false);
    answer();
    await waiting;
    ctxOf().mail.offerUndo("Удалена", async () => {}, async () => {
      throw new Error("refused");
    });
    await expect(vi.mocked(app.actions.offer).mock.lastCall![3]!()).resolves.toBeUndefined();
    expect(app.ui.fail).toHaveBeenCalledWith(expect.any(Error));
    logged.mockRestore();
  });
});
