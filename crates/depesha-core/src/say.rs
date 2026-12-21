//! The failures the core words itself, as codes: each has its parameters and an English
//! text for the log. The words the user reads are made from them at the edge of the program.

use crate::account::OAuthProvider;

/// Which of the old kinds of error a phrase of ours stands in for: it decides how the error is
/// told apart (`kind`, `is_transient`, `retry_later`) and what wraps the phrase when it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The login or the sign-in did not go through.
    Auth,
    /// The other side answered something we cannot use.
    Protocol,
    /// The message could not be built.
    Compose,
    /// Trouble that passes: worth another try.
    Transient,
    /// The other side answered the request with a refusal or an error of its own, which the
    /// phrase names: it needs no frame.
    Refused,
}

/// Why an XOAUTH2 login was refused, from the JSON the server sends back with the refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Xoauth2Detail {
    #[error("the sign-in does not allow mail access: sign in again and allow access to mail ({0})")]
    NoMailAccess(String),
    #[error("the sign-in has expired: sign in again ({0})")]
    Expired(String),
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Say {
    #[error("the Exchange server is temporarily unavailable (HTTP {status})")]
    EwsUnavailable { status: u16 },
    #[error("the calendar server is temporarily unavailable (HTTP {status})")]
    CalendarUnavailable { status: u16 },
    #[error("the calendar server {} (HTTP {status}){}", answered(.status), colon(.reason.as_deref()))]
    CalendarHttp { status: u16, reason: Option<String> },
    #[error("the meeting changed on the server; the calendar will refresh")]
    CalendarChanged,
    /// A change of a meeting went out and no answer came: the server may have made it.
    #[error("the calendar server did not confirm the change; the calendar will refresh")]
    CalendarUnconfirmed,
    #[error("EWS answered HTTP {status}; check the server address")]
    EwsHttp { status: u16 },
    #[error("wrong user name or password, or the server takes Kerberos only (the login is often DOMAIN\\user)")]
    EwsKerberos,
    #[error("wrong user name or password (on Exchange the login is often DOMAIN\\user)")]
    EwsWrongLogin,
    #[error("empty answer from EWS")]
    EwsEmptyAnswer,
    #[error("the mailbox has no folder root")]
    EwsNoFolderRoot,
    #[error("the server could not search for non-Latin text (no CHARSET UTF-8 support): {info}")]
    SearchCharset { info: String },
    #[error("the sender gave no way to unsubscribe that is safe to use")]
    UnsubscribeNoSafeWay,
    #[error("one-click unsubscribe works only over https")]
    UnsubscribeHttpsOnly,
    #[error("unexpected answer from the list server: {line}")]
    ListUnexpected { line: String },
    #[error("the list server refused to unsubscribe: HTTP {status}")]
    ListRefused { status: u16 },
    #[error("the unsubscribe address is not a single valid address: {url}")]
    UnsubscribeBadAddress { url: String },
    #[error("the unsubscribe letter's subject or text has control characters")]
    UnsubscribeControlChars,
    #[error("answer too large: {why}")]
    AnswerTooLarge { why: String },
    #[error("invalid address: {email}")]
    InvalidAddress { email: String },
    #[error("no sender")]
    NoSender,
    #[error("no recipients")]
    NoRecipients,
    #[error("ports {first}–{last} for the sign-in answer are busy: {why}")]
    SignInPortsBusy { first: u16, last: u16, why: String },
    #[error("the browser did not come back in ten minutes")]
    SignInTimeout,
    #[error("sign-in cancelled")]
    SignInCancelled,
    #[error("sign-in with {} is not set up in this build: add your OAuth client in Preferences", .provider.title())]
    OauthNotConfigured { provider: OAuthProvider },
    #[error("the provider refused: access was not granted")]
    ProviderDenied,
    #[error("the provider refused: {text}")]
    ProviderRefused { text: String },
    #[error("token endpoint answered {status}: {body}")]
    TokenEndpoint { status: u16, body: String },
    #[error("{} no longer accepts the saved sign-in, sign in again ({detail})", .provider.title())]
    OauthInvalidGrant { provider: OAuthProvider, detail: String },
    #[error("{} does not know this app's OAuth client: {detail}", .provider.title())]
    OauthInvalidClient { provider: OAuthProvider, detail: String },
    #[error("no access token in the answer")]
    OauthNoToken,
    #[error("{} gave no refresh token; remove the app's access in the account settings and sign in again", .provider.title())]
    OauthNoRefresh { provider: OAuthProvider },
    #[error("{} did not grant access to mail: sign in again and tick mail access on the permissions page", .provider.title())]
    OauthNoMailAccess { provider: OAuthProvider },
    #[error("the sign-in did not allow the access asked for: sign in again and allow it on the consent page")]
    OauthNoAccess { provider: OAuthProvider },
    #[error("{} did not tell the address", .provider.title())]
    OauthNoAddress { provider: OAuthProvider },
    #[error("the account is not running")]
    AccountNotRunning,
    #[error("the mailbox's folder list has not been read yet")]
    FolderListUnread,
    /// A refusal of the login with what the server added to it.
    #[error("{message} ({detail})")]
    AuthDetail { message: String, detail: Xoauth2Detail },
}

impl Say {
    /// An error status of the calendar server, with the reason Google's JSON error body gives, if any.
    pub fn calendar_http(status: u16, body: &str) -> Self {
        Self::CalendarHttp {
            status,
            reason: google_reason(body),
        }
    }

    /// The phrase without its parameters, for a log line: `say/` and the variant, never the
    /// words, which may quote an address or a server's answer.
    pub const fn tag(&self) -> &'static str {
        use Say::*;
        match self {
            EwsUnavailable { .. } => "say/ews-unavailable",
            EwsHttp { .. } => "say/ews-http",
            EwsKerberos => "say/ews-kerberos",
            EwsWrongLogin => "say/ews-wrong-login",
            EwsEmptyAnswer => "say/ews-empty-answer",
            EwsNoFolderRoot => "say/ews-no-folder-root",
            CalendarUnavailable { .. } => "say/calendar-unavailable",
            CalendarHttp { .. } => "say/calendar-http",
            CalendarChanged => "say/calendar-changed",
            CalendarUnconfirmed => "say/calendar-unconfirmed",
            SearchCharset { .. } => "say/search-charset",
            UnsubscribeNoSafeWay => "say/unsubscribe-no-safe-way",
            UnsubscribeHttpsOnly => "say/unsubscribe-https-only",
            ListUnexpected { .. } => "say/list-unexpected",
            ListRefused { .. } => "say/list-refused",
            UnsubscribeBadAddress { .. } => "say/unsubscribe-bad-address",
            UnsubscribeControlChars => "say/unsubscribe-control-chars",
            AnswerTooLarge { .. } => "say/answer-too-large",
            InvalidAddress { .. } => "say/invalid-address",
            NoSender => "say/no-sender",
            NoRecipients => "say/no-recipients",
            SignInPortsBusy { .. } => "say/sign-in-ports-busy",
            SignInTimeout => "say/sign-in-timeout",
            SignInCancelled => "say/sign-in-cancelled",
            OauthNotConfigured { .. } => "say/oauth-not-configured",
            ProviderDenied => "say/provider-denied",
            ProviderRefused { .. } => "say/provider-refused",
            TokenEndpoint { .. } => "say/token-endpoint",
            OauthInvalidGrant { .. } => "say/oauth-invalid-grant",
            OauthInvalidClient { .. } => "say/oauth-invalid-client",
            OauthNoToken => "say/oauth-no-token",
            OauthNoRefresh { .. } => "say/oauth-no-refresh",
            OauthNoMailAccess { .. } => "say/oauth-no-mail-access",
            OauthNoAccess { .. } => "say/oauth-no-access",
            OauthNoAddress { .. } => "say/oauth-no-address",
            AccountNotRunning => "say/account-not-running",
            FolderListUnread => "say/folder-list-unread",
            AuthDetail { .. } => "say/auth-detail",
        }
    }

    pub fn class(&self) -> Class {
        use Say::*;
        match self {
            EwsUnavailable { .. }
            | CalendarUnavailable { .. }
            | CalendarUnconfirmed
            | AccountNotRunning
            | FolderListUnread => Class::Transient,
            EwsKerberos
            | EwsWrongLogin
            | SignInTimeout
            | SignInCancelled
            | OauthNotConfigured { .. }
            | ProviderDenied
            | ProviderRefused { .. }
            | OauthInvalidGrant { .. }
            | OauthInvalidClient { .. }
            | OauthNoRefresh { .. }
            | OauthNoMailAccess { .. }
            | OauthNoAccess { .. }
            | AuthDetail { .. } => Class::Auth,
            UnsubscribeBadAddress { .. }
            | UnsubscribeControlChars
            | InvalidAddress { .. }
            | NoSender
            | NoRecipients => Class::Compose,
            CalendarHttp { .. } | CalendarChanged => Class::Refused,
            EwsHttp { .. }
            | EwsEmptyAnswer
            | EwsNoFolderRoot
            | SearchCharset { .. }
            | UnsubscribeNoSafeWay
            | UnsubscribeHttpsOnly
            | ListUnexpected { .. }
            | ListRefused { .. }
            | AnswerTooLarge { .. }
            | SignInPortsBusy { .. }
            | TokenEndpoint { .. }
            | OauthNoToken
            | OauthNoAddress { .. } => Class::Protocol,
        }
    }

    /// The English words, in the frame the old kind of error put around them.
    pub fn english(&self) -> String {
        let body = self.to_string();
        match self.class() {
            Class::Auth => format!("the server rejected the login: {body}"),
            Class::Protocol => format!("unexpected answer from the server: {body}"),
            Class::Compose => format!("the message could not be built: {body}"),
            Class::Transient => format!("network: {body}"),
            Class::Refused => body,
        }
    }
}

fn colon(reason: Option<&str>) -> String {
    reason.map(|r| format!(": {r}")).unwrap_or_default()
}

// Only a 403 is a refusal; a 404 or a 500 is a fault of the address or of the server.
fn answered(status: &u16) -> &'static str {
    if *status == 403 {
        "refused"
    } else {
        "answered with an error"
    }
}

// Zero-width marks and all of Unicode `Bidi_Control`: they hide or turn round the words around them
// on the screen.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

// In characters.
const REASON_CHARS: usize = 200;

// Google words a refusal as `{"error":{"message":"…"}}`. Its long messages lead with the cause
// and follow with a link and advice, so whole sentences are kept before a word is cut.
fn google_reason(body: &str) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = answer.get("error")?.get("message")?.as_str()?;
    let flat: String = message
        .chars()
        .filter(|&c| !invisible(c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= REASON_CHARS {
        return Some(line);
    }
    let mut kept = String::new();
    for sentence in line.split_inclusive(". ") {
        if kept.chars().count() + sentence.trim_end().chars().count() > REASON_CHARS {
            break;
        }
        kept.push_str(sentence);
    }
    if !kept.is_empty() {
        return Some(kept.trim_end().to_owned());
    }
    let taken: String = line.chars().take(REASON_CHARS - 1).collect();
    let cut = taken.rsplit_once(' ').map_or(taken.as_str(), |(head, _)| head);
    Some(format!("{cut}…"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phrase in the journal is its tag, never its parameters: an address or a server's
    /// answer stay out of the log, and an error said by the core passes the tag on.
    #[test]
    fn the_journal_tag_of_a_phrase_names_no_words() {
        let bad = Say::InvalidAddress {
            email: "user@example.org".into(),
        };
        assert_eq!(bad.tag(), "say/invalid-address");
        assert_eq!(
            crate::Error::Said(Say::TokenEndpoint {
                status: 400,
                body: "{\"error\":\"user@example.org\"}".into(),
            })
            .journal(),
            "say/token-endpoint"
        );
        let other_access = Say::OauthNoAccess {
            provider: OAuthProvider::Google,
        };
        assert_eq!(other_access.tag(), "say/oauth-no-access");
        for tag in [
            bad.tag(),
            Say::NoSender.tag(),
            Say::SignInTimeout.tag(),
            other_access.tag(),
        ] {
            assert!(tag.starts_with("say/") && !tag.contains(char::is_whitespace), "{tag}");
        }
    }

    fn reason(body: &str) -> Option<String> {
        match Say::calendar_http(403, body) {
            Say::CalendarHttp { status: 403, reason } => reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_calendar_refusal_keeps_the_reason_google_gives() {
        let long = format!(
            r#"{{"error":{{"code":403,"message":"{} {}","status":"PERMISSION_DENIED"}}}}"#,
            r"Request had\ninsufficient \u001b authentication scopes.",
            "x".repeat(300)
        );
        assert_eq!(
            reason(&long).as_deref(),
            Some("Request had insufficient authentication scopes."),
            "whole sentences that fit, on one line"
        );
        let word = reason(&format!(r#"{{"error":{{"message":"{}"}}}}"#, "word ".repeat(60))).unwrap_or_default();
        assert!(word.ends_with("word…") && word.chars().count() <= 200, "{word}");
        for other in [
            "",
            "<html><body>403 Forbidden</body></html>",
            r#"<?xml version="1.0"?><d:error xmlns:d="DAV:"><d:need-privileges/></d:error>"#,
            r#"{"error":"access_denied"}"#,
            r#"{"error":{"code":403,"message":"   "}}"#,
        ] {
            assert_eq!(reason(other), None, "{other}");
        }
    }

    #[test]
    fn only_a_403_is_called_a_refusal() {
        assert_eq!(
            Say::calendar_http(403, "").english(),
            "the calendar server refused (HTTP 403)"
        );
        for status in [404, 405, 500] {
            assert_eq!(
                Say::calendar_http(status, "").english(),
                format!("the calendar server answered with an error (HTTP {status})")
            );
        }
        assert_eq!(
            Say::calendar_http(404, r#"{"error":{"message":"Not found."}}"#).english(),
            "the calendar server answered with an error (HTTP 404): Not found."
        );
    }

    /// Zero-width and bidi marks hide or turn round the words of the reason on the screen.
    #[test]
    fn the_reason_loses_its_invisible_marks() {
        let body = |message: &str| serde_json::json!({ "error": { "message": message } }).to_string();
        assert_eq!(
            reason(&body("Calendar\u{200B} acc\u{061C}ess\u{202E} denied\u{FEFF}.\u{2066}")).as_deref(),
            Some("Calendar access denied.")
        );
        assert_eq!(reason(&body("\u{200F}\u{2060}\u{061C}")), None);
    }
}
