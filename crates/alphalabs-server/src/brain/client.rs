use std::{
    collections::HashMap,
    path::PathBuf,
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
    cookies: StdRwLock<HashMap<String, String>>,
}

impl PersistentCookieJar {
    pub fn load(path: PathBuf) -> Self {
        let initial = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<HashMap<String, String>>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            cookies: StdRwLock::new(initial),
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.cookies.write() {
            guard.clear();
        }
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn snapshot(&self) -> Vec<(String, String)> {
        self.cookies
            .read()
            .map(|g| g.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    fn save(&self) {
        if let Ok(guard) = self.cookies.read()
            && let Ok(json) = serde_json::to_string(&*guard)
        {
            if let Some(parent) = self.path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&self.path, json);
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
        if changed {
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
}

impl BrainClient {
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
        }
    }

    pub fn build_default_http() -> Result<Client, AppError> {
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

        Client::builder()
            .cookie_store(true)
            .default_headers(headers)
            .pool_max_idle_per_host(16)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(AppError::Http)
    }

    pub fn build_persistent_http(
        cookie_path: PathBuf,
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
        let jar = Arc::new(PersistentCookieJar::load(cookie_path));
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

    pub fn raw_http(&self) -> &Client {
        &self.http
    }

    pub fn cookie_snapshot(&self) -> Vec<(String, String)> {
        self.jar
            .as_ref()
            .map(|j| j.snapshot())
            .unwrap_or_default()
    }

    pub async fn set_credentials(&self, email: String, password: String) {
        *self.credentials.write().await = Some((email, password));
    }

    pub async fn set_biometrics_required(&self, required: bool) {
        *self.biometrics_required.write().await = required;
    }

    pub async fn clear_credentials(&self) {
        *self.credentials.write().await = None;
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

    pub async fn options_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, AppError> {
        let resp = self.request_with_retry(Method::OPTIONS, path, None).await?;
        resp.json::<T>().await.map_err(AppError::Http)
    }

    /// Submit a simulation. The caller reads the id from `Location`.
    pub async fn submit_simulation(
        &self,
        payload: &Value,
    ) -> Result<BrainHttpResponse, AppError> {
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
        self.raw_request(
            Method::DELETE,
            &format!("/simulations/{platform_id}"),
            None,
        )
        .await
    }

    /// One attempt, no retry loop: the engine owns backoff so it can honour
    /// `Retry-After` and surface quota pauses instead of hiding them.
    /// A single silent re-auth is still attempted on 401.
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
            if status == StatusCode::UNAUTHORIZED && attempt == 0 && self.try_refresh_session().await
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
                serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text))
            };
            return Ok(BrainHttpResponse {
                status: status.as_u16(),
                location,
                retry_after_secs,
                body,
            });
        }
        Err(AppError::Upstream(format!("{method} {path} exhausted retries")))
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
        if let Some(rem) = self.cooldown_remaining_secs().await {
            return Err(AppError::RateLimited {
                retry_after_secs: rem,
            });
        }
        let url = Self::resolve_brain_url(path);
        let mut refreshed = false;

        for attempt in 0..=MAX_RETRIES {
            let _permit = self.request_sem.acquire().await.map_err(|_| {
                AppError::Upstream("BRAIN client semaphore closed".into())
            })?;
            let mut req = self.http.request(method.clone(), &url);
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
}
