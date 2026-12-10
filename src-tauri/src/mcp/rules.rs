//! The rules of contacts an agent with the right to settings sets: the work of `Host::set_contact_rule`, and the
//! taking back of such a change.

use depesha_core::store::{Person, Store};
use depesha_core::visible;
use depesha_mcp::{Grant, Right, RuleChange, RuleDone, RuleView, SetNote};
use serde_json::json;
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Undoable, app_state, still_member};
use super::settings::{NO_RIGHT, event};
use crate::state::{AppState, lock};

const NOT_KNOWN: &str = "That is not a rule Depesha knows. Nothing was changed.";
const NOT_SAVED: &str = "The rule could not be saved. Nothing was changed.";
/// As src/lib/people.ts allows them; empty follows the mailbox.
const FORMATS: [&str; 4] = ["", "plain", "html", "markdown"];
const VIEWS: [&str; 4] = ["", "html", "markdown", "text"];

/// The format and the view of a contact.
pub(super) type Rule = (String, String);

/// Every contact with a rule, by address, for `Host::settings`.
pub(super) fn all(store: &Store) -> depesha_core::Result<Vec<RuleView>> {
    let mut rules: Vec<RuleView> = store
        .people("")?
        .into_iter()
        .filter(|p| !p.send_format.is_empty() || !p.view.is_empty())
        .map(|p| RuleView {
            email: p.email,
            format: p.send_format,
            view: p.view,
        })
        .collect();
    rules.sort_by_cached_key(|r| r.email.to_lowercase());
    Ok(rules)
}

/// Both empty for an address without a record.
fn rule_of(store: &Store, email: &str) -> depesha_core::Result<Rule> {
    Ok(store
        .person(email)?
        .map_or_else(Rule::default, |p| (p.send_format, p.view)))
}

/// Writes the rule on the record of the address, making a record as the contact card does for one without.
fn write(store: &Store, email: &str, rule: &Rule) -> depesha_core::Result<()> {
    let mut person = store.person(email)?.unwrap_or_else(|| Person {
        email: email.to_owned(),
        ..Person::default()
    });
    person.send_format.clone_from(&rule.0);
    person.view.clone_from(&rule.1);
    store.save_person(&person)?;
    Ok(())
}

/// The rule before and after, or `None` when it already was so.
fn set(store: &Store, change: &RuleChange) -> depesha_core::Result<Option<(Rule, Rule)>> {
    let before = rule_of(store, &change.email)?;
    let after = (
        change.format.clone().unwrap_or_else(|| before.0.clone()),
        change.view.clone().unwrap_or_else(|| before.1.clone()),
    );
    if after == before {
        return Ok(None);
    }
    write(store, &change.email, &after)?;
    Ok(Some((before, after)))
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
    let known = |part: &Option<String>, allowed: &[&str]| part.as_deref().is_none_or(|p| allowed.contains(&p));
    if visible::line(&change.email).is_empty() || !known(&change.format, &FORMATS) || !known(&change.view, &VIEWS) {
        return Err(NOT_KNOWN.to_owned());
    }
    let state = app_state(app)?;
    if !still_member(&state, client) {
        return Err(REVOKED.to_owned());
    }
    let not_saved = |e: depesha_core::Error| {
        tracing::debug!(error = %e, "mcp: the rule was not saved");
        NOT_SAVED.to_owned()
    };
    let Some((before, after)) = set(&state.store, change).map_err(not_saved)? else {
        let (format, view) = rule_of(&state.store, &change.email).map_err(not_saved)?;
        return Ok(RuleDone {
            format,
            view,
            ..RuleDone::default()
        });
    };
    let action = lock(&state.mcp.undos).push(
        &client.client_id,
        Undoable::Rule {
            email: change.email.clone(),
            before,
            after: after.clone(),
        },
    );
    let note = SetNote::Rule {
        email: visible::line(&change.email),
    };
    state.emit("people-changed", json!({}));
    state.emit_main("mcp-set", event(&note, &client.client_name, Some(action)));
    Ok(RuleDone {
        action: Some(action),
        changed: true,
        format: after.0,
        view: after.1,
    })
}

/// Puts `before` back only while the rule is still as the agent set it.
fn put_back(store: &Store, email: &str, before: &Rule, after: &Rule) -> Result<(), NotUndone> {
    let now = rule_of(store, email).map_err(|e| NotUndone::Unsaved(e.into()))?;
    if now != *after {
        return Err(NotUndone::Changed);
    }
    write(store, email, before).map_err(|e| NotUndone::Unsaved(e.into()))
}

/// Takes back a change of a contact's rule.
pub(super) fn restore(state: &AppState, email: &str, before: &Rule, after: &Rule) -> Result<(), NotUndone> {
    put_back(&state.store, email, before, after)?;
    state.emit("people-changed", json!({}));
    Ok(())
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
        (format.to_owned(), view.to_owned())
    }

    #[test]
    fn a_rule_on_an_address_without_a_record_makes_one() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.person("bob@example.org").unwrap().is_none());
        let (before, after) = set(&store, &asking("Bob@Example.org", Some("plain"), None))
            .unwrap()
            .unwrap();
        assert_eq!((before, after), (rule("", ""), rule("plain", "")));
        let kept = store.person("bob@example.org").unwrap().unwrap();
        assert_eq!((kept.send_format.as_str(), kept.view.as_str()), ("plain", ""));
        assert_eq!(
            all(&store).unwrap(),
            [RuleView {
                email: "Bob@Example.org".into(),
                format: "plain".into(),
                view: String::new(),
            }]
        );
        assert_eq!(
            set(&store, &asking("bob@example.org", Some("plain"), None)).unwrap(),
            None
        );
    }

    #[test]
    fn a_rule_changes_only_the_part_asked_and_keeps_the_rest_of_the_record() {
        let store = Store::open_in_memory().unwrap();
        store
            .save_person(&Person {
                email: "eve@example.org".into(),
                name: "Eve".into(),
                note: "a note".into(),
                send_format: "html".into(),
                ..Person::default()
            })
            .unwrap();
        let (before, after) = set(&store, &asking("eve@example.org", None, Some("text")))
            .unwrap()
            .unwrap();
        assert_eq!((before, after), (rule("html", ""), rule("html", "text")));
        let kept = store.person("eve@example.org").unwrap().unwrap();
        assert_eq!((kept.name.as_str(), kept.note.as_str()), ("Eve", "a note"));
        set(&store, &asking("eve@example.org", Some(""), Some(""))).unwrap();
        assert!(all(&store).unwrap().is_empty());
    }

    #[test]
    fn undo_puts_the_rule_back_only_while_it_is_as_the_agent_set_it() {
        let store = Store::open_in_memory().unwrap();
        let (before, after) = set(&store, &asking("bob@example.org", Some("markdown"), Some("html")))
            .unwrap()
            .unwrap();
        put_back(&store, "bob@example.org", &before, &after).unwrap_or_else(|_| panic!("not put back"));
        assert_eq!(rule_of(&store, "bob@example.org").unwrap(), rule("", ""));

        let (before, after) = set(&store, &asking("bob@example.org", Some("plain"), None))
            .unwrap()
            .unwrap();
        set(&store, &asking("bob@example.org", None, Some("text"))).unwrap();
        assert!(matches!(
            put_back(&store, "bob@example.org", &before, &after),
            Err(NotUndone::Changed)
        ));
        assert_eq!(rule_of(&store, "bob@example.org").unwrap(), rule("plain", "text"));
    }
}
