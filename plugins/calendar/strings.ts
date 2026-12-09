export const S = {
  today: { en: "Today", ru: "Сегодня" },
  back: { en: "Back", ru: "Назад" },
  forward: { en: "Forward", ru: "Вперёд" },
  allDay: { en: "All day", ru: "Весь день" },
  failed: { en: "Mailbox {name} did not answer: {message}", ru: "Ящик {name} не ответил: {message}" },
  retry: { en: "Retry", ru: "Повторить" },
};

// The letters in the grid (decision 7.1 Б); a subject left empty is said as the list says it.
export const LETTERS = {
  back: { en: "Back: {subject}", ru: "Вернётся: {subject}" },
  answer: { en: "Reply needed: {subject}", ru: "Ответ нужен: {subject}" },
  noSubject: { en: "(no subject)", ru: "(без темы)" },
  count: {
    en: { one: "{n} message", other: "{n} messages" },
    ru: { one: "{n} письмо", few: "{n} письма", many: "{n} писем", other: "{n} письма" },
  },
};

// Settings → Plugins → Calendar.
export const REMIND = {
  on: { en: "Remind of meetings", ru: "Напоминать о встречах" },
  lead: { en: "How many minutes before", ru: "За сколько минут" },
  minutes: {
    en: { one: "{n} minute", other: "{n} minutes" },
    ru: { one: "{n} минута", few: "{n} минуты", many: "{n} минут", other: "{n} минуты" },
  },
};
