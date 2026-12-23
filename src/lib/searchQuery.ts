// The search text is the only store of a query: the chips and the words of the box are
// read from it here and written back into it. What counts as a condition is what the
// core's parser takes for one (crates/depesha-core/src/query.rs).

import { roleLabel, size } from "./format";
import { locale, t, type Key, type Lang } from "./i18n.svelte";
import { recentYears } from "./largeMail";
import { findPerson, type Person } from "./people";
import { accountCompletions, folderCompletions, labelCompletions, OPERATORS, yearRange, type SuggestContext } from "./searchSuggest";
import type { FolderRole } from "./types";

export type CondKey = "from" | "to" | "subject" | "files" | "unread" | "flagged" | "important" | "when" | "size" | "folder" | "account" | "label";

export interface Cond {
  key: CondKey;
  /** As typed, a missing closing quote added. */
  token: string;
  /** Without the query's quotes. */
  value: string;
}

export interface CondContext extends SuggestContext {
  people: Person[];
  /** The size of a large letter, MB. */
  threshold: number;
}

export interface CondOption {
  token: string;
  title: string;
  detail: string;
  /** The server's name of a folder shown by its role. */
  server?: string;
  /** The typed filter itself, not something found by it. */
  literal?: boolean;
}

/** The operator of a date or size condition. */
export type CondOp = "after" | "before" | "newer" | "older" | "year" | "larger" | "smaller";

const KEYS: Record<string, CondKey | CondOp | "has" | "is"> = {
  from: "from", "от": "from",
  to: "to", "кому": "to",
  subject: "subject", "тема": "subject",
  has: "has", "есть": "has",
  is: "is", "это": "is",
  before: "before", "до": "before",
  after: "after", "после": "after", "с": "after",
  older: "older", "старше": "older",
  newer: "newer", "новее": "newer", "моложе": "newer",
  year: "year", "год": "year",
  larger: "larger", "больше": "larger",
  smaller: "smaller", "меньше": "smaller",
  in: "folder", "в": "folder",
  account: "account", "ящик": "account", "аккаунт": "account",
  label: "label", "метка": "label", "метки": "label",
};

const HAS = new Set(["attachment", "вложение", "вложения"]);
const IS: Record<string, CondKey> = {
  unread: "unread", "непрочитанное": "unread", "непрочитанные": "unread",
  flagged: "flagged", starred: "flagged", "флаг": "flagged", "сфлагом": "flagged",
  important: "important", "важное": "important", "важные": "important",
};
const FLAG_TOKENS: Record<Lang, Partial<Record<CondKey, string>>> = {
  en: { unread: "is:unread", flagged: "is:flagged", important: "is:important" },
  ru: { unread: "это:непрочитанное", flagged: "это:флаг", important: "это:важное" },
};

interface Token {
  raw: string;
  /** As the core reads it: quotes gone, but for those of an address (`"a b"@x`). */
  cooked: string;
}

/** Splits as `tokens()` of the core does. */
function scan(text: string): Token[] {
  const out: Token[] = [];
  let raw = "";
  let cooked = "";
  let quoted = false;
  let keep = false;
  const push = () => {
    // An unclosed quote would swallow whatever is joined after the token.
    if (raw) out.push({ raw: quoted ? `${raw}"` : raw, cooked });
    raw = cooked = "";
  };
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      if (!quoted) {
        const close = text.indexOf('"', i + 1);
        keep = close >= 0 && text[close + 1] === "@";
      }
      quoted = !quoted;
      raw += c;
      if (keep) cooked += c;
      if (!quoted) keep = false;
    } else if (!quoted && /\p{White_Space}/u.test(c)) {
      push();
    } else {
      raw += c;
      cooked += c;
    }
  }
  push();
  return out;
}

/** `YYYY-MM-DD` or `DD.MM.YYYY` as local midnight. */
function day(value: string): Date | null {
  const iso = /^(\d{1,4})-(\d{1,2})-(\d{1,2})$/.exec(value);
  const dotted = /^(\d{1,2})\.(\d{1,2})\.(\d{1,4})$/.exec(value);
  const parts = iso ? [iso[1], iso[2], iso[3]] : dotted ? [dotted[3], dotted[2], dotted[1]] : null;
  if (!parts) return null;
  const [y, m, d] = parts.map(Number);
  const date = new Date(2000, 0, 1);
  date.setFullYear(y, m - 1, d);
  return date.getMonth() === m - 1 && date.getDate() === d ? date : null;
}

const AGE = /^(\d+)(d|д|w|н|m|м|мес|y|г|л)$/;

function isAge(value: string): boolean {
  const m = AGE.exec(value.toLowerCase());
  // Past some 200 000 years the core's calendar gives up.
  return !!m && Number(m[1]) * ({ d: 1, д: 1, w: 7, н: 7, y: 366, г: 366, л: 366 }[m[2]] ?? 31) < 7e7;
}

function isYear(value: string): boolean {
  return /^\+?\d+$/.test(value) && Number(value) >= 1970 && Number(value) <= 9999;
}

const UNITS: Record<string, number> = {
  "": 1, b: 1, "б": 1,
  k: 2 ** 10, kb: 2 ** 10, "к": 2 ** 10, "кб": 2 ** 10,
  m: 2 ** 20, mb: 2 ** 20, "м": 2 ** 20, "мб": 2 ** 20,
  g: 2 ** 30, gb: 2 ** 30, "г": 2 ** 30, "гб": 2 ** 30,
};

function bytes(value: string): number | null {
  const [, number, unit] = /^([\d.,]*)([\s\S]*)$/.exec(value)!;
  const n = number.replace(/,/g, ".");
  const factor = UNITS[unit.toLowerCase()];
  return /^(\d+(\.\d*)?|\.\d+)$/.test(n) && factor !== undefined && Number.isFinite(Number(n)) ? Math.round(Number(n) * factor) : null;
}

/** The operator and value of a token, when the core takes it for a condition. */
function parse(cooked: string): { key: CondKey; op: string; value: string } | null {
  const colon = cooked.indexOf(":");
  const value = cooked.slice(colon + 1);
  const name = cooked.slice(0, Math.max(colon, 0)).toLowerCase();
  if (!value || !Object.hasOwn(KEYS, name)) return null;
  const op = KEYS[name];
  const is = (key: CondKey, ok = true) => (ok ? { key, op, value } : null);
  switch (op) {
    case "has":
      return is("files", HAS.has(value.toLowerCase()));
    case "is": {
      const flag = value.toLowerCase();
      return Object.hasOwn(IS, flag) ? is(IS[flag]) : null;
    }
    case "before":
    case "after":
      return is("when", day(value) !== null);
    case "older":
    case "newer":
      return is("when", isAge(value));
    case "year":
      return is("when", isYear(value));
    case "larger":
    case "smaller":
      return is("size", bytes(value) !== null);
    default:
      return is(op);
  }
}

/** The free words, in their order and with their quotes, apart from the conditions. */
export function splitQuery(text: string): { words: string; conds: Cond[] } {
  const words: string[] = [];
  const conds: Cond[] = [];
  for (const { raw, cooked } of scan(text)) {
    const p = parse(cooked);
    if (p) conds.push({ key: p.key, token: raw, value: p.value });
    else words.push(raw);
  }
  return { words: words.join(" "), conds };
}

export function joinQuery(words: string, conds: Cond[]): string {
  return [...conds.map((c) => c.token), words].filter(Boolean).join(" ");
}

// A lower and an upper bound of a date or a size live together.
const bound = (c: Cond) => (c.key === "when" || c.key === "size" ? c.token.slice(0, c.token.indexOf(":")).toLowerCase() : "");

/** The query of a box holding `typed` over the search `current`: its conditions stay unless typed anew. */
export function addTyped(current: string, typed: string): string {
  const next = splitQuery(typed);
  const kept = splitQuery(current).conds.filter((h) => !next.conds.some((n) => n.key === h.key && bound(n) === bound(h)));
  return joinQuery(next.words, [...kept, ...next.conds]);
}

/** The condition a token names before its colon, finished or not. */
export function typedOperator(token: string): { key: CondKey; value: string } | null {
  const colon = token.indexOf(":");
  const name = token.slice(0, Math.max(colon, 0)).toLowerCase();
  if (!Object.hasOwn(KEYS, name)) return null;
  const op = KEYS[name];
  const key: CondKey =
    op === "has" ? "files" : op === "is" ? "unread" : op === "larger" || op === "smaller" ? "size" : op === "after" || op === "before" || op === "older" || op === "newer" || op === "year" ? "when" : op;
  return { key, value: token.slice(colon + 1).replace(/"/g, "") };
}

/** The query with every condition of `key` replaced by `token`, or removed when null. */
export function withCond(text: string, key: CondKey, token: string | null): string {
  const { words, conds } = splitQuery(text);
  const at = conds.findIndex((c) => c.key === key);
  const rest = conds.filter((c) => c.key !== key);
  if (token !== null) rest.splice(at < 0 ? rest.length : at, 0, { key, token, value: "" });
  return joinQuery(words, rest);
}

/** The operator of `lang` standing where `en` stands among the English ones. */
function operator(en: string, lang: Lang): string {
  return OPERATORS[lang][OPERATORS.en.indexOf(en)];
}

function quoted(value: string): string {
  const bare = value.replace(/"/g, "");
  return /\s/.test(bare) ? `"${bare}"` : bare;
}

/** A condition as written in `lang`; `op` picks the operator of a date or a size. */
export function condToken(key: CondKey, value: string, lang: Lang, op?: CondOp): string {
  if (key === "files") return operator("has:attachment", lang);
  const flag = FLAG_TOKENS[lang][key];
  if (flag) return flag;
  const name = op ?? (key === "when" ? "after" : key === "size" ? "larger" : key === "folder" ? "in" : key);
  return operator(`${name}:`, lang) + quoted(value);
}

function dateText(date: Date): string {
  const parts = new Intl.DateTimeFormat(locale(), { day: "numeric", month: "short", year: "numeric" }).formatToParts(date);
  const part = (type: string) => parts.find((p) => p.type === type)!.value.replace(".", "");
  return `${part("day")} ${part("month")} ${part("year")}`;
}

function sizeText(n: number): string {
  const unit = [2 ** 30, 2 ** 20, 2 ** 10].find((u) => n >= u) ?? 1;
  return size(n, n % unit === 0 ? 0 : undefined);
}

const PERIODS: { age: RegExp; value: string; unit: Record<Lang, string>; title: Key }[] = [
  { age: /^(7(d|д)|1(w|н))$/, value: "7", unit: { en: "d", ru: "д" }, title: "search.cond.week" },
  { age: /^1(m|м|мес)$/, value: "1", unit: { en: "m", ru: "м" }, title: "search.cond.month" },
  { age: /^(1(y|г|л)|12(m|м|мес))$/, value: "1", unit: { en: "y", ru: "г" }, title: "search.cond.lastYear" },
];

function whenText(op: string, value: string): string {
  if (op === "year") return value;
  if (op === "after") return t("search.cond.since", { date: dateText(day(value)!) });
  if (op === "before") return t("search.cond.before", { date: dateText(day(value)!) });
  if (op === "older") return t("search.cond.older", { age: value });
  const period = PERIODS.find((p) => p.age.test(value.toLowerCase()));
  return period ? t(period.title) : t("search.cond.newer", { age: value });
}

/** The person all the alternatives of an address value belong to. */
function contactName(value: string, people: Person[]): string {
  const found = value.split("|").filter(Boolean).map((a) => findPerson(people, a));
  const one = found[0];
  return one?.name && found.every((p) => p === one) ? one.name : value;
}

/** A folder as the sidebar names it; the value may be its name or its role's word. */
function folderName(value: string, ctx: CondContext): string {
  const tree = value.length > 2 && value.endsWith("/*");
  const name = tree ? value.slice(0, -2) : value;
  const want = name.toLowerCase();
  const found = ctx.folders.find((f) => f.name.toLowerCase() === want || f.display_name.toLowerCase() === want);
  // The role words of the core (store.rs role_word) are the role ids and the sidebar's names.
  const role: FolderRole | undefined = found?.role ?? ctx.folders.find((f) => f.role && (f.role === want || roleLabel(f.role).toLowerCase() === want))?.role ?? undefined;
  const shown = role ? roleLabel(role) : (found?.display_name ?? name);
  return tree ? t("search.cond.tree", { folder: shown }) : shown;
}

/** What a chip says: the condition's name, shown muted, and its value ("" for a flag). */
export function condLabel(cond: Cond, ctx: CondContext): { name: string; value: string } {
  const name = t(`search.cond.${cond.key}`);
  const p = parse(scan(cond.token)[0].cooked)!;
  switch (cond.key) {
    case "from":
    case "to":
      return { name, value: contactName(p.value, ctx.people) };
    case "folder":
      return { name, value: folderName(p.value, ctx) };
    case "when":
      return { name, value: whenText(p.op, p.value) };
    case "size":
      return { name, value: t(`search.cond.${p.op as "larger" | "smaller"}`, { size: sizeText(bytes(p.value)!) }) };
    case "files":
    case "unread":
    case "flagged":
    case "important":
      return { name, value: "" };
    default:
      return { name, value: p.value };
  }
}

/** A query in words, for the recent searches. */
export function describe(text: string, ctx: CondContext): string {
  const { words, conds } = splitQuery(text);
  const said = conds.map((c) => {
    const { name, value } = condLabel(c, ctx);
    if (!value) return name.toLowerCase();
    return c.key === "when" || c.key === "size" ? value : `${name.toLowerCase()}: ${value}`;
  });
  return [words, ...said].filter(Boolean).join(", ");
}

const MAX = 8;

function capital(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

function contactOptions(key: "from" | "to", filter: string, ctx: CondContext): CondOption[] {
  const v = filter.toLowerCase();
  const addresses = (p: Person) => p.emails.map((a) => a.email);
  const found = ctx.people
    .filter((p) => !p.hidden && [p.name, ...addresses(p)].some((s) => s.toLowerCase().includes(v)))
    .sort((a, b) => b.uses - a.uses);
  const out: CondOption[] = found.slice(0, MAX).map((p) => ({
    token: condToken(key, addresses(p).join("|"), ctx.lang),
    title: p.name || p.email,
    detail: p.name ? p.email : "",
  }));
  const exact = found.some((p) => [p.name, ...addresses(p)].some((s) => s.toLowerCase() === v));
  if (filter && !exact) out.push({ token: condToken(key, filter, ctx.lang), title: filter, detail: "", literal: true });
  return out;
}

function whenOptions(filter: string, ctx: CondContext): CondOption[] {
  const option = (op: CondOp, value: string, detail = "") => ({
    token: condToken("when", value, ctx.lang, op),
    title: capital(whenText(op, value)),
    detail,
  });
  if (day(filter)) return [option("after", filter), option("before", filter)];
  if (isYear(filter)) return [option("year", filter, yearRange(Number(filter)))];
  const all = [
    ...PERIODS.map((p) => option("newer", p.value + p.unit[ctx.lang])),
    ...recentYears(ctx.now, 4).map((y) => option("year", String(y), yearRange(y))),
  ];
  return all.filter((o) => o.title.toLowerCase().includes(filter.toLowerCase()));
}

function sizeOptions(ctx: CondContext): CondOption[] {
  const unit = ctx.lang === "ru" ? "М" : "M";
  return [...new Set([ctx.threshold, 10, 25, 50, 100])].map((mb) => ({
    token: condToken("size", `${mb}${unit}`, ctx.lang),
    title: capital(t("search.cond.larger", { size: sizeText(mb * 2 ** 20) })),
    detail: "",
  }));
}

/** The choices for one condition, narrowed by what is typed in the picker. */
export function condOptions(key: CondKey, filter: string, ctx: CondContext): CondOption[] {
  const typed = filter.trim();
  switch (key) {
    case "from":
    case "to":
      return contactOptions(key, typed, ctx);
    case "when":
      return whenOptions(typed, ctx);
    case "size":
      return sizeOptions(ctx);
    case "subject":
      return typed ? [{ token: condToken(key, typed, ctx.lang), title: typed, detail: "" }] : [];
    case "folder":
    case "account":
    case "label": {
      const op = operator(key === "folder" ? "in:" : `${key}:`, ctx.lang).slice(0, -1);
      const list = key === "folder" ? folderCompletions : key === "account" ? accountCompletions : labelCompletions;
      return list(op, typed, ctx).map((c) => {
        const value = splitQuery(c.token).conds[0].value;
        const title = key === "folder" ? folderName(value.replace(/(?<=.)\/\*$/, ""), ctx) : value;
        return { token: c.token, title, detail: c.detail, server: c.title };
      });
    }
    default:
      return [];
  }
}
