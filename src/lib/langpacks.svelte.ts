// Language packs (#3): installed JSON files of interface strings. The backend checks their shape;
// here they are matched with the English keys, so a pack never shows a key or a placeholder
// the interface does not have.

import { api } from "./api";
import { en, type Plural } from "./locales/en";
import type { LanguagePack, LanguagePackInfo, PackString } from "./generated/types";

type Key = keyof typeof en;

export interface Accepted {
  id: string;
  locale: string;
  strings: Partial<Record<Key, string | Plural>>;
  translated: number;
  total: number;
}

const placeholders = (s: string) => new Set([...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]));

function textsOf(v: string | Plural | PackString): string[] {
  return typeof v === "string" ? [v] : Object.values(v).filter((s): s is string => typeof s === "string");
}

/** Placeholders a translation may use: those of the English text; a plural count is always there. */
function allowed(key: Key): Set<string> {
  const v = en[key];
  const names = new Set(textsOf(v).flatMap((s) => [...placeholders(s)]));
  if (typeof v !== "string") names.add("n");
  return names;
}

/** The pack's locale if `Intl` takes it: one it refuses would throw in every date and plural. */
function usableLocale(tag: string): string {
  try {
    new Intl.PluralRules(tag);
    new Intl.DateTimeFormat(tag);
    return tag;
  } catch {
    // The backend checks the tag; an engine may still know less than it.
    return "en-GB";
  }
}

/** The strings of a pack the interface can show: known keys whose placeholders English has too. */
export function accept(pack: LanguagePack): Accepted {
  const strings: Accepted["strings"] = {};
  for (const [key, value] of Object.entries(pack.strings)) {
    if (!Object.hasOwn(en, key) || value === undefined) continue;
    const ok = allowed(key as Key);
    if (textsOf(value).every((s) => [...placeholders(s)].every((p) => ok.has(p)))) {
      strings[key as Key] = value as string | Plural;
    }
  }
  return {
    id: pack.id,
    locale: usableLocale(pack.locale),
    strings,
    translated: Object.keys(strings).length,
    total: Object.keys(en).length,
  };
}

class LanguagePacks {
  list = $state<LanguagePackInfo[]>([]);

  async refresh() {
    this.list = (await api.languagePacks()) ?? [];
  }
}

/** The installed packs, for the language choice and the list in Settings. */
export const languagePacks = new LanguagePacks();
