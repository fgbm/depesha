# Грабли библиотек и протоколов

Поведение библиотек и серверов, о которое уже спотыкались: правило и короткое «почему», рецепты команд — как есть. Стенд и прогон — в `e2e/README.md`, работа в репозитории — в `AGENTS.md`.

## IMAP

- NO/BAD от `async-imap` приходит строкой `code: None, info: Some("...")`, пользователю её показывать нельзя. Текст сервера вытаскивает `imap::server_text`.
- До логина у `async_imap::Client` нет `capabilities()`, а `run_command` закрыт (`pub(crate)`), поэтому `AUTH=` до входа так не прочитать. CAPABILITY — через `run_command_and_check_ok("CAPABILITY", Some(tx))` и разбор `UnsolicitedResponse::Other` из канала.
- NAMESPACE imap-proto не разбирает: `Response::parse` (0.17) возвращает `Err(TakeWhile1)`, и непрочитанная строка в `read_response` рвёт соединение `io::Error`. Команду пиши через `run_command` (`tag` библиотеки), ответ дочитывай сырыми байтами из `session.get_mut()` до строки с `tag` и разбирай своей регуляркой. MYRIGHTS, ACL и PERMANENTFLAGS imap-proto разбирает штатно.
- Свойства папки читай через SELECT, не EXAMINE. EXAMINE отдаёт `[PERMANENTFLAGS ()]`, SELECT — полный список с `\*`; иначе свои метки всегда выглядят запрещёнными.
- STORE в read-only папке Dovecot молча отвечает OK. Команда `UID STORE -FLAGS.SILENT` не снимает флаг и не отвечает NO. Перед снятием сверяй MYRIGHTS (`imap::folder_props`); read-only считай отказом. Иначе кэш теряет метку, а на сервере она остаётся.

## SMTP

- `lettre` не ставит `Message-ID`, пока не вызвать `.message_id(...)`. Без него ломается защита от дублей в «Отправленных»; идентификатор даёт `smtp::new_message_id`, у письма в очереди он один на все попытки.
- В тестах quoted-printable рвёт длинные строки мягким переносом `=\r\n` и пишет `=` как `=3D`, поэтому `cid:` в сыром `build().formatted()` не найти. Проверяй тело после `raw.replace("=\r\n", "").replace("=3D", "=")` или декодированный `parse_view`.

## SQLite

- `GROUP BY` с голыми колонками берёт их из строки с MAX, только если в запросе один MIN/MAX. Второй `MAX(flagged)` молча делает выбор строки произвольным. Остальные агрегаты — через SUM.

## WebKitGTK

- Сбой WebKitWebProcess при закрытии окна (`_gbm_device_destroy` → SEGV, Mesa/GBM, #73): при старте выставляется `WEBKIT_DISABLE_DMABUF_RENDERER=1`, если переменная не задана. Свой вариант (даже `0`) приложение не трогает: `WEBKIT_DISABLE_DMABUF_RENDERER=0 depesha`.
- Смена атрибута `srcdoc` iframe не перезагружает документ: `MailFrame` держит `iframe` в `{#key srcdoc}` и новый текст письма рисует новым кадром. Свой `{#key}` вокруг `MailFrame` не нужен.
- Вставка перед `contenteditable=false` уезжает над заблокированным блоком: WebKitGTK переносит `insertHTML` перед ним. Для проверки надёжнее `insertAdjacentHTML('beforeend')` и событие `input`.

## Tauri

- В `src-tauri` нет `futures` (зависимость есть только в `depesha-core`), `cargo check` падает на «unresolved module futures». Параллель задач — `tokio::task::JoinSet` со `spawn` (нужны `Arc<AppState>` и `'static`-фьючеры) и помощник `run_bounded`, ограничивающий число задач сразу.

## MCP

- Настоящего агента проверяй в его временной папке настроек, чтобы не задеть свою. Пример: `CLAUDE_CONFIG_DIR=$(mktemp -d) claude mcp add …`, затем с той же папкой `claude mcp list`. `opencode mcp list` сразу после запуска отвечает «No MCP servers configured»: серверы ещё не поднялись.
- `listen` в Tauri слышит и события, посланные другому окну (`emit_to`). Подписка, которая пишет или показывает тост, проверяет `ctx.mail.main()`.

## Черновики

- Личное в черновике (письмо-основание с папкой и `waiting`, время отложенной отправки) запечатано ключом установки в `X-Depesha-Draft` и привязано к Message-ID черновика (#157). Цена: при смене секрета установки (переустановка, другая машина, секрет не записался) черновик теряет привязку и время; вид действия (`X-Depesha-Act`) остаётся, ответ привязывается заново по `In-Reply-To`.

## EventCalendar

- Пилюли писем в сетке календаря — фоновые события (`display: "background"`): `@event-calendar/core` 5.23 не включает их в раскладку накладок (`groupChunks` берёт только обычные события), поэтому пилюля не сдвигает встречи. При обновлении библиотеки проверь это заново: тест «shifts none of them» в `plugins/calendar/Grid.test.ts`.

## Графика

- SVG логотипа растеризуй только через `npx tauri icon` (resvg) из корня проекта. ImageMagick (`magick seal.svg`) молча теряет обводку дуги (`A` в path) и `fill="none"`, обрезает `rotate`; из `/tmp` npx не находит tauri, а с `>/dev/null` этого не видно.
- Логотип Google — плоский `Google_"G"_logo.svg` с Wikimedia Commons. В официальном `signin-assets.zip` только кнопки целиком, а «G» в них — экспорт из Figma с конусным градиентом через `foreignObject` и JSON в `fill`. ImageMagick рисует его сиреневым, на WebKitGTK тоже ненадёжно.
