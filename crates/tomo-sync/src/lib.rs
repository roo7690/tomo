//! Sync providers (CalDAV, Google, Microsoft) and sync engine (AGENTS.md §8).

pub mod caldav;
pub mod engine;
pub mod google;
pub mod http;
pub mod ical;
pub mod microsoft;
pub mod notes;
pub mod oauth;
pub mod presets;
pub mod provider;
pub mod xml;

pub use engine::{
    ANY_ACCOUNT, Engine, OAuthApps, Secrets, SyncReport, identity, password_key, sign_in, token_key,
};
use std::fmt;

/// Errors from a sync run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The server answered with a non-success status.
    Http { status: u16, body: String },
    /// The request did not complete (offline, DNS, TLS, timeout).
    Network(String),
    /// The response could not be understood.
    Parse(String),
    /// Missing or rejected credentials; the user must sign in again.
    Auth(String),
    /// Local database error.
    Store(String),
    /// Anything else (missing configuration, unsupported server).
    Other(String),
    /// The user cancelled (browser sign-in closed from the app).
    Cancelled,
}

impl Error {
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http {
                status: 401 | 403, ..
            } => f.write_str("Sign-in rejected"),
            Error::Http { status, .. } => write!(f, "Server error {status}"),
            Error::Network(_) => f.write_str("Offline"),
            Error::Parse(e) => write!(f, "Unreadable response: {e}"),
            Error::Auth(e) => write!(f, "Sign in again: {e}"),
            Error::Store(e) => write!(f, "Local storage: {e}"),
            Error::Other(e) => f.write_str(e),
            Error::Cancelled => f.write_str("Cancelled"),
        }
    }
}

impl std::error::Error for Error {}

impl From<tomo_store::Error> for Error {
    fn from(e: tomo_store::Error) -> Self {
        Error::Store(e.to_string())
    }
}
