// @vitest-environment jsdom
// The page over the real settings store, whose state is a deep proxy only in client code: hence jsdom.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => import("../lib/testing").then((m) => m.eventModule));
vi.mock("@tauri-apps/api/window", () => import("../lib/testing").then((m) => m.windowModule));
vi.mock("@tauri-apps/api/app", () => import("../lib/testing").then((m) => m.appModule));
vi.mock("../lib/api", async (orig) => ({ ...(await orig<object>()), api: (await import("../lib/testing")).api }));

import { flushSync, mount, unmount } from "svelte";
import { app } from "../lib/store.svelte";
import { host } from "./host.svelte";
import { registry } from "./registry.svelte";
import { api, resetFakes, settings } from "../lib/testing";
import type { Template } from "../../plugins/templates";

const SAVED: Template[] = [
  { name: "Спасибо", text: "Спасибо за письмо." },
  { name: "Отпуск", text: "Меня не будет до понедельника." },
];

let view: ReturnType<typeof mount> | null = null;

const page = () => registry.lists.settingsSections.find((s) => s.owner === "templates")!.item;
const names = () => [...document.querySelectorAll<HTMLInputElement>("input")].map((i) => i.value);
const saved = () => api.pluginSettingsSet.mock.calls.at(-1)?.[1];

function type(field: HTMLInputElement | HTMLTextAreaElement, value: string) {
  field.value = value;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  field.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
}

beforeEach(() => {
  resetFakes();
  // The stand-in window of resetFakes is for tests without a DOM.
  vi.unstubAllGlobals();
  app.settingsCtl.settings = { ...settings(), plugin_settings: { templates: { list: structuredClone(SAVED) } } };
  host.sync();
  const { component, props } = page();
  view = mount(component, { target: document.body, props });
  flushSync();
});

afterEach(() => {
  if (view) void unmount(view);
  view = null;
  document.body.innerHTML = "";
});

describe("the page of the templates", () => {
  it("shows the saved templates", () => {
    expect(names()).toEqual(["Спасибо", "Отпуск"]);
  });

  it("keeps the saved ones when a new one is added", () => {
    document.querySelector<HTMLButtonElement>("button.btn:not(.ghost)")!.click();
    flushSync();
    const fields = [...document.querySelectorAll<HTMLInputElement>("input")];
    type(fields.at(-1)!, "Встреча");
    expect(saved()).toEqual({ list: [...SAVED, { name: "Встреча", text: "" }] });
  });

  it("changes nothing in the settings before the field is left", () => {
    const field = document.querySelector<HTMLInputElement>("input")!;
    field.value = "Благодарю";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(app.settingsCtl.settings.plugin_settings?.templates).toEqual({ list: SAVED });
  });
});
