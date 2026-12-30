use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock as StdRwLock},
    time::Duration,
};

use reqwest::{
    Client, Method, Response, StatusCode, Url,
    cookie::CookieStore,
    header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Mutex, RwLock, Semaphore};

use crate::{
    brain::models::{BrainAuthBody, BrainUser, LoginOutcome, QuotaSnapshot},
    error::AppError,
    secrets::{SecretStore, resolve_stored, write_private_file},
};

const BRAIN_API_BASE: &str = "https://api.worldquantbrain.com";
const MAX_RETRIES: u32 = 3;

/// Raw BRAIN response for callers (the simulation engine) that need the
/// status code, `Location` and `Retry-After` headers, not just the body.
/// BRAIN answers `POST /simulations` with the simulation id only in
/// `Location`, and polls carry their next-poll delay in `Retry-After`.
#[derive(Debug, Clone)]
pub struct BrainHttpResponse {
    pub status: u16,
    pub location: Option<String>,
    pub retry_after_secs: Option<u64>,
    pub body: Value,
}

#[derive(Debug)]
pub struct PersistentCookieJar {
    path: PathBuf,
    secrets: Option<Arc<SecretStore>>,
    cookies: StdRwLock<HashMap<String, String>>,
    persist_on_disk: std::sync::atomic::AtomicBool,
}

/// Parse the on-disk cookie file. Current format is
/// `{"encrypted": "enc:v1:..."}` wrapping the JSON cookie map; the legacy
/// format was the plaintext map itself. Returns the cookies plus whether
/// the file held legacy plaintext (and so must be rewritten encrypted).
fn parse_cookie_file(raw: &str, secrets: Option<&SecretStore>) -> (HashMap<String, String>, bool) {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return (HashMap::new(), false);
    };
    if let Some(enc) = value.get("encrypted").and_then(|v| v.as_str()) {
        let (plain, _) = resolve_stored(secrets, enc);
        let map = plain
            .and_then(|p| serde_json::from_str::<HashMap<String, String>>(&p).ok())
            .unwrap_or_default();
        return (map, false);
    }
    match serde_json::from_value::<HashMap<String, String>>(value) {
        Ok(map) => {
            let plaintext = !map.is_empty();
            (map, plaintext)
        }
        Err(_) => (HashMap::new(), false),
    }
}

fn write_cookie_file(
    path: &Path,
    secrets: Option<&SecretStore>,
    cookies: &HashMap<String, String>,
) {
    // Never write cookies in plaintext: without a usable key they stay
    // in memory only and the user signs in again next launch.
    let Some(store) = secrets else { return };
    let Ok(json) = serde_json::to_string(cookies) else {
        return;
    };
    let Some(enc) = store.encrypt(&json) else {
        return;
    };
    let body = serde_json::json!({ "encrypted": enc }).to_string();
    if let Err(e) = write_private_file(path, &body) {
        tracing::warn!(error = %e, "failed to persist BRAIN session cookies");
    }
}

/// Read the persisted BRAIN cookies for the desktop shell, which opens
/// BRAIN in its own window. This is an in-process call from the desktop
/// binary that embeds this server; cookies are never served over HTTP.
pub fn load_persisted_cookies(data_dir: &std::path::Path) -> Vec<(String, String)> {
    let secrets = SecretStore::load_existing(data_dir);
    let path = data_dir.join("cookies.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let (map, was_plaintext) = parse_cookie_file(&raw, secrets.as_deref());
    if was_plaintext {
        // Migrate (or, with no usable key, scrub) the legacy plaintext file.
        if secrets.is_some() {
            write_cookie_file(&path, secrets.as_deref(), &map);
        } else {
            let _ = std::fs::remove_file(&path);
            return Vec::new();
        }
    }
    map.into_iter().collect()
}

impl PersistentCookieJar {
    pub fn load(path: PathBuf, secrets: Option<Arc<SecretStore>>) -> Self {
        let (initial, was_plaintext) = match std::fs::read_to_string(&path) {
            Ok(raw) => parse_cookie_file(&raw, secrets.as_deref()),
            Err(_) => (HashMap::new(), false),
        };
        let jar = Self {
            path,
            secrets,
            cookies: StdRwLock::new(initial),
            persist_on_disk: std::sync::atomic::AtomicBool::new(true),
        };
        if was_plaintext {
            if jar.secrets.is_some() {
                jar.save();
            } else {
                // No usable key: do not leave plaintext cookies on disk.
                let _ = std::fs::remove_file(&jar.path);
                if let Ok(mut guard) = jar.cookies.write() {
                    guard.clear();
                }
            }
        }
        jar
    }

    pub fn set_persist(&self, persist: bool) {
        self.persist_on_disk
            .store(persist, std::sync::atomic::Ordering::Relaxed);
        if persist {
            self.save();
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.cookies.write() {
            guard.clear();
        }
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn has_cookies(&self) -> bool {
        self.cookies.read().map(|g| !g.is_empty()).unwrap_or(false)
    }

    fn save(&self) {
        if let Ok(guard) = self.cookies.read() {
            write_cookie_file(&self.path, self.secrets.as_deref(), &guard);
        }
    }
}

impl CookieStore for PersistentCookieJar {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        let host = url.host_str().unwrap_or("");
        if !host.ends_with("worldquantbrain.com") {
            return;
        }
        let mut changed = false;
        if let Ok(mut guard) = self.cookies.write() {
            for hdr in cookie_headers {
                if let Ok(s) = hdr.to_str()
                    && let Some(nv) = s.split(';').next()
                    && let Some((name, val)) = nv.split_once('=')
                {
                    let k = name.trim().to_string();
                    let v = val.trim().to_string();
                    if !k.is_empty() {
                        if v.is_empty() {
                            guard.remove(&k);
                        } else {
                            guard.insert(k, v);
                        }
                        changed = true;
                    }
                }
            }
        }
        if changed
            && self
                .persist_on_disk
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            self.save();
        }
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let host = url.host_str().unwrap_or("");
        if !host.ends_with("worldquantbrain.com") {
            return None;
        }
        let guard = self.cookies.read().ok()?;
        if guard.is_empty() {
            return None;
        }
        let joined = guard
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        HeaderValue::from_str(&joined).ok()
    }
}

#[derive(Clone)]
pub struct BrainClient {
    http: Client,
    jar: Option<Arc<PersistentCookieJar>>,
    credentials: Arc<RwLock<Option<(String, String)>>>,
    reauth_lock: Arc<Mutex<()>>,
    quota: Arc<RwLock<QuotaSnapshot>>,
    request_sem: Arc<Semaphore>,
    cooldown_until: Arc<RwLock<Option<tokio::time::Instant>>>,
    biometrics_required: Arc<RwLock<bool>>,
    session_expires_at: Arc<RwLock<Option<i64>>>,
}

impl BrainClient {
    /// Jar-less client for tests; production uses `with_jar`.
    #[cfg(test)]
    pub fn new(http: Client) -> Self {
        Self {
            http,
            jar: None,
            credentials: Arc::new(RwLock::new(None)),
            reauth_lock: Arc::new(Mutex::new(())),
            quota: Arc::new(RwLock::new(QuotaSnapshot::empty())),
            request_sem: Arc::new(Semaphore::new(2)),
            cooldown_until: Arc::new(RwLock::new(None)),
            biometrics_required: Arc::new(RwLock::new(false)),
            session_expires_at: Arc::new(RwLock::new(None)),
        }
    }

    pub fn with_jar(http: Client, jar: Arc<PersistentCookieJar>) -> Self {
        Self {
            http,
            jar: Some(jar),
            credentials: Arc::new(RwLock::new(None)),
            reauth_lock: Arc::new(Mutex::new(())),
            quota: Arc::new(RwLock::new(QuotaSnapshot::empty())),
            request_sem: Arc::new(Semaphore::new(2)),
            cooldown_until: Arc::new(RwLock::new(None)),
            biometrics_required: Arc::new(RwLock::new(false)),
            session_expires_at: Arc::new(RwLock::new(None)),
        }
    }

    pub fn build_persistent_http(
        cookie_path: PathBuf,
        secrets: Option<Arc<SecretStore>>,
    ) -> Result<(Client, Arc<PersistentCookieJar>), AppError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            ),
        );
        headers.insert(
            "origin",
            HeaderValue::from_static("https://platform.worldquantbrain.com"),
        );
        headers.insert(
            "referer",
            HeaderValue::from_static("https://platform.worldquantbrain.com/"),
        );
        let jar = Arc::new(PersistentCookieJar::load(cookie_path, secrets));
        let client = Client::builder()
            .cookie_provider(jar.clone())
            .default_headers(headers)
            .pool_max_idle_per_host(16)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(AppError::Http)?;
        Ok((client, jar))
    }

    /// Whether a BRAIN session cookie is held. Status only — cookie
    /// values never leave the process over HTTP.
    pub fn has_session_cookies(&self) -> bool {
        self.jar.as_ref().is_some_and(|j| j.has_cookies())
    }

    pub async fn set_credentials(&self, email: String, password: String) {
        *self.credentials.write().await = Some((email, password));
    }

    pub async fn set_biometrics_required(&self, required: bool) {
        *self.biometrics_required.write().await = required;
    }

    pub fn set_persist_cookies(&self, persist: bool) {
        if let Some(ref jar) = self.jar {
            jar.set_persist(persist);
        }
    }

    pub async fn set_session_expiry_secs(&self, ttl_secs: i64) {
        if ttl_secs > 0 {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            *self.session_expires_at.write().await = Some(now + ttl_secs);
        }
    }

    pub async fn session_expires_in_secs(&self) -> Option<i64> {
        let exp = (*self.session_expires_at.read().await)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Some((exp - now).max(0))
    }

    pub async fn clear_credentials(&self) {
        *self.credentials.write().await = None;
        *self.session_expires_at.write().await = None;
        if let Some(ref jar) = self.jar {
            jar.clear();
        }
    }

    pub async fn quota(&self) -> QuotaSnapshot {
        self.quota.read().await.clone()
    }

    pub fn resolve_brain_url(path_or_url: &str) -> String {
        if path_or_url.starts_with("http://") || path_or_url.starts_with("https://") {
            path_or_url.to_string()
        } else if path_or_url.starts_with('/') {
            format!("{BRAIN_API_BASE}{path_or_url}")
        } else {
            format!("{BRAIN_API_BASE}/{path_or_url}")
        }
    }

    pub async fn authenticate(
        &self,
        email: &str,
        password: &str,
    ) -> Result<LoginOutcome, AppError> {
        if let Some(ref jar) = self.jar {
            jar.clear();
        }
        let url = Self::resolve_brain_url("/authentication");
        let resp = self
            .http
            .post(&url)
            .basic_auth(email, Some(password))
            .timeout(Duration::from_secs(15))
            .send()
            .await?;

        self.capture_quota_headers(resp.headers()).await;
        let status = resp.status();
        let www_auth = resp
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(Self::resolve_brain_url);

        if status.is_success() {
            self.set_credentials(email.to_string(), password.to_string())
                .await;
            let body = resp.json::<BrainAuthBody>().await.ok();
            if let Some(expiry) = body
                .as_ref()
                .and_then(|b| b.token.as_ref())
                .and_then(|t| t.expiry)
                .filter(|e| *e > 0.0)
            {
                self.set_session_expiry_secs(expiry.round() as i64).await;
            }
            let mut user_id = body.as_ref().and_then(|b| b.user.as_ref()?.id.clone());
            let permissions = body.map(|b| b.permissions).unwrap_or_default();

            let mut resolved_email = email.to_string();
            let mut full_name = String::new();
            if let Ok(profile) = self.get_json::<BrainUser>("/users/self").await {
                if profile.id.is_some() {
                    user_id = profile.id;
                }
                if let Some(em) = profile.email {
                    resolved_email = em;
                }
                let joined = format!(
                    "{} {}",
                    profile.first_name.as_deref().unwrap_or(""),
                    profile.last_name.as_deref().unwrap_or("")
                )
                .trim()
                .to_string();
                if !joined.is_empty() {
                    full_name = joined;
                }
            }
            if full_name.is_empty() {
                full_name = resolved_email
                    .split('@')
                    .next()
                    .unwrap_or("Trader")
                    .to_string();
            }

            tracing::info!(user_id = ?user_id, email = %resolved_email, "BRAIN authentication succeeded");
            return Ok(LoginOutcome::Authenticated {
                user_id,
                email: resolved_email,
                full_name,
                permissions,
            });
        }

        if status == StatusCode::UNAUTHORIZED && www_auth.contains("persona") {
            let verification_url =
                location.unwrap_or_else(|| Self::resolve_brain_url("/authentication/persona"));
            let inquiry = verification_url
                .split("inquiry=")
                .nth(1)
                .map(|s| s.split('&').next().unwrap_or(s).to_string())
                .unwrap_or_else(|| verification_url.clone());

            self.set_credentials(email.to_string(), password.to_string())
                .await;
            tracing::info!(inquiry = %inquiry, "BRAIN requires Persona verification");
            return Ok(LoginOutcome::PersonaRequired {
                verification_url,
                inquiry,
            });
        }

        let err_body = resp.json::<Value>().await.ok();
        let raw_detail = err_body
            .as_ref()
            .and_then(|v| v.get("detail").and_then(|d| d.as_str()))
            .unwrap_or("That email and password were not accepted by WorldQuant BRAIN.");
        let detail = if raw_detail.contains("BIOMETRICS_THROTTLED") {
            "BIOMETRICS_THROTTLED: WorldQuant BRAIN temporarily throttled biometric verification attempts on this account. Wait a few minutes before clicking Sign in again."
                .to_string()
        } else {
            raw_detail.to_string()
        };
        tracing::warn!(%status, detail = %detail, "BRAIN authentication rejected");

        Ok(LoginOutcome::Rejected { detail })
    }

    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, AppError> {
        let resp = self.request_with_retry(Method::GET, path, None).await?;
        resp.json::<T>().await.map_err(AppError::Http)
    }

    pub async fn versioned_json(
        &self,
        method: Method,
        path: &str,
        accept: &'static str,
        timeout: Duration,
    ) -> Result<Value, AppError> {
        let response = self
            .request_json_response(method, path, None, Some((accept, timeout)))
            .await?;
        response.json().await.map_err(AppError::Http)
    }

    /// One JSON request with the shared retry/cooldown policy
    /// (PATCH alpha properties, tag writes).
    pub async fn request_json(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, AppError> {
        let resp = self.request_with_retry(method, path, body).await?;
        let text = resp.text().await.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "raw": text })))
    }

    /// BRAIN's async endpoints (check, correlations, recordsets,
    /// before/after) answer with `Retry-After` and an empty body until
    /// the computation is ready; poll patiently, bounded.
    pub async fn poll_json(&self, path: &str) -> Result<Value, AppError> {
        for attempt in 0..15 {
            let resp = self.raw_request(Method::GET, path, None).await?;
            let empty = resp.body.is_null() || resp.body.as_object().is_some_and(|o| o.is_empty());
            if resp.status == 429 {
                let wait = resp.retry_after_secs.unwrap_or(5).min(30);
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }
            if !(200..300).contains(&resp.status) {
                return Err(AppError::Upstream(format!(
                    "GET {path} returned {}",
                    resp.status
                )));
            }
            if !empty {
                return Ok(resp.body);
            }
            let wait = resp.retry_after_secs.unwrap_or(2).clamp(1, 10);
            if attempt == 14 {
                return Ok(serde_json::json!({}));
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        Ok(serde_json::json!({}))
    }

    /// Submit a simulation. The caller reads the id from `Location`.
    pub async fn submit_simulation(&self, payload: &Value) -> Result<BrainHttpResponse, AppError> {
        self.raw_request(Method::POST, "/simulations", Some(payload))
            .await
    }

    /// Poll one simulation's status on BRAIN.
    pub async fn simulation_status(
        &self,
        platform_id: &str,
    ) -> Result<BrainHttpResponse, AppError> {
        self.raw_request(Method::GET, &format!("/simulations/{platform_id}"), None)
            .await
    }

    /// Ask BRAIN to cancel a simulation.
    pub async fn cancel_simulation(
        &self,
        platform_id: &str,
    ) -> Result<BrainHttpResponse, AppError> {
        self.raw_request(Method::DELETE, &format!("/simulations/{platform_id}"), None)
            .await
    }

    /// One attempt, no retry loop: the engine owns backoff so it can honour
    /// `Retry-After` and surface quota pauses instead of hiding them.
    /// A single silent re-auth is still attempted on 401.
    pub(crate) async fn submit_alpha(&self, alpha_id: &str) -> Result<BrainHttpResponse, AppError> {
        self.raw_request(Method::POST, &format!("/alphas/{alpha_id}/submit"), None)
            .await
    }

    async fn raw_request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<BrainHttpResponse, AppError> {
        let url = Self::resolve_brain_url(path);
        for attempt in 0..=1 {
            let _permit = self
                .request_sem
                .acquire()
                .await
                .map_err(|_| AppError::Upstream("BRAIN client semaphore closed".into()))?;
            let mut req = self.http.request(method.clone(), &url);
            if let Some(json_body) = body {
                req = req.json(json_body);
            }
            let resp = req.send().await?;
            drop(_permit);
            self.capture_quota_headers(resp.headers()).await;
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED
                && attempt == 0
                && self.try_refresh_session().await
            {
                continue;
            }
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let retry_after_secs = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<f64>().ok())
                .map(|v| v.ceil().max(0.0) as u64);
            let text = resp.text().await.unwrap_or_default();
            let body = if text.trim().is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            };
            return Ok(BrainHttpResponse {
                status: status.as_u16(),
                location,
                retry_after_secs,
                body,
            });
        }
        Err(AppError::Upstream(format!(
            "{method} {path} exhausted retries"
        )))
    }

    pub async fn cooldown_remaining_secs(&self) -> Option<u64> {
        let guard = self.cooldown_until.read().await;
        guard.and_then(|until| {
            let now = tokio::time::Instant::now();
            (until > now).then(|| (until - now).as_secs().max(1))
        })
    }

    pub async fn request_with_retry(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Response, AppError> {
        self.request_json_response(method, path, body, None).await
    }

    async fn request_json_response(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        version: Option<(&'static str, Duration)>,
    ) -> Result<Response, AppError> {
        if let Some(rem) = self.cooldown_remaining_secs().await {
            return Err(AppError::RateLimited {
                retry_after_secs: rem,
            });
        }
        let url = Self::resolve_brain_url(path);
        let mut refreshed = false;

        for attempt in 0..=MAX_RETRIES {
            let _permit = self
                .request_sem
                .acquire()
                .await
                .map_err(|_| AppError::Upstream("BRAIN client semaphore closed".into()))?;
            let mut req = self.http.request(method.clone(), &url);
            if let Some((accept, timeout)) = version {
                req = req.header(ACCEPT, accept).timeout(timeout);
            }
            if let Some(json_body) = body {
                req = req.json(json_body);
            }

            let resp = req.send().await?;
            drop(_permit);
            self.capture_quota_headers(resp.headers()).await;
            let status = resp.status();

            if status.is_success() {
                return Ok(resp);
            }

            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                if self.try_refresh_session().await {
                    tracing::debug!(path, "refreshed expired BRAIN session; retrying request");
                    continue;
                }
                return Err(AppError::Unauthorized("BRAIN session expired".into()));
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or_else(|| backoff_secs(attempt));

                // Long BRAIN cooldowns should trip a shared short circuit so interactive pages
                // immediately serve SQLite cache instead of hanging or hammering BRAIN.
                if retry_after > 15 {
                    let cap = retry_after.min(300);
                    *self.cooldown_until.write().await =
                        Some(tokio::time::Instant::now() + Duration::from_secs(cap));
                    tracing::warn!(
                        path,
                        retry_after,
                        "BRAIN long rate-limit; caching cooldown and falling back"
                    );
                    return Err(AppError::RateLimited {
                        retry_after_secs: retry_after,
                    });
                }

                if attempt < MAX_RETRIES {
                    tracing::warn!(
                        path,
                        attempt,
                        retry_after,
                        "BRAIN rate limited; backing off"
                    );
                    tokio::time::sleep(Duration::from_secs(retry_after.min(10))).await;
                    continue;
                }
                return Err(AppError::RateLimited {
                    retry_after_secs: retry_after,
                });
            }

            if status.is_server_error() && attempt < MAX_RETRIES {
                let wait = backoff_secs(attempt);
                tracing::warn!(path, attempt, %status, wait, "BRAIN 5xx; backing off");
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }

            let err_text = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream(format!(
                "{method} {path} returned {status}: {}",
                err_text.chars().take(180).collect::<String>()
            )));
        }

        Err(AppError::Upstream(format!(
            "{method} {path} exhausted retries"
        )))
    }

    async fn try_refresh_session(&self) -> bool {
        if *self.biometrics_required.read().await {
            return false;
        }
        let _guard = self.reauth_lock.lock().await;
        let creds = self.credentials.read().await.clone();
        let Some((email, password)) = creds else {
            return false;
        };
        let url = Self::resolve_brain_url("/authentication");
        match self
            .http
            .post(&url)
            .basic_auth(&email, Some(&password))
            .timeout(Duration::from_secs(10))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    async fn capture_quota_headers(&self, headers: &HeaderMap) {
        let limit = headers
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok());
        let remaining = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok());
        let reset_secs = headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok());

        if limit.is_some() || remaining.is_some() || reset_secs.is_some() {
            let mut q = self.quota.write().await;
            if limit.is_some() {
                q.limit = limit;
            }
            if remaining.is_some() {
                q.remaining = remaining;
            }
            if reset_secs.is_some() {
                q.reset_secs = reset_secs;
            }
            q.captured_at = Some(std::time::Instant::now());
        }
    }
}

const fn backoff_secs(attempt: u32) -> u64 {
    match attempt {
        0 => 1,
        1 => 2,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_and_absolute_brain_urls() {
        assert_eq!(
            BrainClient::resolve_brain_url("/authentication/persona?inquiry=inq_123"),
            "https://api.worldquantbrain.com/authentication/persona?inquiry=inq_123"
        );
        assert_eq!(
            BrainClient::resolve_brain_url("users/self"),
            "https://api.worldquantbrain.com/users/self"
        );
        assert_eq!(
            BrainClient::resolve_brain_url("https://api.worldquantbrain.com/operators"),
            "https://api.worldquantbrain.com/operators"
        );
    }

    #[test]
    fn exponential_backoff_is_bounded() {
        assert_eq!(backoff_secs(0), 1);
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(2), 4);
        assert_eq!(backoff_secs(5), 4);
    }

    #[test]
    fn plaintext_cookie_file_migrates_to_encrypted() {
        let dir = std::env::temp_dir().join(format!(
            "alphalabs_cookies_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cookies.json");
        std::fs::write(&path, r#"{"session":"dummy-cookie-value"}"#).unwrap();
        let store = SecretStore::load_or_create(&dir).unwrap();

        let jar = PersistentCookieJar::load(path.clone(), Some(store.clone()));
        assert!(jar.has_cookies());
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("dummy-cookie-value"));
        assert!(on_disk.contains("enc:v1:"));

        // Reloading decrypts; a wrong key yields an empty jar, not a crash.
        let jar = PersistentCookieJar::load(path.clone(), Some(store));
        assert!(jar.has_cookies());
        let other = SecretStore::load_or_create(&dir.join("other")).unwrap();
        let jar = PersistentCookieJar::load(path, Some(other));
        assert!(!jar.has_cookies());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
