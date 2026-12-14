//! CalDAV provider (RFC 4791) with discovery (RFC 6764), incremental sync
//! (RFC 6578) and conditional writes (AGENTS.md §8).

use chrono::Utc;
use reqwest::{Method, StatusCode};
use tomo_core::{EventRecord, FocusSession, TaskRecord};
use tomo_store::{
    Collection, CollectionKind, LOCAL_PREFIX, Store, StoredEvent, StoredTask, item_id,
};
use url::Url;

use crate::Error;
use crate::http::{Auth, Http, Response};
use crate::ical;
use crate::provider::{FOCUS_LOG, PullStats, Pushed, RemoteCollection, Window, parse_color};
use crate::xml::{self, APPLE, CALDAV, CS, DAV, Element};

const MAX_REDIRECTS: usize = 5;
const MULTIGET_BATCH: usize = 50;
const MAX_PUT_ATTEMPTS: usize = 3;

pub struct CalDav {
    http: Http,
    base: Url,
    auth: Auth,
    home: Option<Url>,
}

impl CalDav {
    pub fn new(http: Http, url: &str, user: &str, password: &str) -> Result<Self, Error> {
        let url = if url.contains("://") {
            url.to_owned()
        } else {
            format!("https://{url}")
        };
        let base = Url::parse(&url).map_err(|e| Error::Other(format!("Invalid URL: {e}")))?;
        Ok(Self {
            http,
            base,
            auth: Auth::Basic {
                user: user.to_owned(),
                password: password.to_owned(),
            },
            home: None,
        })
    }

    /// Sends a WebDAV request, following redirects (needed for
    /// `/.well-known/caldav`, RFC 6764 §5) without changing the method.
    async fn dav(
        &self,
        method: &str,
        url: &Url,
        depth: Option<&str>,
        body: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Result<(Url, Response), Error> {
        let method = Method::from_bytes(method.as_bytes()).expect("valid method");
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let resp = self
                .http
                .send(|| {
                    let mut rb = self.http.request(method.clone(), url.as_str(), &self.auth);
                    if let Some(d) = depth {
                        rb = rb.header("Depth", d);
                    }
                    for (k, v) in extra {
                        rb = rb.header(*k, *v);
                    }
                    if let Some(b) = body {
                        rb = rb
                            .header("Content-Type", "application/xml; charset=utf-8")
                            .body(b.to_owned());
                    }
                    rb
                })
                .await?;
            if resp.status.is_redirection()
                && let Some(loc) = resp.header("Location")
            {
                url = url
                    .join(loc)
                    .map_err(|e| Error::Parse(format!("redirect: {e}")))?;
                continue;
            }
            return Ok((url, resp));
        }
        Err(Error::Other("Too many redirects".into()))
    }

    async fn propfind(&self, url: &Url, depth: &str, props: &str) -> Result<(Url, Element), Error> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="{CALDAV}" xmlns:cs="{CS}" xmlns:a="{APPLE}"><d:prop>{props}</d:prop></d:propfind>"#
        );
        let (url, resp) = self
            .dav("PROPFIND", url, Some(depth), Some(&body), &[])
            .await?;
        let resp = resp.ok()?;
        Ok((url, xml::parse(&resp.body)?))
    }

    fn join(&self, base: &Url, href: &str) -> Result<Url, Error> {
        base.join(href)
            .map_err(|e| Error::Parse(format!("href {href}: {e}")))
    }

    /// Finds the calendar home: `.well-known/caldav` → principal → home set.
    async fn find_home(&mut self) -> Result<Url, Error> {
        if let Some(h) = &self.home {
            return Ok(h.clone());
        }
        let mut candidates = vec![self.base.clone()];
        if let Ok(wk) = self.base.join("/.well-known/caldav") {
            candidates.push(wk);
        }
        let mut principal = None;
        let mut last_err = None;
        for c in &candidates {
            match self.propfind(c, "0", "<d:current-user-principal/>").await {
                Ok((url, ms)) => {
                    if let Some(href) = ms
                        .find(DAV, "current-user-principal")
                        .and_then(|p| p.text_of(DAV, "href"))
                    {
                        principal = Some(self.join(&url, href)?);
                        break;
                    }
                }
                Err(e @ Error::Http { status: 401, .. }) => return Err(e),
                Err(e) => last_err = Some(e),
            }
        }
        let home = match principal {
            Some(p) => {
                let (url, ms) = self.propfind(&p, "0", "<c:calendar-home-set/>").await?;
                match ms
                    .find(CALDAV, "calendar-home-set")
                    .and_then(|h| h.text_of(DAV, "href"))
                {
                    Some(href) => self.join(&url, href)?,
                    None => p,
                }
            }
            None if last_err.is_none() => self.base.clone(),
            None => return Err(last_err.unwrap_or(Error::Other("No CalDAV server".into()))),
        };
        self.home = Some(home.clone());
        Ok(home)
    }

    pub async fn discover(&mut self) -> Result<Vec<RemoteCollection>, Error> {
        let home = self.find_home().await?;
        let (url, ms) = self
            .propfind(
                &home,
                "1",
                "<d:resourcetype/><d:displayname/><a:calendar-color/>\
                 <c:supported-calendar-component-set/><d:current-user-privilege-set/>",
            )
            .await?;
        let mut out = Vec::new();
        for r in ms.children_named(DAV, "response") {
            let Some(href) = r.text_of(DAV, "href") else {
                continue;
            };
            let Some(prop) = ok_prop(r) else { continue };
            if prop
                .child(DAV, "resourcetype")
                .and_then(|t| t.child(CALDAV, "calendar"))
                .is_none()
            {
                continue;
            }
            let full = self.join(&url, href)?;
            let comps: Vec<&str> = prop
                .find(CALDAV, "supported-calendar-component-set")
                .map(|s| {
                    s.children_named(CALDAV, "comp")
                        .filter_map(|c| c.attr("name"))
                        .collect()
                })
                .unwrap_or_default();
            let events = comps.is_empty() || comps.contains(&"VEVENT");
            let tasks = comps.is_empty() || comps.contains(&"VTODO");
            if !events && !tasks {
                continue;
            }
            let writable = match prop.child(DAV, "current-user-privilege-set") {
                Some(set) => ["write", "write-content", "all"]
                    .iter()
                    .any(|p| set.find(DAV, p).is_some()),
                None => true,
            };
            let name = prop
                .text_of(DAV, "displayname")
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| last_segment(full.path()));
            out.push(RemoteCollection {
                remote_id: full.to_string(),
                name,
                kind: if events {
                    CollectionKind::Events
                } else {
                    CollectionKind::Tasks
                },
                color: prop.text_of(APPLE, "calendar-color").and_then(parse_color),
                writable,
            });
        }
        Ok(out)
    }

    /// Pulls changes of one collection into the store.
    pub async fn pull(
        &mut self,
        store: &Store,
        coll: &Collection,
        window: Window,
    ) -> Result<PullStats, Error> {
        let url = Url::parse(&coll.remote_id).map_err(|e| Error::Parse(e.to_string()))?;
        let mut stats = PullStats::default();

        let incremental = self
            .sync_collection(&url, coll.sync_token.as_deref().unwrap_or(""))
            .await;
        let changed: Vec<String> = match incremental {
            Ok((token, changed, deleted)) => {
                for href in &deleted {
                    store.delete_remote(&coll.id, href)?;
                }
                stats.deleted += deleted.len();
                let known = store.resources(&coll.id)?;
                let changed: Vec<String> = changed
                    .into_iter()
                    .filter(|(href, etag)| {
                        !known
                            .iter()
                            .any(|(h, e)| h == href && e.is_some() && e == etag)
                    })
                    .map(|(h, _)| h)
                    .collect();
                store.set_collection_sync(&coll.id, Some(&token), coll.ctag.as_deref())?;
                changed
            }
            Err(Error::Http { .. }) => {
                // No RFC 6578 support, or the token expired: compare ETags.
                self.full_listing(store, coll, &url, &mut stats).await?
            }
            Err(e) => return Err(e),
        };

        for batch in changed.chunks(MULTIGET_BATCH) {
            for (href, etag, ics) in self.multiget(&url, batch).await? {
                stats += apply_resource(store, coll, &href, etag.as_deref(), &ics, window)?;
            }
        }

        // Re-expand recurring events so the window follows today.
        for (href, etag, raw) in store.recurring_resources(&coll.id)? {
            if !changed.contains(&href) {
                apply_resource(store, coll, &href, etag.as_deref(), &raw, window)?;
            }
        }
        Ok(stats)
    }

    /// RFC 6578 `sync-collection`. Returns the new token, changed
    /// `(href, etag)` pairs and deleted hrefs.
    async fn sync_collection(
        &self,
        url: &Url,
        token: &str,
    ) -> Result<(String, Vec<(String, Option<String>)>, Vec<String>), Error> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:sync-collection xmlns:d="DAV:"><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
            xml::escape(token)
        );
        let (_, resp) = self.dav("REPORT", url, Some("1"), Some(&body), &[]).await?;
        let ms = xml::parse(&resp.ok()?.body)?;
        let token = ms
            .child(DAV, "sync-token")
            .map(|t| t.text.trim().to_owned())
            .ok_or_else(|| Error::Parse("sync-collection without sync-token".into()))?;
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        for r in ms.children_named(DAV, "response") {
            let Some(href) = r.text_of(DAV, "href").map(str::to_owned) else {
                continue;
            };
            if is_collection_href(url, &href) {
                continue;
            }
            let gone = r
                .child(DAV, "status")
                .is_some_and(|s| s.text.contains(" 404"));
            if gone {
                deleted.push(href);
            } else if let Some(p) = ok_prop(r) {
                changed.push((href, p.text_of(DAV, "getetag").map(str::to_owned)));
            }
        }
        Ok((token, changed, deleted))
    }

    /// ctag check, then a Depth 1 ETag listing compared with the store.
    async fn full_listing(
        &self,
        store: &Store,
        coll: &Collection,
        url: &Url,
        stats: &mut PullStats,
    ) -> Result<Vec<String>, Error> {
        let (_, ms) = self
            .propfind(url, "1", "<d:getetag/><cs:getctag/><d:resourcetype/>")
            .await?;
        let mut ctag = None;
        let mut listing = Vec::new();
        for r in ms.children_named(DAV, "response") {
            let Some(href) = r.text_of(DAV, "href") else {
                continue;
            };
            let Some(p) = ok_prop(r) else { continue };
            if is_collection_href(url, href) {
                ctag = p.text_of(CS, "getctag").map(str::to_owned);
                continue;
            }
            if p.find(DAV, "collection").is_some() {
                continue;
            }
            listing.push((
                href.to_owned(),
                p.text_of(DAV, "getetag").map(str::to_owned),
            ));
        }
        let known = store.resources(&coll.id)?;
        if ctag.is_some() && ctag == coll.ctag && !known.is_empty() {
            return Ok(Vec::new());
        }
        for (href, _) in &known {
            if !listing.iter().any(|(h, _)| h == href) {
                store.delete_remote(&coll.id, href)?;
                stats.deleted += 1;
            }
        }
        store.set_collection_sync(&coll.id, None, ctag.as_deref())?;
        Ok(listing
            .into_iter()
            .filter(|(h, e)| {
                !known
                    .iter()
                    .any(|(kh, ke)| kh == h && ke.is_some() && ke == e)
            })
            .map(|(h, _)| h)
            .collect())
    }

    async fn multiget(
        &self,
        url: &Url,
        hrefs: &[String],
    ) -> Result<Vec<(String, Option<String>, String)>, Error> {
        if hrefs.is_empty() {
            return Ok(Vec::new());
        }
        let list: String = hrefs
            .iter()
            .map(|h| format!("<d:href>{}</d:href>", xml::escape(h)))
            .collect();
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-multiget xmlns:d="DAV:" xmlns:c="{CALDAV}"><d:prop><d:getetag/><c:calendar-data/></d:prop>{list}</c:calendar-multiget>"#
        );
        let (_, resp) = self.dav("REPORT", url, Some("1"), Some(&body), &[]).await?;
        let ms = xml::parse(&resp.ok()?.body)?;
        let mut out: Vec<(String, Option<String>, String)> = ms
            .children_named(DAV, "response")
            .filter_map(|r| {
                let href = r.text_of(DAV, "href")?.to_owned();
                let p = ok_prop(r)?;
                let data = p.find(CALDAV, "calendar-data")?.text.clone();
                (!data.trim().is_empty())
                    .then(|| (href, p.text_of(DAV, "getetag").map(str::to_owned), data))
            })
            .collect();
        // Some servers (Feishu, some hosted ones) leave calendar-data out of
        // REPORT answers: fetch what is missing one by one.
        for href in hrefs {
            if out.iter().any(|(h, _, _)| same_href(h, href)) {
                continue;
            }
            let item = self.join(url, href)?;
            match self.get(&item).await {
                Ok((etag, body)) if body.contains("BEGIN:VCALENDAR") => {
                    out.push((href.clone(), etag, body));
                }
                Ok(_) | Err(Error::Http { status: 404, .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    async fn get(&self, url: &Url) -> Result<(Option<String>, String), Error> {
        let (_, resp) = self.dav("GET", url, None, None, &[]).await?;
        let resp = resp.ok()?;
        Ok((resp.header("ETag").map(str::to_owned), resp.body))
    }

    async fn put(
        &self,
        url: &Url,
        ics: &str,
        precondition: (&str, &str),
    ) -> Result<Response, Error> {
        let method = Method::PUT;
        self.http
            .send(|| {
                self.http
                    .request(method.clone(), url.as_str(), &self.auth)
                    .header("Content-Type", "text/calendar; charset=utf-8")
                    .header(precondition.0, precondition.1)
                    .body(ics.to_owned())
            })
            .await
    }

    /// Writes the merged pomodoro counter of a task (`X-TOMO-POMO`). On
    /// `412 Precondition Failed` the task is refetched, merged and retried.
    /// Returns true when a merge with server changes happened.
    pub async fn push_pomodoro(&self, store: &Store, task_id: &str) -> Result<bool, Error> {
        let mut conflict = false;
        for _ in 0..MAX_PUT_ATTEMPTS {
            let Some(task) = store.task(task_id)? else {
                return Ok(conflict);
            };
            let Some(coll) = store.collection(&task.collection_id)? else {
                return Ok(conflict);
            };
            let mut cal = ical::parse(&task.raw).map_err(|e| Error::Parse(e.to_string()))?;
            if !ical::set_pomodoros(&mut cal, &task.record.pomodoros) {
                return Ok(conflict);
            }
            let url = self.join(
                &Url::parse(&coll.remote_id).map_err(|e| Error::Parse(e.to_string()))?,
                &task.remote_id,
            )?;
            let ics = cal.to_ics();
            let pre = match &task.etag {
                Some(e) => ("If-Match", e.as_str()),
                None => ("If-None-Match", "*"),
            };
            let resp = self.put(&url, &ics, pre).await?;
            if resp.status == StatusCode::PRECONDITION_FAILED {
                let (etag, body) = self.get(&url).await?;
                let m = apply_resource(
                    store,
                    &coll,
                    &task.remote_id,
                    etag.as_deref(),
                    &body,
                    Window::around(Utc::now()),
                )?;
                conflict |= m.conflicts > 0 || m.local_ahead > 0;
                continue;
            }
            let resp = resp.ok()?;
            // Some servers omit the ETag on PUT; then read it back.
            let etag = match etag_of(&resp) {
                Some(e) => Some(e),
                None => self.get(&url).await.ok().and_then(|(e, _)| e),
            };
            let mut stored = task.clone();
            stored.etag = etag;
            stored.raw = ics;
            store.upsert_task(&stored)?;
            return Ok(conflict);
        }
        Err(Error::Other("Task keeps changing on the server".into()))
    }

    /// Writes an event edited in the app: created, updated on top of the
    /// server's latest copy, or deleted.
    pub async fn push_event(
        &self,
        e: &StoredEvent,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let edit = ical::EventEdit {
            title: e.record.title.clone(),
            description: e.record.description.clone(),
            start: e.record.start,
            end: e.record.end,
        };
        let build = |raw: Option<&str>, uid: &str| match raw {
            None => Ok(ical::new_event(uid, &edit, Utc::now())),
            Some(raw) => {
                let mut cal = ical::parse(raw).map_err(|e| Error::Parse(e.to_string()))?;
                if !ical::edit_event(&mut cal, &edit, Utc::now()) {
                    return Err(Error::Parse("resource has no VEVENT".into()));
                }
                Ok(cal.to_ics())
            }
        };
        self.push_resource(coll, &e.remote_id, e.etag.as_deref(), &e.raw, delete, build)
            .await
    }

    /// Writes a task edited in the app, like [`Self::push_event`]. The
    /// pomodoro counter goes along (`X-TOMO-POMO`).
    pub async fn push_task(
        &self,
        t: &StoredTask,
        coll: &Collection,
        delete: bool,
    ) -> Result<Pushed, Error> {
        let edit = ical::TodoEdit {
            title: t.record.title.clone(),
            description: t.record.notes.clone(),
            due: t.record.due,
            completed: t.record.completed,
            pomodoros: t.record.pomodoros.clone(),
        };
        let build = |raw: Option<&str>, uid: &str| match raw {
            None => Ok(ical::new_todo(uid, &edit, Utc::now())),
            Some(raw) => {
                let mut cal = ical::parse(raw).map_err(|e| Error::Parse(e.to_string()))?;
                if !ical::edit_todo(&mut cal, &edit, Utc::now()) {
                    return Err(Error::Parse("resource has no VTODO".into()));
                }
                Ok(cal.to_ics())
            }
        };
        self.push_resource(coll, &t.remote_id, t.etag.as_deref(), &t.raw, delete, build)
            .await
    }

    /// Shared create / update / delete. `build(None, uid)` makes a new
    /// resource; `build(Some(raw), _)` applies the edit to a server copy.
    async fn push_resource(
        &self,
        coll: &Collection,
        remote_id: &str,
        etag: Option<&str>,
        raw: &str,
        delete: bool,
        build: impl Fn(Option<&str>, &str) -> Result<String, Error>,
    ) -> Result<Pushed, Error> {
        let base = Url::parse(&coll.remote_id).map_err(|e| Error::Parse(e.to_string()))?;
        if let Some(key) = remote_id.strip_prefix(LOCAL_PREFIX) {
            if delete {
                return Ok(Pushed::Gone);
            }
            // The resource name derives from the local id, so a retry after
            // a lost response meets the first attempt instead of creating a
            // duplicate.
            let uid = format!("tomo-{key}");
            let url = self.join(&base, &format!("{uid}.ics"))?;
            let ics = build(None, &uid)?;
            let resp = self.put(&url, &ics, ("If-None-Match", "*")).await?;
            if resp.status == StatusCode::PRECONDITION_FAILED {
                let (etag, body) = self.get(&url).await?;
                return Ok(Pushed::Saved {
                    remote_id: url.path().to_owned(),
                    etag,
                    raw: body,
                });
            }
            let resp = resp.ok()?;
            let etag = match etag_of(&resp) {
                Some(e) => Some(e),
                None => self.get(&url).await.ok().and_then(|(e, _)| e),
            };
            return Ok(Pushed::Saved {
                remote_id: url.path().to_owned(),
                etag,
                raw: ics,
            });
        }

        let url = self.join(&base, remote_id)?;
        let mut etag = etag.map(str::to_owned);
        let mut raw = raw.to_owned();
        for _ in 0..MAX_PUT_ATTEMPTS {
            let pre = etag.clone().unwrap_or_else(|| "*".into());
            let resp = if delete {
                self.dav("DELETE", &url, None, None, &[("If-Match", &pre)])
                    .await?
                    .1
            } else {
                let ics = build(Some(&raw), "")?;
                let resp = self.put(&url, &ics, ("If-Match", &pre)).await?;
                if resp.status.is_success() {
                    let etag = match etag_of(&resp) {
                        Some(e) => Some(e),
                        None => self.get(&url).await.ok().and_then(|(e, _)| e),
                    };
                    return Ok(Pushed::Saved {
                        remote_id: remote_id.to_owned(),
                        etag,
                        raw: ics,
                    });
                }
                resp
            };
            match resp.status {
                s if s.is_success() => return Ok(Pushed::Gone),
                StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(Pushed::Gone),
                StatusCode::PRECONDITION_FAILED => {
                    // Changed on the server: apply the edit to its latest copy.
                    let (_, fresh) = self.dav("GET", &url, None, None, &[]).await?;
                    if matches!(fresh.status, StatusCode::NOT_FOUND | StatusCode::GONE) {
                        return Ok(Pushed::Gone);
                    }
                    let fresh = fresh.ok()?;
                    etag = etag_of(&fresh);
                    raw = fresh.body;
                }
                _ => return resp.ok().map(|_| Pushed::Gone),
            }
        }
        Err(Error::Other("Item keeps changing on the server".into()))
    }

    /// Creates the Focus log calendar under the calendar home.
    pub async fn create_focus_log(&mut self) -> Result<RemoteCollection, Error> {
        let home = self.find_home().await?;
        let url = self.join(&home, "tomo-focus-log/")?;
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><c:mkcalendar xmlns:d="DAV:" xmlns:c="{CALDAV}" xmlns:a="{APPLE}"><d:set><d:prop><d:displayname>{FOCUS_LOG}</d:displayname><a:calendar-color>#7BC8A4FF</a:calendar-color><c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop></d:set></c:mkcalendar>"#
        );
        let (_, resp) = self.dav("MKCALENDAR", &url, None, Some(&body), &[]).await?;
        // 405: it already exists.
        if resp.status != StatusCode::METHOD_NOT_ALLOWED {
            resp.ok()?;
        }
        Ok(RemoteCollection {
            remote_id: url.to_string(),
            name: FOCUS_LOG.into(),
            kind: CollectionKind::Events,
            color: Some(0x7BC8A4),
            writable: true,
        })
    }

    /// Writes a session as a free event. Idempotent: the session id is the
    /// resource name and `If-None-Match: *` refuses duplicates.
    pub async fn log_session(&self, coll: &Collection, s: &FocusSession) -> Result<(), Error> {
        let base = Url::parse(&coll.remote_id).map_err(|e| Error::Parse(e.to_string()))?;
        let url = self.join(&base, &format!("tomo-{}.ics", s.id))?;
        let ics = ical::focus_log_event(
            &format!("tomo-{}", s.id),
            &s.title(),
            s.start,
            s.end,
            Utc::now(),
        );
        let resp = self.put(&url, &ics, ("If-None-Match", "*")).await?;
        if resp.status == StatusCode::PRECONDITION_FAILED {
            return Ok(());
        }
        resp.ok().map(|_| ())
    }
}

/// The `prop` of the first `200` propstat of a response.
fn ok_prop(r: &Element) -> Option<&Element> {
    r.children_named(DAV, "propstat")
        .find(|ps| {
            ps.child(DAV, "status")
                .is_none_or(|s| s.text.contains(" 200"))
        })
        .and_then(|ps| ps.child(DAV, "prop"))
}

/// Whether two hrefs name the same resource: absolute or path-only, with or
/// without percent-encoding.
fn same_href(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let path = match s.split_once("://") {
            Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
            None => s,
        };
        percent_encoding::percent_decode_str(path)
            .decode_utf8_lossy()
            .into_owned()
    };
    norm(a) == norm(b)
}

fn is_collection_href(url: &Url, href: &str) -> bool {
    let norm = |s: &str| s.trim_end_matches('/').to_owned();
    url.join(href)
        .map(|h| norm(h.path()) == norm(url.path()))
        .unwrap_or(false)
}

fn last_segment(path: &str) -> String {
    let seg = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    percent_encoding::percent_decode_str(seg)
        .decode_utf8_lossy()
        .into_owned()
}

/// Stores one calendar resource: its VEVENT occurrences, or its VTODO.
pub fn apply_resource(
    store: &Store,
    coll: &Collection,
    href: &str,
    etag: Option<&str>,
    ics: &str,
    window: Window,
) -> Result<PullStats, Error> {
    let mut stats = PullStats {
        changed: 1,
        ..Default::default()
    };
    let Ok(cal) = ical::parse(ics) else {
        // Unreadable resource: keep whatever we had.
        return Ok(PullStats::default());
    };
    if let Some(t) = ical::todo(&cal) {
        let task = StoredTask {
            record: TaskRecord {
                id: item_id(&coll.id, href),
                title: t.summary,
                notes: t.description,
                due: t.due,
                project: t.category.unwrap_or_else(|| coll.name.clone()),
                color: coll.color,
                completed: t.completed,
                pomodoros: t.pomodoros,
            },
            collection_id: coll.id.clone(),
            remote_id: href.to_owned(),
            etag: etag.map(str::to_owned),
            raw: ics.to_owned(),
        };
        let m = store.upsert_task(&task)?;
        stats.conflicts += usize::from(m.conflict);
        stats.local_ahead += usize::from(m.local_ahead);
        return Ok(stats);
    }
    store.delete_remote(&coll.id, href)?;
    for inst in ical::event_instances(&cal, window.from, window.to) {
        let key = if inst.instance.is_empty() {
            href.to_owned()
        } else {
            format!("{href}#{}", inst.instance)
        };
        store.upsert_event(&StoredEvent {
            record: EventRecord {
                id: item_id(&coll.id, &key),
                title: inst.summary,
                description: inst.description,
                start: inst.start,
                end: inst.end,
                all_day: inst.all_day,
                collection: coll.name.clone(),
                color: coll.color,
            },
            collection_id: coll.id.clone(),
            remote_id: href.to_owned(),
            etag: etag.map(str::to_owned),
            raw: ics.to_owned(),
        })?;
    }
    Ok(stats)
}

/// Parses an `ETag` that the PUT response carried.
pub fn etag_of(resp: &Response) -> Option<String> {
    resp.header("ETag").map(str::to_owned)
}
