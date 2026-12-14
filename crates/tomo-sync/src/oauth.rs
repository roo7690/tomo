//! OAuth 2.0 authorization code flow with PKCE (RFC 7636) and a loopback
//! redirect for desktop apps (RFC 8252 §7.3).

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration as StdDuration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Error;
use crate::http::{Auth, Http};

/// An OAuth client registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub auth_url: String,
    pub token_url: String,
    pub client_id: String,
    /// Google "Desktop app" clients also send a (non-confidential) secret.
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    /// Extra query parameters for the authorization URL.
    pub extra: Vec<(String, String)>,
}

impl Client {
    pub fn google(client_id: &str, client_secret: Option<&str>) -> Self {
        Self {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            client_id: client_id.into(),
            client_secret: client_secret.map(str::to_owned),
            scopes: vec![
                "https://www.googleapis.com/auth/calendar".into(),
                "https://www.googleapis.com/auth/tasks".into(),
                "email".into(),
            ],
            // Ask for a refresh token every time the user signs in.
            extra: vec![
                ("access_type".into(), "offline".into()),
                ("prompt".into(), "consent".into()),
            ],
        }
    }

    pub fn microsoft(client_id: &str) -> Self {
        Self {
            auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
            client_id: client_id.into(),
            client_secret: None,
            scopes: vec![
                "offline_access".into(),
                "User.Read".into(),
                "Calendars.ReadWrite".into(),
                "Tasks.ReadWrite".into(),
            ],
            extra: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: DateTime<Utc>,
}

impl Tokens {
    /// True when the access token expires within a minute.
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at - Duration::seconds(60) <= now
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("OS random source");
    URL_SAFE_NO_PAD.encode(buf)
}

/// Lowercase hex id, valid as a Google event id (base32hex) and a file name.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

impl Pkce {
    pub fn new() -> Self {
        Self::from_verifier(random_token(48))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

pub fn authorize_url(client: &Client, redirect_uri: &str, pkce: &Pkce, state: &str) -> String {
    let mut url = url::Url::parse(&client.auth_url).expect("static URL");
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &client.scopes.join(" "))
            .append_pair("state", state)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256");
        for (k, v) in &client.extra {
            q.append_pair(k, v);
        }
    }
    url.into()
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

async fn token_request(
    http: &Http,
    client: &Client,
    form: Vec<(&str, String)>,
    previous_refresh: Option<&str>,
) -> Result<Tokens, Error> {
    let mut form = form;
    form.push(("client_id", client.client_id.clone()));
    if let Some(s) = &client.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let resp = http
        .send(|| {
            http.request(Method::POST, &client.token_url, &Auth::None)
                .form(&form)
        })
        .await?;
    if resp.status.as_u16() == 400 || resp.status.as_u16() == 401 {
        return Err(Error::Auth(resp.body.chars().take(200).collect::<String>()));
    }
    let t: TokenResponse = resp.ok()?.json()?;
    Ok(Tokens {
        access_token: t.access_token,
        // Providers may omit the refresh token on refresh: keep the old one.
        refresh_token: t.refresh_token.or(previous_refresh.map(str::to_owned)),
        expires_at: Utc::now() + Duration::seconds(t.expires_in.unwrap_or(3600)),
    })
}

pub async fn exchange_code(
    http: &Http,
    client: &Client,
    code: &str,
    redirect_uri: &str,
    pkce: &Pkce,
) -> Result<Tokens, Error> {
    token_request(
        http,
        client,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.into()),
            ("redirect_uri", redirect_uri.into()),
            ("code_verifier", pkce.verifier.clone()),
        ],
        None,
    )
    .await
}

pub async fn refresh(http: &Http, client: &Client, refresh_token: &str) -> Result<Tokens, Error> {
    token_request(
        http,
        client,
        vec![
            ("grant_type", "refresh_token".into()),
            ("refresh_token", refresh_token.into()),
            ("scope", client.scopes.join(" ")),
        ],
        Some(refresh_token),
    )
    .await
}

/// A one-shot HTTP listener on `127.0.0.1` that receives the redirect.
pub struct Loopback {
    listener: TcpListener,
}

impl Loopback {
    pub fn bind() -> std::io::Result<Self> {
        Ok(Self {
            listener: TcpListener::bind(("127.0.0.1", 0))?,
        })
    }

    pub fn redirect_uri(&self) -> String {
        let port = self.listener.local_addr().map(|a| a.port()).unwrap_or(0);
        format!("http://127.0.0.1:{port}/")
    }

    /// Blocks until the browser is redirected back, then returns the code.
    /// Returns early with [`Error::Cancelled`] once `cancel` is set.
    pub fn wait(
        self,
        state: &str,
        timeout: StdDuration,
        cancel: &AtomicBool,
    ) -> Result<String, Error> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| Error::Other(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = handle_redirect(stream, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Error::Cancelled);
                    }
                    if Instant::now() > deadline {
                        return Err(Error::Auth("Sign-in timed out".into()));
                    }
                    std::thread::sleep(StdDuration::from_millis(100));
                }
                Err(e) => return Err(Error::Other(e.to_string())),
            }
        }
    }
}

/// Handles one request. Returns `None` for unrelated requests (favicon).
fn handle_redirect(stream: TcpStream, state: &str) -> Option<Result<String, Error>> {
    stream.set_nonblocking(false).ok()?;
    stream
        .set_read_timeout(Some(StdDuration::from_secs(5)))
        .ok()?;
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let target = first.split_whitespace().nth(1)?;
    let url = url::Url::parse(&format!("http://localhost{target}")).ok()?;
    let get = |k: &str| {
        url.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
    };
    let (code, err, got_state) = (get("code"), get("error"), get("state"));
    if code.is_none() && err.is_none() {
        respond(&stream, 404, "Not found");
        return None;
    }
    let result = if got_state.as_deref() != Some(state) {
        Err(Error::Auth("State mismatch".into()))
    } else if let Some(e) = err {
        Err(Error::Auth(e))
    } else {
        Ok(code.unwrap_or_default())
    };
    let msg = if result.is_ok() {
        "Signed in to Tomo. You can close this window."
    } else {
        "Sign-in failed. Return to Tomo and try again."
    };
    respond(&stream, 200, msg);
    Some(result)
}

fn respond(mut stream: &TcpStream, status: u16, text: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status} OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_rfc7636_appendix_b() {
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn verifier_length() {
        let v = Pkce::new().verifier;
        assert!((43..=128).contains(&v.len()));
    }

    #[test]
    fn auth_url_has_pkce() {
        let c = Client::microsoft("abc");
        let p = Pkce::from_verifier("x".repeat(43));
        let u = authorize_url(&c, "http://127.0.0.1:1/", &p, "st");
        assert!(u.contains("code_challenge_method=S256"));
        assert!(u.contains("client_id=abc"));
        assert!(u.contains("state=st"));
        assert!(u.contains("offline_access"));
    }

    #[test]
    fn loopback_stops_when_cancelled() {
        let lb = Loopback::bind().unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let t = std::thread::spawn(move || lb.wait("st", StdDuration::from_secs(60), &flag));
        std::thread::sleep(StdDuration::from_millis(150));
        cancel.store(true, Ordering::Relaxed);
        let started = Instant::now();
        assert!(matches!(t.join().unwrap(), Err(Error::Cancelled)));
        assert!(started.elapsed() < StdDuration::from_secs(2));
    }

    #[test]
    fn loopback_receives_code() {
        let lb = Loopback::bind().unwrap();
        let uri = lb.redirect_uri();
        let addr = uri
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_owned();
        let t = std::thread::spawn(move || {
            let mut s = TcpStream::connect(&addr).unwrap();
            write!(s, "GET /?code=abc&state=st HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut out = String::new();
            let _ = std::io::Read::read_to_string(&mut s, &mut out);
            out
        });
        assert_eq!(
            lb.wait("st", StdDuration::from_secs(5), &AtomicBool::new(false))
                .unwrap(),
            "abc"
        );
        assert!(t.join().unwrap().contains("Signed in"));
    }

    #[test]
    fn expiry() {
        let now = Utc::now();
        let t = Tokens {
            access_token: "a".into(),
            refresh_token: None,
            expires_at: now + Duration::seconds(30),
        };
        assert!(t.is_expired(now));
    }
}
