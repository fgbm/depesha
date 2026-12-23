import { i18n, t } from "../../lib/i18n.svelte";
import { labels } from "../../lib/labels.svelte";
import { threshold } from "../../lib/largeMail";
import { peopleBook } from "../../lib/peopleBook.svelte";
import type { CondContext } from "../../lib/searchQuery";
import { app } from "../../lib/store.svelte";

/** What the labels and choices of search conditions are made of, as of now. */
export function condContext(): CondContext {
  // Reads the book once; the contacts appear when it has come.
  void peopleBook.load();
  return {
    lang: i18n.lang,
    now: new Date(),
    folders: app.mailboxes.folders,
    accounts: app.mailboxes.accounts,
    labels: [...new Set(app.mailboxes.accounts.flatMap((a) => labels.of(a.id).map((l) => l.name)))],
    people: peopleBook.list,
    threshold: threshold(app.settingsCtl.settings.large_mb),
  };
}

/** Reads the contacts again: a letter from a new address does not tell the book. */
export function freshContacts() {
  peopleBook.refresh().catch((e) => app.ui.fail(e, t("people.readFailed")));
}
