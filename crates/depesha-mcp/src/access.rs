use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Read,
    Write,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub level: Level,
    pub accounts: Vec<String>,
    /// Lowercase hex SHA-256 of the token text.
    pub token_hash: String,
    /// Unix seconds.
    pub created_at: i64,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("level", &self.level)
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
    pub level: Level,
    pub accounts: Vec<String>,
}

impl Grant {
    pub fn of(client: &Client) -> Self {
        Self {
            client_id: client.id.clone(),
            client_name: client.name.clone(),
            level: client.level,
            accounts: client.accounts.clone(),
        }
    }

    pub fn sees(&self, account_id: &str) -> bool {
        self.accounts.iter().any(|id| id == account_id)
    }

    pub fn may(&self, level: Level) -> bool {
        self.level >= level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_ordered() {
        assert!(Level::Read < Level::Write);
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
    fn empty_account_list_sees_nothing() {
        let grant = Grant {
            client_id: "c".into(),
            client_name: "n".into(),
            level: Level::Read,
            accounts: vec![],
        };
        assert!(!grant.sees("a"));
        assert!(grant.may(Level::Read));
        assert!(!grant.may(Level::Write));
    }

    #[test]
    fn debug_hides_the_hash() {
        let client = Client {
            id: "c".into(),
            name: "n".into(),
            level: Level::Read,
            accounts: vec![],
            token_hash: "secrethash".into(),
            created_at: 0,
        };
        assert!(!format!("{client:?}").contains("secrethash"));
    }
}
