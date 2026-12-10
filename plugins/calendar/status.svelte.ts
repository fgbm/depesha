import { untrack } from "svelte";
import type { PluginContext } from "@depesha/plugin-api";
import { calendarStatus, type Status } from "./events";

// The calendars of the mailboxes as the backend told last. The page's entry, the card's note, the
// grid and its quiet line read them; a window has one plugin, so the module keeps them.
let told = $state.raw<Status[]>([]);

export const ready = () => told.filter((s) => s.state === "ready");
export const connected = () => told.some((s) => s.state === "ready");
// A mailbox of a calendar kind counts whatever its state, one waiting for its password or consent too.
export const possible = () => told.length > 0;
export const waiting = () => told.filter((s) => s.state !== "ready");

// Asked at the start, for another set of mailboxes, and on the backend's word. Only the answer to
// the last ask counts, and none after the stop. A failed ask keeps what was told. A blip of the
// network is not worth a toast, so only the other errors are shown. Returns what stops it.
export function followStatus(ctx: PluginContext): () => void {
  let asked = 0;
  const ask = () => {
    const n = ++asked;
    calendarStatus(ctx).then(
      (list) => {
        if (n === asked) told = list;
      },
      (e: unknown) => {
        if (n === asked && (e as { kind?: string } | null)?.kind !== "network") ctx.fail(e);
      },
    );
  };
  ctx.onBackend("calendar-changed", ask);
  let ids: string | null = null;
  const unfollow = $effect.root(() => {
    $effect(() => {
      const now = ctx.mail
        .accounts()
        .map((a) => a.id)
        .sort()
        .join(" ");
      if (now === ids) return;
      ids = now;
      untrack(ask);
    });
  });
  return () => {
    asked++;
    unfollow();
  };
}
