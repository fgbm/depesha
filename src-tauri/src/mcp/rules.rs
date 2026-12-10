//! The rules of contacts an agent with the right to settings sets: the work of `Host::set_contact_rule`, and the
//! taking back of such a change.

use depesha_core::store::{PersonRule, Store};
use depesha_core::visible;
use depesha_mcp::{Grant, RULES_LISTED, Right, RuleChange, RuleDone, RuleView, SetNote, contact_address};
use serde_json::json;
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Told, Undoable, Undos, app_state, still_member};
use super::settings::{NO_RIGHT, event};
use crate::state::{AppState, lock};

const NOT_KNOWN: &str = "That is not a rule Depesha knows. Nothing was changed.";
const NOT_SAVED: &str = "The rule could not be saved. Nothing was changed.";
/// As src/lib/people.ts allows them; empty follows the mailbox.
const FORMATS: [&str; 4] = ["", "plain", "html", "markdown"];
const VIEWS: [&str; 4] = ["", "html", "markdown", "text"];

pub(super) type Rule = PersonRule;

// For `Host::settings`: one more than read_settings lists, to tell there are more.
pub(super) fn all(store: &Store) -> depesha_core::Result<Vec<RuleView>> {
    Ok(store
        .people_with_rules(RULES_LISTED + 1)?
        .into_iter()
        .map(|(email, rule)| RuleView {
            email,
            format: rule.send_format,
            view: rule.view,
        })
        .collect())
}

// The host's own check, whatever the server let through.
fn refusal(change: &RuleChange) -> Option<&'static str> {
    let known = |part: &Option<String>, allowed: &[&str]| part.as_deref().is_none_or(|p| allowed.contains(&p));
    let address = contact_address(&change.email).as_deref() == Some(change.email.as_str());
    (!address || !known(&change.format, &FORMATS) || !known(&change.view, &VIEWS)).then_some(NOT_KNOWN)
}

// Keeps the undo of a change of `email`'s rule and words what the windows are told; nothing when it already was so.
fn settle(undos: &mut Undos, client: &Grant, email: &str, before: Rule, after: Rule) -> (RuleDone, Option<Told>) {
    let mut done = RuleDone {
        format: after.send_format.clone(),
        view: after.view.clone(),
        ..RuleDone::default()
    };
    if after == before {
        return (done, None);
    }
    let action = undos.push(
        &client.client_id,
        Undoable::Rule {
            email: email.to_owned(),
            before,
            after,
        },
    );
    let note = SetNote::Rule {
        email: visible::line(email),
    };
    done.action = Some(action);
    done.changed = true;
    let told = Told {
        changed: "people-changed",
        set: event(&note, &client.client_name, Some(action)),
    };
    (done, Some(told))
}

/// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn change(app: AppHandle, client: Grant, change: RuleChange) -> Result<RuleDone, String> {
    tauri::async_runtime::spawn_blocking(move || change_now(&app, &client, &change))
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

fn change_now(app: &AppHandle, client: &Grant, change: &RuleChange) -> Result<RuleDone, String> {
    // The server checks all of this too; the address book does not rely on it.
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned());
    }
    if let Some(why) = refusal(change) {
        return Err(why.to_owned());
    }
    let state = app_state(app)?;
    if !still_member(&state, client) {
        return Err(REVOKED.to_owned());
    }
    let (before, after) = state
        .store
        .set_person_rule(&change.email, change.format.as_deref(), change.view.as_deref())
        .map_err(|e| {
            tracing::debug!(error = %e, "mcp: the rule was not saved");
            NOT_SAVED.to_owned()
        })?;
    let (done, told) = settle(&mut lock(&state.mcp.undos), client, &change.email, before, after);
    if let Some(told) = told {
        told.tell(&state);
    }
    Ok(done)
}

// The rule goes back only while it is still as the agent set it.
pub(super) fn restore(state: &AppState, email: &str, before: &Rule, after: &Rule) -> Result<(), NotUndone> {
    match state.store.restore_person_rule(email, before, after) {
        Ok(true) => {
            state.emit("people-changed", json!({}));
            Ok(())
        }
        Ok(false) => Err(NotUndone::Changed),
        Err(e) => Err(NotUndone::Unsaved(e.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asking(email: &str, format: Option<&str>, view: Option<&str>) -> RuleChange {
        RuleChange {
            email: email.into(),
            format: format.map(str::to_owned),
            view: view.map(str::to_owned),
        }
    }

    fn rule(format: &str, view: &str) -> Rule {
        PersonRule {
            send_format: format.to_owned(),
            view: view.to_owned(),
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

    #[test]
    fn the_host_takes_only_a_bare_address_and_known_values() {
        assert_eq!(refusal(&asking("bob@example.org", Some("plain"), Some(""))), None);
        for bad in [
            asking("", Some("plain"), None),
            asking("bob", Some("plain"), None),
            asking("Bob <bob@example.org>", Some("plain"), None),
            asking("bob@exa\u{200B}mple.org", Some("plain"), None),
            asking("bob@example.org", Some("text"), None),
            asking("bob@example.org", None, Some("plain")),
        ] {
            assert_eq!(refusal(&bad), Some(NOT_KNOWN), "{bad:?}");
        }
    }

    #[test]
    fn a_rule_that_already_is_so_keeps_no_undo_and_tells_nothing() {
        let mut undos = Undos::default();
        let (done, told) = settle(
            &mut undos,
            &agent(),
            "bob@example.org",
            rule("plain", ""),
            rule("plain", ""),
        );
        assert_eq!(
            done,
            RuleDone {
                format: "plain".into(),
                ..RuleDone::default()
            }
        );
        assert!(told.is_none());
        assert!(!undos.has(1));
    }

    #[test]
    fn a_changed_rule_keeps_its_undo_and_tells_the_windows() {
        let mut undos = Undos::default();
        let (done, told) = settle(
            &mut undos,
            &agent(),
            "bob@example.org",
            rule("", ""),
            rule("plain", "text"),
        );
        assert_eq!(
            done,
            RuleDone {
                action: Some(1),
                changed: true,
                format: "plain".into(),
                view: "text".into(),
            }
        );
        assert!(undos.has(1));
        let told = told.unwrap();
        assert_eq!(told.changed, "people-changed");
        assert_eq!(
            told.set,
            json!({ "what": "rule", "email": "bob@example.org", "action": 1, "client": "Agent" })
        );
    }

    #[test]
    fn the_rules_are_read_with_one_more_than_read_settings_lists() {
        let store = Store::open_in_memory().unwrap();
        store.set_person_rule("bob@example.org", Some("plain"), None).unwrap();
        assert_eq!(
            all(&store).unwrap(),
            [RuleView {
                email: "bob@example.org".into(),
                format: "plain".into(),
                view: String::new(),
            }]
        );
        for n in 0..=RULES_LISTED {
            store
                .set_person_rule(&format!("p{n:03}@example.org"), None, Some("text"))
                .unwrap();
        }
        assert_eq!(all(&store).unwrap().len(), RULES_LISTED + 1);
    }
}
