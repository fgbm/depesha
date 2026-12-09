import type { ListQuery, MessageRow, PluginContext } from "@depesha/plugin-api";
import { LETTERS } from "./strings";

// `back`: a snoozed letter comes back; `answer`: the deadline of a wait for an answer.
export type Kind = "back" | "answer";

export type Kinds = Record<Kind, boolean>;

// The plugin view whose list holds a letter of the kind.
export const VIEW: Record<Kind, string> = { back: "snooze", answer: "followups" };

export interface Letter {
  id: number;
  kind: Kind;
  subject: string;
}

// The letters of one local minute, `at` in ms: one pill in the grid.
export interface Pill {
  id: string;
  at: number;
  letters: Letter[];
}

// Unix seconds. A wait answered or closed has no deadline to show.
function moments(row: MessageRow, kinds: Kinds): { kind: Kind; at: number }[] {
  const list: { kind: Kind; at: number }[] = [];
  if (kinds.back && row.snoozed_until !== null) list.push({ kind: "back", at: row.snoozed_until });
  if (kinds.answer && row.followup?.status === "waiting") list.push({ kind: "answer", at: row.followup.deadline });
  return list;
}

// The pills of the range `[from, to)` in ms, in time order. A letter both lists give counts once.
export function pillsIn(rows: MessageRow[], from: number, to: number, kinds: Kinds): Pill[] {
  const seen = new Set<number>();
  const byMinute = new Map<number, Letter[]>();
  for (const row of rows) {
    if (seen.has(row.id)) continue;
    seen.add(row.id);
    for (const { kind, at } of moments(row, kinds)) {
      const ms = at * 1000;
      if (ms < from || ms >= to) continue;
      const minute = new Date(ms).setSeconds(0, 0);
      byMinute.set(minute, [...(byMinute.get(minute) ?? []), { id: row.id, kind, subject: row.subject }]);
    }
  }
  return [...byMinute].sort(([a], [b]) => a - b).map(([at, letters]) => ({ id: `mail:${at}`, at, letters }));
}

type Words = Pick<PluginContext, "t" | "plural">;

export const letterLabel = (ctx: Words, l: Letter) => ctx.t(LETTERS[l.kind], { subject: l.subject.trim() || ctx.t(LETTERS.noSubject) });

export const lettersCount = (ctx: Words, n: number) => ctx.plural(n, LETTERS.count);

export const pillLabel = (ctx: Words, p: Pill) => (p.letters.length === 1 ? letterLabel(ctx, p.letters[0]) : lettersCount(ctx, p.letters.length));

// The lists have no range to ask by, so the range is kept here (`pillsIn`).
const LIMIT = 1000;

export async function lettersAsked(ctx: PluginContext, kinds: Kinds): Promise<MessageRow[]> {
  const list = (query: ListQuery) => ctx.backend<MessageRow[]>("messages", { query: { ...query, threads: false, limit: LIMIT } });
  const lists = await Promise.all([kinds.back ? list({ snoozed_only: true }) : [], kinds.answer ? list({ followups_only: true, followup_status: "active" }) : []]);
  return lists.flat();
}

const hearing = new WeakMap<PluginContext, Set<() => void>>();

// `counters-changed` comes after a snooze, a change of a wait, the scheduler and every sync. The
// subscription of `ctx.onBackend` lasts as long as the plugin, a grid only while its page is shown:
// one subscription for the plugin, and each grid hears it until it goes.
export function onChanged(ctx: PluginContext, run: () => void): () => void {
  let heard = hearing.get(ctx);
  if (!heard) {
    const all = new Set<() => void>();
    ctx.onBackend("counters-changed", () => all.forEach((f) => f()));
    hearing.set(ctx, all);
    heard = all;
  }
  heard.add(run);
  const own = heard;
  return () => own.delete(run);
}
