// Interface language: English, Russian, or an installed language pack (#3) over English. `t`
// reads reactive state, so every template and $derived that uses it follows a switch at once.

import { en, type Plural } from "./locales/en";
import { ru } from "./locales/ru";
import { accept, type Accepted } from "./langpacks.svelte";
import type { LanguagePack } from "./generated/types";

/** The built-in languages. With a pack, `lang` is `en`: tables of words a pack has no say in stay English. */
export type Lang = "en" | "ru";
export type Key = keyof typeof en;
type Params = Record<string, string | number>;

class I18n {
  lang = $state<Lang>("en");
  pack = $state.raw<Accepted | null>(null);
}

export const i18n = new I18n();

const dicts = { en, ru } as const;

function fill(s: string, params?: Params): string {
  return params ? s.replace(/\{(\w+)\}/g, (m, k: string) => (k in params ? String(params[k]) : m)) : s;
}

/** Text for `key` with `{name}` placeholders filled in. */
export function t(key: Key, params?: Params): string {
  const v = i18n.pack?.strings[key] ?? dicts[i18n.lang][key] ?? en[key];
  return fill(typeof v === "string" ? v : v.other, params);
}

/** Plural text for `n`: `{n}` and other placeholders filled in. */
export function tn(key: Key, n: number, params?: Params): string {
  const v = (i18n.pack?.strings[key] ?? dicts[i18n.lang][key] ?? en[key]) as string | Plural;
  if (typeof v === "string") return fill(v, { n, ...params });
  const form = new Intl.PluralRules(i18n.pack?.locale ?? i18n.lang).select(n) as keyof Plural;
  return fill(v[form] ?? v.other, { n, ...params });
}

/** BCP 47 locale for Intl date and number formats. */
export function locale(): string {
  return i18n.pack?.locale ?? (i18n.lang === "ru" ? "ru-RU" : "en-GB");
}

/** Shows the interface in a pack's language, over English; `null` goes back to the built-in one. */
export function usePack(pack: LanguagePack | null) {
  i18n.pack = pack ? accept(pack) : null;
  if (pack) i18n.lang = "en";
}
