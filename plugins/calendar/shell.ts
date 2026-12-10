// What loads with the app: the page's name, the line for a page that did not load and the names of
// the page's keys, which the «Keys» page lists. The page's own strings are in strings.ts and load
// with the page.
export const SHELL = {
  name: { en: "Calendar", ru: "Календарь" },
  about: {
    en: "Meetings of your Exchange, Yandex and Google mailboxes in a week grid, a reminder before each, and in an invitation what else is on at that time.",
    ru: "Встречи ваших ящиков Exchange, Яндекса и Google в сетке недели, напоминание перед каждой, а в приглашении — что ещё стоит на это время.",
  },
  broken: { en: "The calendar did not load: {message}", ru: "Календарь не загрузился: {message}" },
  calendars: { en: "Mailbox calendars", ru: "Календари ящиков" },
  reminders: { en: "Meeting reminders", ru: "Напоминания о встречах" },
  open: { en: "Open", ru: "Открыть" },
  join: { en: "Join the meeting", ru: "Подключиться" },
  workHours: { en: "Working hours", ru: "Рабочие часы" },
  menu: { en: "Calendars", ru: "Календари" },
  workHoursKey: { en: "Toggle working hours", ru: "Рабочие часы вкл./выкл." },
  menuKey: { en: "Show calendars", ru: "Показать календари" },
};
