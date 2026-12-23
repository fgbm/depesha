// Section "send" of the run (see e2e/shard.mjs for the split into parts).
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { profile, d, helper, screenshot, step, injectFailure, rowBySubject, openBySubject, openFolder, viewOption, textOf, setInput, altKey, invoke, idOf, press, newMessage, composeClosed, section, stamp, subject, endSearch, searchFor } from "../kit.mjs";

export async function run() {
  section("send");
  let sentAt = 0;
  await step("5.1", "новое письмо уходит через очередь", async () => {
    await d.button("Написать");
    await d.until("compose", async () => (await d.findAll(".compose")).length === 1);
    const to = (await d.findAll(".compose .box input"))[0];
    await d.type(to, "carol@local.test\uE007");
    await setInput(".compose .subject", subject);
    // WebDriver always types at the end of a field; a user types above the signature.
    await d.exec(
      "const t = document.querySelector('.compose textarea'); t.focus(); t.setSelectionRange(0, 0); document.execCommand('insertText', false, arguments[0]);",
      "Тестовое письмо из Депеши.\nВторая строка.",
    );
    await screenshot("compose");
    await d.button("Отправить");
    sentAt = Date.now();
    await d.until("compose closed", async () => (await d.findAll(".compose")).length === 0);
    await d.until("sent toast", async () => (await d.bodyText()).includes(`Отправлено: ${subject}`), 30000);
  });

  await step("5.1.2", "Ctrl+Enter, нажатый дважды, отправляет письмо один раз", async () => {
    const subj = `Дважды ${stamp}`;
    await newMessage("carol@local.test", subj, "Одно письмо.");
    // Both presses land before the first send is through the checks.
    await d.exec(`const t = document.querySelector('.compose textarea');
      for (let i = 0; i < 2; i++) t.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }));`);
    await composeClosed();
    await d.until("delivered", async () => helper("count", "INBOX", subj) !== "0", 60000, 1000);
    await new Promise((r) => setTimeout(r, 3000));
    const n = helper("count", "INBOX", subj);
    if (n !== "1") throw new Error(`писем пришло: ${n}`);
  });

  await step("3.5", "новое письмо появляется само (IDLE), меньше чем за 60 с", async () => {
    await d.button("Входящие");
    await rowBySubject(subject, 60000);
    console.log(`    пришло через ${((Date.now() - sentAt) / 1000).toFixed(1)} с после отправки`);
  });

  await step("5.3", "копия в «Отправленных» ровно одна", async () => {
    await d.until("copy in Sent", async () => helper("count", "Sent", subject) === "1", 15000);
    await new Promise((r) => setTimeout(r, 2000));
    const n = helper("count", "Sent", subject);
    if (n !== "1") throw new Error(`копий: ${n}`);
  });

  await step("5.12", "сервер отвергает копию в «Отправленные»: после 3 отказов пауза, задача с тремя кнопками и значок у ящика; «Повторить» кладёт копию (#88)", async () => {
    let subj = `Копия отвергнута ${stamp}`;
    // Without «Sent» on the server the APPEND is refused for good; the letter itself goes.
    const sendWithoutSent = async () => {
      helper("rename-folder", "Sent", "SentAway");
      await newMessage("carol@local.test", subj, "Копию сервер не примет.");
      await d.button("Отправить");
      await composeClosed();
      await d.until("letter delivered", async () => helper("count", "INBOX", subj) !== "0", 60000, 1000);
    };
    // The copy of the letter sent by the step before is filed in the next round (up to 15 s): it
    // must be in «Sent» before the folder goes, or it would be held with ours.
    await d.until("earlier copy filed", async () => helper("count", "Sent", `Дважды ${stamp}`) === "1", 60000, 1000);
    try {
      await sendWithoutSent();
      // The app reads the list of folders every 5 minutes. Read just now, it has no «Sent» and makes
      // no copy at all; the letter sent next is clear of the clock.
      if ((await invoke("folders")).some((f) => f.name === "SentAway")) {
        helper("rename-folder", "SentAway", "Sent");
        await invoke("sync_now");
        subj = `Копия снова отвергнута ${stamp}`;
        await sendWithoutSent();
      }
      await d.until("copy on hold", async () => (await invoke("stuck_copies")).some((c) => c.subject === subj), 150000, 1000);
      await d.until("badge at the mailbox", async () => (await d.findAll("button.stuck-badge")).length > 0, 10000);
      await d.click(await d.find("button[aria-label='Фоновые задачи']"));
      await d.until("task", async () => (await textOf(".modal.tasks")).includes(`Копия не сохранена: «${subj}»`), 10000);
      const text = await textOf(".modal.tasks");
      for (const part of ["Письмо адресату ушло", "Повторить", "Сохранить .eml", "Не сохранять копию"]) {
        if (!text.includes(part)) throw new Error(`в задаче нет «${part}»: ${text}`);
      }
      await screenshot("stuck-copy-task");
      // On hold the copy stays, refused 3 times, and nothing is uploaded. That nothing is tried again by
      // itself is a rule of the core (`a_copy_refused_three_times_is_put_on_hold`), no longer waited for here.
      const stuck = await invoke("stuck_copies");
      const held = stuck.find((c) => c.subject === subj);
      if (stuck.length !== 1 || !held || held.refusals !== 3) throw new Error(`копия на паузе: ${JSON.stringify(held)}`);
      if (helper("count", "SentAway", subj) !== "0") throw new Error("копия загружена, хотя папки «Отправленные» нет");
      // «Save .eml»: the file is the letter, and the copy stays until the user lets it go. (The button
      // opens the system dialog, which WebDriver cannot answer; the command is the same.)
      const file = join(profile, "stuck-copy.eml");
      await invoke("sent_copy_save", { id: held.id, path: file });
      // The subject is MIME-encoded in the file (Cyrillic), the recipient is not.
      const eml = readFileSync(file, "utf-8");
      if (!/^Subject:/m.test(eml) || !eml.includes("carol@local.test")) throw new Error(`в .eml нет письма: ${eml.slice(0, 200)}`);
      if ((await invoke("stuck_copies")).length !== 1) throw new Error("копия пропала после сохранения в файл");
    } finally {
      helper("rename-folder", "SentAway", "Sent");
    }
    // The folder is back: «Retry» files the copy, the task and the badge go, the letter is not sent again.
    await d.button("Повторить");
    await d.until("copy filed", async () => helper("count", "Sent", subj) === "1", 30000, 1000);
    await d.until("task gone", async () => !(await textOf(".modal.tasks")).includes("Копия не сохранена"), 10000);
    if ((await d.findAll("button.stuck-badge")).length) throw new Error("значок остался после «Повторить»");
    if (helper("count", "INBOX", subj) !== "1") throw new Error("письмо ушло не один раз");
    await d.click(await d.find(".modal.tasks .shut"));
    await d.until("tasks closed", async () => (await d.findAll(".modal.tasks")).length === 0);
  });

  await step("5.1.3", "ответ: тема, цитата, цепочка", async () => {
    await openBySubject(subject);
    await d.button("Ответить");
    await d.until("reply compose", async () => (await d.findAll(".compose")).length === 1);
    const subj = await d.exec("return document.querySelector('.compose .subject').value");
    if (subj !== `Re: ${subject}`) throw new Error(`тема: ${subj}`);
    // The quote is folded under the field, which shows only what is typed; the signature stands apart.
    const body = await d.exec("return document.querySelector('.compose textarea').value");
    if (body.includes("> Тестовое письмо")) throw new Error(`цитата в поле ввода: ${body}`);
    // The quote stands behind the dots under the text (0.8.7, 1 А); its hint says who wrote.
    if ((await textOf(".compose .dots")).trim() !== "•••") throw new Error("нет свёрнутой цитаты");
    if (!(await d.exec("return document.querySelector('.compose .dots').title")).includes("пишет:")) throw new Error("в подсказке цитаты нет «пишет:»");
    if ((await d.findAll(".compose .quote-text")).length) throw new Error("цитата раскрыта сама");
    await d.click(await d.find(".compose .dots"));
    const quote = await d.exec("return document.querySelector('.compose .quote-text')?.value ?? ''");
    if (!quote.includes("> Тестовое письмо")) throw new Error(`цитата: ${quote}`);
    // Alt+Q folds it again from the keyboard.
    await altKey("q", "KeyQ");
    await d.until("quote folded", async () => (await d.findAll(".compose .quote-text")).length === 0);
    await d.exec("const t = document.querySelector('.compose textarea'); t.focus(); t.setSelectionRange(0, 0);");
    await d.type(await d.find(".compose textarea"), "Ответ получен.");
    await d.button("Отправить");
    await rowBySubject(`Re: ${subject}`, 60000);
    const irt = helper("header", "INBOX", `Re: ${subject}`, "In-Reply-To");
    if (!irt.includes("@")) throw new Error(`In-Reply-To: ${irt}`);
    // The letter carries both the answer and the quote.
    await openBySubject(`Re: ${subject}`);
    const sent = await textOf(".reader .body");
    if (!sent.includes("Ответ получен.") || !sent.includes("> Тестовое письмо")) throw new Error(`ушло: ${sent}`);
  });

  await step("5.14", "картинка в тексте Markdown-письма: в текстовой части «[Изображение]», HTML и сама картинка на месте", async () => {
    const subj = `Картинка в тексте ${stamp}`;
    // A picture of one pixel, in the text of the letter as Markdown.
    const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    await d.button("Написать");
    await d.until("compose", async () => (await d.findAll(".compose")).length === 1);
    await d.type((await d.findAll(".compose .box input"))[0], "carol@local.test");
    await setInput(".compose .subject", subj);
    // The format button of the footer: the letter is written in Markdown.
    await d.click(await d.find(".compose footer button[aria-label='Формат письма']"));
    await d.click(await d.until("Markdown", () => d.xpath("//div[contains(@class,'compose')]//footer//button[@role='menuitemradio'][contains(., 'Markdown')]")));
    await d.until("markdown letter", async () => (await d.findAll(".compose .cm-editor")).length === 1);
    // The text of the letter, with a picture in it and a name for the picture.
    await d.exec(
      `const el = document.querySelector('.compose .cm-content');
       el.focus();
       document.execCommand('insertText', false, arguments[0]);`,
      `План зала:\n\n![План зала](data:image/png;base64,${png})\n`,
    );
    await d.until("picture in the text", async () =>
      d.exec("return document.querySelector('.compose .cm-content')?.innerText.includes('План зала') || false"));
    await d.button("Отправить");
    await d.until("compose closed", async () => (await d.findAll(".compose")).length === 0, 15000);
    await d.until("delivered", async () => helper("count", "INBOX", subj) === "1", 60000, 1000);
    // The text part stands for the picture: a reader without HTML sees a picture, not an address.
    const plain = helper("plain", "INBOX", subj);
    if (!plain.includes("[Изображение: План зала]")) throw new Error(`в текстовой части нет «[Изображение: План зала]»:\n${plain}`);
    if (plain.includes("cid:") || plain.includes("data:image")) throw new Error(`в текстовой части остался адрес картинки:\n${plain}`);
    // The HTML part and the picture itself are where they were.
    const raw = helper("raw", "INBOX", subj);
    if (!raw.includes("text/html")) throw new Error(`в письме нет HTML-части:\n${raw}`);
    if (!raw.includes("image/png")) throw new Error(`в письме нет картинки:\n${raw}`);
  });

  await step("5.15", "черновик Markdown-письма с картинкой хранит картинку, а не слово", async () => {
    const subj = `Черновик с картинкой ${stamp}`;
    const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    await d.button("Написать");
    await d.until("compose", async () => (await d.findAll(".compose")).length === 1);
    await d.type((await d.findAll(".compose .box input"))[0], "carol@local.test");
    await setInput(".compose .subject", subj);
    await d.click(await d.find(".compose footer button[aria-label='Формат письма']"));
    await d.click(await d.until("Markdown", () => d.xpath("//div[contains(@class,'compose')]//footer//button[@role='menuitemradio'][contains(., 'Markdown')]")));
    await d.until("markdown letter", async () => (await d.findAll(".compose .cm-editor")).length === 1);
    await d.exec(
      `const el = document.querySelector('.compose .cm-content');
       el.focus();
       document.execCommand('insertText', false, arguments[0]);`,
      `План зала:\n\n![План зала](data:image/png;base64,${png})\n`,
    );
    await d.until("picture in the text", async () =>
      d.exec("return document.querySelector('.compose .cm-content')?.innerText.includes('План зала') || false"));
    // The window is closed: the letter is kept as a draft.
    await d.click(await d.find(".compose header > button:last-child"));
    await d.until("compose closed", async () => (await d.findAll(".compose")).length === 0, 15000);
    await d.until("draft on server", async () => helper("count", "Drafts", subj) === "1", 15000);
    // The draft keeps the picture: the word that stands for it is only in the letter that goes out.
    const plain = helper("plain", "Drafts", subj);
    if (!plain.includes("![План зала](cid:")) throw new Error(`в черновике нет картинки:\n${plain}`);
    if (plain.includes("[Изображение")) throw new Error(`в черновике слово вместо картинки:\n${plain}`);
  });

  await step("6.1", "удаление переносит в корзину", async () => {
    await openBySubject(`Re: ${subject}`);
    await d.click(await d.find(".unibar button[title^='Удалить']"));
    await d.until("in Trash", async () => helper("count", "Trash", `Re: ${subject}`) === "1", 15000);
    if (helper("count", "INBOX", `Re: ${subject}`) !== "0") throw new Error("осталось во входящих");
  });

  await step("6.4.2", "поиск по тексту открытых писем, по-русски", async () => {
    await searchFor("пятниц");
    injectFailure("6.4.2");
    await d.until("search results", async () => {
      const t = await textOf(".list");
      return t.includes("Счёт за октябрь") && t.includes("Счёт на оплату");
    }, 10000);
    await screenshot("search");
    await endSearch();
  }, { retry: true });

  await step("6.4.3", "меню поиска: набор не трогает список и письмо, Enter ставит курсор на первое найденное, условие выбирается с клавиатуры, Esc возвращает к письму", async () => {
    await d.button("Входящие");
    await openBySubject("Счёт за октябрь");
    const title = async () => (await textOf(".list h2")).trim();
    const subjectShown = async () => (await textOf(".reader h1").catch(() => "")).trim();
    await press("/");
    await d.until("menu", async () => (await d.findAll(".suggest [data-chip]")).length === 7);
    const box = await d.find(".unibar-search .search input");
    await d.type(box, "Счёт");
    await d.until("letters in the menu", async () => (await textOf(".suggest")).includes("Счёт на оплату"), 10000);
    if ((await title()) !== "Входящие" || !(await subjectShown()).includes("Счёт за октябрь")) throw new Error("набор сменил список или закрыл письмо");
    await screenshot("search-suggestions");
    await d.pressKey("\uE007");
    await d.until("search view", async () => (await title()) === "Поиск");
    await d.until("keyboard on the first row", () => d.exec("return document.activeElement === document.querySelector('.list .row')"));
    if (await subjectShown()) throw new Error("письмо открылось само");
    // From the keyboard alone: the first button of the menu, its choice, a sender typed there.
    await press("/");
    await d.until("menu again", async () => (await d.findAll(".suggest [data-chip]")).length === 7);
    await d.pressKey("\uE015");
    await d.pressKey("\uE007");
    await d.until("choice", () => d.exec("return document.activeElement?.closest('.picker') !== null"));
    await d.until("contacts to choose", async () => (await textOf(".suggest .picker")).includes("Иван Петров"));
    await screenshot("search-from");
    await d.type(await d.find(".suggest .picker input"), "Иван Петров\uE007");
    await d.until("condition over the results", async () => (await d.findAll(".chips[data-place='bar'] .cond.on [data-chip='from']")).length === 1);
    await d.until("letters of the contact alone", async () => {
      const list = await textOf(".list");
      return list.includes("Счёт за октябрь") && !list.includes("Счёт на оплату");
    });
    await screenshot("search-conditions");
    await d.pressKey("\uE00C");
    await d.until("back to the folder", async () => (await title()) === "Входящие");
    await d.until("back to the letter", async () => (await subjectShown()).includes("Счёт за октябрь"));
    await d.exec("localStorage.removeItem('depesha.search.recent')");
  });

  await step("3.7", "флаг, поставленный другим клиентом, виден", async () => {
    await d.button("Входящие");
    helper("flag", "INBOX", "Счёт за октябрь");
    const flagged = async () =>
      d.exec(`return [...document.querySelectorAll('.row')].some(r => r.innerText.includes('Счёт за октябрь') && r.querySelector('.flag'))`);
    try {
      await d.until("flag via IDLE", flagged, 10000);
    } catch {
      console.log("    IDLE не сообщил о флаге — обновляю вручную");
      await d.click(await d.find(".menu-btn"));
      await d.button("Обновить");
      await d.until("flag after refresh", flagged, 15000);
    }
  });

  await step("5.5", "закрытие окна написания сохраняет черновик на сервере", async () => {
    await d.button("Написать");
    await d.until("compose", async () => (await d.findAll(".compose")).length === 1);
    await setInput(".compose .subject", `Черновик ${stamp}`);
    await d.type(await d.find(".compose textarea"), "Недописанное письмо");
    await d.click(await d.find(".compose header > button:last-child"));
    await d.until("compose closed", async () => (await d.findAll(".compose")).length === 0, 15000);
    await d.until("draft on server", async () => helper("count", "Drafts", `Черновик ${stamp}`) === "1", 15000);
    const flags = helper("flags", "Drafts", `Черновик ${stamp}`);
    if (!flags.includes("\\Draft")) throw new Error(`флаги черновика: ${flags}`);
    // Drafts count all of them, read ones too.
    await d.until("drafts counter", async () =>
      Number(await d.exec("return [...document.querySelectorAll('nav.side .item')].find((b) => b.querySelector('.name')?.innerText.trim() === 'Черновики')?.querySelector('.count')?.innerText ?? 0")) >= 1);
  });

  await step("4.9.1", "чтение цепочки: три письма — одна строка, последнее раскрыто, прежние свёрнуты (4.0 Б, 4.1 Б)", async () => {
    await d.button("Входящие");
    const threadRow = () =>
      d.exec(`return [...document.querySelectorAll('.row')].filter(r => r.innerText.includes('Бюджет на ноябрь')).map(r => r.querySelector('.count')?.innerText.trim() ?? '1')`);
    await d.until("one row with 3", async () => JSON.stringify(await threadRow()) === '["3"]', 15000);
    await openBySubject("Бюджет на ноябрь");
    // The last letter by date is the one unfolded (the pane); the two before it are folded rows.
    await d.until("two folded rows", async () => (await d.findAll(".thread .letter .head")).length === 2);
    if ((await d.findAll(".thread .letter .head[aria-expanded='true']")).length !== 0) throw new Error("в цепочке раскрыто лишнее письмо");
    const t = await textOf(".thread");
    if (!t.includes("Мария Соколова")) throw new Error(`цепочка: ${t}`);
    await screenshot("conversation");
  }, { retry: true });

  /** Throws the reply away: the letter it was written from stays open in the pane. */
  const discardCompose = async () => {
    await d.click(await d.until("discard", () => d.find(".compose [aria-label='Удалить черновик']").catch(() => null)));
    if ((await d.findAll(".confirm")).length) await d.click(await d.xpath("//div[contains(@class,'confirm')]//button[contains(@class,'primary')]"));
    await d.until("compose gone", async () => (await d.findAll(".compose")).length === 0, 15000);
  };

  await step("4.9.2", "старое письмо, открытое в панели, не закрывается, когда список обновляется", async () => {
    // The earliest letter of the conversation: not a row of the grouped list. Its own «Ответить»
    // opens it in the pane — the answer belongs to that letter.
    await d.click((await d.findAll(".thread .letter .head"))[0]);
    await d.until("older letter unfolded", async () => (await textOf(".reader .letter-body")).includes("Предлагаю обсудить"));
    await d.click((await d.findAll(".thread .letter .acts button"))[0]);
    await d.until("older letter open", async () => (await textOf(".reader .body")).includes("Предлагаю обсудить"));
    await discardCompose();
    // Any change reloads the list: a flag set and taken off on another letter.
    const other = await idOf("Скидки недели");
    await invoke("set_flag", { ids: [other], change: { flag: "flagged", value: true } });
    await invoke("set_flag", { ids: [other], change: { flag: "flagged", value: false } });
    await new Promise((r) => setTimeout(r, 1500));
    if (!(await textOf(".reader .body")).includes("Предлагаю обсудить")) throw new Error("письмо закрылось после обновления списка");
  });

  await step("4.9.3", "письмо, раскрытое в цепочке, не сворачивается, когда список обновляется", async () => {
    // The thread opened from the list: its newest letter is the one the pane shows.
    await d.button("Входящие");
    await d.click(await rowBySubject("Бюджет на ноябрь"));
    await d.until("two folded rows", async () => (await d.findAll(".thread .letter .head")).length === 2);
    await d.click((await d.findAll(".thread .letter .head"))[1]);
    await d.until("older letter unfolded", async () => (await textOf(".reader .letter-body")).includes("Согласен"));
    // Any change reloads the list; the unfolded letter stays unfolded.
    const other = await idOf("Скидки недели");
    await invoke("set_flag", { ids: [other], change: { flag: "flagged", value: true } });
    await invoke("set_flag", { ids: [other], change: { flag: "flagged", value: false } });
    await new Promise((r) => setTimeout(r, 1500));
    if (!(await textOf(".reader .letter-body")).includes("Согласен")) throw new Error("письмо свернулось после обновления списка");
    // A second click folds it back.
    await d.click((await d.findAll(".thread .letter .head"))[1]);
    await d.until("older letter folded", async () => (await d.findAll(".reader .letter-body")).length === 0);
  });

  await step("4.9.4", "длинное HTML-письмо в цепочке: высота по содержимому, прокрутка одна — у всей ленты (А7)", async () => {
    const subj = `Смета на длинный монтаж ${stamp}`;
    helper("thread-long-html", subj);
    await d.button("Входящие");
    await openBySubject(subj);
    // Two older letters folded above the open one; the later of them is the long HTML letter.
    await d.until("two folded rows", async () => (await d.findAll(".thread .letter .head")).length === 2, 20000);
    await d.click(await d.xpath("//div[contains(@class,'thread')]//button[contains(@class,'head')][contains(., 'шестидесяти')]"));
    await d.until("long letter unfolded", async () => (await d.findAll(".thread iframe")).length === 1, 20000);
    // The frame is as tall as its letter — taller than the window — and has no scroll of its own:
    // the wheel moves the conversation wherever the pointer stands.
    const sized = await d.until("frame taller than the window", async () =>
      d.exec(`const f = document.querySelector('.thread iframe');
        if (!f) return null;
        const h = Math.round(f.getBoundingClientRect().height);
        return h > window.innerHeight ? { height: h, window: window.innerHeight } : null;`),
    );
    const inner = await d.inFrame(".thread iframe", () =>
      d.exec("return { scroll: document.documentElement.scrollHeight, view: document.documentElement.clientHeight };"),
    );
    if (inner.scroll > inner.view + 2) throw new Error(`у письма в цепочке своя прокрутка: ${JSON.stringify({ ...sized, ...inner })}`);
    const scrolled = await d.exec(`const s = document.querySelector('.reader .scroll');
      const before = s.scrollTop;
      s.scrollTop = before + 300;
      s.dispatchEvent(new Event('scroll'));
      return { moved: Math.round(s.scrollTop - before), room: Math.round(s.scrollHeight - s.clientHeight) };`);
    if (scrolled.moved < 200 || scrolled.room < 300) throw new Error(`лента не прокручивается: ${JSON.stringify(scrolled)}`);
    await screenshot("thread-long-html");
  });

  await step("4.9.5", "«Файлы цепочки»: файл прежнего письма открывается по o и из раскрытого письма, Esc возвращает на место", async () => {
    const subj = `Смета с файлом ${stamp}`;
    helper("thread-files", subj);
    await d.button("Входящие");
    await openBySubject(subj);
    await d.until("one folded row", async () => (await d.findAll(".thread .letter .head")).length === 1, 20000);
    await d.until("button of the files", async () => !!(await d.find("[data-thread-files]").catch(() => null)));
    await press("o");
    await d.until("file with its sender", async () => {
      const row = await d.exec("return document.querySelector(\"[data-att='0']\")?.innerText ?? ''");
      return row.includes("estimate.txt") && row.includes("Мария Соколова");
    }, 20000);
    await d.until("cursor on the file", () => d.exec("return document.activeElement?.dataset.att === '0'"));
    await screenshot("thread-files-menu");
    await d.pressKey("\uE007");
    await d.until("viewer", async () => (await d.findAll(".viewer")).length === 1);
    await press("Escape");
    await d.until("viewer closed", async () => (await d.findAll(".viewer")).length === 0);
    if (!(await textOf(".reader .body")).includes("Спасибо, принято.")) throw new Error("письмо цепочки не вернулось");
    if ((await d.findAll(".thread .letter .head[aria-expanded='true']")).length) throw new Error("раскрылось лишнее письмо");
    await d.click((await d.findAll(".thread .letter .head"))[0]);
    const chip = await d.until("chip of the letter", () => d.xpath("//div[contains(@class,'thread')]//button[contains(@class,'file-name')][contains(., 'estimate.txt')]"), 20000);
    // Scrolled a little, with the chip still in sight: the click itself scrolls nothing.
    const top = () => d.exec("return document.querySelector('.reader .scroll').scrollTop");
    await d.exec("document.querySelector('.reader .scroll').scrollTop = 40");
    const before = await top();
    if (before < 40) throw new Error(`письмо не прокручивается: ${before}`);
    await screenshot("thread-letter-files");
    await d.click(chip);
    await d.until("viewer of the chip", async () => (await d.findAll(".viewer")).length === 1);
    await screenshot("thread-file-viewer");
    await press("r");
    await d.until("answer to the letter of the file", async () => (await textOf(".compose")).includes("Мария Соколова"));
    await d.click(await d.find(".compose header > button:last-child"));
    await composeClosed();
    await press("Escape");
    await d.until("viewer closed", async () => (await d.findAll(".viewer")).length === 0);
    if (!(await d.findAll(".thread .letter .head[aria-expanded='true']")).length) throw new Error("письмо свернулось");
    await d.until("the same place", async () => Math.abs((await top()) - before) <= 2);
    // The button is out of sight here: o brings it back, and Esc returns to the text being read.
    await d.exec("document.querySelector('.reader .scroll').scrollTop = 600");
    const deep = await top();
    if (deep < 600) throw new Error(`письмо не прокручивается: ${deep}`);
    await press("o");
    await d.until("cursor on the file again", () => d.exec("return document.activeElement?.dataset.att === '0'"));
    await d.pressKey("\uE007");
    await d.until("viewer from the list", async () => (await d.findAll(".viewer")).length === 1);
    await press("Escape");
    await d.until("viewer closed", async () => (await d.findAll(".viewer")).length === 0);
    await d.until("the text being read", async () => Math.abs((await top()) - deep) <= 2);
  });

  await step("4.9.6", "адрес в карточке контакта копируется нажатием", async () => {
    await d.button("Контакты");
    try {
      // The stand's letters go to the mailbox itself: the book has nobody until one is added.
      await d.button("Добавить контакт");
      await d.type(await d.until("field of the address", () => d.find("#people-new").catch(() => null)), "olga@example.org\uE007");
      await d.until("card of the contact", async () => (await d.findAll(".pcard.book .addr .line")).length === 1, 15000);
      await d.click(await d.find(".pcard.book .addr .line"));
      await d.until("the address is copied", async () => (await d.exec("return document.body.innerText")).includes("Адрес скопирован"));
      await screenshot("contact-address-copied");
    } finally {
      await d.button("Входящие");
    }
  });

  await step("13.1, 13.2", "люди и рассылки отдельно, у каждого списка свой выбор; отписка письмом", async () => {
    // The counter by the option: unread newsletters of the open list — one in this inbox.
    await d.click(await d.find(".list .view .trigger"));
    await d.until("view menu", async () => !!(await d.exec("return !!document.querySelector('.pop')")));
    await d.until("счётчик рассылок", async () => {
      const n = await d.exec(
        `const b = [...document.querySelectorAll(".pop button.mi")].find((x) => x.textContent.trim().startsWith("Рассылки")); return b ? (b.querySelector('.n')?.textContent ?? '') : null;`,
      );
      return n && /^[1-9]/.test(n) ? n : null;
    });
    await viewOption("Рассылки");
    await rowBySubject("Скидки недели");
    if ((await textOf(".list .viewport")).includes("Счёт за октябрь")) throw new Error("письмо от человека среди рассылок");
    await viewOption("Люди");
    await d.until("people only", async () => {
      const t = await textOf(".list .viewport");
      return t.includes("Счёт за октябрь") && !t.includes("Скидки недели");
    });
    // The hidden mail is named on the button, and the choice belongs to this list only.
    const trigger = () => d.exec("const b = document.querySelector('.list .view .trigger'); return b ? [b.innerText.trim(), b.classList.contains('filtered')] : null");
    const [label, filtered] = await trigger();
    if (!filtered || !label.startsWith("Люди")) throw new Error(`кнопка «Вид»: ${label}`);
    await openFolder("Корзина");
    await d.until("trash unfiltered", async () => (await trigger())?.[1] === false);
    await d.button("Входящие");
    await d.until("inbox keeps People", async () => (await trigger())?.[1] === true);
    await viewOption("Все");
    await d.until("filter off", async () => (await trigger())?.[1] === false);
    await openBySubject("Скидки недели");
    await d.click(await d.find(".reader .chip"));
    // The letter is shown as it will go, and nothing goes before the user agrees.
    await d.until("unsubscribe letter shown", async () => {
      const t = await textOf(".reader .banner");
      return t.includes("carol@local.test") && t.includes("unsubscribe-weekly") && t.includes("Текст");
    });
    await new Promise((r) => setTimeout(r, 1500));
    if (helper("count", "INBOX", "unsubscribe-weekly") !== "0") throw new Error("письмо-отписка ушло до подтверждения");
    await d.click(await d.find(".reader .banner .btn.primary"));
    await d.until("unsubscribe request delivered", async () => helper("count", "INBOX", "unsubscribe-weekly") === "1", 40000);
  });

  await step("13.3", "сортировка: важное наверху не прыгает под рукой; по отправителю, как в кэше; свой порядок списка", async () => {
    const subjects = () => d.exec("return [...document.querySelectorAll('.list .row .subject')].map((e) => e.innerText)");
    const top = () => d.exec("const r = [...document.querySelectorAll('.list .row')].sort((a, b) => a.offsetTop - b.offsetTop)[0]; return r ? [r.querySelector('.subject').innerText, r.classList.contains('unread')] : null");
    try {
      // At least one unread letter to put on top.
      await openBySubject("Счёт за октябрь");
      await press("u");
      await viewOption("Важное наверху");
      // The order is applied by a reload of the list: wait for the top the cache gives for
      // it, not for the order the previous sort left (whose top may also be unread).
      const carol = (await invoke("accounts")).find((a) => a.email === "carol@local.test");
      const important = [
        { by: "unread", desc: true },
        { by: "people", desc: true },
        { by: "flagged", desc: true },
        { by: "date", desc: true },
      ];
      const cachedTop = async () =>
        (await invoke("messages", { query: { account_id: carol.id, folder: "INBOX", threads: true, sort: important, limit: 1 } }))[0]?.subject;
      await d.until(
        "unread on top",
        async () => {
          const t = await top();
          return t !== null && t[1] === true && t[0] === (await cachedTop());
        },
        15000,
      );
      // Read: the letter keeps its place until the list changes.
      const [first] = await top();
      await openBySubject(first);
      // The flag reaches the server and the list reloads meanwhile.
      await new Promise((r) => setTimeout(r, 2500));
      const [still] = await top();
      if (still !== first) throw new Error(`прочитанное уехало: наверху «${still}», было «${first}»`);

      // The list shows the order the cache gives for the same keys.
      await viewOption("По отправителю");
      const rows = await invoke("messages", { query: { role: "inbox", limit: 2000 } });
      const acc = rows[0].account_id;
      const want = await invoke("messages", {
        query: { account_id: acc, folder: "INBOX", threads: true, sort: [{ by: "sender", desc: false }, { by: "date", desc: true }], limit: 30 },
      });
      await d.until("sorted by sender", async () => {
        const shown = (await subjects()).slice(0, 10);
        return JSON.stringify(shown) === JSON.stringify(want.slice(0, 10).map((m) => m.subject || "(без темы)"));
      });
      const label = await textOf(".list .view .trigger");
      if (!label.includes("По отправителю")) throw new Error(`кнопка «Вид»: ${label}`);

      // An order of its own: other lists keep the common one. The scope tick is one click that
      // a redraw swallows; until it is checked, "По теме" would become the common order and
      // the trash would never say "По отправителю".
      await d.until("own order ticked", async () => {
        if (!(await d.exec("return !!document.querySelector('.pop')"))) {
          await d.click(await d.find(".list .view .trigger")).catch(() => {});
        }
        if (!(await d.exec("return !!document.querySelector('.pop .scope input:checked')"))) {
          const box = await d.find(".pop .scope input").catch(() => null);
          if (box) await d.click(box).catch(() => {});
          return null;
        }
        return true;
      });
      await viewOption("По теме");
      await d.until("inbox keeps subject, the common order stays sender", async () => {
        const s = await invoke("settings_get");
        const own = Object.values(s.view_sorts ?? {}).some((x) => x[0]?.by === "subject");
        return s.list_sort?.[0]?.by === "sender" && own ? true : null;
      });
      // A click on a folder can miss while the tree redraws: repeat it until the list
      // really is the trash, then wait until its order matches the common one.
      await d.until(
        "trash by sender",
        async () => {
          const title = (await textOf(".list .title h2")).trim();
          if (!title.startsWith("Корзина")) {
            await openFolder("Корзина").catch(() => {});
            return null;
          }
          return (await textOf(".list .view .trigger")).includes("По отправителю") ? true : null;
        },
        20000,
      );
      await d.button("Входящие");
      await d.until("inbox by subject", async () => (await textOf(".list .view .trigger")).includes("По теме"));
      const settings = await invoke("settings_get");
      if (!Object.values(settings.view_sorts).some((s) => s[0]?.by === "subject")) throw new Error(`настройки: ${JSON.stringify(settings.view_sorts)}`);
      await screenshot("sort");
    } finally {
      // Back to the defaults for the steps that follow, whatever failed above.
      await press("Escape");
      await d.button("Входящие");
      await d.click(await d.find(".list .view .trigger"));
      // Unticked, the list takes the common order again; then the common order is newest first.
      if (await d.exec("return !!document.querySelector('.pop .scope input:checked')")) await d.click(await d.find(".pop .scope input"));
      await viewOption("По дате");
    }
  });
}
