import { keyText, type PluginContext, type Text } from "@depesha/plugin-api";
import { S } from "./strings";

// What a call changed apart from the mail; `mailbox` is an address and `keys` are saved names (`Mod+k`). `fields` of a
// sign-in names a password and never holds one.
export type SetNote =
  | { what: "settings"; settings: string[]; plugins: { id: string; on: boolean }[] }
  | { what: "signature"; mailbox: string; name: string; change: "added" | "changed" | "deleted" }
  | { what: "rule"; email: string }
  | { what: "keys"; command: string; title: string; keys: string[] }
  | { what: "mailbox"; mailbox: string; fields: string[] }
  | { what: "mailbox_added"; mailbox: string }
  | { what: "mailbox_sign_in"; mailbox: string; fields: string[] }
  | { what: "mailbox_removed"; mailbox: string };

export interface Entry {
  id: number;
  at: number;
  client: string;
  tool: string;
  mailbox: string | null;
  letters: number;
  // `allowed`: the user said yes to its question and it did its work; `no_right`: the client lacks the tool's right.
  outcome: "done" | "refused" | "failed" | "undone" | "declined" | "unanswered" | "allowed" | "no_right";
  undo: number | null;
  // A sent letter's first recipient and how many others; null for anything else.
  to: { first: string; more: number } | null;
  // Null for a refused call, a call that changed nothing, or a read.
  set: SetNote | null;
}

type Say = Pick<PluginContext, "t" | "plural" | "lang" | "settingName" | "pluginName" | "mailboxFieldName">;

// A toast puts the agent's name in front with `{client}`; the journal has it in a column of its own.
export interface SetWords {
  one: Text;
  many: Text;
  added: Text;
  changed: Text;
  deleted: Text;
  rule: Text;
  keys: Text;
  mailbox: Text;
  mailbox_added: Text;
  mailbox_sign_in: Text;
  mailbox_removed: Text;
}

const DID_SET: SetWords = {
  one: S.didSetOne,
  many: S.didSetMany,
  added: S.didSigAdded,
  changed: S.didSigChanged,
  deleted: S.didSigDeleted,
  rule: S.didRule,
  keys: S.didKeys,
  mailbox: S.didMailbox,
  mailbox_added: S.didMailboxAdded,
  mailbox_sign_in: S.didSignIn,
  mailbox_removed: S.didMailboxRemoved,
};

// `ctx.mailboxFieldName` names only a mailbox's own fields: the parts of its sign-in are in the plugin's words.
const PARTS: Partial<Record<string, Text>> = { password: S.partPassword, username: S.partLogin, imap: S.partImap, smtp: S.partSmtp, exchange_server: S.partExchange };

function fieldsText(set: Extract<SetNote, { fields: string[] }>, ctx: Say): string {
  if (set.what === "mailbox") return set.fields.map((f) => ctx.t(S.setItem, { name: ctx.mailboxFieldName(f) ?? f })).join(", ");
  return set.fields.map((f) => ctx.t(PARTS[f] ?? { ru: f, en: f })).join(", ");
}

/** A change of the settings, a signature, a contact rule, the keys or a mailbox in words; a setting, plugin or field without a name stays as its key or id. */
export function setText(set: SetNote, ctx: Say, words: SetWords, params: Record<string, string> = {}): string {
  switch (set.what) {
    case "settings": {
      const items = [
        ...set.settings.map((key) => ctx.t(S.setItem, { name: ctx.settingName(key) ?? key })),
        ...set.plugins.map((p) => ctx.t(p.on ? S.pluginOn : S.pluginOff, { name: ctx.pluginName(p.id) ?? p.id })),
      ];
      return ctx.t(items.length === 1 ? words.one : words.many, { ...params, items: items.join(", ") });
    }
    case "signature":
      return ctx.t(words[set.change], { ...params, name: set.name });
    case "rule":
      return ctx.t(words.rule, { ...params, email: set.email });
    case "keys":
      return ctx.t(words.keys, { ...params, title: set.title, keys: set.keys.map((k) => keyText(k, ctx.lang())).join(", ") || ctx.t(S.noKey) });
    case "mailbox":
    case "mailbox_sign_in":
      return ctx.t(words[set.what], { ...params, mailbox: set.mailbox, items: fieldsText(set, ctx) });
    case "mailbox_added":
    case "mailbox_removed":
      return ctx.t(words[set.what], { ...params, mailbox: set.mailbox });
  }
}

// What a tool apart from the mail says of a call that changed nothing: a read, a refusal or a no-op. A tool that asks
// the user first says it wanted to when the user said no or did not answer.
const UNCHANGED: Partial<Record<string, Text | { wanted: Text; tried: Text }>> = {
  read_settings: S.didReadSettings,
  change_settings: S.didSetNone,
  write_signature: S.didSigNone,
  delete_signature: S.didSigDeleteNone,
  set_contact_rule: S.didRuleNone,
  read_keys: S.didReadKeys,
  change_keys: S.didKeysNone,
  read_mailbox: S.didReadMailbox,
  change_mailbox: S.didMailboxNone,
  add_mailbox: S.didMailboxAddNone,
  change_mailbox_sign_in: { wanted: S.didSignInWanted, tried: S.didSignInNone },
  remove_mailbox: { wanted: S.didRemoveWanted, tried: S.didRemoveNone },
};

const did = (o: Entry["outcome"]) => o === "done" || o === "allowed";
const wanted = (o: Entry["outcome"]) => o === "declined" || o === "unanswered";

function unchangedText(entry: Entry): Text | undefined {
  const words = UNCHANGED[entry.tool];
  return words && "wanted" in words ? words[wanted(entry.outcome) ? "wanted" : "tried"] : words;
}

function sent(entry: Entry, ctx: Say): string {
  if (!did(entry.outcome)) return ctx.t(wanted(entry.outcome) ? S.didSendWanted : S.didSendTried);
  if (!entry.to) return ctx.t(S.didSend);
  const { first, more } = entry.to;
  return ctx.t(S.didSendTo, { to: more > 0 ? ctx.t(S.andMore, { to: first, n: more }) : first });
}

function erased(entry: Entry, ctx: Say): string {
  if (entry.letters > 0 && did(entry.outcome)) return ctx.plural(entry.letters, S.didErase);
  if (entry.letters > 0 && wanted(entry.outcome)) return ctx.t(S.didEraseWanted, { count: ctx.plural(entry.letters, S.letters) });
  return ctx.t(S.didEraseNone);
}

/** What an agent did, in words; a tool this list does not know stays as its own name. */
export function what(entry: Entry, ctx: Say): string {
  if (entry.set) return setText(entry.set, ctx, DID_SET);
  const unchanged = unchangedText(entry);
  if (unchanged) return ctx.t(unchanged);
  switch (entry.tool) {
    case "list_mailboxes":
      return ctx.t(S.didMailboxes);
    case "search_letters":
      return entry.letters === 0 ? ctx.t(S.didSearchNone) : ctx.plural(entry.letters, S.didSearch);
    case "read_letter":
      return ctx.t(S.didRead);
    case "read_thread":
      return ctx.plural(entry.letters, S.didThread);
    case "read_attachment":
      return ctx.t(S.didAttachment);
    case "mark_letters":
      return entry.letters === 0 ? ctx.t(S.didMarkNone) : ctx.plural(entry.letters, S.didMark);
    case "move_letters":
      return entry.letters === 0 ? ctx.t(S.didMoveNone) : ctx.plural(entry.letters, S.didMove);
    case "snooze_letters":
      return entry.letters === 0 ? ctx.t(S.didSnoozeNone) : ctx.plural(entry.letters, S.didSnooze);
    case "write_draft":
      return ctx.t(entry.letters === 0 ? S.didDraftNone : S.didDraft);
    // A declined or unanswered call may still count what it asked for.
    case "delete_drafts":
      return entry.letters > 0 && (did(entry.outcome) || entry.outcome === "undone") ? ctx.plural(entry.letters, S.didDeleteDrafts) : ctx.t(S.didDeleteDraftsNone);
    case "delete_forever":
      return erased(entry, ctx);
    case "send_draft":
      return sent(entry, ctx);
    case "undo":
      return ctx.t(S.didUndo);
    default:
      return entry.tool;
  }
}

const RESULT: Record<Entry["outcome"], Text> = {
  done: S.done,
  refused: S.refused,
  failed: S.failedResult,
  undone: S.undoneResult,
  declined: S.declinedResult,
  unanswered: S.unansweredResult,
  allowed: S.allowedResult,
  no_right: S.noRightResult,
};

export function result(outcome: Entry["outcome"], ctx: Say): string {
  return ctx.t(RESULT[outcome]);
}

/** «5 мин назад» for the list of agents; `at` and `now` are unix seconds. */
export function ago(at: number, now: number, ctx: Say): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60));
  if (minutes < 1) return ctx.t(S.justNow);
  if (minutes < 60) return ctx.t(S.agoMinutes, { n: minutes });
  if (minutes < 1440) return ctx.t(S.agoHours, { n: Math.floor(minutes / 60) });
  return ctx.t(S.agoDays, { n: Math.floor(minutes / 1440) });
}

interface Named {
  id: string;
  email: string;
  display_name: string;
  label?: string;
}

/** The name the user knows a mailbox by. */
export function mailboxName(a: Named): string {
  return a.label || a.display_name || a.email;
}
