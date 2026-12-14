//! The sync engine: pulls every account into the store and drains the
//! outbox of local edits (AGENTS.md §3 offline first, §8).

use chrono::{DateTime, Duration, Utc};
use tomo_store::{
    Account, Collection, ItemState, LOCAL_PREFIX, OpKind, ProviderKind, Store, StoredEvent,
    StoredTask,
};

use crate::Error;
use crate::caldav::CalDav;
use crate::google::Google;
use crate::http::Http;
use crate::microsoft::Graph;
use crate::oauth::{self, Tokens};
use crate::provider::{FOCUS_LOG, PullStats, Pushed, RemoteCollection, Window};

/// Account id used for Focus-log ops queued before the log calendar exists.
pub const ANY_ACCOUNT: &str = "*";

/// Access to the OS keyring (implemented by the app).
pub trait Secrets {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str);
}

pub fn password_key(account_id: &str) -> String {
    format!("{account_id}/password")
}

pub fn token_key(account_id: &str) -> String {
    format!("{account_id}/oauth")
}

/// OAuth client registrations; `None` when not configured.
#[derive(Debug, Clone, Default)]
pub struct OAuthApps {
    pub google: Option<oauth::Client>,
    pub microsoft: Option<oauth::Client>,
}

impl OAuthApps {
    pub fn client(&self, kind: ProviderKind) -> Option<&oauth::Client> {
        match kind {
            ProviderKind::Google => self.google.as_ref(),
            ProviderKind::Microsoft => self.microsoft.as_ref(),
            ProviderKind::CalDav => None,
        }
    }
}

enum Provider {
    CalDav(CalDav),
    Google(Google),
    Graph(Graph),
}

impl Provider {
    async fn discover(&mut self) -> Result<Vec<RemoteCollection>, Error> {
        match self {
            Provider::CalDav(p) => p.discover().await,
            Provider::Google(p) => p.discover().await,
            Provider::Graph(p) => p.discover().await,
        }
    }

    async fn pull(&mut self, s: &Store, c: &Collection, w: Window) -> Result<PullStats, Error> {
        match self {
            Provider::CalDav(p) => p.pull(s, c, w).await,
            Provider::Google(p) => p.pull(s, c, w).await,
            Provider::Graph(p) => p.pull(s, c, w).await,
        }
    }

    async fn push_pomodoro(&self, s: &Store, task_id: &str) -> Result<bool, Error> {
        match self {
            Provider::CalDav(p) => p.push_pomodoro(s, task_id).await,
            Provider::Google(p) => p.push_pomodoro(s, task_id).await,
            Provider::Graph(p) => p.push_pomodoro(s, task_id).await,
        }
    }

    async fn push_event(
        &self,
        e: &StoredEvent,
        c: &Collection,
        del: bool,
    ) -> Result<Pushed, Error> {
        match self {
            Provider::CalDav(p) => p.push_event(e, c, del).await,
            Provider::Google(p) => p.push_event(e, c, del).await,
            Provider::Graph(p) => p.push_event(e, c, del).await,
        }
    }

    async fn push_task(&self, t: &StoredTask, c: &Collection, del: bool) -> Result<Pushed, Error> {
        match self {
            Provider::CalDav(p) => p.push_task(t, c, del).await,
            Provider::Google(p) => p.push_task(t, c, del).await,
            Provider::Graph(p) => p.push_task(t, c, del).await,
        }
    }

    async fn create_focus_log(&mut self) -> Result<RemoteCollection, Error> {
        match self {
            Provider::CalDav(p) => p.create_focus_log().await,
            Provider::Google(p) => p.create_focus_log().await,
            Provider::Graph(p) => p.create_focus_log().await,
        }
    }

    async fn log_session(&self, c: &Collection, s: &tomo_core::FocusSession) -> Result<(), Error> {
        match self {
            Provider::CalDav(p) => p.log_session(c, s).await,
            Provider::Google(p) => p.log_session(c, s).await,
            Provider::Graph(p) => p.log_session(c, s).await,
        }
    }
}

/// What a sync run did for one account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub pulled: PullStats,
    pub pushed: usize,
    pub conflicts: usize,
}

pub struct Engine<'a> {
    pub store: &'a Store,
    pub secrets: &'a dyn Secrets,
    pub apps: &'a OAuthApps,
    pub http: Http,
}

impl<'a> Engine<'a> {
    pub fn new(store: &'a Store, secrets: &'a dyn Secrets, apps: &'a OAuthApps) -> Self {
        Self {
            store,
            secrets,
            apps,
            http: Http::new(),
        }
    }

    /// Syncs every account. Errors are recorded on the account.
    pub async fn sync_all(&self, now: DateTime<Utc>) -> Vec<(String, Result<SyncReport, Error>)> {
        let mut out = Vec::new();
        for a in self.store.accounts().unwrap_or_default() {
            let r = self.sync_account(&a, now).await;
            out.push((a.id, r));
        }
        out
    }

    pub async fn sync_account(
        &self,
        account: &Account,
        now: DateTime<Utc>,
    ) -> Result<SyncReport, Error> {
        let result = self.run(account, now).await;
        let err = result.as_ref().err().map(ToString::to_string);
        self.store
            .set_sync_status(&account.id, now, err.as_deref())?;
        result
    }

    async fn access_token(&self, account: &Account) -> Result<String, Error> {
        let client = self.apps.client(account.kind).ok_or_else(|| {
            Error::Other(format!(
                "{} sign-in is not configured",
                account.kind.label()
            ))
        })?;
        let key = token_key(&account.id);
        let raw = self
            .secrets
            .get(&key)
            .ok_or_else(|| Error::Auth("No saved sign-in".into()))?;
        let mut tokens: Tokens = serde_json::from_str(&raw)
            .map_err(|_| Error::Auth("Saved sign-in is unreadable".into()))?;
        if tokens.is_expired(Utc::now()) {
            let refresh = tokens
                .refresh_token
                .clone()
                .ok_or_else(|| Error::Auth("Sign-in expired".into()))?;
            tokens = oauth::refresh(&self.http, client, &refresh).await?;
            let json = serde_json::to_string(&tokens).map_err(|e| Error::Other(e.to_string()))?;
            self.secrets.set(&key, &json).map_err(Error::Other)?;
        }
        Ok(tokens.access_token)
    }

    async fn provider(&self, account: &Account) -> Result<Provider, Error> {
        Ok(match account.kind {
            ProviderKind::CalDav => {
                let pw = self
                    .secrets
                    .get(&password_key(&account.id))
                    .ok_or_else(|| Error::Auth("No saved password".into()))?;
                Provider::CalDav(CalDav::new(
                    self.http.clone(),
                    &account.url,
                    &account.username,
                    &pw,
                )?)
            }
            ProviderKind::Google => Provider::Google(Google::new(
                self.http.clone(),
                &self.access_token(account).await?,
            )),
            ProviderKind::Microsoft => Provider::Graph(Graph::new(
                self.http.clone(),
                &self.access_token(account).await?,
            )),
        })
    }

    fn upsert_remote(&self, account: &Account, r: &RemoteCollection) -> Result<String, Error> {
        let id = Collection::local_id(&account.id, &r.remote_id);
        self.store.upsert_collection(&Collection {
            id: id.clone(),
            account_id: account.id.clone(),
            remote_id: r.remote_id.clone(),
            name: r.name.clone(),
            kind: r.kind,
            color: r.color,
            enabled: true,
            writable: r.writable,
            sync_token: None,
            ctag: None,
        })?;
        Ok(id)
    }

    async fn run(&self, account: &Account, now: DateTime<Utc>) -> Result<SyncReport, Error> {
        let mut p = self.provider(account).await?;
        let mut report = SyncReport::default();

        // 1. Collections.
        let remote = p.discover().await?;
        let mut keep = Vec::new();
        for r in &remote {
            keep.push(self.upsert_remote(account, r)?);
        }
        self.store.retain_collections(&account.id, &keep)?;

        // 2. Focus log: adopt an existing one, or create it on the first
        //    writable account when logging is on.
        let mut settings = self.store.settings()?;
        let focus_log_valid = settings
            .focus_log
            .as_deref()
            .is_some_and(|id| self.store.collection(id).ok().flatten().is_some());
        if !focus_log_valid {
            settings.focus_log = None;
            let existing = self
                .store
                .collections(Some(&account.id))?
                .into_iter()
                .find(|c| c.name.eq_ignore_ascii_case(FOCUS_LOG) && c.writable);
            if let Some(c) = existing {
                settings.focus_log = Some(c.id);
            } else if settings.log_sessions && remote.iter().any(|r| r.writable) {
                let r = p.create_focus_log().await?;
                settings.focus_log = Some(self.upsert_remote(account, &r)?);
            }
            self.store.save_settings(&settings)?;
        }

        // 3. Pull enabled collections.
        let window = Window::around(now);
        for c in self.store.collections(Some(&account.id))? {
            if c.enabled && Some(&c.id) != settings.focus_log.as_ref() {
                report.pulled += p.pull(self.store, &c, window).await?;
            }
        }
        report.conflicts += report.pulled.conflicts;

        // 4. Drain the outbox.
        let owns_log = settings
            .focus_log
            .as_deref()
            .and_then(|id| self.store.collection(id).ok().flatten())
            .filter(|c| c.account_id == account.id);
        let mut ops = self.store.pending_ops(&account.id, now)?;
        if owns_log.is_some() {
            ops.extend(self.store.pending_ops(ANY_ACCOUNT, now)?);
        }
        for op in ops {
            // An earlier op of this run may have given a new item its
            // server id.
            let item = self
                .store
                .renamed(&op.item_id)?
                .unwrap_or_else(|| op.item_id.clone());
            let mut requeue = None;
            let res = match op.kind {
                OpKind::TaskPomodoro => {
                    let unsent = self
                        .store
                        .task(&item)?
                        .is_some_and(|t| t.remote_id.starts_with(LOCAL_PREFIX));
                    if unsent {
                        // Waits for the task's own create.
                        continue;
                    }
                    p.push_pomodoro(self.store, &item).await.map(|c| {
                        report.conflicts += usize::from(c);
                    })
                }
                OpKind::PushEvent | OpKind::PushTask => self
                    .push_item(&p, &item, op.kind == OpKind::PushTask)
                    .await
                    .map(|id| requeue = id),
                OpKind::LogSession => match (&owns_log, self.store.session(&op.item_id)?) {
                    (Some(log), Some(s)) => p.log_session(log, &s).await,
                    (None, _) => continue,
                    (_, None) => Ok(()),
                },
            };
            match res {
                Ok(()) => {
                    self.store.complete_op(op.seq)?;
                    report.pushed += 1;
                    // Edited again while the push ran: send that edit too.
                    if let Some(id) = requeue
                        && matches!(
                            self.store.item_state(&id)?,
                            Some(ItemState::Edited(_) | ItemState::Deleted)
                        )
                    {
                        self.store.push_op(&account.id, op.kind, &id)?;
                    }
                }
                Err(e @ (Error::Auth(_) | Error::Network(_))) => {
                    self.store
                        .fail_op(op.seq, backoff(now, op.attempts), &e.to_string())?;
                    return Err(e);
                }
                Err(e) => {
                    self.store
                        .fail_op(op.seq, backoff(now, op.attempts), &e.to_string())?;
                }
            }
        }

        if report.conflicts > 0 {
            let n = report.conflicts;
            let what = if n == 1 { "1 conflict" } else { "conflicts" };
            let text = if n == 1 {
                format!(
                    "{what} merged: server kept the title, pomodoro count combined from both devices."
                )
            } else {
                format!(
                    "{n} {what} merged: server kept the text, pomodoro counts combined from all devices."
                )
            };
            self.store.add_notice(&text, now)?;
        }
        Ok(report)
    }

    /// Pushes one event or task edited in the app. Returns its id after the
    /// push (new items take the server's id), or `None` when it is gone.
    async fn push_item(&self, p: &Provider, id: &str, task: bool) -> Result<Option<String>, Error> {
        let (generation, delete) = match self.store.item_state(id)? {
            None | Some(ItemState::Clean) => return Ok(None),
            Some(ItemState::Edited(g)) => (g, false),
            Some(ItemState::Deleted) => (0, true),
        };
        let pushed = if task {
            let Some(t) = self.store.task(id)? else {
                return Ok(None);
            };
            let Some(c) = self.store.collection(&t.collection_id)? else {
                return Ok(None);
            };
            p.push_task(&t, &c, delete).await?
        } else {
            let Some(e) = self.store.event(id)? else {
                return Ok(None);
            };
            let Some(c) = self.store.collection(&e.collection_id)? else {
                return Ok(None);
            };
            p.push_event(&e, &c, delete).await?
        };
        match pushed {
            Pushed::Gone => {
                self.store.purge(id)?;
                Ok(None)
            }
            Pushed::Saved {
                remote_id,
                etag,
                raw,
            } => Ok(Some(self.store.mark_pushed(
                id,
                generation,
                &remote_id,
                etag.as_deref(),
                &raw,
            )?)),
        }
    }

    /// Checks CalDAV credentials and lists the collections.
    pub async fn probe_caldav(
        &self,
        url: &str,
        user: &str,
        password: &str,
    ) -> Result<Vec<RemoteCollection>, Error> {
        CalDav::new(self.http.clone(), url, user, password)?
            .discover()
            .await
    }
}

/// 1, 2, 4 … minutes, capped at one hour.
fn backoff(now: DateTime<Utc>, attempts: u32) -> DateTime<Utc> {
    now + Duration::minutes(1i64 << attempts.min(6))
}

/// Who signed in: the e-mail shown as the account name.
pub async fn identity(
    http: &Http,
    kind: ProviderKind,
    access_token: &str,
) -> Result<String, Error> {
    let url = match kind {
        ProviderKind::Google => "https://openidconnect.googleapis.com/v1/userinfo",
        ProviderKind::Microsoft => "https://graph.microsoft.com/v1.0/me",
        ProviderKind::CalDav => return Err(Error::Other("not an OAuth provider".into())),
    };
    let auth = crate::http::Auth::Bearer(access_token.to_owned());
    let v: serde_json::Value = http
        .send(|| http.request(reqwest::Method::GET, url, &auth))
        .await?
        .ok()?
        .json()?;
    Ok(["email", "mail", "userPrincipalName"]
        .iter()
        .find_map(|k| v.get(k).and_then(|x| x.as_str()))
        .unwrap_or(kind.label())
        .to_owned())
}

/// Runs the whole browser sign-in (RFC 8252 loopback): opens the
/// authorization page with `open_url`, waits for the redirect, exchanges the
/// code. Blocking; call it from a background thread. Setting `cancel`
/// stops the wait and returns [`Error::Cancelled`].
pub fn sign_in(
    kind: ProviderKind,
    apps: &OAuthApps,
    open_url: impl Fn(&str),
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(Tokens, String), Error> {
    let client = apps
        .client(kind)
        .ok_or_else(|| Error::Other(format!("{} sign-in is not configured", kind.label())))?;
    let loopback = oauth::Loopback::bind().map_err(|e| Error::Other(e.to_string()))?;
    let redirect = loopback.redirect_uri();
    let pkce = oauth::Pkce::new();
    let state = oauth::random_token(16);
    open_url(&oauth::authorize_url(client, &redirect, &pkce, &state));
    let code = loopback.wait(&state, timeout, cancel)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Other(e.to_string()))?;
    rt.block_on(async {
        let http = Http::new();
        let tokens = oauth::exchange_code(&http, client, &code, &redirect, &pkce).await?;
        let who = identity(&http, kind, &tokens.access_token)
            .await
            .unwrap_or_else(|_| kind.label().to_owned());
        Ok((tokens, who))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let t = DateTime::from_timestamp(0, 0).unwrap();
        assert_eq!(backoff(t, 0) - t, Duration::minutes(1));
        assert_eq!(backoff(t, 3) - t, Duration::minutes(8));
        assert_eq!(backoff(t, 30) - t, Duration::minutes(64));
    }
}
