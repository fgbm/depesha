import type { PluginContext, SearchContext, SearchSuggestion } from "@depesha/plugin-api";
import { OPERATORS } from "./help";
import { S } from "./strings";

/** Every operator, always, whatever is typed: the box is where the user is looking. */
export function operatorRows(ctx: PluginContext, c: SearchContext): SearchSuggestion[] {
  const group = ctx.t(S.allOperators);
  return OPERATORS.map((op) => {
    const word = c.lang === "ru" ? op.ru : op.en;
    return {
      id: `op:${op.id}`,
      title: word,
      detail: ctx.t(op.about),
      insert: word,
      mode: "token",
      group,
      order: 60,
    };
  });
}
