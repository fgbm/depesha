// The mailboxes an agent with the right to them reads and changes: the work of `Host::read_mailbox` and
// `Host::change_mailbox`, and the taking back of such a change.

use std::sync::Arc;

use depesha_core::ErrorKind;
use depesha_core::account::{Account, AuthMethod, Waiting};
use depesha_core::domain::BodyFormat;
use depesha_core::visible;
use depesha_mcp::{
    Grant, MailboxChange, MailboxDone, MailboxLink, MailboxOwn, MailboxState, MailboxView, Right, SetNote,
};
use serde_json::{Map, Value, json};
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Told, Undoable, Undos, app_state, still_member};
use super::settings::event;
use crate::commands::{OwnPatch, apply_own};
use crate::error::CmdError;
use crate::state::{AccountState, AccountStatus, AppState, lock};

const NO_RIGHT: &str = "The mailboxes need their own right. Nothing was changed.";
const NO_MAILBOX: &str = "No such mailbox, or you may not see it. Call list_mailboxes.";
const NOT_SAVED: &str = "The mailbox could not be saved. Nothing was changed.";
// The own fields by the names of the tool's arguments and of `OwnPatch`, in the order of the arguments.
const FIELDS: [&str; 10] = [
    "label",
    "color",
    "display_name",
    "save_sent_copy",
    "compose_format",
    "letter_view",
    "waiting",
    "trust_by_address",
    "quota_warn",
    "quota_limit_mb",
];

// Own fields of a mailbox by their names in `FIELDS`, each with its value as `OwnPatch` takes it.
pub(super) type Own = Map<String, Value>;

// What a change did to the fields it changed: their values before and after.
#[derive(Debug, Default, PartialEq)]
struct Diff {
    before: Own,
    after: Own,
}

fn format_word(format: Option<BodyFormat>) -> &'static str {
    match format {
        Some(BodyFormat::Plain) => "plain",
        Some(BodyFormat::Html) => "html",
        Some(BodyFormat::Markdown) => "markdown",
        None => "",
    }
}

fn own_of(account: &Account) -> Own {
    let waiting = &account.waiting;
    let values = [
        Value::from(account.label.as_str()),
        Value::from(account.color.as_str()),
        Value::from(account.display_name.as_str()),
        Value::from(account.save_sent_copy),
        Value::from(format_word(account.compose_format)),
        Value::from(account.letter_view.as_deref().unwrap_or_default()),
        json!({ "park": waiting.park, "folder": waiting.folder, "stop_to_archive": waiting.stop_to_archive }),
        Value::from(account.trust_by_address),
        Value::from(account.quota_warn),
        Value::from(account.quota_limit_mb),
    ];
    FIELDS.iter().map(|name| (*name).to_owned()).zip(values).collect()
}

// Only the fields `change` gives; a part of the wait it leaves out keeps the mailbox's value.
fn patch_of(change: &MailboxChange, account: &Account) -> OwnPatch {
    let waiting = change.waiting.as_ref().map(|wanted| {
        let now = &account.waiting;
        Waiting {
            park: wanted.park.unwrap_or(now.park),
            folder: wanted.folder.clone().unwrap_or_else(|| now.folder.clone()),
            stop_to_archive: wanted.stop_to_archive.unwrap_or(now.stop_to_archive),
        }
    });
    OwnPatch {
        label: change.label.clone(),
        color: change.color.clone(),
        display_name: change.display_name.clone(),
        save_sent_copy: change.save_sent_copy,
        compose_format: change.compose_format.clone(),
        letter_view: change.letter_view.clone(),
        waiting,
        trust_by_address: change.trust_by_address,
        quota_warn: change.quota_warn,
        quota_limit_mb: change.quota_limit_mb,
        ..OwnPatch::default()
    }
}

fn only(own: &Own, names: &[&str]) -> Own {
    own.iter()
        .filter(|(name, _)| names.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

// Goes through `apply_own`, as a save of the mailbox's page does, and answers what really changed.
fn apply(account: &mut Account, change: &MailboxChange) -> Diff {
    let before = own_of(account);
    let patch = patch_of(change, account);
    apply_own(account, patch);
    let after = own_of(account);
    let changed: Vec<&str> = FIELDS
        .into_iter()
        .filter(|name| before.get(*name) != after.get(*name))
        .collect();
    Diff {
        before: only(&before, &changed),
        after: only(&after, &changed),
    }
}

// Keeps the undo of a change of `account` and words what the windows are told; nothing when it changed nothing.
fn settle(undos: &mut Undos, client: &Grant, account: &Account, diff: Diff) -> (MailboxDone, Option<Told>) {
    let fields: Vec<String> = FIELDS
        .into_iter()
        .filter(|name| diff.after.contains_key(*name))
        .map(str::to_owned)
        .collect();
    if fields.is_empty() {
        return (MailboxDone::default(), None);
    }
    let action = undos.push(
        &client.client_id,
        Undoable::Mailbox {
            account_id: account.id.clone(),
            before: diff.before,
            after: diff.after,
        },
    );
    let note = SetNote::Mailbox {
        mailbox: visible::line(&account.email),
        fields: fields.clone(),
    };
    let told = Told {
        changed: "accounts-changed",
        set: event(&note, &client.client_name, Some(action)),
    };
    let done = MailboxDone {
        action: Some(action),
        fields,
    };
    (done, Some(told))
}

// The server checks all of this too; the mailbox does not rely on it.
fn allowed(app: &AppHandle, client: &Grant, account_id: &str) -> Result<Arc<AppState>, String> {
    if !client.may(Right::Mailboxes) {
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

// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn change(app: AppHandle, client: Grant, change: MailboxChange) -> Result<MailboxDone, String> {
    tauri::async_runtime::spawn_blocking(move || change_now(&app, &client, &change))
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

// These fields never reach the server and the worker does not hold them: a paused mailbox takes them too.
fn change_now(app: &AppHandle, client: &Grant, change: &MailboxChange) -> Result<MailboxDone, String> {
    let state = allowed(app, client, &change.account_id)?;
    let mut account = state.account(&change.account_id).map_err(|_| NO_MAILBOX.to_owned())?;
    if apply(&mut account, change) == Diff::default() {
        return Ok(MailboxDone::default());
    }
    let mut diff = Diff::default();
    let saved = state
        .patch_account(&change.account_id, |account| diff = apply(account, change))
        .map_err(|e| {
            tracing::debug!(error = %e, "mcp: the mailbox was not saved");
            NOT_SAVED.to_owned()
        })?;
    let (done, told) = settle(&mut lock(&state.mcp.undos), client, &saved, diff);
    if let Some(told) = told {
        told.tell(&state);
    }
    Ok(done)
}

fn link_of(account: &Account) -> MailboxLink {
    if let Some(ews) = &account.ews {
        return MailboxLink::Exchange { url: ews.url.clone() };
    }
    let (imap, smtp) = (account.imap.clone(), account.smtp.clone());
    match account.auth {
        AuthMethod::OAuth { provider } => MailboxLink::Browser { provider, imap, smtp },
        AuthMethod::Password => MailboxLink::Password { imap, smtp },
    }
}

fn state_of(status: Option<&AccountStatus>) -> (MailboxState, Option<String>) {
    let Some(status) = status else {
        return (MailboxState::Connecting, None);
    };
    let state = match status.state {
        AccountState::Connecting => MailboxState::Connecting,
        AccountState::Online => MailboxState::Online,
        AccountState::Error => MailboxState::Error,
        AccountState::Paused => MailboxState::Paused,
    };
    (state, status.error.as_ref().map(|e| e.message.clone()))
}

fn view_of(account: &Account, secret_saved: Option<bool>, status: Option<&AccountStatus>) -> MailboxView {
    let (state, error) = state_of(status);
    MailboxView {
        address: account.email.clone(),
        own: MailboxOwn {
            label: account.label.clone(),
            color: account.color.clone(),
            display_name: account.display_name.clone(),
            save_sent_copy: account.save_sent_copy,
            compose_format: format_word(account.compose_format).to_owned(),
            letter_view: account.letter_view.clone().unwrap_or_default(),
            waiting: account.waiting.clone(),
            trust_by_address: account.trust_by_address,
            quota_warn: account.quota_warn,
            quota_limit_mb: account.quota_limit_mb,
        },
        attachments_dir: account.attachments_dir.clone(),
        link: link_of(account),
        login: account.username.clone(),
        secret_saved,
        state,
        error,
    }
}

// A mailbox of the client as it is now, with whether the keyring holds its secret.
pub(super) async fn view(app: AppHandle, client: Grant, account_id: String) -> Result<MailboxView, String> {
    let state = allowed(&app, &client, &account_id)?;
    let account = state.account(&account_id).map_err(|_| NO_MAILBOX.to_owned())?;
    // Only whether there is one: the secret itself is dropped here.
    let secret_saved = match crate::secrets::get(&account.id).await {
        Ok(secret) => Some(secret.is_some()),
        Err(e) => {
            tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring was not read");
            None
        }
    };
    Ok(view_of(&account, secret_saved, state.status(&account_id).as_ref()))
}

// Puts back each field that is still as the agent set it; `NotUndone::Changed` when none is.
fn put_back(account: &mut Account, before: &Own, after: &Own) -> Result<(), NotUndone> {
    let now = own_of(account);
    let back: Own = before
        .iter()
        .filter(|(name, _)| now.get(*name) == after.get(*name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if back.is_empty() {
        return Err(NotUndone::Changed);
    }
    let patch: OwnPatch = serde_json::from_value(Value::Object(back))
        .map_err(|e| NotUndone::Unfit(CmdError::new(ErrorKind::BadRequest, e.to_string())))?;
    apply_own(account, patch);
    Ok(())
}

// Takes back a change of a mailbox's own fields under one write.
pub(super) fn restore(state: &AppState, account_id: &str, before: &Own, after: &Own) -> Result<(), NotUndone> {
    let mut now = state.account(account_id).map_err(|_| NotUndone::Changed)?;
    put_back(&mut now, before, after)?;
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
    use depesha_core::account::{EwsConfig, OAuthProvider, Security, ServerConfig};
    use depesha_mcp::WaitingChange;

    use super::*;

    fn mailbox() -> Account {
        serde_json::from_str(
            r#"{"id":"a","display_name":"Ivan","email":"a@x.test","username":"a","imap":{"host":"i","port":993,"security":"tls"},"smtp":{"host":"s","port":465,"security":"tls"}}"#,
        )
        .unwrap()
    }

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Mailboxes],
            accounts: vec!["a".into()],
        }
    }

    fn asking() -> MailboxChange {
        MailboxChange {
            account_id: "a".into(),
            ..MailboxChange::default()
        }
    }

    #[test]
    fn a_change_to_what_already_is_keeps_no_undo_and_tells_nothing() {
        let mut account = mailbox();
        let same = MailboxChange {
            label: Some(String::new()),
            display_name: Some("Ivan".into()),
            compose_format: Some(String::new()),
            quota_warn: Some(true),
            waiting: Some(WaitingChange {
                park: Some(false),
                ..WaitingChange::default()
            }),
            ..asking()
        };
        let diff = apply(&mut account, &same);
        assert_eq!(diff, Diff::default());
        assert_eq!(account, mailbox());
        let mut undos = Undos::default();
        let (done, told) = settle(&mut undos, &agent(), &account, diff);
        assert_eq!(done, MailboxDone::default());
        assert!(told.is_none());
        assert!(!undos.has(1));
    }

    #[test]
    fn a_change_keeps_only_the_fields_that_changed_with_its_undo_and_tells_the_windows() {
        let mut account = mailbox();
        let change = MailboxChange {
            label: Some("Work".into()),
            color: Some("#3f7cc4".into()),
            display_name: Some("Ivan".into()),
            letter_view: Some("text".into()),
            waiting: Some(WaitingChange {
                folder: Some("Wait".into()),
                ..WaitingChange::default()
            }),
            quota_limit_mb: Some(2048),
            ..asking()
        };
        let diff = apply(&mut account, &change);
        assert_eq!(
            (
                account.label.as_str(),
                account.color.as_str(),
                account.letter_view.as_deref()
            ),
            ("Work", "#3f7cc4", Some("text"))
        );
        assert_eq!(
            account.waiting,
            Waiting {
                park: false,
                folder: "Wait".into(),
                stop_to_archive: false,
            }
        );
        assert_eq!(account.quota_limit_mb, 2048);
        assert_eq!(
            Value::Object(diff.after.clone()),
            json!({
                "label": "Work", "color": "#3f7cc4", "letter_view": "text", "quota_limit_mb": 2048,
                "waiting": { "park": false, "folder": "Wait", "stop_to_archive": false }
            })
        );
        assert_eq!(
            Value::Object(diff.before.clone()),
            json!({
                "label": "", "color": "", "letter_view": "", "quota_limit_mb": 0,
                "waiting": { "park": false, "folder": "", "stop_to_archive": false }
            })
        );

        let mut undos = Undos::default();
        let (done, told) = settle(&mut undos, &agent(), &account, diff);
        assert_eq!(
            done,
            MailboxDone {
                action: Some(1),
                fields: ["label", "color", "letter_view", "waiting", "quota_limit_mb"]
                    .map(str::to_owned)
                    .to_vec(),
            }
        );
        assert!(undos.has(1));
        let told = told.unwrap();
        assert_eq!(told.changed, "accounts-changed");
        assert_eq!(
            told.set,
            json!({
                "what": "mailbox", "mailbox": "a@x.test",
                "fields": ["label", "color", "letter_view", "waiting", "quota_limit_mb"],
                "action": 1, "client": "Agent"
            })
        );
    }

    #[test]
    fn an_empty_name_takes_the_address_and_app_drops_the_mailboxs_own_format_and_view() {
        let mut account = mailbox();
        account.compose_format = Some(BodyFormat::Html);
        account.letter_view = Some("markdown".into());
        let diff = apply(
            &mut account,
            &MailboxChange {
                display_name: Some(String::new()),
                compose_format: Some(String::new()),
                letter_view: Some(String::new()),
                ..asking()
            },
        );
        assert_eq!(account.display_name, "a@x.test");
        assert_eq!((account.compose_format, account.letter_view.as_deref()), (None, None));
        assert_eq!(
            Value::Object(diff.after),
            json!({ "display_name": "a@x.test", "compose_format": "", "letter_view": "" })
        );
    }

    #[test]
    fn undo_puts_back_only_the_fields_still_as_the_agent_left_them() {
        let mut account = mailbox();
        let diff = apply(
            &mut account,
            &MailboxChange {
                label: Some("Work".into()),
                color: Some("#3f7cc4".into()),
                compose_format: Some("markdown".into()),
                ..asking()
            },
        );
        account.label = "Edited by the user".into();
        put_back(&mut account, &diff.before, &diff.after).unwrap_or_else(|_| panic!("not put back"));
        assert_eq!(account.label, "Edited by the user");
        assert_eq!((account.color.as_str(), account.compose_format), ("", None));

        let mut account = mailbox();
        let diff = apply(
            &mut account,
            &MailboxChange {
                quota_warn: Some(false),
                ..asking()
            },
        );
        account.quota_warn = true;
        assert!(matches!(
            put_back(&mut account, &diff.before, &diff.after),
            Err(NotUndone::Changed)
        ));
    }

    #[test]
    fn the_view_tells_the_connection_and_the_state_without_a_secret() {
        let mut account = mailbox();
        account.waiting.park = true;
        let view = view_of(&account, Some(true), None);
        assert_eq!(
            view.link,
            MailboxLink::Password {
                imap: ServerConfig::new("i", 993, Security::Tls),
                smtp: ServerConfig::new("s", 465, Security::Tls),
            }
        );
        assert_eq!(
            (view.address.as_str(), view.login.as_str(), view.secret_saved),
            ("a@x.test", "a", Some(true))
        );
        assert_eq!((view.state, view.error), (MailboxState::Connecting, None));
        assert!(view.own.waiting.park);
        assert_eq!(view.own.display_name, "Ivan");

        account.auth = AuthMethod::OAuth {
            provider: OAuthProvider::Yandex,
        };
        let paused = AccountStatus {
            state: AccountState::Paused,
            error: Some(CmdError::new(ErrorKind::Auth, "the sign-in has expired")),
        };
        let view = view_of(&account, Some(false), Some(&paused));
        assert!(matches!(
            view.link,
            MailboxLink::Browser {
                provider: OAuthProvider::Yandex,
                ..
            }
        ));
        assert_eq!(
            (view.state, view.error.as_deref()),
            (MailboxState::Paused, Some("the sign-in has expired"))
        );

        account.ews = Some(EwsConfig {
            url: "https://mail.x.test/EWS/Exchange.asmx".into(),
            trusted_cert: None,
        });
        let online = AccountStatus {
            state: AccountState::Online,
            error: None,
        };
        let view = view_of(&account, None, Some(&online));
        assert_eq!(
            view.link,
            MailboxLink::Exchange {
                url: "https://mail.x.test/EWS/Exchange.asmx".into()
            }
        );
        assert_eq!((view.state, view.secret_saved), (MailboxState::Online, None));
    }
}
