export const S = {
  today: { en: "Today", ru: "Сегодня" },
  back: { en: "Back", ru: "Назад" },
  forward: { en: "Forward", ru: "Вперёд" },
  allDay: { en: "All day", ru: "Весь день" },
  failed: { en: "Mailbox {name} did not answer: {message}", ru: "Ящик {name} не ответил: {message}" },
  failedCalendar: { en: "The calendar “{calendar}” of {name} did not answer: {message}", ru: "Календарь «{calendar}» ящика {name} не ответил: {message}" },
  retry: { en: "Retry", ru: "Повторить" },
  workHours: { en: "Working hours", ru: "Рабочие часы" },
};

// The menu «Calendars» of the bar (decision 1.1 А of 04-week-of-use.html): its name, how many
// calendars it hides, and the kind of a mailbox.
export const MENU = {
  name: { en: "Calendars", ru: "Календари" },
  hidden: {
    en: { other: "{n} hidden" },
    ru: { one: "скрыт {n}", few: "скрыто {n}", many: "скрыто {n}", other: "скрыто {n}" },
  },
  exchange: { en: "Exchange", ru: "Exchange" },
  yandex: { en: "Yandex", ru: "Яндекс" },
  google: { en: "Google", ru: "Google" },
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

// Settings → Plugins → Calendar → «Mailbox calendars» (03-connect.html, 1.1 А, 2.1 А, 3.1 А, 4.1 А).
export const BOXES = {
  none: { en: "Calendars connect to Exchange, Yandex and Google mailboxes.", ru: "Календарь подключается к ящикам Exchange, Яндекса и Google." },
  ready: { en: "Connected", ru: "Подключён" },
  needsPassword: { en: "App password needed", ru: "Нужен пароль приложения" },
  password: { en: "App password", ru: "Пароль приложения" },
  check: { en: "Check", ru: "Проверить" },
  checking: { en: "Checking…", ru: "Проверяю…" },
  how: { en: "How to get the password", ru: "Как получить пароль" },
  refused: { en: "Yandex no longer accepts the saved password.", ru: "Яндекс больше не принимает сохранённый пароль." },
  wrong: {
    en: "Yandex did not accept the password. It needs an app password of the type “Calendar”: the mail password does not fit here.",
    ru: "Яндекс не принял пароль. Нужен пароль приложения с типом «Календарь»: пароль для почты сюда не подходит.",
  },
  failed: { en: "Could not check: {message}", ru: "Не удалось проверить: {message}" },
  needsAccess: { en: "Calendar access needed", ru: "Нужен доступ к календарю" },
  allow: { en: "Allow calendar access", ru: "Разрешить доступ к календарю" },
  inBrowser: { en: "Google will ask in the browser, as at sign-in.", ru: "Google спросит в браузере, как при входе." },
  waiting: { en: "Waiting for Google in the browser…", ru: "Ждём ответа Google из браузера…" },
  cancel: { en: "Cancel", ru: "Отмена" },
  notAllowed: { en: "Could not get access: {message}", ru: "Не удалось получить доступ: {message}" },
  revoked: { en: "Google no longer gives access to the calendar.", ru: "Google больше не даёт доступ к календарю." },
  listFailed: { en: "Could not get the list of calendars: {message}", ru: "Не удалось получить список календарей: {message}" },
};
