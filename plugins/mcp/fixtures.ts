import type { PluginContext, Text } from "@depesha/plugin-api";

const rules = new Intl.PluralRules("ru");

/** Russian `t` and `plural` as the core gives them. */
export const say = {
  t: (text: Text, params: Record<string, string | number> = {}) => text.ru.replace(/\{(\w+)\}/g, (_, k) => String(params[k])),
  plural: (n: number, forms: { ru: Partial<Record<Intl.LDMLPluralRule, string>> & { other: string } }) =>
    (forms.ru[rules.select(n)] ?? forms.ru.other).replace("{n}", String(n)),
} as unknown as Pick<PluginContext, "t" | "plural">;
