import type { ListQuery, MessageRow, PluginContext } from "@depesha/plugin-api";
import { PILL_MS, pillStart } from "./map";
import { LETTERS } from "./strings";

// `back`: a snoozed letter comes back; `answer`: the deadline of a wait for an answer.
export type Kind = "back" | "answer";

export type Kinds = Record<Kind, boolean>;

// The plugin view whose list holds a letter of the kind.
export const VIEW: Record<Kind, string> = { back: "snooze", answer: "followups" };

// `at` in ms.
export interface Letter {
  id: number;
  kind: Kind;
  subject: string;
  at: number;
}

// The letters whose pills would overlap in a day, drawn as one pill at the first one's time, `at` in ms.
export interface Pill {
  id: string;
  at: number;
  letters: Letter[];
}

const byTime = (a: Letter, b: Letter) => a.at - b.at || a.id - b.id || a.kind.localeCompare(b.kind);

// Each kind comes from its own list: a snoozed letter that also waits for an answer is in the snoozed
// list only as one coming back. A list may give a row twice when it changes between its pages.
export function lettersOf(snoozed: MessageRow[], waits: MessageRow[]): Letter[] {
  const all = new Map<string, Letter>();
  const add = (kind: Kind, row: MessageRow, at: number) => all.set(`${kind}:${row.id}`, { id: row.id, kind, subject: row.subject, at: at * 1000 });
  for (const row of snoozed) if (row.snoozed_until !== null) add("back", row, row.snoozed_until);
  for (const row of waits) if (row.followup?.status === "waiting") add("answer", row, row.followup.deadline);
  return [...all.values()].sort(byTime);
}

// What the grid shows of the letters: the same key draws nothing anew.
export const lettersKey = (letters: Letter[]) => letters.map((l) => `${l.kind}:${l.id}:${l.at}:${l.subject}`).join("\n");

const sameDay = (a: number, b: number) => new Date(a).toDateString() === new Date(b).toDateString();

// The pills of the range `[from, to)` in ms, in time order. A letter whose pill would overlap the pill
// of the letter before it in the same day joins its pill, so a chain of them is one pill.
export function pillsIn(letters: Letter[], from: number, to: number, kinds: Kinds): Pill[] {
  const pills: Pill[] = [];
  let last: { pill: Pill; at: number } | null = null;
  for (const l of letters.filter((x) => kinds[x.kind] && from <= x.at && x.at < to).sort(byTime)) {
    if (last && sameDay(last.at, l.at) && pillStart(l.at) < pillStart(last.at) + PILL_MS) last.pill.letters.push(l);
    else pills.push({ id: `mail:${l.at}`, at: l.at, letters: [l] });
    last = { pill: pills[pills.length - 1], at: l.at };
  }
  return pills;
}

type Words = Pick<PluginContext, "t" | "plural">;

export const letterLabel = (ctx: Words, l: Letter) => ctx.t(LETTERS[l.kind], { subject: l.subject.trim() || ctx.t(LETTERS.noSubject) });

export const lettersCount = (ctx: Words, n: number) => ctx.plural(n, LETTERS.count);

export const pillLabel = (ctx: Words, p: Pill) => (p.letters.length === 1 ? letterLabel(ctx, p.letters[0]) : lettersCount(ctx, p.letters.length));

// The lists have no range to ask by, so the range is kept here (`pillsIn`), and they are read whole.
const PAGE = 1000;

async function whole(ctx: PluginContext, query: ListQuery): Promise<MessageRow[]> {
  const rows: MessageRow[] = [];
  for (let offset = 0; ; offset += PAGE) {
    const page = await ctx.backend<MessageRow[]>("messages", { query: { ...query, threads: false, limit: PAGE, offset } });
    rows.push(...page);
    if (page.length < PAGE) return rows;
  }
}

export async function lettersAsked(ctx: PluginContext, kinds: Kinds): Promise<Letter[]> {
  const [snoozed, waits] = await Promise.all([kinds.back ? whole(ctx, { snoozed_only: true }) : [], kinds.answer ? whole(ctx, { followups_only: true, followup_status: "active" }) : []]);
  return lettersOf(snoozed, waits);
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
