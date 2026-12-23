// Completion in the search box while typing: the operator being typed ("го" → "год:"),
// then its value: a year with its exact range, a folder alone or with its subfolders,
// a size, a mailbox. Pure functions over the text; the box draws and applies them.

import { roleLabel, size } from "./format";
import { locale, t, tn, type Lang } from "./i18n.svelte";
import { folderOperator, recentYears } from "./largeMail";
import type { FolderRole } from "./types";

/** Operators of the search (query.rs) as the cheat sheet and completion offer them. */
export const OPERATORS: Record<Lang, string[]> = {
  en: ["from:", "to:", "subject:", "has:attachment", "after:", "before:", "in:", "larger:", "smaller:", "older:", "newer:", "year:", "account:", "label:"],
  ru: ["от:", "кому:", "тема:", "есть:вложение", "после:", "до:", "в:", "больше:", "меньше:", "старше:", "новее:", "год:", "ящик:", "метка:"],
};

/** Operators added for large mail: the cheat sheet marks them apart. */
export const NEW_OPERATORS: Record<Lang, string[]> = {
  en: ["larger:", "smaller:", "older:", "newer:", "year:", "in:Folder/*", "account:"],
  ru: ["больше:", "меньше:", "старше:", "новее:", "год:", "в:Папка/*", "ящик:"],
};

/** The cheat sheet under "nothing found": the operators with a sample value where one helps. */
export const OPERATOR_SAMPLES: Record<Lang, string[]> = {
  en: ["from:", "to:", "subject:", "has:attachment", "is:unread", "is:important", "after:2026-09-01", "year:2025", "older:1y", "larger:25M", "in:Folder/*", "account:"],
  ru: ["от:", "кому:", "тема:", "есть:вложение", "это:непрочитанное", "это:важное", "после:2026-09-01", "год:2025", "старше:1г", "больше:25М", "в:Папка/*", "ящик:"],
};

export interface Completion {
  kind: "operator" | "year" | "folder" | "size" | "account" | "label";
  /** What replaces the token being typed. */
  token: string;
  detail: string;
  /** A whole value: a space follows it and the next word starts. */
  done: boolean;
  /** The server's name of a folder shown by its role. */
  title?: string;
}

export interface SuggestContext {
  lang: Lang;
  now: Date;
  folders: { name: string; display_name: string; delimiter: string | null; role?: FolderRole | null }[];
  accounts: { email: string; label?: string }[];
  /** Label names across the mailboxes, for `метка:` (#42, frame 6): optional. */
  labels?: string[];
}

/** The word being typed: from the last space outside quotes to the end. */
export function lastToken(text: string): { start: number; token: string } {
  let quoted = false;
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') quoted = !quoted;
    else if (/\s/.test(c) && !quoted) start = i + 1;
  }
  return { start, token: text.slice(start) };
}

/** The text with the word being typed replaced by `c`. */
export function applyCompletion(text: string, c: Completion): string {
  const { start } = lastToken(text);
  return text.slice(0, start) + c.token + (c.done ? " " : "");
}

const YEAR = new Set(["год", "year"]);
const FOLDER = new Set(["в", "in"]);
const SIZE = new Set(["больше", "larger", "меньше", "smaller"]);
const ACCOUNT = new Set(["ящик", "account", "аккаунт"]);
const LABEL = new Set(["метка", "метки", "label"]);

const MAX = 8;

export function completions(text: string, ctx: SuggestContext): Completion[] {
  const { token } = lastToken(text);
  if (!token) return [];
  const colon = token.indexOf(":");
  if (colon < 0) {
    const word = token.toLowerCase();
    const all = [...OPERATORS[ctx.lang], ...OPERATORS[ctx.lang === "ru" ? "en" : "ru"]];
    return all
      .filter((op) => op.startsWith(word) && op !== word)
      .slice(0, MAX)
      .map((op) => ({ kind: "operator", token: op, detail: "", done: !op.endsWith(":") }));
  }
  const key = token.slice(0, colon);
  const k = key.toLowerCase();
  const value = token.slice(colon + 1).replace(/"/g, "");
  if (YEAR.has(k)) {
    return recentYears(ctx.now, 6)
      .filter((y) => String(y).startsWith(value) && String(y) !== value)
      .map((y) => ({ kind: "year", token: `${key}:${y}`, detail: yearRange(y), done: true }));
  }
  if (SIZE.has(k)) {
    const unit = ctx.lang === "ru" ? "М" : "M";
    return [10, 25, 50, 100]
      .map((mb) => `${mb}${unit}`)
      .filter((v) => v.toLowerCase().startsWith(value.toLowerCase()) && v !== value)
      .map((v) => ({ kind: "size", token: `${key}:${v}`, detail: size(Number.parseInt(v) * 1024 * 1024, 0), done: true }));
  }
  if (ACCOUNT.has(k)) return accountCompletions(key, value, ctx, value);
  if (FOLDER.has(k)) return folderCompletions(key, value.replace(/\/\*$/, ""), ctx);
  if (LABEL.has(k)) return labelCompletions(key, value, ctx, value);
  return [];
}

/** The mailboxes whose address holds `value`, but for the one equal to `typed`. */
export function accountCompletions(key: string, value: string, ctx: SuggestContext, typed?: string): Completion[] {
  const v = value.toLowerCase();
  return ctx.accounts
    .filter((a) => a.email.toLowerCase().includes(v) && a.email !== typed)
    .slice(0, MAX)
    .map((a) => ({ kind: "account", token: `${key}:${a.email}`, detail: a.label ?? "", done: true }));
}

/** The labels whose name holds `value`, but for the one equal to `typed`. */
export function labelCompletions(key: string, value: string, ctx: SuggestContext, typed?: string): Completion[] {
  const v = value.toLowerCase();
  return (ctx.labels ?? [])
    .filter((name) => name.toLowerCase().includes(v) && name !== typed)
    .slice(0, MAX)
    // A name with spaces goes in quotes: the operator's value is one token.
    .map((name) => ({ kind: "label" as const, token: `${key}:${name.includes(" ") ? `"${name}"` : name}`, detail: "", done: true }));
}

// A search for such a word would replace the list and close the letter for half a query.
/** True when the word being typed is an operator with no value yet, or with its values still offered. */
export function awaitsValue(text: string, offered: Completion[]): boolean {
  const { token } = lastToken(text);
  const colon = token.indexOf(":");
  if (colon < 0) return false;
  if (colon === token.length - 1) return true;
  return offered.some((c) => c.kind !== "operator") && !offered.some((c) => c.token === token);
}

/** Each matching folder twice: alone, and with its subfolders when it has any. */
export function folderCompletions(key: string, value: string, ctx: SuggestContext): Completion[] {
  const v = value.toLowerCase();
  const names = new Map<string, SuggestContext["folders"][number]>();
  for (const f of ctx.folders) if (!names.has(f.name)) names.set(f.name, f);
  const out: Completion[] = [];
  const lang = key.toLowerCase() === "in" ? "en" : "ru";
  for (const [name, f] of names) {
    // The search takes a role's word for its folder (store.rs role_word), so the sidebar's name serves.
    const shown = f.role ? roleLabel(f.role) : f.display_name;
    const title = f.role ? f.display_name : undefined;
    if (![name, f.display_name, shown].some((n) => n.toLowerCase().includes(v))) continue;
    if (out.some((c) => c.token === folderOperator(shown, false, lang))) continue;
    const prefix = f.delimiter ? name + f.delimiter : null;
    const inside = prefix ? [...names.keys()].filter((n) => n.startsWith(prefix)).length : 0;
    out.push({ kind: "folder", token: folderOperator(shown, false, lang), detail: t("suggest.folderOnly"), done: true, title });
    if (inside) out.push({ kind: "folder", token: folderOperator(shown, true, lang), detail: tn("suggest.folderTree", inside), done: true, title });
    if (out.length >= MAX) break;
  }
  return out.slice(0, MAX);
}

/** "1 Jan 2024 — 31 Dec 2024 inclusive": the exact range `year:` searches. */
export function yearRange(year: number): string {
  const f = new Intl.DateTimeFormat(locale(), { day: "numeric", month: "short", year: "numeric" });
  return t("suggest.yearRange", { from: f.format(new Date(year, 0, 1)), to: f.format(new Date(year, 11, 31)) });
}
