// Section "calendar" of the run (see e2e/shard.mjs for the split into parts).
//
// The stand has no Exchange: the section starts the fake one (e2e/fake-ews.mjs) on a free port,
// adds its mailbox by the app's command and takes both away at the end. The meetings, the snooze
// and the invitation are placed relative to the run's clock, so the section does not age.
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { startFakeEws } from "../fake-ews.mjs";
import { d, root, helper, screenshot, step, openFolder, openBySubject, reloadWindow, textOf, invoke, idOf, press, setSelect, closeSettings, section, stamp } from "../kit.mjs";

const [ENTER, ESC, UP, DOWN, LEFT, RIGHT, DELETE] = ["\uE007", "\uE00C", "\uE013", "\uE015", "\uE012", "\uE014", "\uE017"];

const EXCHANGE = "calendar@corp.example-1";
const LABEL = "Работа";
const PETR = { name: "Пётр Волков", email: "p.volkov@corp.example" };
const DAY_MS = 86400 * 1000;

const weekStart = (t) => {
  const now = new Date(t);
  return new Date(now.getFullYear(), now.getMonth(), now.getDate() - ((now.getDay() + 6) % 7));
};
const hhmm = (date) => `${date.getHours()}:${String(date.getMinutes()).padStart(2, "0")}`;

export async function run() {
  section("calendar");
  const monday = weekStart(Date.now());
  const at = (day, h) => new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + day, h);
  // Two meetings on Tuesday, one on Wednesday at the hour of the first: ← and → find the nearest
  // by time of day, and a snoozed letter left by another section (9:00, «Завтра») is farther.
  // Hours from 10 have no leading zero to argue about.
  const week = [
    { id: "AAMkCalA", subject: "Планёрка отдела", start: at(1, 10), end: at(1, 11), location: "Переговорная 3" },
    { id: "AAMkCalB", subject: "Разбор выпуска", start: at(1, 14), end: at(1, 15), location: "Переговорная 2" },
    { id: "AAMkCalC", subject: "Звонок с поставщиком", start: at(2, 10), end: at(2, 11), location: "Teams" },
  ].map((m) => ({ ...m, organizer: PETR, response: "Accept" }));
  const [A, B, C] = week.map((m) => `${EXCHANGE}:${m.id}`);
  // The mailbox's second calendar holds a meeting on Thursday, after the three above. A calendar in
  // Deleted Items is not the user's any more: its meeting must never show.
  const PROJECTS = "Проекты";
  const project = { id: "AAMkCalP", subject: "Обзор проекта", start: at(3, 16), end: at(3, 17), location: "Переговорная 1", organizer: PETR, response: "Accept" };
  const old = { id: "AAMkCalD", subject: "Старая планёрка", start: at(3, 12), end: at(3, 13), organizer: PETR, response: "Accept" };
  const [P, D] = [project, old].map((m) => `${EXCHANGE}:${m.id}`);
  // A meeting called off, on Wednesday in the first half hour of the call: whenever it is still to
  // come, so is the call, which the grid puts first. The page lands and the arrows go as without it.
  const off = { id: "AAMkCalZ", subject: "Рабочая группа", start: at(2, 10), end: new Date(at(2, 10).getTime() + 30 * 60 * 1000), organizer: PETR, response: "Accept", cancelled: true };
  const Z = `${EXCHANGE}:${off.id}`;
  // The invitation is three weeks ahead, out of the weeks the grid shows, at 12:00 Moscow time
  // (imap_helper.py writes its `.ics` in +03:00). Its own UID keeps it apart from the stand's
  // invitations, and from the meeting it overlaps: the line takes a meeting of the same UID for
  // the card's own.
  const ahead = new Date(Date.now() + 21 * DAY_MS);
  const [y, mo, dd] = [ahead.getFullYear(), ahead.getMonth(), ahead.getDate()];
  const inviteUid = `calendar-e2e-${stamp}`;
  const overlap = { id: "AAMkCalX", subject: "Обзор квартала", start: Date.UTC(y, mo, dd, 9, 30), end: Date.UTC(y, mo, dd, 10, 30), organizer: PETR, response: "Accept" };
  const letter = `Отчёт к встрече ${stamp}`;
  const invite = `Приглашение на обзор ${stamp}`;

  let ews = null;
  // plugin_settings.calendar as the section found it; `undefined` when the profile had none.
  let found;
  let added = false;
  let cleaned = false;

  const entry = () => d.exec("return [...document.querySelectorAll('nav.side .item .name')].some((n) => n.innerText.trim() === 'Календарь')");
  const title = () => textOf(".week .bar h2");
  const focused = () => d.exec("return document.activeElement?.closest('.week .ec-event, .week .mailp')?.dataset.id ?? null");
  const meetingText = (id) => d.exec("return [...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0])?.innerText ?? null", id);
  const pill = () => d.exec("return [...document.querySelectorAll('.week .mailp')].find((p) => p.innerText.includes(arguments[0]))?.innerText.trim() ?? null", letter);
  const activeView = () => d.exec("return document.querySelector('nav.side .item.active .name')?.innerText.trim() ?? ''");
  const hiddenHere = async () => (await invoke("settings_get")).plugin_settings?.calendar?.hidden?.[EXCHANGE] ?? [];
  // The page follows a calendar hidden or shown again without a reload.
  const projectShown = async (on) => ((await meetingText(P)) !== null) === on && (await meetingText(A)) !== null;
  // Where the page lands (plugins/calendar/nav.ts, `upcoming`): the first meeting not over yet, else the first.
  const landing = () => ([...week, project].find((m) => m.end.getTime() > Date.now()) ?? week[0]).id;

  async function openPage() {
    await openFolder("Календарь");
    await d.until("the week's title", async () => (await title()).includes("—"), 15000);
  }

  async function leavePage(to = "Все входящие") {
    await openFolder(to);
    await d.until("the page closed", async () => (await d.findAll(".week")).length === 0, 10000);
  }

  async function pressOn(key, id, what) {
    await d.pressKey(key);
    await d.until(what, async () => (await focused()) === id, 5000);
  }

  async function openCalendarSettings() {
    await press(",", { ctrlKey: true });
    await d.until("settings", async () => (await d.findAll(".prefs")).length === 1);
    await d.click(await d.find(".prefs .tab[data-page='plugins']"));
    await d.click(await d.until("the calendar's page", () => d.find(".prefs .tab[data-page='plugin:calendar']").catch(() => null)));
  }

  async function calendarSettings(calendar) {
    const s = await invoke("settings_get");
    const plugins = { ...s.plugin_settings };
    if (calendar === undefined) delete plugins.calendar;
    else plugins.calendar = calendar;
    await invoke("settings_set", { settings: { ...s, plugin_settings: plugins } });
  }

  // `hidden` as the section found it: a calendar hidden and shown again leaves an empty list of the mailbox.
  async function hiddenAsFound() {
    const now = { ...(await invoke("settings_get")).plugin_settings?.calendar };
    if (found?.hidden === undefined) delete now.hidden;
    else now.hidden = found.hidden;
    await calendarSettings(now);
  }

  async function takeAway() {
    if (added) {
      await invoke("account_remove", { id: EXCHANGE });
      added = false;
    }
    await calendarSettings(found);
    await reloadWindow();
  }

  try {
    await step("10.11", "«Календарь» есть только с ящиком Exchange; на поддельном Exchange неделя со встречами всех его календарей: названия и время; календаря из «Удалённых» нет", async () => {
      if (await entry()) throw new Error("запись «Календарь» есть без ящика Exchange");
      ews = await startFakeEws({ meetings: [...week, off, overlap], calendars: [{ name: PROJECTS, meetings: [project] }], deleted: [{ name: "Старые встречи", meetings: [old] }] });
      found = (await invoke("settings_get")).plugin_settings?.calendar;
      // A toast of a meeting near the run's clock would cover the page; step 10.11.6 switches the reminders itself.
      await calendarSettings({ ...found, remind: false });
      // Read, so the inbox counters of the sections after this one stay as they were.
      const py = [
        "import sys",
        "sys.path.insert(0, sys.argv[1])",
        "import imap_helper as h",
        "letter, invite, day, uid = sys.argv[2:6]",
        "ics = h.invitation(hour=12).replace('20261106', day).replace(h.INVITE_UID, uid)",
        "c = h.conn()",
        "h.append(c, 'INBOX', h.msg(letter, 'Письмо к встрече.'), r'(\\Seen)')",
        "h.append(c, 'INBOX', h.invite_letter(invite, h.invite_mid(invite), ics), r'(\\Seen)')",
        "c.logout()",
      ].join("\n");
      const day = `${y}${String(mo + 1).padStart(2, "0")}${String(dd).padStart(2, "0")}`;
      execFileSync("python3", ["-c", py, join(root, "e2e"), letter, invite, day, inviteUid]);
      const account = {
        id: EXCHANGE,
        label: LABEL,
        display_name: "Анна Крылова",
        email: "a.krylova@corp.example",
        username: "a.krylova",
        imap: { host: "", port: 993, security: "tls" },
        smtp: { host: "", port: 465, security: "tls" },
        save_sent_copy: false,
        ews: { url: ews.url },
      };
      await invoke("account_save", { account, password: "secret" });
      added = true;
      // The window reads the mailboxes at start only.
      await reloadWindow();
      await d.until("calendar entry", entry, 15000);
      await openPage();
      for (const [i, m] of [...week, project].entries()) {
        const text = await d.until(`meeting «${m.subject}»`, () => meetingText([A, B, C, P][i]), 20000);
        const time = `${hhmm(m.start)}–${hhmm(m.end)}`;
        if (!text.includes(m.subject) || !text.includes(time)) throw new Error(`встреча «${m.subject}» ${time}: ${JSON.stringify(text)}`);
      }
      // One answer brings the meetings of every calendar asked.
      if ((await meetingText(D)) !== null) throw new Error(`в сетке встреча календаря из «Удалённых»: «${old.subject}»`);
      await screenshot("calendar-week");
    });

    await step("10.11.2", "клавиши календаря: страница встаёт на встречу, стрелки ходят по встречам, Enter открывает карточку, Esc закрывает и возвращает фокус", async () => {
      await leavePage();
      await openPage();
      const first = `${EXCHANGE}:${landing()}`;
      await d.until("the page lands on a meeting", async () => (await focused()) === first, 15000).catch(async () => {
        throw new Error(`фокус не на встрече ${first}: ${await focused()}`);
      });
      await d.exec("[...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0]).focus()", A);
      await pressOn(DOWN, B, "↓ to the later meeting of the day");
      await pressOn(UP, A, "↑ back");
      await pressOn(RIGHT, C, "→ to the next day");
      await pressOn(LEFT, A, "← back");
      await d.pressKey(ENTER);
      const card = await d.until(
        "the card",
        () =>
          d.exec(
            "const c = document.querySelector('.week .card'); return c && c.style.visibility === 'visible' && c.contains(document.activeElement) ? { role: c.getAttribute('role'), label: c.getAttribute('aria-label'), meeting: !!c.querySelector('.cal') } : null",
          ),
        5000,
      );
      if (card.role !== "dialog" || card.label !== week[0].subject || !card.meeting) throw new Error(`карточка: ${JSON.stringify(card)}`);
      await d.pressKey(ESC);
      await d.until("the card closed", async () => (await d.findAll(".week .card")).length === 0, 5000);
      await d.until("the focus back on the meeting", async () => (await focused()) === A, 5000).catch(async () => {
        throw new Error(`после Esc фокус не на встрече: ${await focused()}`);
      });
    }, { retry: true });

    await step("10.11.2.1", "карточка встречи в Teams в сетке: «Подключиться» своей строкой под местом, описание из тела встречи свёрнуто, ссылка в нём — ссылка", async () => {
      // The fake gives the body Outlook writes for a meeting in Teams (e2e/fake-ews.mjs, BODIES).
      const teams = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_fake%40thread.v2/0";
      await openPage();
      await d.until(`meeting «${week[2].subject}»`, () => meetingText(C), 20000);
      await d.exec("[...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0]).focus()", C);
      await d.pressKey(ENTER);
      const card = await d.until(
        "the card of the call",
        () =>
          d.exec(
            "const c = document.querySelector('.week .card'); if (!c || c.style.visibility !== 'visible') return null; const p = c.querySelector('.cal-d p'); return { rows: [...c.querySelectorAll('.cr')].map((r) => r.innerText.trim()), join: [...c.querySelectorAll('.cr button')].find((b) => b.innerText.trim() === 'Подключиться')?.title ?? null, text: p?.innerText ?? null, links: [...(p?.querySelectorAll('a') ?? [])].map((a) => a.getAttribute('href')), folded: !!p?.classList.contains('fade') }",
          ),
        5000,
      );
      if (card.rows[card.rows.indexOf(week[2].location) + 1] !== "Подключиться" || card.join !== teams) throw new Error(`строки карточки: ${JSON.stringify(card.rows)}, «Подключиться» ведёт на ${card.join}`);
      if (!card.text?.includes("Повестка встречи.") || !card.folded || !card.links.includes(teams)) throw new Error(`описание: ${JSON.stringify(card)}`);
      await screenshot("calendar-card-call");
      await d.pressKey(ESC);
      await d.until("the card closed", async () => (await d.findAll(".week .card")).length === 0, 5000);
    }, { retry: true });

    await step("10.11.3", "ящик Exchange не ответил: в полосе страницы кнопка «⚠ 1», сохранённые встречи ящика на месте, её список называет ящик и даёт «Повторить»; после повтора кнопки нет, неделя на месте", async () => {
      const fails = ".week .bar .fails";
      const list = `${fails} ~ [role=menu]`;
      await leavePage();
      ews.failCalendar();
      await openPage();
      const count = await d.until("the button of the failures", () => d.exec("return document.querySelector(arguments[0])?.getAttribute('aria-label') ?? null", fails), 20000);
      if (count !== "Ошибки календарей: 1") throw new Error(`кнопка: ${count}`);
      if ((await meetingText(A)) === null) throw new Error("сохранённых встреч не ответившего ящика нет");
      await d.click(await d.find(fails));
      const shown = await d.until(
        "the list of the failures",
        () =>
          d.exec(
            "const m = document.querySelector(arguments[0]); return m && m.style.visibility === 'visible' ? { rows: [...m.querySelectorAll('.row')].map((r) => r.innerText.trim()), retry: m.querySelector('button')?.innerText.trim() ?? null } : null",
            list,
          ),
        5000,
      );
      if (shown.rows.length !== 1 || !shown.rows[0].startsWith(LABEL) || shown.retry !== "Повторить") throw new Error(`список: ${JSON.stringify(shown)}`);
      await screenshot("calendar-failed");
      await d.click(await d.find(`${list} button`));
      await d.until("the week back", async () => (await d.findAll(fails)).length === 0 && (await meetingText(A)) !== null, 20000);
      // The list closes and the button goes with the failure: the focus waits on the title and lands on a meeting.
      const first = `${EXCHANGE}:${landing()}`;
      await d.until("the focus on a meeting", async () => (await focused()) === first, 5000).catch(async () => {
        throw new Error(`после «Повторить» фокус не на встрече ${first}: ${await focused()}`);
      });
    });

    await step("10.11.4", "отложенное в показанную неделю письмо встаёт пилюлей «Вернётся: …» без перезагрузки; Enter открывает его в «Отложенных»; возвращённое уходит из сетки", async () => {
      // Hours away, so the scheduler does not bring it back during the step. A week with no time
      // left in it (Sunday night) is followed to the next one, as a user would.
      const back = new Date(Date.now() + 2 * 3600 * 1000);
      back.setMinutes(47, 0, 0);
      const nextWeek = back.getTime() >= weekStart(Date.now()).getTime() + 7 * DAY_MS;
      const showWeek = async () => {
        await openPage();
        if (!nextWeek) return;
        const was = await title();
        await d.click(await d.find(".week .bar button[aria-label='Вперёд']"));
        await d.until("the next week", async () => (await title()) !== was, 10000);
      };
      // A grid drawn anew (a reload, the page opened again) would lose the mark.
      const mark = () => d.exec("document.querySelector('.week').dataset.e2eMark = '1'");
      const marked = () => d.exec("return document.querySelector('.week')?.dataset.e2eMark === '1'");

      await leavePage();
      await showWeek();
      await mark();
      const id = await d.until("the letter in the cache", () => idOf(letter).catch(() => null), 30000);
      await invoke("snooze", { ids: [id], until: Math.floor(back.getTime() / 1000) });
      const label = await d.until("the pill", pill, 20000);
      if (label !== `Вернётся: ${letter}`) throw new Error(`пилюля: ${label}`);
      if (!(await marked())) throw new Error("сетка нарисована заново, а не дописана");
      await screenshot("calendar-pill");

      await d.exec("[...document.querySelectorAll('.week .mailp')].find((p) => p.innerText.includes(arguments[0])).focus()", letter);
      await d.pressKey(ENTER);
      await d.until("the letter in «Отложенные»", async () => (await textOf(".reader h1")).includes(letter) && (await activeView()) === "Отложенные", 15000).catch(async () => {
        throw new Error(`Enter на пилюле: вид «${await activeView()}», в читалке «${await textOf(".reader h1")}»`);
      });

      await showWeek();
      await d.until("the pill again", pill, 20000);
      await mark();
      const snoozed = (await invoke("messages", { query: { snoozed_only: true, threads: false, limit: 500 } })).find((m) => m.subject === letter);
      if (!snoozed) throw new Error("письма нет в «Отложенных»");
      await invoke("unsnooze", { ids: [snoozed.id] });
      await d.until("the pill gone", async () => (await pill()) === null, 20000);
      if (!(await marked())) throw new Error("сетка нарисована заново, а не дописана");
      await d.until("back in the inbox on the server", async () => helper("count", "INBOX", letter) === "1" && helper("count", "Отложенные", letter) === "0", 20000);
      // It comes back unread; read again, the inbox counter is as before the section.
      await d.until(
        "read again",
        async () => {
          await invoke("set_flag", { ids: [await idOf(letter)], change: { flag: "seen", value: true } });
          return helper("flags", "INBOX", letter).includes("\\Seen");
        },
        20000,
        1000,
      );
    });

    await step("10.11.5", "приглашение на время встречи Exchange: в карточке письма «В это время: …»", async () => {
      await leavePage("Входящие");
      await openBySubject(invite);
      const line = await d.until("the overlap line", async () => {
        const text = (await textOf(".reader .clash")).trim();
        return text.includes("В это время:") ? text : null;
      }, 20000);
      const clock = new Intl.DateTimeFormat("ru-RU", { hour: "2-digit", minute: "2-digit" });
      const expected = `В это время: ${overlap.subject}, ${clock.format(overlap.start)}–${clock.format(overlap.end)}`;
      if (line !== expected) throw new Error(`строка «${line}», ждали «${expected}»`);
      await screenshot("calendar-overlap");
    }, { retry: true });

    await step("10.11.6", "настройки календаря: «Напоминать о встречах» и «За сколько минут» пишутся в plugin_settings.calendar", async () => {
      // The group with the list of minutes: the group of the mailboxes above it has ticks too.
      const page = ".prefs section[data-plugin='calendar']:has(.select)";
      const saved = async () => (await invoke("settings_get")).plugin_settings?.calendar ?? {};
      try {
        await openCalendarSettings();
        const box = await d.until("the reminders' switch", () => d.find(`${page} input[type=checkbox]`).catch(() => null), 10000);
        if (await d.exec("return document.querySelector(arguments[0]).checked", `${page} input[type=checkbox]`)) throw new Error("напоминания включены, хотя раздел их выключил");
        await d.click(box);
        await d.until("remind: true", async () => (await saved()).remind === true, 10000);
        const lead = (await saved()).lead === 15 ? 30 : 15;
        await setSelect(`${page} .select`, lead);
        await d.until(`lead: ${lead}`, async () => (await saved()).lead === lead, 10000);
        const shown = await d.exec("return document.querySelector(arguments[0]).dataset.value", `${page} .select`);
        if (shown !== String(lead)) throw new Error(`в списке «${shown}», записано ${lead}`);
        await d.click(box);
        await d.until("remind: false", async () => (await saved()).remind === false, 10000);
      } finally {
        await closeSettings();
      }
    });

    await step("10.11.7", "календари ящика Exchange в настройках: «Календарь» и «Проекты» с галочками, календаря из «Удалённых» нет; снятая галочка пишет id папки в hidden ящика и убирает её встречу из сетки, поставленная возвращает", async () => {
      const ticks = `.prefs .boxes .rw[aria-label='${LABEL}'] .tick`;
      const listed = () => d.exec("return [...document.querySelectorAll(arguments[0])].map((l) => `${l.innerText.trim()} ${l.querySelector('input').checked ? 'on' : 'off'}`).join(', ')", ticks);
      const tick = () => d.xpath(`//div[@aria-label=${JSON.stringify(LABEL)}]//label[contains(@class,'tick') and normalize-space(.)=${JSON.stringify(PROJECTS)}]/input`);
      await openPage();
      await d.until("the meeting of «Проекты»", () => meetingText(P), 20000);
      try {
        await openCalendarSettings();
        const list = await d.until("the mailbox's calendars", listed, 15000);
        if (list !== `Календарь on, ${PROJECTS} on`) throw new Error(`календари ящика: ${list}`);
        await screenshot("calendar-settings-calendars");
        await d.click(await tick());
        await d.until("F-cal-1 in hidden", async () => (await hiddenHere()).includes("F-cal-1"), 10000).catch(async () => {
          throw new Error(`hidden ящика: ${JSON.stringify(await hiddenHere())}`);
        });
        await d.until("the meeting of «Проекты» gone", () => projectShown(false), 20000);
        if ((await listed()) !== `Календарь on, ${PROJECTS} off`) throw new Error(`после снятой галочки: ${await listed()}`);
        await d.click(await tick());
        await d.until("F-cal-1 out of hidden", async () => !(await hiddenHere()).includes("F-cal-1"), 10000);
        await d.until("the meeting of «Проекты» back", () => projectShown(true), 20000);
      } finally {
        await closeSettings();
      }
      await hiddenAsFound();
    });

    await step("10.11.7.1", "кнопка «Календари» на странице: v открывает меню с фокусом на первом календаре; пробел на «Проекты» пишет id папки в hidden и убирает её встречу из сетки, меню остаётся открытым; второй пробел возвращает; Esc закрывает меню и возвращает фокус на встречу", async () => {
      const at = () => d.exec("const a = document.activeElement; return a?.getAttribute('role') === 'menuitemcheckbox' ? `${a.innerText.trim()} ${a.getAttribute('aria-checked')}` : null");
      const count = () => textOf(".week .bar .cals");
      await openPage();
      await d.until("the meeting of «Проекты»", () => meetingText(P), 20000);
      try {
        await d.exec("[...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0]).focus()", A);
        await d.pressKey("v");
        await d.until("the menu with the focus on «Календарь»", async () => (await at()) === "Календарь true", 5000).catch(async () => {
          throw new Error(`после v фокус: ${await at()}`);
        });
        await screenshot("calendar-calendars-menu");
        await d.pressKey(DOWN);
        await d.until(`«${PROJECTS}»`, async () => (await at()) === `${PROJECTS} true`, 5000);
        await d.pressKey(" ");
        await d.until("F-cal-1 in hidden", async () => (await hiddenHere()).includes("F-cal-1"), 10000).catch(async () => {
          throw new Error(`hidden ящика: ${JSON.stringify(await hiddenHere())}`);
        });
        await d.until("the meeting of «Проекты» gone", () => projectShown(false), 20000);
        if ((await at()) !== `${PROJECTS} false`) throw new Error(`меню после пробела: ${await at()}`);
        if (!(await count()).includes("скрыт 1")) throw new Error(`кнопка: ${await count()}`);
        await d.pressKey(" ");
        await d.until("F-cal-1 out of hidden", async () => !(await hiddenHere()).includes("F-cal-1"), 10000);
        await d.until("the meeting of «Проекты» back", () => projectShown(true), 20000);
        await d.pressKey(ESC);
        await d.until("the menu closed", async () => (await d.findAll(".week [role='menu']")).length === 0, 5000);
        await d.until("the focus back on the meeting", async () => (await focused()) === A, 5000).catch(async () => {
          throw new Error(`после Esc фокус не на встрече: ${await focused()}`);
        });
      } finally {
        await hiddenAsFound();
      }
    });

    await step("10.11.7.2", "отменённая встреча: Delete убирает её из сетки сразу, с тостом «Встреча удалена из календаря» и «Отменить», фокус на следующей встрече; когда тост ушёл, Exchange её удалил, и после перезагрузки её в сетке нет", async () => {
      const toast = () => d.exec("const t = [...document.querySelectorAll('.toasts .toast')].find((x) => x.innerText.includes(arguments[0])); return t ? t.querySelector('.act')?.innerText.trim() ?? '' : null", "Встреча удалена из календаря");
      await openPage();
      const text = await d.until(`meeting «${off.subject}»`, () => meetingText(Z), 20000);
      if (!text.includes(off.subject)) throw new Error(`отменённая встреча: ${JSON.stringify(text)}`);
      await d.exec("[...document.querySelectorAll('.week .ec-event')].find((e) => e.dataset.id === arguments[0]).focus()", Z);
      await d.pressKey(DELETE);
      await d.until("the meeting gone from the grid", async () => (await meetingText(Z)) === null, 5000);
      const undo = await d.until("the toast", toast, 5000);
      if (undo !== "Отменить") throw new Error(`кнопка тоста: «${undo}»`);
      await d.until("the focus on the next meeting", async () => (await focused()) === P, 5000).catch(async () => {
        throw new Error(`после Delete фокус не на следующей встрече ${P}: ${await focused()}`);
      });
      await screenshot("calendar-removed", { toasts: true });
      if (ews.removed.length) throw new Error(`Exchange удалил до конца тоста: ${ews.removed}`);
      await d.until("the toast gone", async () => (await toast()) === null, 20000);
      await d.until("removed on Exchange", async () => ews.removed.includes(off.id), 20000);
      // A reload forgets what the window took out: the grid shows what Exchange holds.
      await reloadWindow();
      await openPage();
      await d.until("the week back", async () => (await meetingText(A)) !== null, 20000);
      if ((await meetingText(Z)) !== null) throw new Error("удалённая встреча снова в сетке");
    });

    await step("10.11.8", "ящик Exchange убран: записи «Календарь» нет, настройки календаря такие, какими раздел их нашёл", async () => {
      await leavePage();
      await takeAway();
      cleaned = true;
      if ((await invoke("accounts")).some((a) => a.id === EXCHANGE)) throw new Error("ящик Exchange остался");
      if (await entry()) throw new Error("запись «Календарь» осталась без ящика Exchange");
      const now = (await invoke("settings_get")).plugin_settings?.calendar;
      if (JSON.stringify(now) !== JSON.stringify(found)) throw new Error(`настройки календаря: ${JSON.stringify(now)}, были ${JSON.stringify(found)}`);
      await d.button("Входящие");
    });
  } finally {
    if (ews) {
      if (!cleaned) await takeAway().catch((e) => console.error(`  календарь: ящик и настройки не убраны: ${e.message}`));
      await ews.stop();
    }
  }
}
