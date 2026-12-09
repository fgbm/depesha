# Plugin API changelog

Changes of `@depesha/plugin-api`, the contract plugins live by. The exact surface is `docs/plugin-api.snapshot.d.ts`; CI fails when the API differs from it. After a deliberate change run `npm run plugin-api:update` and add a line here.

## Unreleased

- `ctx.storage` and the type `PluginStorage`: a synchronous store for each plugin (`get(key, fallback)`, `set(key, value)`, `remove(key)`), with keys apart from other plugins' and JSON values. A missing or broken value reads as the fallback, and a store that refuses does not throw (#162). The built-in `snooze` and `followups` keep their sidebar counts there and take over their old `localStorage` keys once. A plugin that builds a `PluginContext` in a test must give `storage`.

## 0.9.1

- `ctx.ui.meetingAction` and the type `MeetingCardAt`: a control in the row of actions of a meeting card, a cancelled meeting too, e.g. a button that removes it from the calendar. The provider gets the card's `notice` and `row` and returns a component or `null`, and a provider that throws loses only its controls. `ctx.mail.offerUndo` takes an optional `done`: it runs once when the offer ends with nothing taken back, or at once when its window closes, and the window waits up to four seconds for the promise `done` returns. A plugin that does not use them is unaffected; one that builds a `PluginContext` in a test without a cast must give `ui.meetingAction`.

## 0.9.0

- `ctx.isKey(e, commandId)`: whether a press is the command's key in the main window, as the core reads it (the user's keys, any layout). A page that stops its own keys acts on a key of the core with it. A plugin that does not call it is unaffected; one that builds a `PluginContext` in a test without a cast must give the new member.
- `openAnswerMenu({ letter, at, onclose? })` and the export of `anchorOf`: the core's menu of answers to an invitation, for the letter `{ account_id, message_id }`, at an `Anchor`. The answer goes as from the reader, with its toast, undo and `z`. However the menu goes, the focus goes back to where it was, and `onclose` runs once. A letter with an empty `message_id` opens nothing. A plugin that does not call them is unaffected.
- `ctx.ui.page`, the type `Page` and `ctx.mail.showPage`: a built-in plugin puts a component of its own in place of the list and the reader, e.g. a calendar. The page has a sidebar entry after «Contacts» and a palette command. A throw while the component renders or runs its effects costs only the page. The area shows a line, and the rest of the app works. Its event handlers, timers and async work are not contained. When the user switches the plugin off while its page is on screen, the main window goes to the home list. A plugin that does not call them is unaffected.
- A built-in plugin may import the libraries listed for it in `plugins/libraries.json` (folder → packages) and their subpaths; they move out of the repository with it. The calendar may import `@event-calendar/core`. No other plugin may, and `src/plugin-api/boundary.test.ts` and the eslint rules read the same list. No signature changes.
- The component `MeetingCard` with its contract `MeetingCardProps` (`notice`, and `row` with `account_id` and `message_id`): the reader's card of a meeting invitation, with the answers the mailbox can send and no actions on a file. The types `Notice`, `Meeting`, `Wall`, `Party`, `Attendee` and `Answer` are exported. A plugin that does not draw it is unaffected.
- `ctx.mail.accountColor(id)`: the colour that marks the mailbox in the sidebar, the same as `ComposeContext.accountColor()` gives in the compose window. A plugin that does not call it is unaffected.
- `Page.shown`. A page with `shown` has its sidebar entry and its palette command only while it holds, and a page shown when it stops holding sends the main window to the home list; a throw counts as shown. A plugin that gives no `shown` is unaffected.
- `ctx.ui.openSettings()`: Settings open on the plugin's own page with its first group lit, as a search hit lights it. The calendar's line about the mailboxes not connected leads there. A plugin that does not call it is unaffected.
- `instant(wall)`: the instant in milliseconds a `Wall` stands for, by the rule of `MeetingCard`. The rule is the zone's name, else the offset, else the reader's clock; without a wall, `null`. A plugin that places meetings with it agrees with the card. A plugin that does not call it is unaffected.
- The CSS variable `--wincontrols-room`: the room the window's own buttons take at the top right. A top bar of a page leaves it free on the right and may carry `data-tauri-drag-region`, as the reader's toolbar does. No signature changes.
- `ctx.ui.meetingNote` and the type `MeetingAt`: a line in the card of a meeting invitation, the last of its rows, e.g. what else is on then. The provider gets the meeting with its start and end in unix seconds and the card's mailbox, and returns a component or `null`. A cancelled meeting and an answer to an invitation get no line, and a provider that throws loses only its own. A plugin that does not call it is unaffected.
- `ctx.plugins.enabled(id)`: whether a built-in plugin of this id is there and switched on, reactive. The calendar shows the snoozed messages only while the snooze plugin is on, and the deadlines of waits only while «Waiting for reply» is on. A plugin that does not call it is unaffected; one that builds a `PluginContext` in a test without a cast must give the new member.
- `ctx.mail.draftToSend` and `ctx.mail.sendDraft`: a plugin reads a saved draft as it would leave, with the warnings of the checks before sending, and sends it the way the user does, after a delay of whole seconds and with a 10-second toast whose undo takes the letter back into a window; the toast names who sends it (`by`) and the recipients, the Outbox row names `by`, and a draft open in a window is refused. `sendDraft` answers when the letter leaves and to whom (`at`, `to`), and refuses a delay that is not a finite number of seconds, zero or more. A plugin that does not call them is unaffected.
- `size` (the byte count of a file in the user's language, as the core shows it) is exported. A plugin that does not use it is unaffected.
- `ctx.settingName` and `ctx.pluginName`: a plugin names a field of the app settings as Settings does, and a built-in plugin by its manifest, in the user's language, so it can say what it changed; both give none for a key or an id the app does not know. A plugin that does not call them is unaffected.
- `ctx.mailboxFieldName`, `ctx.keys.list`, `ctx.keys.check` and the types `KeyInfo` and `KeyCheck`: a plugin names a field of a mailbox as its page does, reads the commands of the «Keys» page with their keys, and learns what giving a command other keys would do (the keys as saved, a key that is not one, a key the app keeps, or the command already holding it) without saving anything. In a letter's window the list is empty. A plugin that does not call them is unaffected.
- `keyText` (a saved key name, `Mod+Shift+a`, as menus and tooltips show it to people: «Ctrl+Shift+A», «e/у») is exported. A plugin that does not use it is unaffected.

## 0.8.26

- `NewDraft.forward`: `ctx.mail.saveDraft` keeps a forward of a letter (its files, the forwarded text and the reply signature, as «Forward» makes it) in Drafts without a window; `to` and `cc` say who gets it. A plugin that does not set it is unaffected.

## 0.8.25

- `ctx.mail.saveDraft` and `ctx.mail.editDraft`, the types `NewDraft` and `SavedDraft`, and the export of `Addr`: a plugin saves an answer (with the quote and the reply signature) or a new letter into Drafts without a window, and opens such a draft in its window. A plugin that does not call them is unaffected.

## 0.8.24

- `Notice` has `answer` (what the reader answered to the invitation: `accepted`, `tentative` or `declined`, or none, sent or about to be), `previous_answer` (the same for the version in `previous`) and `answerable` (the mailbox can send that answer: an Exchange one, a letter that is a live invitation from someone else). `MessageRow` has `meeting_answer`, the same answer, for the list. A plugin that only reads a letter is unaffected; one that builds a `Notice` or a `MessageRow` in a test must give the new fields.
- The host contains a throw in the functions of a command, a key, a view (except `query`) and a list filter: it costs only that plugin's answer. `ctx.ui.*` and `ctx.onBackend` do nothing after the plugin is switched off. No signature changes.

## 0.8.23

- `MessageView` has an optional `bcc`: the hidden recipients of a letter in Drafts. No other letter has it, so a plugin that only reads a letter is unaffected.

## 0.8.22

No plugin API changes.

## 0.8.21

No plugin API changes.

## 0.8.20

No plugin API changes.

## 0.8.18

- `ctx.ui.composeReplacements` and the type `Replacement` (0.8.18): a plugin gives the compose editor a table of typography replacements, `{ from, to }` pairs such as `--` → `—` and `...` → `…`. The core keeps the order of the tables. A plugin that gives none is unaffected; the table applies in every editor of the letter — plain text, visual HTML and Markdown — as the user types, and never to text that came in whole.
- The built-in plugin `typography` (0.8.18, off until the user switches it on) gives that table: `--` becomes an em dash (U+2014) and `...` an ellipsis (U+2026).

## 0.8.13

- `Unverified` has six more reasons (0.8.13, 5.1 Б): `no_time` — the signature names no time of the letter and covers no `Date`, which is not the same as `replay` (the signature is of another time); `not_aligned` — the signature is of another organization than the `From`; `expired` — the signature has expired; `strict_policy` — the sender's DMARC asks for the exact name in `d=`; `uneven_headers` — the server and the app may read the block of headers differently; `no_recipient_in_h` — the signature covers neither the `To` nor the `Cc` the mailbox's address stands in, as with a list, an alias or a Bcc. None of them says the signature was forged, because none of them means that. A plugin that only reads a letter is unaffected; one that matches on `why_unverified` must take the new values into account.
- `OpenedMessage` has `server_checks_sender` (0.8.13, 5.1 Б): the mailbox's server checks senders itself (Gmail, Yandex, Mail.ru, Exchange Online). The line over a letter uses it: telling the user on such a mailbox that its server does not check senders would be untrue. A plugin that only reads a letter is unaffected; one that builds an `OpenedMessage` in a test must give the field.
- `Unverified` has three more reasons (0.8.13, 7.1 Б): `no_key` — the key of the signature is not there or is revoked, which is not the same as no answer from DNS (`unchecked`); `address_only_unchecked` — the mailbox's setting trusts the sender by address, and the letter is signed while the key of its signature was not found. `address_only` stays for a letter that carries no signature at all; the line over the letter names the cause of each.
- `Unverified` has `replay` (0.8.13, ступень 4): the signature of the original headers of a letter of Exchange is of another time than the letter that came, so it proves nothing about it. It is a reason of its own rather than `signature`: the signature does match, and the letter on screen is not the one it was made for. A plugin that only reads a letter is unaffected.
- `MessageView` has `calendar` (0.8.13): the meeting invitation the letter holds, or `null` when it holds none — the name of the meeting without the word its client put in front, its times as the wall clock the file wrote plus the zone it names, the place, the link to the meeting online, the organizer, those invited with their answers, and the rule it repeats by. `previous` is the same meeting of an earlier letter of the conversation, and `Problem` says why a file that is a calendar could not be read. The card of the reading pane shows it; a plugin that only reads a letter is unaffected, one that builds a `MessageView` in a test must give the field.

## 0.8.12

- `OpenedMessage` has `why_unverified` (0.8.13): the reasons of the ladder of evidence are two more: `address_only` (the mailbox's setting trusts the sender by address where nothing could be checked) and `no_check` (the server of the mailbox cannot be asked and the app's own check has no way in). The other reasons keep their meaning.
- `Account` has `trust_by_address` (0.8.13, 6.1 Б): the mailbox trusts a sender by address where nothing could be checked. Off until the user switches it on; a mailbox saved before it reads as off.
- `OpenedMessage` has `why_unverified` (#167): why a trusted sender is not confirmed (`server`, `checking`, `unsigned`, `signature`, `unchecked`, `ambiguous_from` — the letter's From is not the one trusted address alone), `null` when `sender_unverified` is false. `checking` means the app checks the letter's DKIM signature in the background; the open letter is updated when the answer comes. A plugin that only reads the message is unaffected; one that builds it (a test fixture) must give the field.

## 0.8.3

- `ListFilter` has an optional `count` (#182): extra conditions for a count over the list's own scope, so a filter option can show how many letters it would show (e.g. unread newsletters in the open list). The core shows the number beside the option; a plugin that gives none is unaffected.
- `MessageRow` has an optional `snippet` (#177): the beginning of the letter's text, read by the sync for the list's preview and empty when none was read yet. A plugin that only reads rows is unaffected.

## 0.8.2

- `ctx.ui.settingsSection`: the optional `page` (added in 0.8.0, #102, `6b7e440`) is now deprecated and ignored. Every group of a plugin, built-in or not, stands on the «Plugins» page, as before 0.8.0. The type is unchanged, so a plugin that passes `page` still compiles and works; the snapshot is the same.

## 0.8.1

- `Command` has an optional `synonyms` (#153): a function returning words the command palette also matches on, space-separated, so a command is found by a name the interface no longer uses (the old word «Люди» finds «Контакты»).
- `activate` of a plugin is called after the first read of the settings (#158), not on the defaults: a plugin the user switched off is not activated at start (and deactivated a moment later) any more, so it cannot draw anything for that moment. A plugin that is on is activated a little later than before, with its settings already read.
- The built-in plugins `followups` and `snooze` keep the counters of the last run in `localStorage`, so the sidebar rows do not jump after the load (#158, #162). This is temporary and not part of the contract: it stays until a plugin has `ctx.storage` to keep them in, and a third-party plugin must not rely on `localStorage`.
- The types a plugin reads from the backend (`MessageRow`, `MessageView`, `Summary`, `Flags`, `Moved`, `OpenedMessage`, `ComposeDraft`, `FollowupPlan`, `ListQuery`, …) are now generated from the Rust structs (#143) and say what the backend really sends. Fields that were typed optional and are always present are required: `MessageRow.thread_size`, `followup`, `marks`, `my_answer`, `outgoing`, `answer_came`, `dmarc`, `importance`, `thread_voices`; `MessageView.send_at`, `format`, `acts_on`, `markdown`, `views`; `Summary.importance`; `Flags.forwarded`, `answered_all`; `Moved.unseen`; `OpenedMessage.sender_unverified`. A plugin that only reads them is unaffected; one that builds such values (a test fixture) must give them. Added: `Summary.thread_index`, `Summary.dmarc`, `Moved.waits`; `Moved.snoozed` is `Snooze[]` (the whole record, not `{ subject }`); `ListQuery.followup_status` is `FollowupFilter`. `ComposeDraft`, `FollowupPlan` and `ListQuery` keep the shape they had (fields Rust takes missing stay optional); the generated file says it with the Rust types, so the snapshot shows plain object types.
- The components `Popover`, `Select`, `Keys` and `LaterMenu` are typed by their own contract (`PopoverProps`, `SelectProps`, `KeysProps`, `LaterMenuProps`) and not by the core's component. Props that only the core uses (`Popover` `at`, `beside`, `tone`; `Select` `tabindex`; `Keys` `cap`) are no longer part of the API. `Select` is not generic for a plugin: `value` and the `options` are `any`.
- Removed `keyAnchor` and `size`: no plugin used them.
- The «when» menu (`openWhenMenu`, `closeWhenMenu`, `provideWhenMenu`, `whenMenuAvailable`, `whenMenuRequest`) moved from the core's `src/lib` into `src/plugin-api`; its signatures are unchanged. **It is experimental and not part of the v1 contract (#82):** it lends a service from one built-in plugin to another, and it goes when plugins can offer each other services in a way the contract describes.
- First snapshot of the API: `docs/plugin-api.snapshot.d.ts`.
