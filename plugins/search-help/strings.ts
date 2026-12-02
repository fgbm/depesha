import type { Text } from "@depesha/plugin-api";

export const S = {
  name: { en: "Search syntax", ru: "Синтаксис поиска" },
  about: {
    en: "Every search operator under the box while you type, with its explanation; Mod+/ opens the full sheet.",
    ru: "Все операторы поиска под полем, пока вы набираете запрос, с пояснениями; Mod+/ открывает полную памятку.",
  },
  command: { en: "How to search: operators and examples", ru: "Как искать: операторы и примеры" },
  title: { en: "How to search", ru: "Как искать" },
  lead: {
    en: "Every operator stays on screen. Choose a row to copy it into the search box; below are ready queries and rules.",
    ru: "Все операторы остаются на экране. Выберите строку, чтобы скопировать её в поле поиска; ниже — готовые запросы и правила.",
  },
  allOperators: { en: "All operators", ru: "Все операторы" },
  operators: { en: "Operators", ru: "Операторы" },
  examples: { en: "Complex queries", ru: "Сложные запросы" },
  tips: { en: "Details", ru: "Подробности" },
  empty: { en: "Nothing found", ru: "Ничего не найдено" },
  copied: { en: "Copied", ru: "Скопировано" },
  copyFailed: { en: "Could not copy", ru: "Не удалось скопировать" },
  footer: {
    en: "Esc close · ↑ ↓ choose · Enter copy · a click copies too",
    ru: "Esc — закрыть · ↑ ↓ — выбрать · Enter — скопировать · клик тоже копирует",
  },
} satisfies Record<string, Text>;
