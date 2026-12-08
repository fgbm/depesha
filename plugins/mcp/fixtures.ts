import type { PluginContext, Text } from "@depesha/plugin-api";

type Forms = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };

/** `t` and `plural` as the core gives them, for one language. */
export function sayIn(lang: "ru" | "en") {
  const rules = new Intl.PluralRules(lang);
  return {
    lang: () => lang,
    t: (text: Text, params: Record<string, string | number> = {}) => text[lang].replace(/\{(\w+)\}/g, (_, k) => String(params[k])),
    plural: (n: number, forms: { ru: Forms; en: Forms }) => (forms[lang][rules.select(n)] ?? forms[lang].other).replace("{n}", String(n)),
  };
}

/** Russian `t` and `plural` as the core gives them. */
export const say = sayIn("ru") as unknown as Pick<PluginContext, "t" | "plural">;
