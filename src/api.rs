//! Thin Proton API client: envelope handling, SRP login, 2FA, token refresh,
//! and the two account calls needed to derive the key passphrase.

use anyhow::{Context, Result, anyhow, bail};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD as B64;
use proton_crypto_account::keys::UserKeys;
use proton_crypto_account::salts::KeySecret;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

pub const BASE_URL: &str = "https://drive-api.proton.me/";
const ACCOUNT_URL: &str = "https://account.proton.me";
/// Client id Proton assigns to third-party Drive apps in the browser sign-in flow.
const FORK_CLIENT_ID: &str = "external-drive";
const APP_VERSION: &str = concat!("external-drive-kpdrive@", env!("CARGO_PKG_VERSION"));
const ACCEPT: &str = "application/vnd.protonmail.api+json";
const USER_AGENT: &str = concat!("kpdrive/", env!("CARGO_PKG_VERSION"), " (Linux; KDE Plasma)");

/// What we persist in the wallet between runs.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Session {
    pub username: String,
    pub uid: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Salted mailbox password hash that unlocks the user keys.
    pub key_secret: Vec<u8>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
        self.key_secret.zeroize();
    }
}

type PersistHook = Arc<dyn Fn(Session) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

/// Maximum encrypted storage block response size (blocks are 4 MiB + PGP framing).
const MAX_BLOCK_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
pub struct User {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "UsedSpace")]
    pub used_space: u64,
    #[serde(rename = "MaxSpace")]
    pub max_space: u64,
    #[serde(rename = "Keys")]
    pub keys: UserKeys,
}

/// Cheap to clone; clones share one session and one connection pool, so a
/// token refresh done by any request is seen by all of them.
#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    allow_localhost_http: bool,
    /// Held only to copy or replace the session, never across an await.
    session: Arc<RwLock<Option<Session>>>,
    /// Serialises refreshes: the one that gets here first does the work, the
    /// rest find the token already rotated and just retry.
    refreshing: Arc<tokio::sync::Mutex<()>>,
    /// Optional callback invoked immediately after a refresh rotates tokens so
    /// single-use refresh tokens are never lost on subsequent errors.
    on_refresh: Option<PersistHook>,
}

/// Attempts for a call that is safe to repeat, including the first.
const ATTEMPTS: u32 = 3;

impl Api {
    pub fn new(session: Option<Session>) -> Self {
        Self::with_base(BASE_URL, session)
    }

    pub fn with_persist<F, Fut>(mut self, hook: F) -> Self
    where
        F: Fn(Session) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        self.on_refresh = Some(Arc::new(move |s| Box::pin(hook(s))));
        self
    }

    fn with_base(base: &str, session: Option<Session>) -> Self {
        let allow_localhost_http = base.starts_with("http://127.0.0.1:") || base.starts_with("http://localhost:");
        let mut builder = reqwest::Client::builder()
            .gzip(true)
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300));
        if !allow_localhost_http {
            builder = builder.https_only(true);
        }
        let http = builder.build().expect("reqwest client");
        Self {
            http,
            base: base.to_owned(),
            allow_localhost_http,
            session: Arc::new(RwLock::new(session)),
            refreshing: Arc::new(tokio::sync::Mutex::new(())),
            on_refresh: None,
        }
    }

    /// A copy of the current session, tokens as of now.
    pub fn session(&self) -> Option<Session> {
        self.session.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn take_session(&self) -> Option<Session> {
        self.session.write().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set_session(&self, session: Option<Session>) {
        *self.session.write().unwrap_or_else(|e| e.into_inner()) = session;
    }

    fn auth_headers(&self) -> Option<(String, String)> {
        self.session
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| (s.uid.clone(), s.access_token.clone()))
    }

    fn validate_storage_url(&self, url: &str) -> Result<()> {
        let parsed = reqwest::Url::parse(url).context("invalid storage URL")?;
        if parsed.scheme() == "https" {
            let host = parsed.host_str().ok_or_else(|| anyhow!("storage URL has no host"))?;
            let allowed = host.ends_with(".proton.me")
                || host.ends_with(".protonmail.com")
                || host.ends_with(".protonmail.ch")
                || host.ends_with(".protonstorage.com")
                || host == "proton.me";
            anyhow::ensure!(allowed, "refusing storage URL on unexpected host: {host}");
            return Ok(());
        }
        if self.allow_localhost_http && parsed.scheme() == "http" && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")) {
            return Ok(());
        }
        bail!("refusing non-HTTPS storage URL");
    }

    /// The session id, which the API wants echoed as `ClientUID` on drafts.
    pub fn uid(&self) -> String {
        self.session
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| s.uid.clone())
            .unwrap_or_default()
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.call(Method::GET, path, None, true).await
    }

    pub async fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        self.call(Method::POST, path, Some(body), false).await
    }

    /// Idempotent read-only POST (such as fetching links by ID), safe to retry.
    pub async fn post_repeatable<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        self.call(Method::POST, path, Some(body), true).await
    }

    /// Raw block download: authorised by the per-block storage token, no session headers.
    pub async fn fetch_block(&self, url: &str, token: &str) -> Result<Vec<u8>> {
        self.validate_storage_url(url)?;
        let mut attempt = 1;
        let mut resp = loop {
            match self.http.get(url).header("pm-storage-token", token).send().await {
                Ok(r) if (r.status() == StatusCode::TOO_MANY_REQUESTS || r.status().is_server_error()) && attempt < ATTEMPTS => {
                    let retry_after = r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
                    backoff(attempt, retry_after).await;
                }
                Ok(r) => break r,
                Err(_) if attempt < ATTEMPTS => {
                    backoff(attempt, None).await;
                }
                Err(e) => return Err(e).context("fetch block"),
            }
            attempt += 1;
        };
        let status = resp.status();
        if !status.is_success() {
            // Typed, so a caller can tell an expired URL (401/403/404) from the rest.
            return Err(ApiError {
                code: 0,
                status: status.as_u16(),
                message: "block fetch failed".into(),
                path: "storage block".into(),
            }
            .into());
        }
        if let Some(len) = resp.content_length() {
            anyhow::ensure!(len as usize <= MAX_BLOCK_BYTES, "storage block exceeds {} bytes", MAX_BLOCK_BYTES);
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.context("read storage block")? {
            anyhow::ensure!(out.len() + chunk.len() <= MAX_BLOCK_BYTES, "storage block exceeds {} bytes", MAX_BLOCK_BYTES);
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub async fn put<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        self.call(Method::PUT, path, Some(body), true).await
    }

    /// Raw block upload to a storage URL: multipart field "Block", storage token, no session headers.
    pub async fn post_block(&self, url: &str, token: &str, ciphertext: Vec<u8>) -> Result<()> {
        self.validate_storage_url(url)?;
        let mut attempt = 1;
        let (status, value) = loop {
            let part = reqwest::multipart::Part::bytes(ciphertext.clone())
                .file_name("blob")
                .mime_str("application/octet-stream")?;
            let form = reqwest::multipart::Form::new().part("Block", part);
            match self.http.post(url).header("pm-storage-token", token).multipart(form).send().await {
                Ok(r) if (r.status() == StatusCode::TOO_MANY_REQUESTS || r.status().is_server_error()) && attempt < ATTEMPTS => {
                    let retry_after = r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
                    backoff(attempt, retry_after).await;
                }
                Ok(r) => {
                    let status = r.status();
                    let bytes = r.bytes().await.context("read upload block response")?;
                    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    break (status, value);
                }
                Err(_) if attempt < ATTEMPTS => {
                    backoff(attempt, None).await;
                }
                Err(e) => return Err(e).context("upload block"),
            }
            attempt += 1;
        };
        parse_envelope::<Value>("storage block", status, value).map(|_| ())
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.call(Method::DELETE, path, None, true).await
    }

    async fn call<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>, repeatable: bool) -> Result<T> {
        let mut attempt = 1;
        let mut refreshed = false;
        loop {
            let used_token = self.auth_headers().map(|(_, t)| t);
            let sent = self.send(method.clone(), path, body).await;
            let (status, value, retry_after) = match sent {
                Ok(x) => x,
                Err(_) if repeatable && attempt < ATTEMPTS => {
                    backoff(attempt, None).await;
                    attempt += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if status == StatusCode::UNAUTHORIZED && !refreshed {
                if let Some(used) = used_token {
                    self.refresh_if_stale(&used).await?;
                    refreshed = true;
                    continue;
                }
            }
            let throttled = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if throttled && repeatable && attempt < ATTEMPTS {
                backoff(attempt, retry_after).await;
                attempt += 1;
                continue;
            }
            return parse_envelope(path, status, value);
        }
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(StatusCode, Value, Option<u64>)> {
        let started = std::time::Instant::now();
        let debug = std::env::var_os("KPDRIVE_DEBUG").is_some();
        let mut req = self
            .http
            .request(method.clone(), format!("{}{path}", self.base))
            .header("x-pm-appversion", APP_VERSION)
            .header(reqwest::header::ACCEPT, ACCEPT);
        if let Some((uid, token)) = self.auth_headers() {
            req = req.header("x-pm-uid", &uid).bearer_auth(&token);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.with_context(|| format!("request {path}"))?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        // Read bytes first so transport errors propagate as reqwest::Error (seen by offline()/retries).
        let bytes = resp.bytes().await.with_context(|| format!("read response {path}"))?;
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if debug {
            eprintln!("api {method} {path} -> {} in {} ms", status.as_u16(), started.elapsed().as_millis());
        }
        Ok((status, value, retry_after))
    }

    /// Rotates the tokens, unless another request already did. Proton hands
    /// out a new refresh token with every refresh, so two refreshes racing
    /// would have the second spend a token that no longer exists and log the
    /// user out. `used` is the access token the failed request carried: if the
    /// current one differs, the refresh has happened and the caller need only
    /// retry.
    async fn refresh_if_stale(&self, used: &str) -> Result<()> {
        let _serialised = self.refreshing.lock().await;
        let current = self.session().ok_or_else(|| anyhow!("no session"))?;
        if current.access_token != used {
            return Ok(());
        }
        let body = json!({
            "UID": current.uid,
            "RefreshToken": current.refresh_token,
            "ResponseType": "token",
            "GrantType": "refresh_token",
            "RedirectURI": "https://proton.me",
        });
        let resp = self
            .http
            .post(format!("{}auth/v4/refresh", self.base))
            .header("x-pm-appversion", APP_VERSION)
            .header(reqwest::header::ACCEPT, ACCEPT)
            .header("x-pm-uid", &current.uid)
            .json(&body)
            .send()
            .await
            .context("refresh session")?;
        let status = resp.status();
        let bytes = resp.bytes().await.context("read refresh response")?;
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        #[derive(Deserialize)]
        struct R {
            #[serde(rename = "AccessToken")]
            access_token: String,
            #[serde(rename = "RefreshToken")]
            refresh_token: String,
        }
        let r: R = parse_envelope("auth/v4/refresh", status, value).context("session expired, run `kpdrive login`")?;
        let mut rotated = current;
        rotated.access_token = r.access_token;
        rotated.refresh_token = r.refresh_token;
        self.set_session(Some(rotated.clone()));
        if let Some(hook) = &self.on_refresh {
            if let Err(e) = hook(rotated).await {
                crate::log::warn(&format!("could not persist refreshed session immediately: {e:#}"));
            }
        }
        Ok(())
    }

    /// Browser sign-in (session fork), the flow Proton's own CLI uses. The
    /// browser handles password, 2FA and captcha; the fork payload carries the
    /// key password. `show` gets the URL to open and the code the user must confirm.
    pub async fn login_via_browser(&self, show: impl FnOnce(&str, &str)) -> Result<()> {
        #[derive(Deserialize)]
        struct Init {
            #[serde(rename = "Selector")]
            selector: String,
            #[serde(rename = "UserCode")]
            user_code: String,
        }
        #[derive(Deserialize)]
        struct Status {
            #[serde(rename = "Payload")]
            payload: String,
            #[serde(rename = "UID")]
            uid: String,
            #[serde(rename = "AccessToken")]
            access_token: String,
            #[serde(rename = "RefreshToken")]
            refresh_token: String,
        }

        self.set_session(None);
        let init: Init = self.get("auth/v4/sessions/forks").await?;
        let key = Zeroizing::new(proton_crypto::generate_secure_random_bytes::<32>());
        show(&sign_in_url(&init.user_code, &key), &init.user_code);

        // Poll like the reference clients: 5s initial delay, 5s interval, 10 min cap.
        // 422 means "browser hasn't finished yet".
        let path = format!("auth/v4/sessions/forks/{}", percent_encode_segment(&init.selector));
        let deadline = std::time::Instant::now() + Duration::from_secs(600);
        let mut transient_failures = 0u32;
        let status: Status = loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let (http, value, _) = match self.send(Method::GET, &path, None).await {
                Ok(r) if r.0 == StatusCode::TOO_MANY_REQUESTS || r.0.is_server_error() => {
                    transient_failures += 1;
                    if transient_failures >= 6 || std::time::Instant::now() > deadline {
                        bail!("browser sign-in failed while polling (HTTP {})", r.0.as_u16());
                    }
                    continue;
                }
                Ok(r) => {
                    transient_failures = 0;
                    r
                }
                Err(e) => {
                    transient_failures += 1;
                    if transient_failures >= 6 || std::time::Instant::now() > deadline {
                        return Err(e);
                    }
                    continue;
                }
            };
            if http != StatusCode::UNPROCESSABLE_ENTITY {
                break parse_envelope(&path, http, value)?;
            }
            if std::time::Instant::now() > deadline {
                bail!("browser sign-in timed out after 10 minutes");
            }
        };

        let key_secret = decrypt_fork_key_password(&key, &status.payload)?;
        self.set_session(Some(Session {
            username: String::new(),
            uid: status.uid,
            access_token: status.access_token,
            refresh_token: status.refresh_token,
            key_secret: key_secret.as_bytes().to_vec(),
        }));

        // Prove the key password by unlocking a user key, and learn the username.
        // Clear the provisional session if verification fails so `self` never
        // retains an unverified session.
        let verify_res: Result<String> = async {
            let user = self.user().await?;
            let unlocked = user.keys.unlock(&proton_crypto::new_pgp_provider(), &KeySecret::new(key_secret.as_bytes().to_vec()));
            if unlocked.unlocked_keys.is_empty() {
                bail!("fork payload key password does not unlock any user key");
            }
            Ok(user.name)
        }
        .await;
        match verify_res {
            Ok(username) => {
                let mut session = self.session().expect("set above");
                session.username = username;
                self.set_session(Some(session));
                Ok(())
            }
            Err(e) => {
                self.set_session(None);
                Err(e)
            }
        }
    }

    pub async fn user(&self) -> Result<User> {
        #[derive(Deserialize)]
        struct R {
            #[serde(rename = "User")]
            user: User,
        }
        Ok(self.get::<R>("core/v4/users").await?.user)
    }

    pub fn key_secret(&self) -> Result<KeySecret> {
        let s = self.session().ok_or_else(|| anyhow!("not logged in"))?;
        Ok(KeySecret::new(s.key_secret.clone()))
    }
}

/// Percent-encodes a single URL path segment or query value (RFC 3986 unreserved).
pub fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn sign_in_url(user_code: &str, key: &[u8; 32]) -> String {
    let payload = Zeroizing::new(format!("0:{user_code}:{}:{FORK_CLIENT_ID}", B64.encode(key)));
    let enc = percent_encode_segment(&payload);
    format!("{ACCOUNT_URL}/desktop/login?app=drive&pv=3#payload={enc}")
}

/// Payload is base64(nonce[12] || ciphertext || tag[16]), AES-256-GCM, AAD "fork",
/// plaintext `{"keyPassword": "..."}`.
fn decrypt_fork_key_password(key: &[u8; 32], payload: &str) -> Result<Zeroizing<String>> {
    let blob = B64.decode(payload).context("fork payload base64")?;
    if blob.len() < 28 {
        bail!("fork payload too short");
    }
    let (nonce, ct) = blob.split_at(12);
    let nonce: &[u8; 12] = nonce.try_into().expect("split at 12");
    let plain = Zeroizing::new(
        Aes256Gcm::new(key.into())
            .decrypt(nonce.into(), Payload { msg: ct, aad: b"fork" })
            .map_err(|_| anyhow!("fork payload failed to decrypt"))?,
    );
    let v: Value = serde_json::from_slice(&plain).context("fork payload json")?;
    v.get("keyPassword")
        .and_then(Value::as_str)
        .map(|s| Zeroizing::new(s.to_owned()))
        .ok_or_else(|| anyhow!("fork payload has no keyPassword"))
}

/// 1 s, 2 s, 4 s between attempts, or what `Retry-After` asked for.
async fn backoff(attempt: u32, retry_after: Option<u64>) {
    let secs = retry_after.unwrap_or(1u64 << (attempt - 1)).min(60);
    tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
}

/// A failed Proton API call. Carries the code so callers can tell apart the ones
/// that are ordinary answers, such as 2501 for "no such thing".
#[derive(Debug)]
pub struct ApiError {
    pub code: i64,
    pub status: u16,
    pub message: String,
    pub path: String,
}

/// "does not exist" — an answer, not always a failure.
pub const DOES_NOT_EXIST: i64 = 2501;

/// "Invalid refresh token": this session is finished. It happens when the
/// account is signed out somewhere else, which for kpdrive means the window
/// signed out or signed in again while a daemon was holding the old session.
pub const INVALID_REFRESH: i64 = 10013;

/// Whether a failure means the request never reached Proton at all: no
/// response came back, so nothing is known about the account or the file. It
/// says the machine is offline, not that anything is wrong with the request.
pub fn offline(error: &anyhow::Error) -> bool {
    error.chain().any(|e| {
        e.downcast_ref::<reqwest::Error>()
            .map(|r| r.is_connect() || r.is_timeout() || r.is_request())
            .unwrap_or(false)
    })
}

/// A few words for an outage. The full chain restates the same failure at
/// every layer and prints the URL twice, which is worth neither the log line
/// nor the reading.
pub fn offline_reason(error: &anyhow::Error) -> String {
    let cause = error.chain().last().map(|c| c.to_string()).unwrap_or_else(|| error.to_string());
    format!("cannot reach Proton Drive: {cause}")
}

/// Whether a failure means the session is dead rather than the call being bad.
/// The cure is a session from the keyring, not a retry.
pub fn session_expired(error: &anyhow::Error) -> bool {
    api_code(error) == Some(INVALID_REFRESH) || api_status(error) == Some(401)
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: Proton API error {} (HTTP {}): {}", self.path, self.code, self.status, self.message)
    }
}

impl std::error::Error for ApiError {}

/// The code of a failed call, when the failure came from the API at all.
pub fn api_code(error: &anyhow::Error) -> Option<i64> {
    error.downcast_ref::<ApiError>().map(|e| e.code)
}

/// The HTTP status of a failed call, when the failure came from the API at all.
pub fn api_status(error: &anyhow::Error) -> Option<u16> {
    error.downcast_ref::<ApiError>().map(|e| e.status)
}

/// Every Proton response is `{Code, Error?, ...}`; 1000/1001 mean success.
fn parse_envelope<T: DeserializeOwned>(path: &str, status: StatusCode, value: Value) -> Result<T> {
    let code = value.get("Code").and_then(Value::as_i64).unwrap_or(0);
    if !(status.is_success() && (code == 1000 || code == 1001)) {
        return Err(ApiError {
            code,
            status: status.as_u16(),
            message: value.get("Error").and_then(Value::as_str).unwrap_or("no error message").to_owned(),
            path: path.to_owned(),
        }
        .into());
    }
    serde_json::from_value(value).context("unexpected response shape")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A minimal HTTP/1.1 server on a thread. Returns 401 to every request that
    /// carries the stale bearer token, rotates tokens on `auth/v4/refresh`, and
    /// counts how many refreshes it performed.
    fn fake_proton() -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let refreshes = Arc::new(AtomicUsize::new(0));
        let counter = refreshes.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let counter = counter.clone();
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let (mut bearer, mut len) = (String::new(), 0usize);
                    loop {
                        let mut h = String::new();
                        reader.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(v) = h.strip_prefix("authorization: Bearer ") {
                            bearer = v.to_owned();
                        }
                        if let Some(v) = h.strip_prefix("content-length: ") {
                            len = v.parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    reader.read_exact(&mut body).unwrap();
                    let (status, json) = if path.ends_with("auth/v4/refresh") {
                        let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                        // A second refresh would be spending a token that no longer exists.
                        if n == 1 {
                            ("200 OK", r#"{"Code":1000,"AccessToken":"fresh","RefreshToken":"fresh-r"}"#.to_owned())
                        } else {
                            ("400 Bad Request", r#"{"Code":10013,"Error":"Invalid refresh token"}"#.to_owned())
                        }
                    } else if bearer == "fresh" {
                        ("200 OK", r#"{"Code":1000,"Answer":42}"#.to_owned())
                    } else {
                        ("401 Unauthorized", r#"{"Code":401,"Error":"Invalid access token"}"#.to_owned())
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    );
                });
            }
        });
        (format!("http://{addr}/"), refreshes)
    }

    /// Eight requests all start with the stale token and all get 401. Exactly
    /// one of them may refresh; the rest must notice the rotation and retry.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_401s_refresh_once() {
        let (base, refreshes) = fake_proton();
        let api = Api::with_base(
            &base,
            Some(Session {
                username: "u".into(),
                uid: "uid".into(),
                access_token: "stale".into(),
                refresh_token: "stale-r".into(),
                key_secret: vec![],
            }),
        );
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let api = api.clone();
                tokio::spawn(async move { api.get::<Value>("core/v4/users").await })
            })
            .collect();
        for c in calls {
            let v = c.await.unwrap().expect("every request must succeed after the one refresh");
            assert_eq!(v["Answer"], 42);
        }
        assert_eq!(refreshes.load(Ordering::SeqCst), 1, "exactly one refresh for eight concurrent 401s");
        assert_eq!(api.session().unwrap().refresh_token, "fresh-r", "the rotated tokens are what is kept");
    }

    #[tokio::test]
    async fn a_connection_that_never_lands_reads_as_offline() {
        // Port 1 has nobody listening, so the request cannot even connect.
        let api = Api::with_base("http://127.0.0.1:1/", None);
        let e = api.get::<Value>("anything").await.expect_err("nothing answers there");
        assert!(offline(&e), "{e:#}");
        let reason = offline_reason(&e);
        assert!(reason.starts_with("cannot reach Proton Drive: "), "{reason}");
        assert!(reason.len() < 120, "a short line, not the whole chain: {} chars", reason.len());

        // Something Proton answered is a real failure, whatever it says.
        let answered = anyhow::Error::from(ApiError {
            code: 2501,
            status: 422,
            message: "does not exist".into(),
            path: "drive/x".into(),
        });
        assert!(!offline(&answered));
    }

    #[test]
    fn envelope() {
        let ok: Value = parse_envelope("t", StatusCode::OK, json!({"Code": 1000, "X": 1})).unwrap();
        assert_eq!(ok["X"], 1);
        let err = parse_envelope::<Value>("t", StatusCode::UNPROCESSABLE_ENTITY, json!({"Code": 8002, "Error": "Incorrect login credentials"}))
            .unwrap_err();
        assert!(err.to_string().contains("8002"), "{err}");
        assert!(parse_envelope::<Value>("t", StatusCode::OK, json!({"Code": 2000})).is_err());
    }

    #[test]
    fn fork_payload() {
        let key = [7u8; 32];
        let nonce = [3u8; 12];
        let ct = Aes256Gcm::new((&key).into())
            .encrypt((&nonce).into(), Payload { msg: br#"{"keyPassword":"secret"}"#, aad: b"fork" })
            .unwrap();
        let blob = B64.encode([&nonce[..], &ct].concat());
        assert_eq!(decrypt_fork_key_password(&key, &blob).unwrap().as_str(), "secret");
        assert!(decrypt_fork_key_password(&[0u8; 32], &blob).is_err());
        let url = sign_in_url("ABCD1234", &key);
        assert!(url.starts_with("https://account.proton.me/desktop/login?app=drive&pv=3#payload=0%3AABCD1234%3A"), "{url}");
        assert!(url.ends_with("%3Aexternal-drive"));
    }
}
