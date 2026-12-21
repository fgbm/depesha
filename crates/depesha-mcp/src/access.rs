use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

/// A group of tools an agent may use; an agent holds a set of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Right {
    Read,
    Order,
    Drafts,
    /// Replacing and deleting drafts that the agent did not write.
    OthersDrafts,
    /// Sending drafts, each with the user's yes.
    Send,
    /// Erasing letters with no way back, each call with the user's yes.
    DeleteForever,
    /// Reading and changing the open settings and switching built-in plugins; each change can be undone.
    Settings,
    /// Reading the agent's own mailboxes, changing their own fields with undo, adding a mailbox, changing a sign-in and
    /// removing a mailbox with the user's yes; a password is only typed in, never shown.
    Mailboxes,
}

impl Right {
    /// Always holds `Read`, and `Drafts` with `OthersDrafts` or `Send`; each right once, in the order of declaration.
    pub fn normalized(mut rights: Vec<Right>) -> Vec<Right> {
        rights.push(Right::Read);
        if rights.contains(&Right::OthersDrafts) || rights.contains(&Right::Send) {
            rights.push(Right::Drafts);
        }
        rights.sort_unstable();
        rights.dedup();
        rights
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Stored")]
pub struct Client {
    pub id: String,
    pub name: String,
    pub rights: Vec<Right>,
    pub accounts: Vec<String>,
    /// Lowercase hex SHA-256 of the token text.
    pub token_hash: String,
    /// Unix seconds.
    pub created_at: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Level {
    Read,
    Write,
}

// Versions 0.8.25 and 0.8.26 saved `level` instead of `rights`.
// An entry with neither is refused: it must not gain a right to read.
#[derive(Deserialize)]
struct Stored {
    id: String,
    name: String,
    #[serde(default)]
    rights: Option<Vec<Right>>,
    #[serde(default)]
    level: Option<Level>,
    accounts: Vec<String>,
    token_hash: String,
    created_at: i64,
}

impl TryFrom<Stored> for Client {
    type Error = &'static str;

    fn try_from(stored: Stored) -> Result<Self, Self::Error> {
        let rights = match (stored.rights, stored.level) {
            (Some(rights), _) => rights,
            (None, Some(Level::Write)) => vec![Right::Read, Right::Order, Right::Drafts],
            (None, Some(Level::Read)) => vec![Right::Read],
            (None, None) => return Err("a client without rights"),
        };
        Ok(Self {
            id: stored.id,
            name: stored.name,
            rights: Right::normalized(rights),
            accounts: stored.accounts,
            token_hash: stored.token_hash,
            created_at: stored.created_at,
        })
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("rights", &self.rights)
            .field("accounts", &self.accounts)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// A new token and its hash. The token is shown to the user once and never stored.
pub fn issue() -> Result<(String, String), ring::error::Unspecified> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes)?;
    let token = format!("dpsh_{}", URL_SAFE_NO_PAD.encode(bytes));
    let hashed = hash(&token);
    Ok((token, hashed))
}

pub fn hash(token: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = digest::digest(&digest::SHA256, token.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 15)]));
    }
    out
}

/// What one request is allowed to do; the gate puts it into the request's extensions.
#[derive(Clone, Debug)]
pub struct Grant {
    pub client_id: String,
    pub client_name: String,
    pub rights: Vec<Right>,
    pub accounts: Vec<String>,
}

impl Grant {
    pub fn of(client: &Client) -> Self {
        Self {
            client_id: client.id.clone(),
            client_name: client.name.clone(),
            rights: client.rights.clone(),
            accounts: client.accounts.clone(),
        }
    }

    pub fn may(&self, right: Right) -> bool {
        self.rights.contains(&right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(extra: &str) -> Client {
        serde_json::from_str(&format!(
            r#"{{"id":"c","name":"n",{extra}"accounts":["a"],"token_hash":"h","created_at":5}}"#
        ))
        .unwrap()
    }

    #[test]
    fn an_old_level_reads_as_rights() {
        assert_eq!(stored(r#""level":"read","#).rights, [Right::Read]);
        assert_eq!(
            stored(r#""level":"write","#).rights,
            [Right::Read, Right::Order, Right::Drafts]
        );
    }

    #[test]
    fn a_client_without_rights_and_level_is_not_read() {
        for extra in ["", r#""level":null,"#, r#""rights":null,"level":null,"#] {
            let text = format!(r#"{{"id":"c","name":"n",{extra}"accounts":["a"],"token_hash":"h","created_at":5}}"#);
            assert!(serde_json::from_str::<Client>(&text).is_err(), "{text}");
        }
    }

    #[test]
    fn saved_rights_are_kept_and_normalized() {
        assert_eq!(
            stored(r#""rights":["drafts","drafts"],"#).rights,
            [Right::Read, Right::Drafts]
        );
        assert_eq!(
            stored(r#""rights":["order"],"level":"write","#).rights,
            [Right::Read, Right::Order]
        );
        assert_eq!(
            Right::normalized(vec![Right::Drafts, Right::Order, Right::Read, Right::Order]),
            [Right::Read, Right::Order, Right::Drafts]
        );
        assert_eq!(
            stored(r#""rights":["others_drafts","drafts"],"#).rights,
            [Right::Read, Right::Drafts, Right::OthersDrafts]
        );
    }

    #[test]
    fn the_right_to_others_drafts_brings_the_right_to_drafts() {
        assert_eq!(
            Right::normalized(vec![Right::OthersDrafts]),
            [Right::Read, Right::Drafts, Right::OthersDrafts]
        );
        assert_eq!(
            stored(r#""rights":["order","others_drafts"],"#).rights,
            [Right::Read, Right::Order, Right::Drafts, Right::OthersDrafts]
        );
        assert_eq!(Right::normalized(vec![Right::Drafts]), [Right::Read, Right::Drafts]);
    }

    #[test]
    fn the_right_to_delete_forever_is_kept_and_brings_nothing_else() {
        assert_eq!(
            Right::normalized(vec![Right::DeleteForever]),
            [Right::Read, Right::DeleteForever]
        );
        assert_eq!(
            Right::normalized(vec![Right::DeleteForever, Right::OthersDrafts]),
            [Right::Read, Right::Drafts, Right::OthersDrafts, Right::DeleteForever]
        );
        assert_eq!(
            stored(r#""rights":["delete_forever"],"#).rights,
            [Right::Read, Right::DeleteForever]
        );
        assert_eq!(
            serde_json::to_string(&Right::DeleteForever).unwrap(),
            r#""delete_forever""#
        );
    }

    #[test]
    fn the_right_to_settings_is_kept_after_delete_forever_and_brings_nothing_else() {
        assert_eq!(Right::normalized(vec![Right::Settings]), [Right::Read, Right::Settings]);
        assert_eq!(
            Right::normalized(vec![Right::Settings, Right::DeleteForever, Right::Order]),
            [Right::Read, Right::Order, Right::DeleteForever, Right::Settings]
        );
        assert_eq!(
            stored(r#""rights":["settings"],"#).rights,
            [Right::Read, Right::Settings]
        );
        assert_eq!(serde_json::to_string(&Right::Settings).unwrap(), r#""settings""#);
    }

    #[test]
    fn the_right_to_mailboxes_is_kept_after_settings_and_brings_nothing_else() {
        assert_eq!(
            Right::normalized(vec![Right::Mailboxes]),
            [Right::Read, Right::Mailboxes]
        );
        assert_eq!(
            Right::normalized(vec![Right::Mailboxes, Right::Settings, Right::Order]),
            [Right::Read, Right::Order, Right::Settings, Right::Mailboxes]
        );
        assert_eq!(
            stored(r#""rights":["mailboxes"],"#).rights,
            [Right::Read, Right::Mailboxes]
        );
        assert_eq!(serde_json::to_string(&Right::Mailboxes).unwrap(), r#""mailboxes""#);
    }

    #[test]
    fn the_right_to_send_brings_the_right_to_drafts_and_keeps_its_place() {
        assert_eq!(
            Right::normalized(vec![Right::Send]),
            [Right::Read, Right::Drafts, Right::Send]
        );
        assert_eq!(
            Right::normalized(vec![Right::DeleteForever, Right::Send, Right::OthersDrafts]),
            [
                Right::Read,
                Right::Drafts,
                Right::OthersDrafts,
                Right::Send,
                Right::DeleteForever
            ]
        );
        assert_eq!(
            stored(r#""rights":["send"],"#).rights,
            [Right::Read, Right::Drafts, Right::Send]
        );
        assert_eq!(serde_json::to_string(&Right::Send).unwrap(), r#""send""#);
    }

    #[test]
    fn a_migrated_client_is_saved_with_rights_only() {
        let client = stored(r#""level":"write","#);
        let text = serde_json::to_string(&client).unwrap();
        assert!(text.contains(r#""rights":["read","order","drafts"]"#), "{text}");
        assert!(!text.contains("level"), "{text}");
        let again: Client = serde_json::from_str(&text).unwrap();
        assert_eq!(again.rights, client.rights);
        assert_eq!((again.id, again.created_at), ("c".to_owned(), 5));
    }

    #[test]
    fn a_grant_may_only_what_its_rights_name() {
        let grant = Grant {
            client_id: "c".into(),
            client_name: "n".into(),
            rights: vec![Right::Read, Right::Drafts],
            accounts: vec![],
        };
        assert!(grant.may(Right::Read));
        assert!(grant.may(Right::Drafts));
        assert!(!grant.may(Right::Order));
    }

    #[test]
    fn tokens_differ_and_hash_matches() {
        let (a, ha) = issue().unwrap();
        let (b, hb) = issue().unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with("dpsh_"));
        assert_eq!(hash(&a), ha);
        assert_eq!(hash(&b), hb);
        assert_eq!(ha.len(), 64);
        assert!(ha.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
    }

    #[test]
    fn hash_of_known_text() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn debug_hides_the_hash() {
        let client = Client {
            id: "c".into(),
            name: "n".into(),
            rights: vec![Right::Read],
            accounts: vec![],
            token_hash: "secrethash".into(),
            created_at: 0,
        };
        assert!(!format!("{client:?}").contains("secrethash"));
    }
}
