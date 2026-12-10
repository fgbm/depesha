export const S = {
  today: { en: "Today", ru: "Сегодня" },
  back: { en: "Back", ru: "Назад" },
  forward: { en: "Forward", ru: "Вперёд" },
  allDay: { en: "All day", ru: "Весь день" },
  failed: { en: "Mailbox {name} did not answer: {message}", ru: "Ящик {name} не ответил: {message}" },
  failedCalendar: { en: "The calendar “{calendar}” of {name} did not answer: {message}", ru: "Календарь «{calendar}» ящика {name} не ответил: {message}" },
  retry: { en: "Retry", ru: "Повторить" },
};

// The quiet line over the grid (decision 1.1 А): the mailboxes whose calendars are not connected.
// `{names}` is drawn as their names with the dots of their colours.
export const QUIET = {
  one: { en: "The calendar of {names} is not connected.", ru: "Не подключён календарь ящика {names}." },
  several: { en: "The calendars of {names} are not connected.", ru: "Не подключены календари ящиков {names}." },
  connect: { en: "Connect", ru: "Подключить" },
  hide: { en: "Hide", ru: "Скрыть" },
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
