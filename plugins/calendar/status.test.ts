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
