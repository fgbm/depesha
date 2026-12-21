// An agent with the right to mailboxes takes one of its mailboxes out of Depesha: the work of `Host::remove_mailbox`.
// Every call asks the user first, as deleting letters for good does: undo cannot bring the mailbox back.

use std::future::Future;
use std::sync::Arc;

use depesha_core::visible;
use depesha_mcp::{CancellationToken, Client, Grant, NotDone, Right, SetNote};
use serde_json::{Value, json};
use tauri::AppHandle;

use super::changes::{INTERRUPTED, REVOKED, Told, app_state};
use super::mailboxes::NO_MAILBOX;
use super::questions::QuestionKind;
use super::questions::{self, Answer, Question};
use super::settings::event;
use crate::error::CmdResult;
use crate::state::{AppState, lock};
use crate::tr;

const NO_RIGHT: &str = "The mailboxes need their own right. Nothing was removed.";
const NOT_REMOVED: &str = "The mailbox could not be removed. Try again later.";

// What the removal needs from the app; the tests answer for it.
trait Desk: Sync {
    // `None` once the client is revoked.
    fn client(&self, client_id: &str) -> Option<Client>;
    // `None` once the mailbox is out of Depesha.
    fn email(&self, account_id: &str) -> Option<String>;
    fn outbox(&self, account_id: &str) -> CmdResult<u32>;
    fn ask(
        &self,
        client: &Grant,
        what: Question,
        cancelled: &CancellationToken,
    ) -> impl Future<Output = Result<Answer, &'static str>> + Send;
    // As the window's removal does.
    fn remove(&self, account_id: &str) -> impl Future<Output = CmdResult<()>> + Send;
    // `accounts-changed` to every window, and `mcp-set` with this payload.
    fn tell(&self, set: Value);
    // `mcp-unmade` to the main window: the person's yes came to nothing.
    fn unmade(&self, client: &Grant, email: &str);
    // `app-error`: the windows' error toast.
    fn error(&self, message: String);
}

struct Live(Arc<AppState>);

impl Desk for Live {
    fn client(&self, client_id: &str) -> Option<Client> {
        lock(&self.0.config)
            .mcp
            .clients
            .iter()
            .find(|c| c.id == client_id)
            .cloned()
    }

    fn email(&self, account_id: &str) -> Option<String> {
        self.0.account(account_id).ok().map(|a| a.email)
    }

    fn outbox(&self, account_id: &str) -> CmdResult<u32> {
        let queued = self
            .0
            .store
            .outbox()?
            .iter()
            .filter(|item| item.account_id == account_id)
            .count();
        Ok(u32::try_from(queued).unwrap_or(u32::MAX))
    }

    fn ask(
        &self,
        client: &Grant,
        what: Question,
        cancelled: &CancellationToken,
    ) -> impl Future<Output = Result<Answer, &'static str>> + Send {
        questions::ask(&self.0, client, what, cancelled)
    }

    async fn remove(&self, account_id: &str) -> CmdResult<()> {
        let removed = crate::commands::remove_mailbox(&self.0, account_id).await;
        // A step that failed may come after the letters left the Outbox.
        if !matches!(removed, Ok(0)) {
            self.0.emit("outbox-changed", json!({}));
        }
        removed.map(drop)
    }

    fn tell(&self, set: Value) {
        Told {
            changed: "accounts-changed",
            set,
        }
        .tell(&self.0);
    }

    fn unmade(&self, client: &Grant, email: &str) {
        let word = questions::unmade_mailbox(client, QuestionKind::RemoveMailbox, email);
        self.0.emit_main("mcp-unmade", word);
    }

    fn error(&self, message: String) {
        self.0.emit("app-error", json!({ "message": message }));
    }
}

// The client as the config has it now still holds the right and the mailbox, and the mailbox is in Depesha: answers
// its address.
fn held(desk: &impl Desk, client: &Grant, account_id: &str) -> Result<String, &'static str> {
    let now = desk.client(&client.client_id).ok_or(REVOKED)?;
    if !now.rights.contains(&Right::Mailboxes) {
        return Err(NO_RIGHT);
    }
    if !now.accounts.iter().any(|a| a == account_id) {
        return Err(NO_MAILBOX);
    }
    desk.email(account_id).map(|e| visible::line(&e)).ok_or(NO_MAILBOX)
}

fn refused(why: &str) -> NotDone {
    NotDone::Refused(why.to_owned())
}

async fn remove(
    desk: &impl Desk,
    client: &Grant,
    account_id: &str,
    cancelled: &CancellationToken,
) -> Result<String, NotDone> {
    // The server checks the grant too; a removal that undo cannot bring back does not rely on it.
    if !client.may(Right::Mailboxes) {
        return Err(refused(NO_RIGHT));
    }
    if !client.accounts.iter().any(|a| a == account_id) {
        return Err(refused(NO_MAILBOX));
    }
    let asked = held(desk, client, account_id).map_err(refused)?;
    let outbox = desk.outbox(account_id).map_err(|e| {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the outbox was not read");
        refused(NOT_REMOVED)
    })?;
    let what = Question::RemoveMailbox {
        account_id: account_id.to_owned(),
        email: asked.clone(),
        outbox,
    };
    match desk.ask(client, what, cancelled).await.map_err(refused)? {
        Answer::Allowed => {}
        Answer::Declined => return Err(NotDone::Declined),
        Answer::Unanswered => return Err(NotDone::Unanswered),
    }
    // The user may have revoked the client or removed the mailbox while deciding.
    let email = held(desk, client, account_id).map_err(|why| {
        // A revoke or a mailbox taken from the agent is the user's own doing and needs no word.
        if desk.email(account_id).is_none() {
            desk.unmade(client, &asked);
        }
        refused(why)
    })?;
    let failed = desk.remove(account_id).await.err();
    if let Some(e) = &failed {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the mailbox removal failed");
    }
    // A removal that fails after the mailbox left the config has removed it all the same.
    if desk.email(account_id).is_some() {
        desk.error(tr!("Could not remove {email}", "Не удалось удалить ящик {email}"));
        return Err(refused(NOT_REMOVED));
    }
    // The keyring is the removal's last step, so a failure after the config left the password there.
    if failed.is_some() {
        desk.error(tr!(
            "{email} was removed, but its sign-in stayed in the keyring",
            "Ящик {email} удалён, но данные входа остались в связке ключей"
        ));
    }
    let note = SetNote::MailboxRemoved { mailbox: email.clone() };
    desk.tell(event(&note, &client.client_name, None));
    Ok(email)
}

// Runs to its end even when the call that asked for it is dropped: the removal and its events are one. `cancelled`
// withdraws only the question.
pub(super) async fn remove_mailbox(
    app: AppHandle,
    client: Grant,
    account_id: String,
    cancelled: CancellationToken,
) -> Result<String, NotDone> {
    tauri::async_runtime::spawn(async move {
        let live = Live(app_state(&app)?);
        remove(&live, &client, &account_id, &cancelled).await
    })
    .await
    .map_err(|_| refused(INTERRUPTED))?
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use depesha_core::ErrorKind;
    use depesha_core::account::Account;

    use super::*;
    use crate::config::Config;
    use crate::error::CmdError;
    use crate::lang::{self, Lang};

    type Meanwhile = Box<dyn Fn(&mut Config) + Send + Sync>;

    struct Fake {
        config: Mutex<Config>,
        outbox: u32,
        answer: Answer,
        // What the user or the app does while the question waits.
        meanwhile: Option<Meanwhile>,
        // The removal fails before the mailbox leaves the config.
        fails: bool,
        // The removal fails after the mailbox left the config.
        fails_after: bool,
        asked: Mutex<Vec<Question>>,
        removed: Mutex<Vec<String>>,
        told: Mutex<Vec<Value>>,
        unmade: Mutex<Vec<String>>,
        errors: Mutex<Vec<String>>,
    }

    impl Desk for Fake {
        fn client(&self, client_id: &str) -> Option<Client> {
            let config = self.config.lock().unwrap();
            config.mcp.clients.iter().find(|c| c.id == client_id).cloned()
        }

        fn email(&self, account_id: &str) -> Option<String> {
            let config = self.config.lock().unwrap();
            config
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .map(|a| a.email.clone())
        }

        fn outbox(&self, _: &str) -> CmdResult<u32> {
            Ok(self.outbox)
        }

        async fn ask(&self, _: &Grant, what: Question, _: &CancellationToken) -> Result<Answer, &'static str> {
            self.asked.lock().unwrap().push(what);
            if let Some(change) = &self.meanwhile {
                change(&mut self.config.lock().unwrap());
            }
            Ok(self.answer)
        }

        async fn remove(&self, account_id: &str) -> CmdResult<()> {
            if self.fails {
                return Err(CmdError::new(ErrorKind::Other, "the cache is busy"));
            }
            gone(&mut self.config.lock().unwrap(), account_id);
            self.removed.lock().unwrap().push(account_id.to_owned());
            if self.fails_after {
                return Err(CmdError::new(ErrorKind::Keyring, "the keyring is locked"));
            }
            Ok(())
        }

        fn tell(&self, set: Value) {
            self.told.lock().unwrap().push(set);
        }

        fn unmade(&self, _: &Grant, email: &str) {
            self.unmade.lock().unwrap().push(email.to_owned());
        }

        fn error(&self, message: String) {
            self.errors.lock().unwrap().push(message);
        }
    }

    // As `AppState::remove_account` takes a mailbox out of the config.
    fn gone(config: &mut Config, account_id: &str) {
        config.accounts.retain(|a| a.id != account_id);
        crate::mcp::forget_account(config, account_id);
    }

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Mailboxes],
            accounts: vec!["a".into(), "b".into()],
        }
    }

    fn fake(answer: Answer) -> Fake {
        let account = |id: &str, email: &str| -> Account {
            serde_json::from_value(json!({
                "id": id, "display_name": "Ivan", "email": email, "username": email,
                "imap": { "host": "i", "port": 993, "security": "tls" },
                "smtp": { "host": "s", "port": 465, "security": "tls" }
            }))
            .unwrap()
        };
        let mut config = Config {
            accounts: vec![account("a", "a@x\u{202E}.test"), account("b", "b@x.test")],
            ..Config::default()
        };
        let grant = agent();
        config.mcp.clients.push(Client {
            id: grant.client_id,
            name: grant.client_name,
            rights: grant.rights,
            accounts: grant.accounts,
            token_hash: "h".into(),
            created_at: 0,
        });
        Fake {
            config: Mutex::new(config),
            outbox: 2,
            answer,
            meanwhile: None,
            fails: false,
            fails_after: false,
            asked: Mutex::new(Vec::new()),
            removed: Mutex::new(Vec::new()),
            told: Mutex::new(Vec::new()),
            unmade: Mutex::new(Vec::new()),
            errors: Mutex::new(Vec::new()),
        }
    }

    async fn removing(fake: &Fake, client: &Grant) -> Result<String, NotDone> {
        remove(fake, client, "a", &CancellationToken::new()).await
    }

    fn nothing_removed(fake: &Fake) {
        assert!(fake.removed.lock().unwrap().is_empty());
        assert!(fake.told.lock().unwrap().is_empty());
        assert!(fake.errors.lock().unwrap().is_empty());
        assert!(fake.email("a").is_some());
    }

    #[tokio::test]
    async fn the_question_names_the_mailbox_and_counts_its_outbox() {
        let fake = fake(Answer::Declined);
        assert_eq!(removing(&fake, &agent()).await, Err(NotDone::Declined));
        assert_eq!(
            *fake.asked.lock().unwrap(),
            [Question::RemoveMailbox {
                account_id: "a".into(),
                email: "a@x.test".into(),
                outbox: 2,
            }]
        );
        nothing_removed(&fake);
    }

    #[tokio::test]
    async fn a_yes_removes_the_mailbox_from_depesha_and_from_the_client() {
        let fake = fake(Answer::Allowed);
        assert_eq!(removing(&fake, &agent()).await, Ok("a@x.test".to_owned()));
        assert_eq!(*fake.removed.lock().unwrap(), ["a"]);
        assert_eq!(fake.email("a"), None);
        assert_eq!(fake.client("c1").unwrap().accounts, ["b"]);
        assert_eq!(
            *fake.told.lock().unwrap(),
            [json!({ "what": "mailbox_removed", "mailbox": "a@x.test", "action": null, "client": "Agent" })]
        );
        assert!(fake.errors.lock().unwrap().is_empty() && fake.unmade.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn no_and_no_answer_remove_nothing() {
        for answer in [Answer::Declined, Answer::Unanswered] {
            let fake = fake(answer);
            let expected = if answer == Answer::Declined {
                NotDone::Declined
            } else {
                NotDone::Unanswered
            };
            assert_eq!(removing(&fake, &agent()).await, Err(expected));
            nothing_removed(&fake);
        }
    }

    #[tokio::test]
    async fn a_revoke_a_lost_right_or_a_mailbox_gone_while_the_user_decides_removes_nothing() {
        let revoke: Meanwhile = Box::new(|config: &mut Config| config.mcp.clients.clear());
        let lose_right: Meanwhile = Box::new(|config: &mut Config| config.mcp.clients[0].rights = vec![Right::Read]);
        let lose_mailbox: Meanwhile =
            Box::new(|config: &mut Config| config.mcp.clients[0].accounts.retain(|a| a != "a"));
        for (meanwhile, why) in [(revoke, REVOKED), (lose_right, NO_RIGHT), (lose_mailbox, NO_MAILBOX)] {
            let mut fake = fake(Answer::Allowed);
            fake.meanwhile = Some(meanwhile);
            assert_eq!(removing(&fake, &agent()).await, Err(refused(why)));
            assert_eq!(fake.asked.lock().unwrap().len(), 1);
            assert!(fake.unmade.lock().unwrap().is_empty(), "{why}");
            nothing_removed(&fake);
        }

        let mut fake = fake(Answer::Allowed);
        fake.meanwhile = Some(Box::new(|config: &mut Config| gone(config, "a")));
        assert_eq!(removing(&fake, &agent()).await, Err(refused(NO_MAILBOX)));
        assert!(fake.removed.lock().unwrap().is_empty() && fake.told.lock().unwrap().is_empty());
        assert_eq!(*fake.unmade.lock().unwrap(), ["a@x.test"]);
    }

    #[tokio::test]
    async fn outside_the_grant_nobody_is_asked() {
        let fake = fake(Answer::Allowed);
        let no_right = Grant {
            rights: vec![Right::Read],
            ..agent()
        };
        let other = Grant {
            accounts: vec!["b".into()],
            ..agent()
        };
        let stranger = Grant {
            client_id: "c2".into(),
            ..agent()
        };
        for (client, why) in [(no_right, NO_RIGHT), (other, NO_MAILBOX), (stranger, REVOKED)] {
            assert_eq!(removing(&fake, &client).await, Err(refused(why)));
        }
        assert!(fake.asked.lock().unwrap().is_empty());
        nothing_removed(&fake);
    }

    #[tokio::test]
    async fn a_removal_that_fails_before_the_config_is_shown_to_the_user_too() {
        for (language, shown) in [
            (Lang::Ru, "Не удалось удалить ящик a@x.test"),
            (Lang::En, "Could not remove a@x.test"),
        ] {
            lang::pin(language);
            let mut fake = fake(Answer::Allowed);
            fake.fails = true;
            assert_eq!(removing(&fake, &agent()).await, Err(refused(NOT_REMOVED)));
            assert!(fake.removed.lock().unwrap().is_empty() && fake.told.lock().unwrap().is_empty());
            assert!(fake.email("a").is_some());
            assert_eq!(*fake.errors.lock().unwrap(), [shown]);
        }
    }

    #[tokio::test]
    async fn a_removal_that_fails_after_the_config_is_done_and_tells_the_user_of_the_password_left() {
        lang::pin(Lang::En);
        let mut fake = fake(Answer::Allowed);
        fake.fails_after = true;
        assert_eq!(removing(&fake, &agent()).await, Ok("a@x.test".to_owned()));
        assert_eq!(fake.email("a"), None);
        assert_eq!(fake.told.lock().unwrap().len(), 1);
        assert_eq!(
            *fake.errors.lock().unwrap(),
            ["a@x.test was removed, but its sign-in stayed in the keyring"]
        );
    }
}
