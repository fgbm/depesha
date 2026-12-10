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
    #[error("the calendar server answered HTTP {status}")]
    CalendarHttp { status: u16 },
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
    /// A refusal of the login with what the server added to it.
    #[error("{message} ({detail})")]
    AuthDetail { message: String, detail: Xoauth2Detail },
}

impl Say {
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
            AuthDetail { .. } => "say/auth-detail",
        }
    }

    pub fn class(&self) -> Class {
        use Say::*;
        match self {
            EwsUnavailable { .. } | CalendarUnavailable { .. } | AccountNotRunning => Class::Transient,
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
            EwsHttp { .. }
            | CalendarHttp { .. }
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
        }
    }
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
}
