import type { PluginContext, Text } from "@depesha/plugin-api";

type Forms = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };

// A few names as Settings, the manifests and a mailbox's page give them; any other key or id has none.
const SETTINGS: Partial<Record<string, Text>> = {
  threads: { ru: "Собирать переписку в цепочки", en: "Group mail into conversations" },
  dnd_until: { ru: "Не беспокоить", en: "Do not disturb" },
};
const PLUGINS: Partial<Record<string, Text>> = {
  typography: { ru: "Типографика", en: "Typography" },
  snooze: { ru: "Отложить", en: "Snooze" },
};
const FIELDS: Partial<Record<string, Text>> = {
  label: { ru: "Название ящика", en: "Mailbox name" },
  color: { ru: "Цвет", en: "Colour" },
};

/** `t`, `plural` and the names of settings, plugins and mailbox fields as the core gives them, for one language. */
export function sayIn(lang: "ru" | "en") {
  const rules = new Intl.PluralRules(lang);
  return {
    lang: () => lang,
    t: (text: Text, params: Record<string, string | number> = {}) => text[lang].replace(/\{(\w+)\}/g, (_, k) => String(params[k])),
    plural: (n: number, forms: { ru: Forms; en: Forms }) => (forms[lang][rules.select(n)] ?? forms[lang].other).replace("{n}", String(n)),
    settingName: (key: string): string | undefined => SETTINGS[key]?.[lang],
    pluginName: (id: string): string | undefined => PLUGINS[id]?.[lang],
    mailboxFieldName: (key: string): string | undefined => FIELDS[key]?.[lang],
  };
}

/** Russian `t`, `plural` and names as the core gives them. */
export const say = sayIn("ru") as unknown as Pick<PluginContext, "t" | "plural" | "lang" | "settingName" | "pluginName" | "mailboxFieldName">;
