import { describe, expect, it } from "vitest";
import type { PluginContext, SearchContext } from "@depesha/plugin-api";
import { operatorRows } from "./suggest";

const ctx = {
  t: (text: { ru: string }) => text.ru,
} as unknown as PluginContext;

const box = (text: string): SearchContext => ({ text, lang: "ru", recent: [] });

describe("the search box rows", () => {
  it("shows every operator, whatever is typed", () => {
    const empty = operatorRows(ctx, box(""));
    const typing = operatorRows(ctx, box("от:анна"));
    expect(empty).toHaveLength(16);
    expect(typing.map((r) => r.insert)).toEqual(empty.map((r) => r.insert));
  });

  it("inserts an operator word, not a sample value", () => {
    const rows = operatorRows(ctx, box(""));
    expect(rows.find((r) => r.id === "op:from")).toMatchObject({ insert: "от:", mode: "token", group: "Все операторы" });
    expect(rows.find((r) => r.id === "op:attachment")).toMatchObject({ insert: "есть:вложение" });
  });

  it("keeps the explanation beside each operator", () => {
    const rows = operatorRows(ctx, box(""));
    expect(rows.find((r) => r.id === "op:larger")?.detail).toContain("Больше размера");
  });
});
