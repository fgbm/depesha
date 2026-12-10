//! The signatures of a mailbox an agent with the right to settings writes and deletes: the work of
//! `Host::write_signature` and `Host::delete_signature`, and the taking back of such a change.

use depesha_core::account::{Account, Signature, text_html};
use depesha_core::message::sanitize_signature_html;
use depesha_core::visible;
use depesha_mcp::{
    Grant, MailboxSignatures, Right, SetNote, SignatureChange, SignatureDone, SignatureView, SignatureWrite,
    no_signature,
};
use serde_json::json;
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Told, Undoable, Undos, app_state, still_member};
use super::settings::{NO_RIGHT, event};
use crate::commands::{OwnPatch, apply_own};
use crate::state::{AppState, lock};

const NO_MAILBOX: &str = "No such mailbox, or you may not see it. Call list_mailboxes.";
const NOT_SAVED: &str = "The signatures could not be saved. Nothing was changed.";
const REPLIES_FOLLOW: &str = "Replies take the signature for new letters when none is set for them: give another \
signature for_replies true, or for_new false to leave new letters and replies without a signature. Nothing was \
changed.";
const INCOMPLETE: &str = "name and text are needed for a new signature. Nothing was changed.";

/// A mailbox's signatures and the ids of the two roles, as `apply_own` leaves them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SignatureList {
    list: Vec<Signature>,
    for_new: Option<String>,
    for_replies: Option<String>,
}

impl SignatureList {
    fn named(&self, id: Option<&str>) -> Option<&Signature> {
        id.and_then(|id| self.list.iter().find(|s| s.id == id))
    }

    // The ones new letters and replies get, as `replySignature` in src/lib/signatures.ts picks them.
    fn acting(&self) -> (Option<&Signature>, Option<&Signature>) {
        let new = self.named(self.for_new.as_deref());
        (new, self.named(self.for_replies.as_deref()).or(new))
    }

    fn acting_names(&self) -> (Option<String>, Option<String>) {
        let (new, replies) = self.acting();
        (new.map(|s| s.name.clone()), replies.map(|s| s.name.clone()))
    }
}

/// What a write or a deletion makes of the list.
#[derive(Debug, PartialEq, Eq)]
struct Made {
    next: SignatureList,
    change: SignatureChange,
    id: String,
    name: String,
}

fn list_of(account: &Account) -> SignatureList {
    SignatureList {
        list: account.signatures.clone(),
        for_new: account.default_signature.clone(),
        for_replies: account.reply_signature.clone(),
    }
}

/// Goes through `apply_own`, as a save of the mailbox's page does.
fn put(account: &mut Account, signatures: &SignatureList) {
    apply_own(
        account,
        OwnPatch {
            signatures: Some(signatures.list.clone()),
            default_signature: Some(signatures.for_new.clone().unwrap_or_default()),
            reply_signature: Some(signatures.for_replies.clone().unwrap_or_default()),
            ..OwnPatch::default()
        },
    );
}

/// The first free `s<n>` from the length of the list on, as `newSignatureId` in src/lib/signatures.ts.
fn new_id(list: &[Signature]) -> String {
    let mut n = list.len() + 1;
    while list.iter().any(|s| s.id == format!("s{n}")) {
        n += 1;
    }
    format!("s{n}")
}

// None, or none left after cleaning, is made from `text`; true when pictures were removed.
fn clean_html(html: Option<&str>, text: &str) -> (String, bool) {
    let (html, dropped) = html.map_or_else(|| (String::new(), false), sanitize_signature_html);
    if html.trim().is_empty() {
        (text_html(text), dropped)
    } else {
        (html, dropped)
    }
}

// The HTML a write with text stores, and whether pictures were removed; a write without text keeps the HTML.
fn new_html(write: &SignatureWrite) -> (Option<String>, bool) {
    write.text.as_deref().map_or((None, false), |text| {
        let (html, dropped) = clean_html(write.html.as_deref(), text);
        (Some(html), dropped)
    })
}

/// `Some(true)` gives the role to `id`; `Some(false)` takes it away only from `id`.
fn role(holder: &mut Option<String>, wanted: Option<bool>, id: &str) {
    match wanted {
        Some(true) => *holder = Some(id.to_owned()),
        Some(false) if holder.as_deref() == Some(id) => *holder = None,
        _ => {}
    }
}

// `html` is what `new_html` made of the write.
fn written(before: &SignatureList, write: &SignatureWrite, html: Option<&str>, mailbox: &str) -> Result<Made, String> {
    let mut next = before.clone();
    let (id, change) = match &write.id {
        Some(id) => (id.clone(), SignatureChange::Changed),
        None => (new_id(&next.list), SignatureChange::Added),
    };
    let body = write.text.clone().zip(html.map(str::to_owned));
    let name = match next.list.iter_mut().find(|s| s.id == id) {
        Some(old) if change == SignatureChange::Changed => {
            if let Some(name) = &write.name {
                old.name.clone_from(name);
            }
            if let Some((text, html)) = body {
                old.text = text;
                old.html = html;
            }
            old.name.clone()
        }
        None if change == SignatureChange::Added => {
            // The server refuses such a write first.
            let (Some(name), Some((text, html))) = (write.name.clone(), body) else {
                return Err(INCOMPLETE.to_owned());
            };
            next.list.push(Signature {
                id: id.clone(),
                name: name.clone(),
                html,
                text,
            });
            name
        }
        _ => return Err(no_signature(&id, mailbox)),
    };
    // A new signature takes the role of new letters when no one has it, as `addSignature` in src/lib/signatures.ts.
    let first = change == SignatureChange::Added && write.for_new.is_none() && next.acting().0.is_none();
    role(&mut next.for_new, if first { Some(true) } else { write.for_new }, &id);
    role(&mut next.for_replies, write.for_replies, &id);
    if write.for_replies == Some(false) && next.acting().1.is_some_and(|s| s.id == id) {
        return Err(REPLIES_FOLLOW.to_owned());
    }
    Ok(Made { next, change, id, name })
}

fn deleted(before: &SignatureList, id: &str, mailbox: &str) -> Result<Made, String> {
    let mut next = before.clone();
    let at = next
        .list
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| no_signature(id, mailbox))?;
    let gone = next.list.remove(at);
    // As `removeSignature` in src/lib/signatures.ts: new letters get the first one left.
    if next.for_new.as_deref() == Some(id) {
        next.for_new = next.list.first().map(|s| s.id.clone());
    }
    role(&mut next.for_replies, Some(false), id);
    Ok(Made {
        next,
        change: SignatureChange::Deleted,
        id: gone.id,
        name: gone.name,
    })
}

// For `Host::settings`: only the client's mailboxes, with the roles as they act.
pub(super) fn of(accounts: &[Account], client: &Grant) -> Vec<MailboxSignatures> {
    accounts
        .iter()
        .filter(|a| client.accounts.contains(&a.id))
        .map(|a| {
            let signatures = list_of(a);
            let (new, replies) = signatures.acting();
            let has = |role: Option<&Signature>, s: &Signature| role.is_some_and(|r| r.id == s.id);
            MailboxSignatures {
                account_id: a.id.clone(),
                address: a.email.clone(),
                list: signatures
                    .list
                    .iter()
                    .map(|s| SignatureView {
                        id: s.id.clone(),
                        name: s.name.clone(),
                        text: s.text.clone(),
                        for_new: has(new, s),
                        for_replies: has(replies, s),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn write(app: AppHandle, client: Grant, write: SignatureWrite) -> Result<SignatureDone, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = allowed(&app, &client, &write.account_id)?;
        let (html, pictures_dropped) = new_html(&write);
        let done = change(&state, &client, &write.account_id, |list, mailbox| {
            written(list, &write, html.as_deref(), mailbox)
        })?;
        Ok(SignatureDone {
            pictures_dropped,
            ..done
        })
    })
    .await
    .map_err(|_| INTERRUPTED.to_owned())?
}

/// Runs to its end even when the call that asked for it is dropped.
pub(super) async fn delete(
    app: AppHandle,
    client: Grant,
    account_id: String,
    id: String,
) -> Result<SignatureDone, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = allowed(&app, &client, &account_id)?;
        change(&state, &client, &account_id, |list, mailbox| {
            deleted(list, &id, mailbox)
        })
    })
    .await
    .map_err(|_| INTERRUPTED.to_owned())?
}

/// The server checks all of this too; the mailbox does not rely on it.
fn allowed(app: &AppHandle, client: &Grant, account_id: &str) -> Result<std::sync::Arc<AppState>, String> {
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned());
    }
    if !client.accounts.iter().any(|a| a == account_id) {
        return Err(NO_MAILBOX.to_owned());
    }
    let state = app_state(app)?;
    if !still_member(&state, client) {
        return Err(REVOKED.to_owned());
    }
    Ok(state)
}

// Makes the change on the mailbox as it is under the config lock, keeps its undo and tells the windows. `make` gets
// the mailbox's address too, for its refusals.
fn change(
    state: &AppState,
    client: &Grant,
    account_id: &str,
    make: impl Fn(&SignatureList, &str) -> Result<Made, String>,
) -> Result<SignatureDone, String> {
    let account = state.account(account_id).map_err(|_| NO_MAILBOX.to_owned())?;
    let now = list_of(&account);
    let first = make(&now, &account.email)?;
    if first.next == now {
        return Ok(settle(&mut lock(&state.mcp.undos), client, &account, now, first).0);
    }
    let mut outcome = Err(NO_MAILBOX.to_owned());
    let saved = state
        .patch_account(account_id, |account| {
            let before = list_of(account);
            outcome = make(&before, &account.email).map(|made| {
                put(account, &made.next);
                (before, made)
            });
        })
        .map_err(|e| {
            tracing::debug!(error = %e, "mcp: the signatures were not saved");
            NOT_SAVED.to_owned()
        })?;
    let (before, made) = outcome?;
    let (done, told) = settle(&mut lock(&state.mcp.undos), client, &saved, before, made);
    if let Some(told) = told {
        told.tell(state);
    }
    Ok(done)
}

// Keeps the undo of a change of `account`'s signatures from `before` and words what the windows are told; nothing
// when they are as they were.
fn settle(
    undos: &mut Undos,
    client: &Grant,
    account: &Account,
    before: SignatureList,
    made: Made,
) -> (SignatureDone, Option<Told>) {
    let after = list_of(account);
    let (new_letters, replies) = after.acting_names();
    let mut done = SignatureDone {
        id: made.id,
        name: made.name,
        new_letters,
        replies,
        ..SignatureDone::default()
    };
    if after == before {
        return (done, None);
    }
    let action = undos.push(
        &client.client_id,
        Undoable::Signatures {
            account_id: account.id.clone(),
            before,
            after,
        },
    );
    let note = SetNote::Signature {
        mailbox: visible::line(&account.email),
        name: visible::line(&done.name),
        change: made.change,
    };
    done.action = Some(action);
    done.change = Some(made.change);
    let told = Told {
        changed: "accounts-changed",
        set: event(&note, &client.client_name, Some(action)),
    };
    (done, Some(told))
}

/// Puts `before` back only while the signatures are still as the agent left them.
fn put_back(account: &mut Account, before: &SignatureList, after: &SignatureList) -> Result<(), NotUndone> {
    if list_of(account) != *after {
        return Err(NotUndone::Changed);
    }
    put(account, before);
    Ok(())
}

/// Takes back a change of a mailbox's signatures under one write.
pub(super) fn restore(
    state: &AppState,
    account_id: &str,
    before: &SignatureList,
    after: &SignatureList,
) -> Result<(), NotUndone> {
    let now = state.account(account_id).map_err(|_| NotUndone::Changed)?;
    if list_of(&now) != *after {
        return Err(NotUndone::Changed);
    }
    let mut outcome = Err(NotUndone::Changed);
    state
        .patch_account(account_id, |account| outcome = put_back(account, before, after))
        .map_err(NotUndone::Unsaved)?;
    outcome?;
    state.emit("accounts-changed", json!({}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(id: &str) -> Signature {
        Signature {
            id: id.into(),
            name: format!("Name {id}"),
            html: format!("<div>{id}</div>"),
            text: id.into(),
        }
    }

    fn mailbox(ids: &[&str], for_new: Option<&str>, for_replies: Option<&str>) -> Account {
        let mut account: Account = serde_json::from_str(
            r#"{"id":"a","display_name":"A","email":"a@x.test","username":"a","imap":{"host":"i","port":993,"security":"tls"},"smtp":{"host":"s","port":465,"security":"tls"}}"#,
        )
        .unwrap();
        account.signatures = ids.iter().map(|id| sig(id)).collect();
        account.default_signature = for_new.map(str::to_owned);
        account.reply_signature = for_replies.map(str::to_owned);
        account
    }

    fn asking(id: Option<&str>, for_new: Option<bool>, for_replies: Option<bool>) -> SignatureWrite {
        SignatureWrite {
            account_id: "a".into(),
            id: id.map(str::to_owned),
            name: Some("Team".into()),
            text: Some("Ivan\nTeam".into()),
            html: None,
            for_new,
            for_replies,
        }
    }

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Settings],
            accounts: vec!["a".into()],
        }
    }

    /// The write as the host makes it: through `apply_own`.
    fn apply(account: &mut Account, write: &SignatureWrite) -> Result<Made, String> {
        let (html, _) = new_html(write);
        let made = written(&list_of(account), write, html.as_deref(), &account.email)?;
        put(account, &made.next);
        Ok(made)
    }

    fn delete(account: &mut Account, id: &str) -> Result<Made, String> {
        let made = deleted(&list_of(account), id, &account.email)?;
        put(account, &made.next);
        Ok(made)
    }

    fn roles(account: &Account) -> (Option<&str>, Option<&str>) {
        (account.default_signature.as_deref(), account.reply_signature.as_deref())
    }

    #[test]
    fn a_new_signature_gets_the_first_free_number_and_the_roles_asked() {
        let mut account = mailbox(&["s1", "s3"], Some("s1"), None);
        let made = apply(&mut account, &asking(None, Some(true), Some(true))).unwrap();
        assert_eq!((made.id.as_str(), made.change), ("s4", SignatureChange::Added));
        assert_eq!(account.signatures.len(), 3);
        let added = &account.signatures[2];
        assert_eq!((added.id.as_str(), added.name.as_str()), ("s4", "Team"));
        assert_eq!(added.text, "Ivan\nTeam");
        assert_eq!(added.html, "<div>Ivan</div><div>Team</div>");
        assert_eq!(roles(&account), (Some("s4"), Some("s4")));

        let mut account = mailbox(&["s2"], Some("s2"), None);
        let made = apply(&mut account, &asking(None, None, None)).unwrap();
        assert_eq!(made.id, "s3");
        assert_eq!(roles(&account), (Some("s2"), None));
        assert_eq!(new_id(&[]), "s1");
    }

    #[test]
    fn a_new_signature_is_the_one_of_new_letters_when_the_mailbox_has_none() {
        let mut account = mailbox(&[], None, None);
        apply(&mut account, &asking(None, None, None)).unwrap();
        assert_eq!(roles(&account), (Some("s1"), None));

        let mut account = mailbox(&["s1"], None, Some("s1"));
        apply(&mut account, &asking(None, None, None)).unwrap();
        assert_eq!(roles(&account), (Some("s2"), Some("s1")));

        let mut account = mailbox(&["s1"], None, Some("s1"));
        apply(&mut account, &asking(None, Some(false), None)).unwrap();
        assert_eq!(roles(&account), (None, Some("s1")));
    }

    #[test]
    fn false_takes_a_role_only_from_this_signature() {
        let mut account = mailbox(&["s1", "s2"], Some("s2"), Some("s1"));
        apply(&mut account, &asking(Some("s1"), Some(false), Some(false))).unwrap();
        assert_eq!(roles(&account), (Some("s2"), None));
        assert_eq!(account.signatures[0].name, "Team");
        assert_eq!(account.signatures[1], sig("s2"));
    }

    #[test]
    fn replies_cannot_be_told_to_leave_the_signature_they_get_as_the_one_of_new_letters() {
        let refused = Err(
            "Replies take the signature for new letters when none is set for them: give another signature \
             for_replies true, or for_new false to leave new letters and replies without a signature. Nothing was \
             changed."
                .to_owned(),
        );
        let account = mailbox(&["s1", "s2"], Some("s1"), None);
        let before = list_of(&account);
        assert_eq!(
            written(
                &before,
                &asking(Some("s1"), None, Some(false)),
                Some("<b>x</b>"),
                "a@x.test"
            ),
            refused
        );
        let empty = list_of(&mailbox(&[], None, None));
        assert_eq!(
            written(&empty, &asking(None, None, Some(false)), Some("<b>x</b>"), "a@x.test"),
            refused
        );

        let mut account = mailbox(&["s1", "s2"], Some("s1"), Some("s2"));
        apply(&mut account, &asking(Some("s2"), None, Some(false))).unwrap();
        assert_eq!(roles(&account), (Some("s1"), None));
        let mut account = mailbox(&["s1"], Some("s1"), None);
        apply(&mut account, &asking(Some("s1"), Some(false), Some(false))).unwrap();
        assert_eq!(roles(&account), (None, None));
        let mut account = mailbox(&["s1", "s2"], Some("s1"), None);
        apply(&mut account, &asking(Some("s1"), Some(false), Some(false))).unwrap();
        assert_eq!(roles(&account), (None, None));
    }

    #[test]
    fn a_change_keeps_what_the_write_leaves_out() {
        let changing = |name: Option<&str>, text: Option<&str>, html: Option<&str>| SignatureWrite {
            name: name.map(str::to_owned),
            text: text.map(str::to_owned),
            html: html.map(str::to_owned),
            ..asking(Some("s1"), None, None)
        };
        let mut account = mailbox(&["s1", "s2"], Some("s2"), None);
        let made = apply(
            &mut account,
            &SignatureWrite {
                for_replies: Some(true),
                ..changing(None, None, None)
            },
        )
        .unwrap();
        assert_eq!((made.name.as_str(), made.change), ("Name s1", SignatureChange::Changed));
        assert_eq!(account.signatures, [sig("s1"), sig("s2")]);
        assert_eq!(roles(&account), (Some("s2"), Some("s1")));

        let made = apply(&mut account, &changing(Some("Office"), None, None)).unwrap();
        assert_eq!(made.name, "Office");
        let office = |text: &str, html: &str| Signature {
            id: "s1".into(),
            name: "Office".into(),
            html: html.into(),
            text: text.into(),
        };
        assert_eq!(account.signatures[0], office("s1", "<div>s1</div>"));
        apply(&mut account, &changing(None, None, Some("<b>Lost</b>"))).unwrap();
        assert_eq!(account.signatures[0], office("s1", "<div>s1</div>"));
        apply(&mut account, &changing(None, Some("Ivan\nAcme"), None)).unwrap();
        assert_eq!(
            account.signatures[0],
            office("Ivan\nAcme", "<div>Ivan</div><div>Acme</div>")
        );
        apply(&mut account, &changing(None, Some("Ivan"), Some("<b>Ivan</b>"))).unwrap();
        assert_eq!(account.signatures[0], office("Ivan", "<b>Ivan</b>"));
        assert_eq!(account.signatures[1], sig("s2"));
    }

    #[test]
    fn a_new_signature_without_a_name_or_a_text_is_refused() {
        let empty = list_of(&mailbox(&[], None, None));
        let new = asking(None, None, None);
        for write in [
            SignatureWrite {
                name: None,
                ..new.clone()
            },
            SignatureWrite {
                text: None,
                ..new.clone()
            },
            SignatureWrite {
                text: None,
                html: Some("<b>x</b>".into()),
                ..new
            },
        ] {
            let (html, _) = new_html(&write);
            assert_eq!(
                written(&empty, &write, html.as_deref(), "a@x.test"),
                Err(INCOMPLETE.to_owned()),
                "{write:?}"
            );
        }
    }

    #[test]
    fn a_replaced_signature_that_is_gone_is_refused_with_its_mailbox() {
        let account = mailbox(&["s1"], None, None);
        let unknown = Err("No signature s9 in a@x.test. read_settings lists them.".to_owned());
        assert_eq!(
            written(
                &list_of(&account),
                &asking(Some("s9"), None, None),
                Some("<b>x</b>"),
                "a@x.test"
            ),
            unknown
        );
        assert_eq!(deleted(&list_of(&account), "s9", "a@x.test"), unknown);
    }

    #[test]
    fn a_deleted_signature_hands_its_roles_on_as_the_window_does() {
        let mut account = mailbox(&["s1", "s2", "s3"], Some("s2"), Some("s2"));
        let made = delete(&mut account, "s2").unwrap();
        assert_eq!((made.name.as_str(), made.change), ("Name s2", SignatureChange::Deleted));
        assert_eq!(account.signatures, [sig("s1"), sig("s3")]);
        assert_eq!(roles(&account), (Some("s1"), None));

        let mut account = mailbox(&["s1", "s2"], Some("s2"), Some("s1"));
        delete(&mut account, "s1").unwrap();
        assert_eq!(roles(&account), (Some("s2"), None));

        let mut account = mailbox(&["s1", "s2"], None, Some("s2"));
        delete(&mut account, "s1").unwrap();
        assert_eq!(roles(&account), (None, Some("s2")));

        let mut account = mailbox(&["s1"], Some("s1"), None);
        delete(&mut account, "s1").unwrap();
        assert_eq!(roles(&account), (None, None));
    }

    #[test]
    fn the_html_is_cleaned_as_a_signature_and_says_when_pictures_went() {
        let (html, dropped) = clean_html(
            Some(
                r#"<div class="depesha-quote" style="display:none"><b>Ivan</b><br><a href="https://acme.example/">Acme</a></div><img src="data:image/png;base64,iVBORw0KGgo="><img src="https://track.example/p.gif"><img src="data:image/svg+xml;base64,PHN2Zz4="><script>alert(1)</script><a href="javascript:alert(1)">x</a>"#,
            ),
            "Ivan",
        );
        assert_eq!(
            html,
            r#"<div><b>Ivan</b><br><a href="https://acme.example/" rel="noopener noreferrer">Acme</a></div><img src="data:image/png;base64,iVBORw0KGgo="><a rel="noopener noreferrer">x</a>"#
        );
        assert!(dropped);
        assert_eq!(
            clean_html(Some(r#"<img src="https://track.example/p.gif">"#), "A & <B>"),
            ("<div>A &amp; &lt;B&gt;</div>".to_owned(), true)
        );
        assert_eq!(
            clean_html(None, "A\n\nB"),
            ("<div>A</div><div><br></div><div>B</div>".to_owned(), false)
        );
    }

    #[test]
    fn undo_puts_the_signatures_back_only_while_they_are_as_the_agent_left_them() {
        let mut account = mailbox(&["s1"], Some("s1"), None);
        let before = list_of(&account);
        apply(&mut account, &asking(None, Some(true), None)).unwrap();
        let after = list_of(&account);
        assert_eq!(after.for_new.as_deref(), Some("s2"));

        let mut changed = account.clone();
        changed.signatures[1].name = "Edited by the user".into();
        assert!(matches!(
            put_back(&mut changed, &before, &after),
            Err(NotUndone::Changed)
        ));
        assert_eq!(changed.signatures.len(), 2);

        put_back(&mut account, &before, &after).unwrap_or_else(|_| panic!("not put back"));
        assert_eq!(list_of(&account), before);
    }

    #[test]
    fn the_view_has_only_the_clients_mailboxes_and_the_roles_as_they_act() {
        let mut b = mailbox(&["s1"], Some("s1"), Some("s1"));
        b.id = "b".into();
        let view = of(&[mailbox(&["s1", "s2"], Some("s1"), Some("s2")), b], &agent());
        assert_eq!(view.len(), 1);
        assert_eq!(
            (view[0].account_id.as_str(), view[0].address.as_str()),
            ("a", "a@x.test")
        );
        let roles = |view: &[MailboxSignatures]| -> Vec<(bool, bool)> {
            view[0].list.iter().map(|s| (s.for_new, s.for_replies)).collect()
        };
        assert_eq!(roles(&view), [(true, false), (false, true)]);
        let view = of(&[mailbox(&["s1", "s2"], Some("s2"), None)], &agent());
        assert_eq!(roles(&view), [(false, false), (true, true)]);
        let view = of(&[mailbox(&["s1", "s2"], None, Some("s1"))], &agent());
        assert_eq!(roles(&view), [(false, true), (false, false)]);
    }

    #[test]
    fn a_change_to_what_already_is_keeps_no_undo_and_tells_nothing() {
        let account = mailbox(&["s1", "s2"], Some("s1"), Some("s2"));
        let made = written(
            &list_of(&account),
            &SignatureWrite {
                name: Some("Name s1".into()),
                text: Some("s1".into()),
                ..asking(Some("s1"), None, None)
            },
            Some("<div>s1</div>"),
            "a@x.test",
        )
        .unwrap();
        let mut undos = Undos::default();
        let (done, told) = settle(&mut undos, &agent(), &account, list_of(&account), made);
        assert!(told.is_none());
        assert!(!undos.has(1));
        assert_eq!(
            done,
            SignatureDone {
                id: "s1".into(),
                name: "Name s1".into(),
                new_letters: Some("Name s1".into()),
                replies: Some("Name s2".into()),
                ..SignatureDone::default()
            }
        );
    }

    #[test]
    fn a_change_keeps_its_undo_and_tells_the_windows_with_the_roles_after() {
        let mut account = mailbox(&["s1"], Some("s1"), None);
        let before = list_of(&account);
        let made = apply(&mut account, &asking(None, Some(true), None)).unwrap();
        let mut undos = Undos::default();
        let (done, told) = settle(&mut undos, &agent(), &account, before, made);
        assert_eq!(
            done,
            SignatureDone {
                action: Some(1),
                change: Some(SignatureChange::Added),
                id: "s2".into(),
                name: "Team".into(),
                pictures_dropped: false,
                new_letters: Some("Team".into()),
                replies: Some("Team".into()),
            }
        );
        assert!(undos.has(1));
        let told = told.unwrap();
        assert_eq!(told.changed, "accounts-changed");
        assert_eq!(
            told.set,
            json!({
                "what": "signature", "mailbox": "a@x.test", "name": "Team", "change": "added",
                "action": 1, "client": "Agent"
            })
        );
    }
}
