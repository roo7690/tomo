//! Background sync (AGENTS.md §3: the UI reads only from the store; sync
//! runs in the background). The worker owns its own SQLite connection and a
//! single-threaded Tokio runtime.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use chrono::Utc;
use tomo_store::{Account, ProviderKind, Store};
use tomo_sync::{Engine, OAuthApps, Secrets, password_key, token_key};

use crate::platform::{self, Keyring};

const PERIOD: Duration = Duration::from_secs(5 * 60);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub enum Cmd {
    SyncAll,
    SyncAccount(String),
    AddCalDav {
        url: String,
        user: String,
        password: String,
    },
    SignIn(ProviderKind),
    /// Stops the browser sign-in in progress; a late redirect is ignored.
    CancelSignIn,
    /// Internal: the browser round trip of sign-in `attempt` finished.
    SignedIn {
        attempt: u64,
        kind: ProviderKind,
        result: Result<(tomo_sync::oauth::Tokens, String), String>,
    },
    RemoveAccount(String),
}

#[derive(Debug, Clone)]
pub enum Event {
    /// Accounts being synced right now (empty when idle).
    Syncing(Vec<String>),
    /// A sync run finished; the store has new data.
    Synced,
    /// Result of adding an account: `Err` carries a message for the user.
    AccountAdded(Result<String, String>),
}

pub fn spawn(db: PathBuf, apps: OAuthApps, notify: impl Fn(Event) + Send + 'static) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let tx2 = tx.clone();
    std::thread::Builder::new()
        .name("tomo-sync".into())
        .spawn(move || run(db, apps, rx, tx2, notify))
        .expect("sync thread");
    tx
}

fn run(db: PathBuf, apps: OAuthApps, rx: Receiver<Cmd>, tx: Sender<Cmd>, notify: impl Fn(Event)) {
    let Ok(store) = Store::open(&db) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let secrets = Keyring;
    let mut next = Instant::now();
    // The browser sign-in in progress: its attempt number and cancel flag.
    let mut sign_in: Option<(u64, Arc<AtomicBool>)> = None;
    let mut attempts = 0u64;
    loop {
        let wait = next.saturating_duration_since(Instant::now());
        let cmd = match rx.recv_timeout(wait) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => Cmd::SyncAll,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match cmd {
            Cmd::SyncAll => {
                // Coalesce requests queued while we were busy.
                while let Ok(Cmd::SyncAll) = rx.try_recv() {}
                let ids: Vec<String> = store
                    .accounts()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| a.id)
                    .collect();
                if !ids.is_empty() {
                    notify(Event::Syncing(ids));
                    let engine = Engine::new(&store, &secrets, &apps);
                    rt.block_on(engine.sync_all(Utc::now()));
                }
                notify(Event::Syncing(Vec::new()));
                notify(Event::Synced);
                next = Instant::now() + PERIOD;
            }
            Cmd::SyncAccount(id) => {
                if let Ok(Some(a)) = store.account(&id) {
                    notify(Event::Syncing(vec![id]));
                    let engine = Engine::new(&store, &secrets, &apps);
                    let _ = rt.block_on(engine.sync_account(&a, Utc::now()));
                    notify(Event::Syncing(Vec::new()));
                    notify(Event::Synced);
                }
            }
            Cmd::AddCalDav {
                url,
                user,
                password,
            } => {
                let engine = Engine::new(&store, &secrets, &apps);
                let result = match rt.block_on(engine.probe_caldav(&url, &user, &password)) {
                    Ok(_) => add_caldav(&store, &secrets, &url, &user, &password),
                    Err(e) => Err(friendly(&e)),
                };
                if let Ok(id) = &result {
                    let _ = tx.send(Cmd::SyncAccount(id.clone()));
                }
                notify(Event::AccountAdded(result));
            }
            Cmd::SignIn(kind) => {
                // The browser round trip can take minutes: it runs on its own
                // thread so sync and Cancel keep working.
                if let Some((_, flag)) = &sign_in {
                    flag.store(true, Ordering::Relaxed);
                }
                attempts += 1;
                let attempt = attempts;
                let flag = Arc::new(AtomicBool::new(false));
                sign_in = Some((attempt, flag.clone()));
                let apps = apps.clone();
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let result =
                        tomo_sync::sign_in(kind, &apps, platform::open_url, SIGN_IN_TIMEOUT, &flag)
                            .map_err(|e| friendly(&e));
                    let _ = tx.send(Cmd::SignedIn {
                        attempt,
                        kind,
                        result,
                    });
                });
            }
            Cmd::CancelSignIn => {
                if let Some((_, flag)) = sign_in.take() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            Cmd::SignedIn {
                attempt,
                kind,
                result,
            } => {
                // Cancelled or replaced by a newer attempt: drop it, tokens
                // included.
                if sign_in.as_ref().map(|(a, _)| *a) != Some(attempt) {
                    continue;
                }
                sign_in = None;
                let result = result.and_then(|(tokens, who)| {
                    // Signing in again with the same address refreshes that
                    // account's token instead of adding a second copy.
                    let known = store.accounts().unwrap_or_default();
                    let account = match existing_account(&known, kind, "", &who) {
                        Some(a) => Account {
                            last_error: None,
                            ..a.clone()
                        },
                        None => Account {
                            id: format!("{}-{}", kind.as_str(), tomo_sync::oauth::random_hex(6)),
                            kind,
                            name: who.clone(),
                            url: String::new(),
                            username: who,
                            last_sync: None,
                            last_error: None,
                        },
                    };
                    let id = account.id.clone();
                    let json = serde_json::to_string(&tokens).map_err(|e| e.to_string())?;
                    secrets.set(&token_key(&id), &json)?;
                    store.upsert_account(&account).map_err(|e| e.to_string())?;
                    let _ = tx.send(Cmd::SyncAccount(id.clone()));
                    Ok(id)
                });
                notify(Event::AccountAdded(result));
            }
            Cmd::RemoveAccount(id) => {
                secrets.delete(&password_key(&id));
                secrets.delete(&token_key(&id));
                let _ = store.delete_account(&id);
                if let Ok(mut s) = store.settings()
                    && s.focus_log
                        .as_deref()
                        .is_some_and(|f| f.starts_with(&format!("{id}|")))
                {
                    s.focus_log = None;
                    let _ = store.save_settings(&s);
                }
                notify(Event::Synced);
            }
        }
    }
}

fn add_caldav(
    store: &Store,
    secrets: &Keyring,
    url: &str,
    user: &str,
    password: &str,
) -> Result<String, String> {
    // Same server and user as an existing account: update its password.
    let known = store.accounts().map_err(|e| e.to_string())?;
    let account = match existing_account(&known, ProviderKind::CalDav, url, user) {
        Some(a) => Account {
            last_error: None,
            ..a.clone()
        },
        None => Account {
            id: format!("caldav-{}", tomo_sync::oauth::random_hex(6)),
            kind: ProviderKind::CalDav,
            name: caldav_name(url),
            url: url.to_owned(),
            username: user.to_owned(),
            last_sync: None,
            last_error: None,
        },
    };
    let id = account.id.clone();
    secrets.set(&password_key(&id), password)?;
    store.upsert_account(&account).map_err(|e| e.to_string())?;
    Ok(id)
}

/// The account already connected for this provider, server and user, if any.
/// User names compare case-insensitively; server URLs ignore a trailing `/`.
pub fn existing_account<'a>(
    accounts: &'a [Account],
    kind: ProviderKind,
    url: &str,
    user: &str,
) -> Option<&'a Account> {
    let norm = |u: &str| u.trim().trim_end_matches('/').to_lowercase();
    accounts.iter().find(|a| {
        a.kind == kind
            && a.username.trim().eq_ignore_ascii_case(user.trim())
            && (kind != ProviderKind::CalDav || norm(&a.url) == norm(url))
    })
}

/// A readable account name from the server URL.
pub fn caldav_name(url: &str) -> String {
    if let Some(p) = tomo_sync::presets::preset_for_url(url) {
        return p.name.into();
    }
    let lower = url.to_lowercase();
    if lower.contains("remote.php") || lower.contains("nextcloud") {
        return "Nextcloud".into();
    }
    if lower.contains("radicale") || lower.contains(":5232") {
        return "Radicale".into();
    }
    if lower.contains("fastmail") {
        return "Fastmail".into();
    }
    let host = lower
        .split("://")
        .last()
        .unwrap_or(&lower)
        .split(['/', ':'])
        .next()
        .unwrap_or("CalDAV");
    host.to_owned()
}

fn friendly(e: &tomo_sync::Error) -> String {
    match e {
        tomo_sync::Error::Auth(code) if code == "access_denied" => {
            "Sign-in was cancelled in the browser.".into()
        }
        tomo_sync::Error::Http { status: 401, .. } => "Wrong username or password.".into(),
        tomo_sync::Error::Http { status: 404, .. } => "No CalDAV server at this address.".into(),
        tomo_sync::Error::Network(_) => {
            "Cannot reach the server. Check the address and your connection.".into()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            caldav_name("https://cloud.example.com/remote.php/dav"),
            "Nextcloud"
        );
        assert_eq!(caldav_name("http://127.0.0.1:5232"), "Radicale");
        assert_eq!(caldav_name("dav.example.org/cal"), "dav.example.org");
        assert_eq!(caldav_name("https://caldav.icloud.com"), "iCloud");
        assert_eq!(
            caldav_name("https://caldav.calendar.naver.com"),
            "Naver Calendar"
        );
    }

    fn acc(id: &str, kind: ProviderKind, url: &str, user: &str) -> Account {
        Account {
            id: id.into(),
            kind,
            name: user.into(),
            url: url.into(),
            username: user.into(),
            last_sync: None,
            last_error: None,
        }
    }

    #[test]
    fn signing_in_twice_reuses_the_account() {
        let known = vec![
            acc("google-1", ProviderKind::Google, "", "me@example.com"),
            acc(
                "caldav-1",
                ProviderKind::CalDav,
                "https://dav.example.com/",
                "me",
            ),
        ];
        let find = |k, url, user| existing_account(&known, k, url, user).map(|a| a.id.as_str());
        assert_eq!(
            find(ProviderKind::Google, "", "Me@Example.com"),
            Some("google-1")
        );
        assert_eq!(find(ProviderKind::Google, "", "other@example.com"), None);
        assert_eq!(find(ProviderKind::Microsoft, "", "me@example.com"), None);
        assert_eq!(
            find(ProviderKind::CalDav, "https://dav.example.com", "me"),
            Some("caldav-1")
        );
        assert_eq!(
            find(ProviderKind::CalDav, "https://other.example.com", "me"),
            None
        );
    }
}
