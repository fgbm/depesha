// @vitest-environment jsdom
// The plugin follows the calendars in an effect: only the browser build of Svelte runs it.
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import type { PluginContext } from "@depesha/plugin-api";
import type { Status } from "./events";
import { connected, followStatus, ready, waiting } from "./status.svelte";

const status = (account_id: string, state: Status["state"], kind: Status["kind"] = "yandex"): Status => ({ account_id, kind, state });

// The backend answers with the statuses set last; the mailboxes change under the plugin as the core's do.
function fakeContext(first: Status[]) {
  let answer: Status[] | Error = first;
  const heard = new Map<string, () => void>();
  const boxes = new SvelteMap([["a", { id: "a", label: "Работа" }]]);
  const backend = vi.fn(async (_command: string) => {
    if (answer instanceof Error) throw answer;
    return answer;
  });
  const ctx = {
    backend,
    onBackend: (event: string, run: () => void) => heard.set(event, run),
    fail: vi.fn(),
    mail: { accounts: () => [...boxes.values()] },
  } as unknown as PluginContext;
  return { ctx, backend, boxes, answer: (next: Status[] | Error) => (answer = next), hear: (event: string) => heard.get(event)?.() };
}

let stop: (() => void) | undefined;
afterEach(() => {
  stop?.();
  stop = undefined;
});

const settled = async () => {
  flushSync();
  await new Promise((done) => setTimeout(done, 0));
};

async function follow(first: Status[]) {
  const made = fakeContext(first);
  stop = followStatus(made.ctx);
  await settled();
  return made;
}

describe("the calendars of the mailboxes", () => {
  it("are asked once the plugin starts", async () => {
    const { backend } = await follow([status("a", "ready", "exchange")]);
    expect(backend).toHaveBeenCalledTimes(1);
    expect(backend).toHaveBeenCalledWith("calendar_status");
    expect(connected()).toBe(true);
  });

  it("are asked again when the backend says they changed", async () => {
    const made = await follow([status("a", "needs_password")]);
    expect(connected()).toBe(false);
    made.answer([status("a", "ready")]);
    made.hear("calendar-changed");
    await settled();
    expect(made.backend).toHaveBeenCalledTimes(2);
    expect(connected()).toBe(true);
  });

  it("are asked again for another set of mailboxes, and not when one of them only changes", async () => {
    const made = await follow([status("a", "ready", "exchange")]);
    made.boxes.set("a", { id: "a", label: "Почта" });
    await settled();
    expect(made.backend).toHaveBeenCalledTimes(1);
    made.answer([status("a", "ready", "exchange"), status("b", "needs_password")]);
    made.boxes.set("b", { id: "b", label: "Яндекс" });
    await settled();
    expect(made.backend).toHaveBeenCalledTimes(2);
    expect(waiting().map((s) => s.account_id)).toEqual(["b"]);
  });

  it("say they are connected while one is ready, and list the ones that wait", async () => {
    const made = await follow([status("a", "ready", "exchange"), status("b", "needs_password"), status("c", "refused")]);
    expect(connected()).toBe(true);
    expect(ready().map((s) => s.account_id)).toEqual(["a"]);
    expect(waiting().map((s) => s.account_id)).toEqual(["b", "c"]);
    made.answer([status("b", "needs_password")]);
    made.hear("calendar-changed");
    await settled();
    expect(connected()).toBe(false);
    expect(ready()).toEqual([]);
  });

  it("keep what was told when an ask fails, and tell of it unless the network blinked", async () => {
    const made = await follow([status("a", "ready")]);
    made.answer(Object.assign(new Error("нет связи"), { kind: "network" }));
    made.hear("calendar-changed");
    await settled();
    expect(connected()).toBe(true);
    expect(made.ctx.fail).not.toHaveBeenCalled();
    const broken = Object.assign(new Error("связка ключей закрыта"), { kind: "keyring" });
    made.answer(broken);
    made.hear("calendar-changed");
    await settled();
    expect(connected()).toBe(true);
    expect(made.ctx.fail).toHaveBeenCalledWith(broken);
  });
});

// Each ask waits until the test answers it or fails it.
function heldContext() {
  const asks: { answer: (list: Status[]) => void; fail: (e: unknown) => void }[] = [];
  const heard = new Map<string, () => void>();
  const ctx = {
    backend: vi.fn(() => new Promise<Status[]>((answer, fail) => asks.push({ answer, fail }))),
    onBackend: (event: string, run: () => void) => heard.set(event, run),
    fail: vi.fn(),
    mail: { accounts: () => [{ id: "a", label: "Работа" }] },
  } as unknown as PluginContext;
  return { ctx, asks, hear: (event: string) => heard.get(event)?.() };
}

describe("the answers to the asks of the calendars", () => {
  it("keep the answer to the last ask when an earlier one comes after it", async () => {
    const made = heldContext();
    stop = followStatus(made.ctx);
    flushSync();
    made.hear("calendar-changed");
    expect(made.asks).toHaveLength(2);
    made.asks[1].answer([status("a", "ready")]);
    await settled();
    made.asks[0].answer([status("a", "needs_password")]);
    await settled();
    expect(connected()).toBe(true);
  });

  it("change nothing and tell of no failure once the plugin stopped", async () => {
    const first = heldContext();
    const stopFirst = followStatus(first.ctx);
    flushSync();
    first.asks[0].answer([status("a", "ready")]);
    await settled();
    first.hear("calendar-changed");
    stopFirst();
    first.asks[1].answer([status("a", "needs_password")]);
    await settled();
    expect(connected()).toBe(true);

    const second = heldContext();
    const stopSecond = followStatus(second.ctx);
    flushSync();
    stopSecond();
    second.asks[0].fail(Object.assign(new Error("связка ключей закрыта"), { kind: "keyring" }));
    await settled();
    expect(second.ctx.fail).not.toHaveBeenCalled();
    expect(connected()).toBe(true);
  });
});
