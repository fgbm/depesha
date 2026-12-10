use depesha_core::visible;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::take_back,
    drafting::parse_addr,
    host::{RuleChange, RuleDone, RuleView, SetNote},
    letters,
    reading::{Env, Out, text},
    settings::{NOTHING_CHANGED, either},
};

/// The contact rules read_settings lists; the host reads one more to tell there are more.
pub const RULES_LISTED: usize = 200;
/// The word for "" in a rule: the mailbox decides.
const MAILBOX: &str = "mailbox";
const FORMATS: [&str; 3] = ["plain", "html", "markdown"];
const VIEWS: [&str; 3] = ["html", "markdown", "text"];

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ContactRuleArgs {
    /// The address of the contact, as a@b.org.
    pub email: String,
    /// How letters to the contact are written: plain, html, markdown, or mailbox to follow the mailbox.
    pub format: Option<String>,
    /// Which form of the contact's letters the reader shows: html, markdown, text, or mailbox to follow the mailbox.
    pub view: Option<String>,
}

/// The bare address a rule is kept under, from `a@b.org` or `Name <a@b.org>`; `None` when it is not an address.
pub fn contact_address(wanted: &str) -> Option<String> {
    parse_addr(wanted).map(|a| visible::line(&a.email))
}

/// The value as the rule keeps it, `mailbox` being "".
fn part(wanted: Option<String>, name: &str, allowed: &[&str]) -> Result<Option<String>, String> {
    let Some(wanted) = wanted else {
        return Ok(None);
    };
    let wanted = wanted.trim().to_lowercase();
    if wanted == MAILBOX {
        return Ok(Some(String::new()));
    }
    if allowed.contains(&wanted.as_str()) {
        return Ok(Some(wanted));
    }
    let words = [allowed, &[MAILBOX]].concat();
    Err(format!("{name} must be {}. {NOTHING_CHANGED}", either(&words)))
}

fn shown(value: &str) -> String {
    if value.is_empty() {
        MAILBOX.to_owned()
    } else {
        letters::field(value)
    }
}

fn rule_line(format: &str, view: &str) -> String {
    format!("format {}; view {}", shown(format), shown(view))
}

/// The contacts with a rule, for read_settings.
pub(crate) fn listed(rules: &[RuleView]) -> String {
    let mut out = String::from("Contact rules (change them with set_contact_rule):\n");
    if rules.is_empty() {
        out.push_str("none\n");
    }
    for rule in rules.iter().take(RULES_LISTED) {
        out.push_str(&format!(
            "{}: {}\n",
            letters::field(&rule.email),
            rule_line(&rule.format, &rule.view)
        ));
    }
    if rules.len() > RULES_LISTED {
        out.push_str(&format!(
            "and more: only the first {RULES_LISTED} by address are listed\n"
        ));
    }
    out
}

fn answer(email: &str, done: &RuleDone) -> String {
    let mut out = format!(
        "Set the rule of {}: {}.",
        letters::field(email),
        rule_line(&done.format, &done.view)
    );
    if let Some(action) = done.action {
        out.push_str(&take_back(action));
    }
    out
}

impl Env {
    pub async fn set_contact_rule(&self, args: ContactRuleArgs) -> Out {
        if args.format.is_none() && args.view.is_none() {
            return Err(format!("Give format, view or both. {NOTHING_CHANGED}"));
        }
        let format = part(args.format, "format", &FORMATS)?;
        let view = part(args.view, "view", &VIEWS)?;
        let email = contact_address(&args.email)
            .ok_or_else(|| format!("email must be an address like a@b.org. {NOTHING_CHANGED}"))?;
        let rule = RuleChange {
            email: email.clone(),
            format,
            view,
        };
        let done = self.host.set_contact_rule(&self.grant, rule).await?;
        if !done.changed {
            return text("Nothing changed: the rule already is so.".to_owned());
        }
        self.note.action(done.action);
        self.note.set(SetNote::Rule { email: email.clone() });
        text(answer(&email, &done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailbox_means_empty_and_other_words_are_refused() {
        assert_eq!(part(None, "format", &FORMATS), Ok(None));
        assert_eq!(
            part(Some(" Mailbox ".into()), "format", &FORMATS),
            Ok(Some(String::new()))
        );
        assert_eq!(part(Some("HTML".into()), "view", &VIEWS), Ok(Some("html".into())));
        assert_eq!(
            part(Some("plain".into()), "view", &VIEWS),
            Err("view must be html, markdown, text or mailbox. Nothing was changed.".into())
        );
    }

    #[test]
    fn a_contact_is_kept_under_the_bare_address() {
        assert_eq!(
            contact_address(" Bob <Bob@Example.org> ").as_deref(),
            Some("Bob@Example.org")
        );
        for bad in ["bob", "", "bob@exa\u{200B}mple.org", "a b@example.org"] {
            assert_eq!(contact_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_answer_names_both_parts_and_the_undo() {
        let done = RuleDone {
            action: Some(6),
            changed: true,
            format: "plain".into(),
            view: String::new(),
        };
        assert_eq!(
            answer("bob@example.org", &done),
            "Set the rule of bob@example.org: format plain; view mailbox. To take it back, call undo with action 6."
        );
    }
}
