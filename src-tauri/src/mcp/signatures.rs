//! The signatures of a mailbox an agent with the right to settings writes and deletes: the work of
//! `Host::write_signature` and `Host::delete_signature`, and the taking back of such a change.

use std::collections::HashMap;

use depesha_core::account::{Account, Signature, text_html};
use depesha_core::message::sanitize_html;
use depesha_core::visible;
use depesha_mcp::{
    Grant, MailboxSignatures, Right, SetNote, SignatureChange, SignatureDone, SignatureView, SignatureWrite,
};
use serde_json::json;
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Undoable, app_state, still_member};
use super::settings::{NO_RIGHT, event};
use crate::commands::{OwnPatch, apply_own};
use crate::state::{AppState, lock};

const NO_MAILBOX: &str = "No such mailbox, or you may not see it. Call list_mailboxes.";
const NO_SIGNATURE: &str = "No such signature. read_settings lists them.";
const NOT_SAVED: &str = "The signatures could not be saved. Nothing was changed.";

/// A mailbox's signatures and the ids of the two roles, as `apply_own` leaves them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SignatureList {
    list: Vec<Signature>,
    for_new: Option<String>,
    for_replies: Option<String>,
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

/// The HTML cleaned as a letter is, without remote content; none, or none left after cleaning, is made from `text`.
fn clean_html(html: Option<&str>, text: &str) -> String {
    html.map(|html| sanitize_html(html, &HashMap::new(), false).0)
        .filter(|html| !html.trim().is_empty())
        .unwrap_or_else(|| text_html(text))
}

/// `Some(true)` gives the role to `id`; `Some(false)` takes it away only from `id`.
fn role(holder: &mut Option<String>, wanted: Option<bool>, id: &str) {
    match wanted {
        Some(true) => *holder = Some(id.to_owned()),
        Some(false) if holder.as_deref() == Some(id) => *holder = None,
        _ => {}
    }
}

fn written(before: &SignatureList, write: &SignatureWrite, html: &str) -> Result<Made, String> {
    let mut next = before.clone();
    let (id, change) = match &write.id {
        Some(id) => (id.clone(), SignatureChange::Changed),
        None => (new_id(&next.list), SignatureChange::Added),
    };
    let signature = Signature {
        id: id.clone(),
        name: write.name.clone(),
        html: html.to_owned(),
        text: write.text.clone(),
    };
    match next.list.iter_mut().find(|s| s.id == id) {
        Some(old) if change == SignatureChange::Changed => *old = signature,
        None if change == SignatureChange::Added => next.list.push(signature),
        _ => return Err(NO_SIGNATURE.to_owned()),
    }
    role(&mut next.for_new, write.for_new, &id);
    role(&mut next.for_replies, write.for_replies, &id);
    Ok(Made {
        next,
        change,
        id,
        name: write.name.clone(),
    })
}

fn deleted(before: &SignatureList, id: &str) -> Result<Made, String> {
    let mut next = before.clone();
    let at = next.list.iter().position(|s| s.id == id).ok_or(NO_SIGNATURE)?;
    let gone = next.list.remove(at);
    role(&mut next.for_new, Some(false), id);
    role(&mut next.for_replies, Some(false), id);
    Ok(Made {
        next,
        change: SignatureChange::Deleted,
        id: gone.id,
        name: gone.name,
    })
}

/// The signatures of the client's mailboxes, for `Host::settings`.
pub(super) fn of(accounts: &[Account], client: &Grant) -> Vec<MailboxSignatures> {
    accounts
        .iter()
        .filter(|a| client.accounts.contains(&a.id))
        .map(|a| MailboxSignatures {
            account_id: a.id.clone(),
            address: a.email.clone(),
            list: a
                .signatures
                .iter()
                .map(|s| SignatureView {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    text: s.text.clone(),
                    for_new: a.default_signature.as_deref() == Some(s.id.as_str()),
                    for_replies: a.reply_signature.as_deref() == Some(s.id.as_str()),
                })
                .collect(),
        })
        .collect()
}

/// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn write(app: AppHandle, client: Grant, write: SignatureWrite) -> Result<SignatureDone, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = allowed(&app, &client, &write.account_id)?;
        let html = clean_html(write.html.as_deref(), &write.text);
        change(&state, &client, &write.account_id, |list| written(list, &write, &html))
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
        change(&state, &client, &account_id, |list| deleted(list, &id))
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

/// Makes the change on the mailbox as it is under the config lock, keeps its undo and tells the windows.
fn change(
    state: &AppState,
    client: &Grant,
    account_id: &str,
    make: impl Fn(&SignatureList) -> Result<Made, String>,
) -> Result<SignatureDone, String> {
    let now = list_of(&state.account(account_id).map_err(|_| NO_MAILBOX.to_owned())?);
    let first = make(&now)?;
    if first.next == now {
        return Ok(SignatureDone {
            id: first.id,
            name: first.name,
            ..SignatureDone::default()
        });
    }
    let mut outcome = Err(NO_SIGNATURE.to_owned());
    let saved = state
        .patch_account(account_id, |account| {
            let before = list_of(account);
            outcome = make(&before).map(|made| {
                put(account, &made.next);
                (before, made)
            });
        })
        .map_err(|e| {
            tracing::debug!(error = %e, "mcp: the signatures were not saved");
            NOT_SAVED.to_owned()
        })?;
    let (before, made) = outcome?;
    let after = list_of(&saved);
    if after == before {
        return Ok(SignatureDone {
            id: made.id,
            name: made.name,
            ..SignatureDone::default()
        });
    }
    let action = lock(&state.mcp.undos).push(
        &client.client_id,
        Undoable::Signatures {
            account_id: account_id.to_owned(),
            before,
            after,
        },
    );
    let note = SetNote::Signature {
        mailbox: visible::line(&saved.email),
        name: visible::line(&made.name),
        change: made.change,
    };
    state.emit("accounts-changed", json!({}));
    state.emit_main("mcp-set", event(&note, &client.client_name, Some(action)));
    Ok(SignatureDone {
        action: Some(action),
        change: Some(made.change),
        id: made.id,
        name: made.name,
    })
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
            name: "Team".into(),
            text: "Ivan\nTeam".into(),
            html: None,
            for_new,
            for_replies,
        }
    }

    /// The write as the host makes it: through `apply_own`.
    fn apply(account: &mut Account, write: &SignatureWrite) -> Result<Made, String> {
        let html = clean_html(write.html.as_deref(), &write.text);
        let made = written(&list_of(account), write, &html)?;
        put(account, &made.next);
        Ok(made)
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
        assert_eq!(account.default_signature.as_deref(), Some("s4"));
        assert_eq!(account.reply_signature.as_deref(), Some("s4"));

        let mut account = mailbox(&["s2"], Some("s2"), None);
        let made = apply(&mut account, &asking(None, None, None)).unwrap();
        assert_eq!(made.id, "s3");
        assert_eq!(account.default_signature.as_deref(), Some("s2"));
        assert_eq!(account.reply_signature, None);
        assert_eq!(new_id(&[]), "s1");
    }

    #[test]
    fn false_takes_a_role_only_from_this_signature() {
        let mut account = mailbox(&["s1", "s2"], Some("s2"), Some("s1"));
        apply(&mut account, &asking(Some("s1"), Some(false), Some(false))).unwrap();
        assert_eq!(account.default_signature.as_deref(), Some("s2"));
        assert_eq!(account.reply_signature, None);
        assert_eq!(account.signatures[0].name, "Team");
        assert_eq!(account.signatures[1], sig("s2"));
    }

    #[test]
    fn a_replaced_signature_that_is_gone_is_refused() {
        let account = mailbox(&["s1"], None, None);
        assert_eq!(
            written(&list_of(&account), &asking(Some("s9"), None, None), "<b>x</b>"),
            Err(NO_SIGNATURE.to_owned())
        );
        assert_eq!(deleted(&list_of(&account), "s9"), Err(NO_SIGNATURE.to_owned()));
    }

    #[test]
    fn a_deleted_signature_takes_its_roles_with_it() {
        let mut account = mailbox(&["s1", "s2"], Some("s1"), Some("s1"));
        let made = deleted(&list_of(&account), "s1").unwrap();
        assert_eq!((made.name.as_str(), made.change), ("Name s1", SignatureChange::Deleted));
        put(&mut account, &made.next);
        assert_eq!(account.signatures, [sig("s2")]);
        assert_eq!((account.default_signature, account.reply_signature), (None, None));

        let mut other = mailbox(&["s1", "s2"], Some("s2"), Some("s1"));
        let made = deleted(&list_of(&other), "s1").unwrap();
        put(&mut other, &made.next);
        assert_eq!(
            (other.default_signature.as_deref(), other.reply_signature),
            (Some("s2"), None)
        );
    }

    #[test]
    fn the_html_is_cleaned_as_a_letter_without_remote_content() {
        let html = clean_html(
            Some(
                r#"<p><b>Ivan</b><br><a href="https://acme.example/">Acme</a></p><img src="data:image/png;base64,iVBORw0KGgo="><img src="https://track.example/p.gif"><script>alert(1)</script><a href="javascript:alert(1)">x</a>"#,
            ),
            "Ivan",
        );
        assert_eq!(
            html,
            r#"<p><b>Ivan</b><br><a href="https://acme.example/" rel="noopener noreferrer">Acme</a></p><img src="data:image/png;base64,iVBORw0KGgo="><img><a rel="noopener noreferrer">x</a>"#
        );
        assert_eq!(
            clean_html(Some("<script>x</script>"), "A & <B>"),
            "<div>A &amp; &lt;B&gt;</div>"
        );
        assert_eq!(clean_html(None, "A\n\nB"), "<div>A</div><div><br></div><div>B</div>");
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
    fn the_view_has_only_the_clients_mailboxes_and_both_roles() {
        let mut b = mailbox(&["s1"], Some("s1"), Some("s1"));
        b.id = "b".into();
        let client = Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Settings],
            accounts: vec!["a".into()],
        };
        let view = of(&[mailbox(&["s1", "s2"], Some("s1"), Some("s2")), b], &client);
        assert_eq!(view.len(), 1);
        assert_eq!(
            (view[0].account_id.as_str(), view[0].address.as_str()),
            ("a", "a@x.test")
        );
        let roles: Vec<(bool, bool)> = view[0].list.iter().map(|s| (s.for_new, s.for_replies)).collect();
        assert_eq!(roles, [(true, false), (false, true)]);
    }
}
