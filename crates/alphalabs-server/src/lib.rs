#![recursion_limit = "256"]

mod brain;
mod cache;
mod secrets;
mod engine;
mod config;
mod db;
mod error;
mod sync;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use alphalabs_core::{
    AlphaRecord, GoalMode, ResearchGoal, classify_alpha, validate_fastexpr,
};
use anyhow::Context;
use axum::{
    Json, Router,
    body::Body,
    extract::{
        Path, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, patch, post, put},
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    brain::BrainClient,
    config::AppConfig,
    db::Database,
    secrets::{SecretStore, resolve_stored, write_private_file},
    sync::SyncEngine,
};

/// BRAIN session cookies for the desktop shell's own BRAIN window.
/// In-process only: cookie values are never served over the local HTTP API.
pub fn brain_cookies_for_desktop() -> Vec<(String, String)> {
    brain::load_persisted_cookies(&config::default_data_dir())
}

#[derive(RustEmbed)]
#[folder = "../../web"]
struct EmbeddedWeb;

struct AppState {
    data_dir: PathBuf,
    secrets: Option<Arc<SecretStore>>,
    db: Database,
    brain: BrainClient,
    sync: SyncEngine,
    engine: Arc<engine::Engine>,
    goal: RwLock<ResearchGoal>,
    saved_goal: RwLock<Option<SavedResearchGoal>>,
    http: reqwest::Client,
    signed_in: RwLock<bool>,
    email: RwLock<String>,
    password: RwLock<Option<String>>,
    user_id: RwLock<Option<String>>,
    full_name: RwLock<String>,
    permissions: RwLock<Vec<String>>,
    verification_url: RwLock<Option<String>>,
    llm_keys: RwLock<Vec<StoredLlmKey>>,
    llm_models: RwLock<Vec<Value>>,
    brain_alphas: RwLock<Vec<Value>>,
    brain_datasets: RwLock<Vec<Value>>,
    brain_fields: RwLock<Vec<Value>>,
    brain_operators: RwLock<Vec<Value>>,
    brain_markets: RwLock<Vec<Value>>,
    brain_fields_total: RwLock<usize>,
    sync_progress: RwLock<Option<Value>>,
    sims_used_today: RwLock<i64>,
    sims_limit: RwLock<i64>,
    chat_history: RwLock<Vec<Value>>,
    lab_tasks: RwLock<Vec<Value>>,
    next_task_id: AtomicU64,
    templates: RwLock<Vec<Value>>,
    next_template_id: AtomicU64,
}

fn json_store_path(filename: &str) -> PathBuf {
    config::default_data_dir().join(filename)
}

fn load_json_vec(filename: &str) -> Vec<Value> {
    let raw = match std::fs::read_to_string(json_store_path(filename)) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_json_vec(filename: &str, items: &[Value]) {
    let path = json_store_path(filename);
    let Ok(json_str) = serde_json::to_string_pretty(items) else {
        return;
    };
    tokio::spawn(async move {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        if let Err(e) = tokio::fs::write(&path, json_str).await {
            tracing::warn!(error = %e, file = %path.display(), "failed to persist json store");
        }
    });
}

fn chat_history_file_path() -> PathBuf {
    json_store_path("chat_history.json")
}

fn load_chat_history() -> Vec<Value> {
    let raw = match std::fs::read_to_string(chat_history_file_path()) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_chat_history(history: &[Value]) {
    let path = chat_history_file_path();
    let Ok(json_str) = serde_json::to_string_pretty(history) else {
        return;
    };
    tokio::spawn(async move {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        if let Err(e) = tokio::fs::write(&path, json_str).await {
            tracing::warn!(error = %e, path = %path.display(), "failed to save chat history");
        }
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedResearchGoal {
    mode: String,
    scope: String,
    target_alphas: u32,
    target_sharpe: f64,
    #[serde(default)]
    target_pyramids: Option<u32>,
    #[serde(default)]
    note: String,
    #[serde(default = "default_true")]
    saved: bool,
    #[serde(default)]
    updated_at: String,
}

fn default_true() -> bool {
    true
}

fn saved_goal_file_path() -> PathBuf {
    json_store_path("research_goal.json")
}

fn load_saved_goal() -> Option<SavedResearchGoal> {
    let raw = std::fs::read_to_string(saved_goal_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_research_goal(goal: &SavedResearchGoal) {
    let path = saved_goal_file_path();
    let Ok(json_str) = serde_json::to_string_pretty(goal) else {
        return;
    };
    tokio::spawn(async move {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        if let Err(e) = tokio::fs::write(&path, json_str).await {
            tracing::warn!(error = %e, path = %path.display(), "failed to save research goal");
        }
    });
}

fn quarter_bounds(year: i64, q: u32) -> (String, String, String) {
    let (sm, em, ed) = match q {
        1 => (1, 3, 31),
        2 => (4, 6, 30),
        3 => (7, 9, 30),
        _ => (10, 12, 31),
    };
    (
        format!("{year}-Q{q}"),
        format!("{year:04}-{sm:02}-01"),
        format!("{year:04}-{em:02}-{ed:02}"),
    )
}

fn parse_quarter_bounds(name: &str) -> Option<(String, String, String)> {
    let (yr_s, q_s) = name.trim().split_once("-Q")?;
    let yr: i64 = yr_s.parse().ok()?;
    let q: u32 = q_s.parse().ok()?;
    if !(1..=4).contains(&q) {
        return None;
    }
    Some(quarter_bounds(yr, q))
}

fn recent_quarters(count: usize) -> Vec<(String, String, String)> {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let (mut yr, mo, _) = civil_from_days(unix_secs.div_euclid(86400));
    let mut q = ((mo - 1) / 3) + 1;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(quarter_bounds(yr, q));
        if q == 1 {
            yr -= 1;
            q = 4;
        } else {
            q -= 1;
        }
    }
    out
}

fn normalize_pyramid_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn extract_alpha_pyramids(alpha: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = alpha["checks"].as_array() {
        for c in arr {
            if c["name"].as_str() == Some("MATCHES_PYRAMID")
                && let Some(pyrs) = c["pyramids"].as_array()
            {
                for p in pyrs {
                    if let Some(name) = p["name"].as_str()
                        && !out.iter().any(|x| x == name)
                    {
                        out.push(name.to_string());
                    }
                }
            }
        }
    }
    if out.is_empty()
        && let Some(arr) = alpha["pyramids"].as_array()
    {
        for p in arr {
            if let Some(name) = p["name"].as_str().or_else(|| p.as_str())
                && !out.iter().any(|x| x == name)
            {
                out.push(name.to_string());
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredLlmKey {
    id: usize,
    provider: String,
    label: Option<String>,
    hint: String,
    key: String,
    enabled: bool,
    daily_limit: Option<i64>,
    used_today: i64,
    #[serde(default)]
    created_at: String,
    /// Custom/local provider connection details (provider == "custom").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
}

fn masked_hint(raw: &str) -> String {
    let tail: String = raw
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if raw.chars().count() > 4 {
        format!("••••{tail}")
    } else {
        "••••".into()
    }
}

fn llm_keys_file_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("llm_keys.json")
}

fn load_llm_keys(
    data_dir: &std::path::Path,
    secrets: Option<&SecretStore>,
) -> Vec<StoredLlmKey> {
    let raw = match std::fs::read_to_string(llm_keys_file_path(data_dir)) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    let stored: Vec<StoredLlmKey> = serde_json::from_str(&raw).unwrap_or_default();
    let mut migrated = false;
    let mut keys = Vec::new();
    for mut k in stored {
        let (resolved, was_plaintext) = resolve_stored(secrets, &k.key);
        match resolved {
            Some(key) if !(was_plaintext && secrets.is_none() && !key.is_empty()) => {
                if was_plaintext {
                    migrated = true;
                }
                // Recompute the hint so legacy hints (which showed the
                // first characters too) are replaced with a masked one.
                let hint = masked_hint(&key);
                if hint != k.hint {
                    k.hint = hint;
                    migrated = true;
                }
                k.key = key;
                keys.push(k);
            }
            _ => {
                // Encrypted under a lost/wrong key (or legacy plaintext
                // with no usable key store): drop the entry rather
                // than crash; the user can add the key again.
                migrated = true;
                tracing::warn!(
                    provider = %k.provider,
                    "dropping an LLM key that could not be decrypted"
                );
            }
        }
    }
    if migrated {
        save_llm_keys(data_dir, secrets, &keys);
    }
    keys
}

fn save_llm_keys(
    data_dir: &std::path::Path,
    secrets: Option<&SecretStore>,
    keys: &[StoredLlmKey],
) {
    // Encrypt each key for disk; without a usable secret store, write the
    // entries with blank keys rather than ever writing plaintext.
    let on_disk: Vec<StoredLlmKey> = keys
        .iter()
        .map(|k| {
            let mut k = k.clone();
            k.key = if k.key.is_empty() {
                String::new()
            } else {
                secrets
                    .and_then(|s| s.encrypt(&k.key))
                    .unwrap_or_default()
            };
            k
        })
        .collect();
    let path = llm_keys_file_path(data_dir);
    let Ok(json_str) = serde_json::to_string_pretty(&on_disk) else {
        return;
    };
    if let Err(e) = write_private_file(&path, &json_str) {
        tracing::warn!(error = %e, path = %path.display(), "failed to save llm keys");
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavedSession {
    email: String,
    password: Option<String>,
    user_id: Option<String>,
    full_name: String,
    permissions: Vec<String>,
}

fn session_file_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("session.json")
}

fn load_saved_session(
    data_dir: &std::path::Path,
    secrets: Option<&SecretStore>,
) -> Option<SavedSession> {
    let raw = std::fs::read_to_string(session_file_path(data_dir)).ok()?;
    let mut session: SavedSession = serde_json::from_str(&raw).ok()?;
    if let Some(stored) = session.password.clone() {
        let (resolved, was_plaintext) = resolve_stored(secrets, &stored);
        match resolved {
            Some(pw) => {
                // Legacy plaintext with no usable key store: scrub it and
                // ask the user to sign in again instead of using it.
                session.password = if was_plaintext && secrets.is_none() {
                    None
                } else {
                    Some(pw)
                };
                if was_plaintext {
                    // Transparent migration: rewrite encrypted at once.
                    write_saved_session(data_dir, secrets, &session);
                }
            }
            None => {
                // Wrong/missing key: keep the email for the sign-in form,
                // drop the password, and scrub the undecryptable value.
                session.password = None;
                write_saved_session(data_dir, secrets, &session);
            }
        }
    }
    Some(session)
}

fn write_saved_session(
    data_dir: &std::path::Path,
    secrets: Option<&SecretStore>,
    session: &SavedSession,
) {
    let mut on_disk = session.clone();
    on_disk.password = match &session.password {
        Some(pw) if !pw.is_empty() => secrets.and_then(|s| s.encrypt(pw)),
        _ => None,
    };
    let path = session_file_path(data_dir);
    let Ok(json_str) = serde_json::to_string_pretty(&on_disk) else {
        return;
    };
    if let Err(e) = write_private_file(&path, &json_str) {
        tracing::warn!(error = %e, path = %path.display(), "failed to save session");
    }
}

#[derive(Deserialize)]
struct LoginRequest {
    email: Option<String>,
    password: Option<String>,
}

#[derive(Deserialize)]
struct VerifyRequest {
    inquiry: Option<String>,
}

#[derive(Deserialize)]
struct ValidateRequest {
    expression: String,
}

#[derive(Serialize)]
struct ValidateResponse {
    valid: bool,
    length: Option<usize>,
    error: Option<String>,
}

pub async fn run_cli() -> anyhow::Result<()> {
    run_server(false).await.map(|_| ())
}

pub async fn start_embedded_server() -> anyhow::Result<std::net::SocketAddr> {
    let (addr, listener, app) = prepare_server(true).await?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!(error = %e, "embedded server stopped");
        }
    });
    Ok(addr)
}

async fn run_server(fallback_random_port: bool) -> anyhow::Result<std::net::SocketAddr> {
    let no_browser = std::env::args().any(|a| a == "--no-browser")
        || matches!(
            std::env::var("ALPHALAB_NO_BROWSER").as_deref(),
            Ok("1" | "true" | "yes")
        );
    let config = AppConfig::from_env();
    let probe_addr = config.bind_addr.clone();
    let (addr, listener, app) = match prepare_server(fallback_random_port).await {
        Ok(v) => v,
        Err(e) => {
            if !fallback_random_port
                && !no_browser
                && e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AddrInUse)
            {
                open_url_in_default_browser(&format!("http://{probe_addr}"));
                return probe_addr.parse().context("parse bind_addr");
            }
            return Err(e);
        }
    };
    tracing::info!(addr = %addr, "AlphaLAB server listening");
    if !no_browser {
        let url = format!("http://{addr}");
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            open_url_in_default_browser(&url);
        });
    }
    axum::serve(listener, app).await.context("serve axum")?;
    Ok(addr)
}

async fn prepare_server(
    fallback_random_port: bool,
) -> anyhow::Result<(std::net::SocketAddr, tokio::net::TcpListener, Router)> {
    let _ = tracing_subscriber::registry()
        .with(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "alphalabs_server=info,tower_http=info".into()),
        )
        .with(fmt::layer())
        .try_init();

    let config = AppConfig::from_env();
    let secrets = SecretStore::load_or_create(&config.data_dir);
    if secrets.is_none() {
        tracing::warn!(
            "secret store unavailable; saved password, cookies and LLM keys will not be persisted"
        );
    }
    let db = Database::connect(&config.db_path).await?;
    tracing::info!(db = %config.db_path.display(), "SQLite database initialized (WAL mode)");
    let (http, jar) =
        BrainClient::build_persistent_http(config.data_dir.join("cookies.json"), secrets.clone())?;
    let brain = BrainClient::with_jar(http.clone(), jar);
    let sync = SyncEngine::new(brain.clone(), db.clone());
    let cached_alphas = sync.load_cached_alphas().await;
    let cached_datasets = sync.load_cached_datasets().await;
    let cached_fields = sync.load_cached_fields().await;
    let cached_operators = sync.load_cached_operators().await;
    let cached_markets = sync
        .cache_get_json("catalog_markets")
        .await
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let cached_fields_total = sync
        .cache_get_json("catalog_fields_total")
        .await
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(cached_fields.len());
    if !cached_alphas.is_empty() || !cached_fields.is_empty() {
        tracing::info!(
            alphas = cached_alphas.len(),
            datasets = cached_datasets.len(),
            fields = cached_fields.len(),
            operators = cached_operators.len(),
            "hydrated catalog & alphas from sqlite cache"
        );
    }

    let saved = load_saved_session(&config.data_dir, secrets.as_deref()).unwrap_or_default();
    let saved_keys = load_llm_keys(&config.data_dir, secrets.as_deref());
    let initial_models = if saved_keys
        .iter()
        .any(|k| k.enabled && k.provider == "gemini")
    {
        vec![json!({
            "id": "gemini-3-flash-preview",
            "provider": "gemini",
            "requestsPerMinute": 15,
            "requestsPerDay": 1500,
            "resetTimezone": "America/Los_Angeles",
            "maxPromptTokens": 40000
        })]
    } else {
        vec![]
    };

    let initial_limit = if saved.permissions.len() == 1 && saved.permissions[0] == "TUTORIAL" {
        400
    } else if !saved.permissions.is_empty() {
        5000
    } else {
        400
    };
    let initial_tasks = load_json_vec("lab_tasks.json");
    let max_task_id = initial_tasks
        .iter()
        .filter_map(|t| t["id"].as_u64())
        .max()
        .unwrap_or(0);
    let initial_templates = load_json_vec("templates.json");
    let max_template_id = initial_templates
        .iter()
        .filter_map(|t| t["id"].as_u64())
        .max()
        .unwrap_or(0);
    let state = Arc::new(AppState {
        data_dir: config.data_dir.clone(),
        secrets,
        db,
        brain,
        sync,
        goal: RwLock::new(ResearchGoal {
            mode: GoalMode::Quarter,
            scope: recent_quarters(1)
                .into_iter()
                .next()
                .map(|(n, _, _)| n)
                .unwrap_or_default(),
            target_alphas: 30,
            target_sharpe: 2.0,
            submitted: 0,
        }),
        saved_goal: RwLock::new(load_saved_goal()),
        engine: Arc::new(engine::Engine::from_env()),
        http,
        signed_in: RwLock::new(false),
        email: RwLock::new(saved.email.clone()),
        password: RwLock::new(saved.password.clone()),
        user_id: RwLock::new(saved.user_id.clone()),
        full_name: RwLock::new(saved.full_name.clone()),
        permissions: RwLock::new(saved.permissions.clone()),
        verification_url: RwLock::new(None),
        llm_keys: RwLock::new(saved_keys),
        llm_models: RwLock::new(initial_models),
        brain_alphas: RwLock::new(cached_alphas),
        brain_datasets: RwLock::new(cached_datasets),
        brain_fields: RwLock::new(cached_fields.clone()),
        brain_operators: RwLock::new(cached_operators),
        brain_markets: RwLock::new(cached_markets.clone()),
        brain_fields_total: RwLock::new(cached_fields_total),
        sync_progress: RwLock::new(None),
        sims_used_today: RwLock::new(0),
        sims_limit: RwLock::new(initial_limit),
        chat_history: RwLock::new(load_chat_history()),
        lab_tasks: RwLock::new(initial_tasks),
        next_task_id: AtomicU64::new(max_task_id + 1),
        templates: RwLock::new(initial_templates),
        next_template_id: AtomicU64::new(max_template_id + 1),
    });

    let app = build_router(state.clone());

    // Restore existing cookie session via GET /authentication (never POST /authentication on startup, to avoid burning Persona quota)
    if let Ok(auth_val) = state.brain.get_json::<Value>("/authentication").await
        && auth_val["user"]["id"].as_str().is_some()
    {
        if !saved.email.is_empty()
            && let Some(pw) = saved.password.clone().filter(|p| !p.is_empty())
        {
            state.brain.set_credentials(saved.email.clone(), pw).await;
        }
        let perms: Vec<String> = auth_val["permissions"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_else(|| saved.permissions.clone());
        let is_tutorial_only = perms.len() == 1 && perms[0] == "TUTORIAL";
        let bio_req = perms.iter().any(|p| p == "BIOMETRICS_REQUIRED");
        state.brain.set_biometrics_required(bio_req).await;
        *state.sims_limit.write().await = if is_tutorial_only { 400 } else { 5000 };
        *state.signed_in.write().await = true;
        *state.permissions.write().await = perms;
        let st = state.clone();
        let needs_full_catalog = cached_markets.is_empty()
            || st.brain_datasets.read().await.is_empty()
            || st.brain_alphas.read().await.is_empty();
        tokio::spawn(async move {
            if needs_full_catalog {
                fetch_brain_account_data(&st).await;
            } else {
                refresh_account_snapshot(&st).await;
            }
        });
    }

    // No task may stay "running" across a restart: resume polling the
    // simulations BRAIN already has, fail the rest as interrupted.
    state.engine.clone().reconcile_on_boot(&state).await;
    state.engine.clone().dispatch(&state).await;

    let listener = match tokio::net::TcpListener::bind(&config.bind_addr).await {
        Ok(l) => l,
        Err(e) if fallback_random_port && e.kind() == std::io::ErrorKind::AddrInUse => {
            tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .context("bind fallback localhost port")?
        }
        Err(e) => return Err(e).context(format!("bind {}", config.bind_addr)),
    };
    let addr = listener.local_addr().context("local_addr")?;
    tracing::info!(%addr, "AlphaLAB server ready");
    Ok((addr, listener, app))
}

fn open_url_in_default_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "android")]
    {
        let _ = url;
    }
}

fn eastern_date_and_reset_secs() -> (String, i64) {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    // Standard EST is UTC-5; EDT (March 2nd Sunday to Nov 1st Sunday) is UTC-4.
    let utc_days = unix_secs.div_euclid(86400);
    let (_yr, mo, dy) = civil_from_days(utc_days);
    let is_dst = (mo > 3 && mo < 11) || (mo == 3 && dy >= 10) || (mo == 11 && dy < 3);
    let offset_secs = if is_dst { -4 * 3600 } else { -5 * 3600 };
    let eastern_secs = unix_secs + offset_secs;
    let eastern_days = eastern_secs.div_euclid(86400);
    let secs_in_day = eastern_secs.rem_euclid(86400);
    let reset_secs = (86400 - secs_in_day).max(1);
    let (ey, em, ed) = civil_from_days(eastern_days);
    (format!("{ey:04}-{em:02}-{ed:02}"), reset_secs)
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let yr = y + if m <= 2 { 1 } else { 0 };
    (yr, m, d)
}

async fn compute_simulation_quota(state: &AppState) -> (i64, i64, i64, bool, i64) {
    let (_, default_reset) = eastern_date_and_reset_secs();
    let base_limit = *state.sims_limit.read().await;
    let base_used = *state.sims_used_today.read().await;
    let snap = state.brain.quota().await;
    let reset_secs = snap.reset_secs.map(|r| r as i64).unwrap_or(default_reset);
    if let Some(rem) = snap.effective_remaining() {
        let lim = snap.limit.unwrap_or(base_limit);
        let rem_i = rem as i64;
        let used_i = (lim - rem_i).max(0);
        (lim, used_i, rem_i, true, reset_secs)
    } else {
        let rem_i = (base_limit - base_used).max(0);
        (base_limit, base_used, rem_i, false, reset_secs)
    }
}

async fn api_today(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    let email = state.email.read().await.clone();
    let user_id = state.user_id.read().await.clone();
    let full_name = state.full_name.read().await.clone();
    let permissions = state.permissions.read().await.clone();
    let verification_url = state.verification_url.read().await.clone();
    let keys = state.llm_keys.read().await;
    let total_keys = keys.len();
    let enabled_keys = keys.iter().filter(|k| k.enabled).count();
    let field_count = {
        let tot = *state.brain_fields_total.read().await;
        if tot > 0 {
            tot
        } else {
            state.brain_fields.read().await.len()
        }
    };
    let primary_scope = {
        let markets = state.brain_markets.read().await;
        if let Some(m) = markets
            .iter()
            .find(|m| m["fields"].as_u64().unwrap_or(0) > 0)
        {
            format!(
                "EQUITY/{}/D{}/{}",
                m["region"].as_str().unwrap_or("USA"),
                m["delay"].as_i64().unwrap_or(1),
                m["universe"].as_str().unwrap_or("TOP3000")
            )
        } else {
            "EQUITY/USA/D1/TOP3000".to_string()
        }
    };
    let (sim_limit, sim_used, sim_remaining, exact, resets_in) =
        compute_simulation_quota(&state).await;
    let queued_tasks = state
        .lab_tasks
        .read()
        .await
        .iter()
        .filter(|t| matches!(t["status"].as_str(), Some("queued" | "waiting")))
        .count();
    let requests_remaining: i64 = keys
        .iter()
        .filter(|k| k.enabled)
        .filter_map(|k| k.daily_limit.map(|limit| (limit - k.used_today).max(0)))
        .sum();
    Json(json!({
        "step": if signed_in { "ready" } else { "sign-in" },
        "you": {
            "signedIn": signed_in,
            "email": if email.is_empty() { Value::Null } else { json!(email) },
            "userId": user_id,
            "fullName": if full_name.is_empty() { Value::Null } else { json!(full_name) },
            "permissions": permissions,
            "canRunTenAtOnce": permissions.iter().any(|p| p == "MULTI_SIMULATION"),
            "verificationUrl": verification_url
        },
        "simulations": {
            "limit": sim_limit,
            "used": sim_used,
            "remaining": sim_remaining,
            "queued": queued_tasks,
            "unspoken": sim_remaining,
            "exact": exact,
            "resetsInSeconds": resets_in,
            "resetsAt": "midnight US Eastern",
            "engine": state.engine.status_json(&state).await,
            "headline": format!("{sim_remaining} simulations remaining today on the pure-Rust engine.")
        },
        "assistant": {
            "keys": total_keys,
            "enabledKeys": enabled_keys,
            "requestsRemainingToday": requests_remaining,
            "budget": [],
            "resetsInSeconds": null,
            "headline": "Pure-Rust Axum backend active."
        },
        "catalog": {
            "scope": primary_scope,
            "synced": field_count > 0,
            "fields": field_count,
            "running": *state.sync_progress.read().await,
            "anySynced": field_count > 0
        }
    }))
}

async fn api_engine(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.engine.status_json(&state).await)
}

async fn api_active_sims(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!(state.engine.active_rows().await))
}

#[derive(Deserialize)]
struct CancelQuery {
    force: Option<bool>,
}

async fn api_simulation_cancel(
    State(state): State<Arc<AppState>>,
    Path(record_id): Path<i64>,
    Query(query): Query<CancelQuery>,
) -> (StatusCode, Json<Value>) {
    let (acknowledged, row) = state
        .engine
        .clone()
        .cancel_simulation(&state, record_id, query.force.unwrap_or(false))
        .await;
    match row {
        Some(simulation) => (
            StatusCode::OK,
            Json(json!({ "acknowledged": acknowledged, "simulation": simulation })),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Simulation not found" })),
        ),
    }
}

#[derive(Deserialize)]
struct DropQueueQuery {
    task: Option<String>,
}

async fn api_simulations_drop_queue(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DropQueueQuery>,
) -> Json<Value> {
    let dropped = state
        .engine
        .drop_queue(&state, query.task.as_deref())
        .await;
    Json(json!({ "dropped": dropped }))
}

async fn api_quarter(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (label, start, end) = recent_quarters(1)
        .into_iter()
        .next()
        .unwrap_or_else(|| quarter_bounds(2026, 4));
    let submitted = {
        let real = state.brain_alphas.read().await;
        real.iter()
            .filter(|a| {
                a["status"].as_str() == Some("ACTIVE")
                    && a["dateSubmitted"]
                        .as_str()
                        .and_then(|d| d.get(..10))
                        .is_some_and(|d| d >= start.as_str() && d <= end.as_str())
            })
            .count()
    };
    let mut pyramids_formulated = 0usize;
    let mut pyramids_started = 0usize;
    let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
    let cache_key = format!("pyramid_alphas:{uid}");
    let pyramid_val = if *state.signed_in.read().await {
        match state
            .brain
            .get_json::<Value>("/users/self/activities/pyramid-alphas")
            .await
        {
            Ok(v) if v["pyramids"].as_array().is_some_and(|a| !a.is_empty()) => {
                state.sync.cache_set_json(&cache_key, &v).await;
                Some(v)
            }
            _ => state.sync.cache_get_json(&cache_key).await,
        }
    } else {
        None
    };
    if let Some(v) = pyramid_val
        && let Some(arr) = v["pyramids"].as_array()
    {
        for p in arr {
            let cnt = p["alphaCount"].as_i64().unwrap_or(0);
            if cnt >= 1 {
                pyramids_started += 1;
            }
            if cnt >= 3 {
                pyramids_formulated += 1;
            }
        }
    }
    Json(json!({
        "label": label,
        "start": start,
        "end": end,
        "submitted": submitted,
        "pyramidsFormulated": pyramids_formulated,
        "pyramidsStarted": pyramids_started,
        "alphasPerPyramid": 3
    }))
}

async fn api_operators(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ops = state.brain_operators.read().await;
    let label = recent_quarters(1)
        .into_iter()
        .next()
        .map(|(name, _, _)| name)
        .unwrap_or_default();
    Json(json!({
        "label": label,
        "operators": *ops
    }))
}

async fn api_preferences(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "lendIdleCores": false,
        "keepAwake": true,
        "quickRegions": ["GLB"],
        "pnlDownload": true,
        "pnlCheckResults": ["PASS", "WARNING", "PENDING"],
        "defaultCores": state.engine.concurrency(),
        "updateCheckHours": 1,
        "autoUpdate": true,
        "descriptionModel": null,
        "autoTag": false,
        "autoTagName": "alphalabs"
    }))
}

async fn api_preferences_patch(Json(patch): Json<Value>) -> Json<Value> {
    Json(patch)
}

async fn api_update() -> Json<Value> {
    Json(json!({
        "current": env!("CARGO_PKG_VERSION"),
        "isRelease": false,
        "latest": null,
        "available": false,
        "canInstall": false,
        "pending": null,
        "notes": "",
        "url": "",
        "publishedAt": null,
        "problem": null,
        "checkedAt": null,
        "launcher": null,
        "launcherFile": "",
        "launcherOutdated": false,
        "releasesUrl": ""
    }))
}

fn now_iso_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (year, month, day) = civil_from_days(secs.div_euclid(86400));
    let tod = secs.rem_euclid(86400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod / 60) % 60,
        tod % 60
    )
}

async fn enqueue_lab_task(
    state: &Arc<AppState>,
    lab: &str,
    lab_name: &str,
    name: String,
    objective_label: &str,
    region: Option<&str>,
    delay: Option<i64>,
    universe: Option<&str>,
    target: u64,
    cores: u64,
    expression: Option<String>,
    template: Option<String>,
    template_name: Option<String>,
    dataset_ids: Vec<String>,
    extras: Value,
) -> Value {
    let id = state.next_task_id.fetch_add(1, Ordering::Relaxed);
    let mut task = json!({
        "id": id,
        "lab": lab,
        "labName": lab_name,
        "name": name,
        "objectiveLabel": objective_label,
        "status": "queued",
        "queued": target,
        "running": 0,
        "simulated": 0,
        "cached": 0,
        "failed": 0,
        "fullRuns": 0,
        "target": target,
        "cores": cores.clamp(1, 16),
        "region": region.unwrap_or("USA"),
        "delay": delay.unwrap_or(1),
        "universe": universe.unwrap_or("TOP3000"),
        "decay": 6,
        "truncation": 0.08,
        "neutralization": "SUBINDUSTRY",
        "expression": expression,
        "template": template,
        "templateName": template_name,
        "variables": null,
        "datasetIds": dataset_ids,
        "simulationId": null,
        "platformSimulationId": null,
        "alphaId": null,
        "result": null,
        "error": null,
        "progress": null,
        "failures": [],
        "best": null,
        "message": "Queued",
        "stopping": false,
        "createdAt": now_iso_utc(),
        "startedAt": null,
        "finishedAt": null,
        "seeds": 0,
        "population": null,
        "mutationRate": null,
        "truncationAgent": false,
        "visualization": false,
    });
    if let (Some(task_obj), Some(extras_obj)) = (task.as_object_mut(), extras.as_object()) {
        for (key, value) in extras_obj {
            task_obj.insert(key.clone(), value.clone());
        }
    }
    let mut guard = state.lab_tasks.write().await;
    guard.insert(0, task);
    save_json_vec("lab_tasks.json", &guard);
    drop(guard);
    state.engine.emit_state(state).await;
    json!({ "id": id, "name": name })
}

async fn api_lab_tasks(State(state): State<Arc<AppState>>) -> Json<Value> {
    let tasks = state.lab_tasks.read().await.clone();
    Json(json!({ "slots": state.engine.concurrency(), "tasks": tasks }))
}

async fn api_lab_tasks_run_all(State(state): State<Arc<AppState>>) -> Json<Value> {
    {
        let mut tasks = state.lab_tasks.write().await;
        for task in tasks.iter_mut() {
            if task["status"].as_str() == Some("paused") {
                task["status"] = json!("queued");
                task["message"] = json!("Queued");
                task["finishedAt"] = Value::Null;
                task["error"] = Value::Null;
            }
        }
        save_json_vec("lab_tasks.json", &tasks);
    }
    state.engine.clone().dispatch(&state).await;
    let tasks = state.lab_tasks.read().await.clone();
    Json(json!({ "slots": state.engine.concurrency(), "tasks": tasks }))
}

async fn lab_task_response(state: &Arc<AppState>, id: u64) -> (StatusCode, Json<Value>) {
    match state
        .lab_tasks
        .read()
        .await
        .iter()
        .find(|t| t["id"].as_u64() == Some(id))
        .cloned()
    {
        Some(task) => (StatusCode::OK, Json(task)),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Task not found" })),
        ),
    }
}

async fn api_lab_task_run(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> (StatusCode, Json<Value>) {
    {
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Task not found" })),
            );
        };
        if task["status"].as_str() != Some("running") {
            let was_waiting = task["status"].as_str() == Some("waiting");
            task["status"] = json!("queued");
            task["message"] = json!("Queued");
            task["finishedAt"] = Value::Null;
            task["error"] = Value::Null;
            task["stopping"] = json!(false);
            // A fresh run submits a new simulation; only boot-resume and
            // slot-waiting keep the previous platform id.
            if !was_waiting {
                task["simulationId"] = Value::Null;
                task["platformSimulationId"] = Value::Null;
            }
        }
        save_json_vec("lab_tasks.json", &tasks);
    }
    state.engine.clone().dispatch(&state).await;
    lab_task_response(&state, id).await
}

async fn api_lab_task_pause(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> (StatusCode, Json<Value>) {
    {
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Task not found" })),
            );
        };
        match task["status"].as_str() {
            Some("queued" | "waiting") => {
                task["status"] = json!("paused");
                task["message"] = json!("Paused");
            }
            Some("running") => {
                // A simulation already on BRAIN cannot be paused; say so
                // instead of pretending.
                task["message"] =
                    json!("Running on BRAIN; a submitted simulation cannot be paused");
            }
            _ => {}
        }
        save_json_vec("lab_tasks.json", &tasks);
    }
    state.engine.emit_state(&state).await;
    lab_task_response(&state, id).await
}

async fn api_lab_task_stop(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> (StatusCode, Json<Value>) {
    // Cancels the in-flight simulation (and settles the task) when there
    // is one; otherwise just settles the queued/paused task.
    state.engine.clone().cancel_task_simulation(&state, id).await;
    {
        let mut tasks = state.lab_tasks.write().await;
        let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Task not found" })),
            );
        };
        if !matches!(
            task["status"].as_str(),
            Some("complete" | "failed" | "cancelled")
        ) {
            task["status"] = json!("cancelled");
            task["message"] = json!("Cancelled");
            task["running"] = json!(0);
            task["queued"] = json!(0);
            task["stopping"] = json!(true);
            task["finishedAt"] = json!(now_iso_utc());
        }
        save_json_vec("lab_tasks.json", &tasks);
    }
    state.engine.emit_state(&state).await;
    lab_task_response(&state, id).await
}

async fn api_lab_task_rename(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut tasks = state.lab_tasks.write().await;
    let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Task not found" })),
        );
    };
    if let Some(name) = body["name"].as_str() {
        task["name"] = json!(name);
    }
    let out = task.clone();
    save_json_vec("lab_tasks.json", &tasks);
    (StatusCode::OK, Json(out))
}

async fn api_lab_task_patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut tasks = state.lab_tasks.write().await;
    let Some(task) = tasks.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Task not found" })),
        );
    };
    if let Some(cores) = body["cores"].as_u64() {
        task["cores"] = json!(cores.clamp(1, 16));
    }
    if let Some(sims) = body["simulations"].as_u64() {
        task["target"] = json!(sims);
        task["queued"] = json!(sims);
    }
    let out = task.clone();
    save_json_vec("lab_tasks.json", &tasks);
    (StatusCode::OK, Json(out))
}

async fn api_lab_task_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Json<Value> {
    state.engine.clone().cancel_task_simulation(&state, id).await;
    let mut tasks = state.lab_tasks.write().await;
    tasks.retain(|t| t["id"].as_u64() != Some(id));
    save_json_vec("lab_tasks.json", &tasks);
    drop(tasks);
    state.engine.emit_state(&state).await;
    Json(json!({ "id": id, "removed": true }))
}

async fn api_lab_task_top(State(state): State<Arc<AppState>>, Path(id): Path<u64>) -> Json<Value> {
    let tasks = state.lab_tasks.read().await;
    let region = tasks
        .iter()
        .find(|t| t["id"].as_u64() == Some(id))
        .and_then(|t| t["region"].as_str())
        .unwrap_or("USA");
    let alphas = state.brain_alphas.read().await;
    let top: Vec<Value> = alphas
        .iter()
        .filter(|a| a["region"].as_str() == Some(region))
        .take(25)
        .map(|a| {
            json!({
                "alphaId": a["alphaId"],
                "expression": a["expression"],
                "sharpe": a["sharpe"],
                "fitness": a["fitness"],
                "turnover": a["turnover"],
                "returns": a["returns"],
                "drawdown": a["drawdown"],
                "margin": a["margin"],
                "settings": {
                    "universe": a["universe"],
                    "neutralization": a["neutralization"],
                }
            })
        })
        .collect();
    Json(json!(top))
}

async fn api_today_bar(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    let full_name = state.full_name.read().await.clone();
    let (sim_limit, _, sim_remaining, exact, resets_in) = compute_simulation_quota(&state).await;
    let queued_count: u64 = state
        .lab_tasks
        .read()
        .await
        .iter()
        .filter(|t| matches!(t["status"].as_str(), Some("queued" | "waiting" | "running")))
        .filter_map(|t| t["queued"].as_u64())
        .sum();
    Json(json!({
        "signedIn": signed_in,
        "fullName": if full_name.is_empty() { Value::Null } else { json!(full_name) },
        "expiresInSeconds": null,
        "simulations": {
            "remaining": sim_remaining,
            "limit": sim_limit,
            "exact": exact,
            "queued": queued_count
        },
        "resetsInSeconds": resets_in
    }))
}

async fn api_tasks(State(state): State<Arc<AppState>>) -> Json<Value> {
    let tasks = state.lab_tasks.read().await.clone();
    let running = tasks
        .iter()
        .filter(|t| t["status"].as_str() == Some("running"))
        .count();
    let failed = tasks
        .iter()
        .filter(|t| t["status"].as_str() == Some("failed"))
        .count();
    Json(json!({
        "busy": running > 0,
        "running": running,
        "failed": failed,
        "progress": null,
        "tasks": tasks
    }))
}

async fn api_llm_keys(State(state): State<Arc<AppState>>) -> Json<Value> {
    let keys = state.llm_keys.read().await;
    let enabled = keys.iter().filter(|k| k.enabled).count();
    let public_keys: Vec<Value> = keys
        .iter()
        .map(|k| {
            json!({
                "id": k.id,
                "provider": k.provider,
                "label": k.label.clone().unwrap_or_else(|| format!("{} Key", k.provider)),
                "hint": k.hint,
                "enabled": k.enabled,
                "dailyLimit": k.daily_limit,
                "usedToday": k.used_today,
                "createdAt": if k.created_at.is_empty() { Value::Null } else { json!(k.created_at) },
                "lastError": null,
                "lastOkAt": null,
                "retired": null,
                "remainingToday": {},
                "usage": []
            })
        })
        .collect();
    Json(json!({
        "keys": public_keys,
        "enabled": enabled,
        "budget": [],
        "resetInSeconds": null
    }))
}

#[derive(Deserialize)]
struct AddKeyPayload {
    key: String,
    label: Option<String>,
    provider: Option<String>,
    daily_limit: Option<i64>,
}

async fn api_llm_keys_add(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AddKeyPayload>,
) -> Json<Value> {
    let raw = req.key.trim().to_string();
    if !raw.is_empty() && state.secrets.is_none() {
        return Json(json!({
            "ok": false,
            "error": "Secure key storage is unavailable (secret key file unreadable); the key was not saved."
        }));
    }
    let hint = masked_hint(&raw);
    let mut keys = state.llm_keys.write().await;
    let next_id = keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
    let item = StoredLlmKey {
        id: next_id,
        provider: req.provider.unwrap_or_else(|| "gemini".into()),
        label: req.label.filter(|s| !s.trim().is_empty()),
        hint: hint.clone(),
        key: raw,
        enabled: true,
        daily_limit: req.daily_limit,
        used_today: 0,
        created_at: now_iso_utc(),
        base_url: None,
        model: None,
        preset: None,
    };
    keys.push(item.clone());
    save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
    Json(json!({
        "id": item.id,
        "provider": item.provider,
        "label": item.label,
        "hint": item.hint,
        "enabled": item.enabled,
        "dailyLimit": item.daily_limit,
        "usedToday": item.used_today
    }))
}

#[derive(Deserialize)]
struct UpdateKeyPayload {
    enabled: Option<bool>,
    daily_limit: Option<i64>,
    clear_daily_limit: Option<bool>,
}

async fn api_llm_keys_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
    Json(req): Json<UpdateKeyPayload>,
) -> Json<Value> {
    let mut keys = state.llm_keys.write().await;
    if let Some(k) = keys.iter_mut().find(|k| k.id == id) {
        if let Some(en) = req.enabled {
            k.enabled = en;
        }
        if req.clear_daily_limit.unwrap_or(false) {
            k.daily_limit = None;
        } else if let Some(lim) = req.daily_limit {
            k.daily_limit = Some(lim);
        }
        let out = json!({
            "id": k.id,
            "provider": k.provider,
            "label": k.label,
            "hint": k.hint,
            "enabled": k.enabled,
            "dailyLimit": k.daily_limit,
            "usedToday": k.used_today
        });
        save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
        return Json(out);
    }
    Json(json!({}))
}

async fn api_llm_keys_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
) -> StatusCode {
    let mut keys = state.llm_keys.write().await;
    keys.retain(|k| k.id != id);
    save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
    StatusCode::NO_CONTENT
}

async fn api_llm_keys_check(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
) -> Json<Value> {
    let found = {
        let keys = state.llm_keys.read().await;
        keys.iter().find(|k| k.id == id).cloned()
    };
    if let Some(k) = found {
        if k.provider == "gemini" {
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models?key={}",
                k.key
            );
            match state
                .http
                .get(&url)
                .timeout(std::time::Duration::from_secs(6))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    return Json(json!({
                        "id": k.id,
                        "ok": true,
                        "provider": k.provider,
                        "hint": k.hint
                    }));
                }
                Ok(resp) => {
                    let status = resp.status();
                    let err_body = resp.text().await.unwrap_or_default();
                    return Json(json!({
                        "id": k.id,
                        "ok": false,
                        "error": format!("Gemini returned {status}: {}", err_body.chars().take(180).collect::<String>())
                    }));
                }
                Err(e) => {
                    return Json(json!({
                        "id": k.id,
                        "ok": false,
                        "error": format!("Request failed: {e}")
                    }));
                }
            }
        }
        return Json(json!({
            "id": k.id,
            "ok": true,
            "provider": k.provider,
            "hint": k.hint
        }));
    }
    Json(json!({ "id": id, "ok": false, "error": "Key not found" }))
}

#[derive(Deserialize)]
struct CustomConnectPayload {
    preset: Option<String>,
    #[serde(rename = "baseUrl")]
    base_url: Option<String>,
    model: Option<String>,
    #[serde(rename = "apiKey")]
    api_key: Option<String>,
}

/// The custom/local LLM provider connection is stored server-side with the
/// API key encrypted at rest like every other LLM key; the frontend never
/// keeps the raw key in localStorage. Responses report only whether a key
/// is saved, never the key itself.
async fn api_llm_custom_connect_get(State(state): State<Arc<AppState>>) -> Json<Value> {
    let keys = state.llm_keys.read().await;
    match keys.iter().find(|k| k.provider == "custom") {
        Some(k) => Json(json!({
            "connected": true,
            "preset": k.preset,
            "baseUrl": k.base_url,
            "model": k.model,
            "hasApiKey": !k.key.is_empty(),
            "hint": k.hint
        })),
        None => Json(json!({ "connected": false, "hasApiKey": false })),
    }
}

async fn api_llm_custom_connect(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CustomConnectPayload>,
) -> Json<Value> {
    let api_key = req.api_key.unwrap_or_default().trim().to_string();
    if !api_key.is_empty() && state.secrets.is_none() {
        return Json(json!({
            "ok": false,
            "error": "Secure key storage is unavailable (secret key file unreadable); nothing was saved."
        }));
    }
    let mut keys = state.llm_keys.write().await;
    if let Some(existing) = keys.iter_mut().find(|k| k.provider == "custom") {
        existing.preset = req.preset;
        existing.base_url = req.base_url;
        existing.model = req.model;
        existing.enabled = true;
        // An empty key field means "keep the saved key" (the frontend no
        // longer holds it, so it cannot send it back).
        if !api_key.is_empty() {
            existing.hint = masked_hint(&api_key);
            existing.key = api_key;
        }
    } else {
        let next_id = keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        keys.push(StoredLlmKey {
            id: next_id,
            provider: "custom".into(),
            label: Some("Custom / local provider".into()),
            hint: masked_hint(&api_key),
            key: api_key,
            enabled: true,
            daily_limit: None,
            used_today: 0,
            created_at: now_iso_utc(),
            base_url: req.base_url,
            model: req.model,
            preset: req.preset,
        });
    }
    save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
    Json(json!({ "ok": true }))
}

async fn api_llm_models(State(state): State<Arc<AppState>>) -> Json<Value> {
    let models = state.llm_models.read().await;
    Json(json!({
        "models": *models,
        "defaultPromptTokens": 40000,
        "note": "Requests per day is the limit that ends a session."
    }))
}

async fn api_llm_models_set(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("gemini");
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("gemini-2.5-flash");
    let rpm = body
        .get("requests_per_minute")
        .and_then(|v| v.as_i64())
        .unwrap_or(15);
    let rpd = body
        .get("requests_per_day")
        .and_then(|v| v.as_i64())
        .unwrap_or(1500);
    let tz = body
        .get("reset_timezone")
        .and_then(|v| v.as_str())
        .unwrap_or("UTC");
    let max_pt = body.get("max_prompt_tokens").and_then(|v| v.as_i64());
    let entry = json!({
        "id": model,
        "provider": provider,
        "requestsPerMinute": rpm,
        "requestsPerDay": rpd,
        "resetTimezone": tz,
        "maxPromptTokens": max_pt
    });
    let mut models = state.llm_models.write().await;
    models.retain(|m| {
        !(m.get("provider").and_then(|v| v.as_str()) == Some(provider)
            && m.get("id").and_then(|v| v.as_str()) == Some(model))
    });
    models.push(entry.clone());
    Json(entry)
}

async fn api_llm_models_del(State(state): State<Arc<AppState>>) -> StatusCode {
    state.llm_models.write().await.clear();
    StatusCode::NO_CONTENT
}

async fn api_llm_provider_models(Path(provider): Path<String>) -> Json<Value> {
    let models = match provider.as_str() {
        "gemini" => vec![
            "gemini-3-flash-preview",
            "gemini-3.1-flash-lite-preview",
            "gemini-flash-lite-latest",
            "gemini-3.1-pro-preview",
        ],
        "groq" => vec!["llama-3.3-70b-versatile"],
        _ => vec!["openrouter/auto"],
    };
    Json(json!({ "error": null, "models": models }))
}

async fn api_llm_prompts() -> Json<Value> {
    let chat_text = "You are Alpha Chatbox inside AlphaLAB, a WorldQuant BRAIN FastExpr quantitative research assistant. Answer concisely and provide valid FastExpr ideas when asked.";
    let pp_text = "Generate diverse, low-correlation WorldQuant BRAIN Power Pool FastExpr alpha hypotheses using the selected dataset fields and operators.";
    Json(json!({
        "prompts": [
            {
                "slug": "alpha-chatbox",
                "label": "Alpha Chatbox",
                "purpose": "Interactive FastExpr research & formula assistant",
                "characters": chat_text.len(),
                "estimatedTokens": chat_text.len() / 4,
                "text": chat_text
            },
            {
                "slug": "power-pool-lab",
                "label": "Power Pool Hypothesis Generator",
                "purpose": "Generates Power Pool compliant FastExpr expressions",
                "characters": pp_text.len(),
                "estimatedTokens": pp_text.len() / 4,
                "text": pp_text
            }
        ]
    }))
}

fn is_loopback_authority(authority: &str) -> bool {
    let host = authority
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(authority)
        .trim_matches(|c| c == '[' || c == ']');
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn is_allowed_origin(origin: &str) -> bool {
    // Same-origin app (loopback), the Tauri webview, and the Android
    // WebView (loopback) are the only legitimate callers. Anything else is
    // a website trying to reach the local API from the user's browser.
    if matches!(origin, "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost") {
        return true;
    }
    for scheme in ["http://", "https://"] {
        if let Some(authority) = origin.strip_prefix(scheme) {
            return is_loopback_authority(authority);
        }
    }
    false
}

/// Local-API hardening: reject cross-origin browser requests and
/// non-loopback Host headers (DNS-rebinding), and add security headers.
/// There is deliberately no CORS layer, so browsers get no
/// Access-Control-Allow-Origin for this API at all.
async fn local_api_guard(req: Request<Body>, next: Next) -> Response {
    if let Some(origin) = req.headers().get(header::ORIGIN)
        && !origin.to_str().is_ok_and(is_allowed_origin)
    {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if let Some(host) = req.headers().get(header::HOST)
        && !host.to_str().is_ok_and(is_loopback_authority)
    {
        return (StatusCode::FORBIDDEN, "non-loopback host rejected").into_response();
    }
    let is_api = req.uri().path().starts_with("/api/");
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if is_api {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
        );
    } else if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/html"))
    {
        // Same policy as the Tauri shell (tauri.conf.json): the app may
        // only run its own scripts and talk to the loopback server.
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(concat!(
                "default-src 'self' http://127.0.0.1:* http://localhost:*; ",
                "script-src 'self' http://127.0.0.1:* http://localhost:* 'wasm-unsafe-eval'; ",
                "connect-src 'self' http://127.0.0.1:* http://localhost:* ",
                "ws://127.0.0.1:* ws://localhost:* ipc: http://ipc.localhost; ",
                "style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; ",
                "font-src 'self' data: https://fonts.gstatic.com; ",
                "img-src 'self' data: blob: https:; worker-src 'self' blob:; ",
                "object-src 'none'; base-uri 'self'; frame-ancestors 'none'"
            )),
        );
    }
    res
}

async fn api_chat_options() -> Json<Value> {
    Json(json!({
        "defaultReasoning": "medium",
        "note": "Powered by Kibo AI (Gemini / Local)",
        "reasoning": [
            { "id": "low", "label": "Fast" },
            { "id": "medium", "label": "Balanced" },
            { "id": "high", "label": "Deep" }
        ]
    }))
}

#[derive(Deserialize)]
struct ChatAttachment {
    #[serde(rename = "mimeType")]
    mime_type: String,
    data: String,
    name: Option<String>,
    #[serde(rename = "textContent")]
    text_content: Option<String>,
}

#[derive(Deserialize)]
struct ChatReq {
    text: String,
    model: Option<String>,
    thread_id: Option<i64>,
    reasoning: Option<String>,
    images: Option<Vec<ChatAttachment>>,
    attachments: Option<Vec<ChatAttachment>>,
}

async fn api_chat(State(state): State<Arc<AppState>>, Json(req): Json<ChatReq>) -> Json<Value> {
    let reasoning = req.reasoning.unwrap_or_else(|| "medium".into());
    let thread_id = req.thread_id.unwrap_or(1);
    let gemini_key = {
        let keys = state.llm_keys.read().await;
        keys.iter()
            .find(|k| k.enabled && k.provider == "gemini")
            .map(|k| k.key.clone())
    };

    let mut reply_text: Option<String> = None;
    let requested_model = req.model.unwrap_or_else(|| "gemini-3-flash-preview".into());
    let mut used_model = "local-fastexpr".to_string();
    let mut catalog_note: Option<String> = None;
    if requested_model != "local-fastexpr" {
        if let Some(key) = gemini_key {
            let field_sample: Vec<String> = state
                .brain_fields
                .read()
                .await
                .iter()
                .take(16)
                .filter_map(|f| {
                    f["id"]
                        .as_str()
                        .or_else(|| f["field_id"].as_str())
                        .map(str::to_string)
                })
                .collect();
            let ctx = if field_sample.is_empty() {
                String::new()
            } else {
                format!(
                    " Available account fields include: {}.",
                    field_sample.join(", ")
                )
            };
            let mut combined_attachments: Vec<&ChatAttachment> = Vec::new();
            if let Some(imgs) = &req.images {
                combined_attachments.extend(imgs.iter());
            }
            if let Some(atts) = &req.attachments {
                combined_attachments.extend(atts.iter());
            }
            let has_docs = combined_attachments
                .iter()
                .any(|a| !a.mime_type.starts_with("image/"));
            let doc_note = if has_docs {
                " The user uploaded a hypothesis document/PDF or data file. Extract the economic hypothesis, signals, and testable factors from the document and translate them into concrete WorldQuant BRAIN FastExpr alpha expressions (with recommended settings like region, decay, neutralization, and dataset fields) inside ```fastexpr blocks."
            } else {
                ""
            };
            let mut extra_text = String::new();
            for att in combined_attachments.iter().take(6) {
                if let Some(txt) = &att.text_content
                    && !txt.trim().is_empty()
                {
                    let label = att.name.as_deref().unwrap_or("document");
                    extra_text.push_str(&format!("\n\n[Attached file: {label}]\n{txt}"));
                }
            }
            let mut parts = vec![json!({
                "text": format!("You are Alpha Chatbox inside AlphaLAB, a WorldQuant BRAIN FastExpr quantitative research assistant. Answer concisely and provide valid FastExpr ideas when asked. If the user pastes data fields, descriptions, or sample outputs, always include a clean FastExpr template expression inside a ```fastexpr code block using those exact field names so the user can load it directly into Template Lab.{doc_note}{ctx}\n\nUser: {}{extra_text}", req.text)
            })];
            for att in combined_attachments.iter().take(6) {
                if !att.data.is_empty() {
                    let mime = if att.mime_type.is_empty() {
                        "application/pdf"
                    } else {
                        att.mime_type.as_str()
                    };
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": mime,
                            "data": att.data
                        }
                    }));
                }
            }
            let payload = json!({
                "contents": [{
                    "parts": parts
                }]
            });
            let candidates = [
                requested_model.as_str(),
                "gemini-3-flash-preview",
                "gemini-3.1-flash-lite-preview",
                "gemini-flash-lite-latest",
            ];
            let mut last_err: Option<String> = None;
            for model in candidates {
                let url = format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
                );
                match state
                    .http
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(30))
                    .json(&payload)
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(v) = resp.json::<Value>().await
                            && let Some(txt) =
                                v["candidates"][0]["content"]["parts"][0]["text"].as_str()
                        {
                            reply_text = Some(txt.to_string());
                            used_model = model.to_string();
                            break;
                        }
                    }
                    Ok(resp) => {
                        last_err = Some(format!("{model}: HTTP {}", resp.status()));
                    }
                    Err(e) => {
                        last_err = Some(format!("{model}: {e}"));
                    }
                }
            }
            if reply_text.is_none() {
                catalog_note = Some(format!(
                    "Gemini fallback to local FastExpr ({})",
                    last_err.unwrap_or_else(|| "request failed".into())
                ));
            }
        } else {
            catalog_note = Some("No enabled Gemini key found; used local FastExpr.".into());
        }
    }

    let final_reply = reply_text.unwrap_or_else(|| {
        let q = req.text.to_lowercase();
        if q.contains("turnover") || q.contains("ts_delta") {
            "To reduce turnover on `ts_delta(close, 5)`:\n\n1. Wrap with decay & longer window:\n`ts_decay_linear(group_neutralize(ts_rank(ts_delta(close, 5), 21), subindustry), 8)`\n\n2. Normalize by realized volatility:\n`group_neutralize(ts_delta(close, 5) / ts_std_dev(returns, 21), industry)`\n\nTip: Increase `decay` (6–10) and `truncation` (0.05–0.08) in Settings.".to_string()
        } else if q.contains("volatility") || q.contains("reversion") {
            "Sector-neutral volatility reversion FastExpr ideas:\n\n1. Volatility-scaled mean reversion:\n`group_neutralize(-ts_zscore((close - vwap) / close, 10) / ts_std_dev(returns, 21), sector)`\n\n2. Idiosyncratic low-volatility rank:\n`group_neutralize(-ts_std_dev(returns, 60), subindustry)`".to_string()
        } else {
            "Low-turnover Power Pool momentum FastExpr ideas:\n\n1. Risk-adjusted momentum:\n`group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)`\n\n2. Smoothed return persistence:\n`ts_decay_linear(rank(ts_sum(returns, 20)), 10)`\n\nRecommended settings: `USA · TOP3000 · D1 · Decay 6 · Subindustry`.".to_string()
        }
    });

    {
        let mut hist = state.chat_history.write().await;
        let base_id = hist.len() as i64 * 2 + 1;
        hist.push(json!({ "id": base_id, "role": "user", "text": req.text }));
        hist.push(json!({ "id": base_id + 1, "role": "assistant", "text": final_reply }));
        save_chat_history(&hist);
    }

    Json(json!({
        "catalogNote": catalog_note,
        "datasets": [],
        "dropped": [],
        "model": used_model,
        "picks": [],
        "reasoning": reasoning,
        "reply": final_reply,
        "threadId": thread_id,
        "usage": { "inputTokens": 0, "outputTokens": 0 }
    }))
}

async fn api_chat_threads(State(state): State<Arc<AppState>>) -> Json<Value> {
    let hist = state.chat_history.read().await;
    Json(json!(*hist))
}

async fn api_chat_threads_clear(State(state): State<Arc<AppState>>) -> StatusCode {
    let mut hist = state.chat_history.write().await;
    hist.clear();
    save_chat_history(&hist);
    StatusCode::NO_CONTENT
}

async fn api_competitions(State(state): State<Arc<AppState>>) -> Json<Value> {
    if *state.signed_in.read().await {
        let mut all_comps: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for page in 0..3 {
            let offset = page * 50;
            let path = format!("/competitions?limit=50&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(body) => {
                    if let Some(results) = body.get("results").and_then(|v| v.as_array()) {
                        if results.is_empty() {
                            break;
                        }
                        for c in results {
                            if let Some(id) = c["id"].as_str()
                                && seen.insert(id.to_string())
                            {
                                all_comps.push(c.clone());
                            }
                        }
                        if results.len() < 50 {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let mut enrolled_ids = std::collections::HashSet::new();
        if let Ok(mine) = state
            .brain
            .get_json::<Value>("/users/self/competitions?limit=50&offset=0")
            .await
            && let Some(results) = mine.get("results").and_then(|v| v.as_array())
        {
            for c in results {
                if let Some(id) = c["id"].as_str() {
                    enrolled_ids.insert(id.to_string());
                    if seen.insert(id.to_string()) {
                        all_comps.push(c.clone());
                    }
                }
            }
        }
        let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
        let comp_cache_key = format!("competitions:{uid}");
        if !all_comps.is_empty() {
            let enriched: Vec<Value> = all_comps
                .into_iter()
                .map(|mut c| {
                    let id = c["id"].as_str().unwrap_or("");
                    let status = c["status"].as_str().unwrap_or("");
                    let is_enrolled = enrolled_ids.contains(id) || status == "ACCEPTED";
                    let is_ongoing = status != "COMPLETE" && status != "ENDED";
                    if let Some(obj) = c.as_object_mut() {
                        obj.entry("enrolled").or_insert(json!(is_enrolled));
                        obj.entry("ongoing").or_insert(json!(is_ongoing));
                    }
                    c
                })
                .collect();
            state
                .sync
                .cache_set_json(&comp_cache_key, &json!(enriched))
                .await;
            return Json(json!({ "competitions": enriched }));
        }
        if let Some(cached) = state.sync.cache_get_json(&comp_cache_key).await
            && cached.as_array().is_some_and(|a| !a.is_empty())
        {
            return Json(json!({ "competitions": cached }));
        }
    }
    Json(json!({ "competitions": [] }))
}

async fn compute_goal_submitted(state: &Arc<AppState>, mode: &str, scope: &str) -> usize {
    let real = state.brain_alphas.read().await;
    if mode.eq_ignore_ascii_case("quarter") {
        let bounds = parse_quarter_bounds(scope).or_else(|| recent_quarters(1).into_iter().next());
        if let Some((_, start, end)) = bounds {
            return real
                .iter()
                .filter(|a| {
                    a["status"].as_str() == Some("ACTIVE")
                        && a["dateSubmitted"]
                            .as_str()
                            .and_then(|d| d.get(..10))
                            .is_some_and(|d| d >= start.as_str() && d <= end.as_str())
                })
                .count();
        }
    }
    real.iter()
        .filter(|a| a["status"].as_str() == Some("ACTIVE"))
        .count()
}

async fn get_goal(State(state): State<Arc<AppState>>) -> Json<Value> {
    if let Some(saved) = state.saved_goal.read().await.clone() {
        let submitted = compute_goal_submitted(&state, &saved.mode, &saved.scope).await;
        return Json(json!({
            "saved": saved.saved,
            "mode": saved.mode,
            "scope": saved.scope,
            "targetAlphas": saved.target_alphas,
            "targetSharpe": saved.target_sharpe,
            "targetPyramids": saved.target_pyramids,
            "note": saved.note,
            "updatedAt": saved.updated_at,
            "submitted": submitted
        }));
    }
    let fallback = state.goal.read().await.clone();
    let mode_str = match fallback.mode {
        GoalMode::Quarter => "quarter",
        GoalMode::Competition => "competition",
    };
    let submitted = compute_goal_submitted(&state, mode_str, &fallback.scope).await;
    Json(json!({
        "saved": false,
        "mode": mode_str,
        "scope": fallback.scope,
        "targetAlphas": fallback.target_alphas,
        "targetSharpe": fallback.target_sharpe,
        "targetPyramids": null,
        "note": "",
        "updatedAt": null,
        "submitted": submitted
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveGoalRequest {
    mode: String,
    scope: String,
    #[serde(alias = "target_alphas")]
    target_alphas: u32,
    #[serde(alias = "target_sharpe")]
    target_sharpe: f64,
    #[serde(default, alias = "target_pyramids")]
    target_pyramids: Option<u32>,
    #[serde(default)]
    note: String,
}

async fn set_goal(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveGoalRequest>,
) -> (StatusCode, Json<Value>) {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let (yr, mo, dy) = civil_from_days(unix_secs.div_euclid(86400));
    let rem = unix_secs.rem_euclid(86400);
    let hr = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let updated_at = format!("{yr:04}-{mo:02}-{dy:02}T{hr:02}:{min:02}:{sec:02}Z");

    let mode = if req.mode.eq_ignore_ascii_case("competition") {
        "competition".to_string()
    } else {
        "quarter".to_string()
    };
    let saved = SavedResearchGoal {
        mode: mode.clone(),
        scope: req.scope.trim().to_string(),
        target_alphas: req.target_alphas.max(1),
        target_sharpe: if req.target_sharpe.is_finite() {
            req.target_sharpe
        } else {
            2.0
        },
        target_pyramids: req.target_pyramids.filter(|p| *p > 0),
        note: req.note.trim().to_string(),
        saved: true,
        updated_at: updated_at.clone(),
    };
    save_research_goal(&saved);
    *state.saved_goal.write().await = Some(saved.clone());

    let submitted = compute_goal_submitted(&state, &saved.mode, &saved.scope).await;
    *state.goal.write().await = ResearchGoal {
        mode: if saved.mode == "competition" {
            GoalMode::Competition
        } else {
            GoalMode::Quarter
        },
        scope: saved.scope.clone(),
        target_alphas: saved.target_alphas,
        target_sharpe: saved.target_sharpe,
        submitted: submitted as u32,
    };

    (
        StatusCode::OK,
        Json(json!({
            "saved": true,
            "mode": saved.mode,
            "scope": saved.scope,
            "targetAlphas": saved.target_alphas,
            "targetSharpe": saved.target_sharpe,
            "targetPyramids": saved.target_pyramids,
            "note": saved.note,
            "updatedAt": saved.updated_at,
            "submitted": submitted
        })),
    )
}

async fn list_alphas(State(state): State<Arc<AppState>>) -> Json<Vec<AlphaRecord>> {
    let records = state
        .brain_alphas
        .read()
        .await
        .iter()
        .map(|a| {
            let submittable = a["submittable"].as_bool().unwrap_or(false);
            let is_power_pool = a["classifications"]
                .as_array()
                .is_some_and(|arr| {
                    arr.iter().any(|c| {
                        c.as_str().is_some_and(|c| c.contains("POWER_POOL"))
                    })
                });
            let power_pool_corr = a["powerPoolCorrelation"].as_f64();
            AlphaRecord {
                id: a["alphaId"].as_str().unwrap_or_default().to_string(),
                expression: a["expression"].as_str().unwrap_or_default().to_string(),
                universe: format!(
                    "{} · D{}",
                    a["universe"].as_str().unwrap_or("TOP3000"),
                    a["delay"].as_i64().unwrap_or(1)
                ),
                sharpe: a["sharpe"].as_f64().unwrap_or(0.0),
                fitness: a["fitness"].as_f64().unwrap_or(0.0),
                turnover_pct: a["turnover"].as_f64().unwrap_or(0.0) * 100.0,
                power_pool_corr,
                submittable,
                is_power_pool_task: is_power_pool,
                tier: classify_alpha(submittable, is_power_pool, power_pool_corr),
            }
        })
        .collect();
    Json(records)
}

async fn validate_expr(Json(req): Json<ValidateRequest>) -> Json<ValidateResponse> {
    match validate_fastexpr(&req.expression) {
        Ok(len) => Json(ValidateResponse {
            valid: true,
            length: Some(len),
            error: None,
        }),
        Err(msg) => Json(ValidateResponse {
            valid: false,
            length: None,
            error: Some(msg.into()),
        }),
    }
}

async fn api_lab_tasks_submittable(State(state): State<Arc<AppState>>) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let rows: Vec<Value> = real
        .iter()
        .filter(|a| a["submittable"].as_bool() == Some(true))
        .enumerate()
        .map(|(i, a)| {
            let tier = alpha_submittable_tier(a);
            json!({
                "trialId": i + 1,
                "taskId": 1,
                "taskName": if tier == "power-pool" { "Power Pool Pool" } else { "Synced Pool" },
                "number": i + 1,
                "alphaId": a["alphaId"],
                "expression": a["expression"],
                "sharpe": a["sharpe"],
                "fitness": a["fitness"],
                "turnover": a["turnover"],
                "returns": a["returns"],
                "drawdown": a["drawdown"],
                "margin": a["margin"],
                "testSharpe": a["testSharpe"],
                "testFitness": a["testFitness"],
                "trainSharpe": a["trainSharpe"],
                "afterCostSharpe": a["afterCostSharpe"],
                "longCount": a["longCount"],
                "shortCount": a["shortCount"],
                "prodCorrelation": a["prodCorrelation"],
                "powerPoolCorrelation": a["powerPoolCorrelation"],
                "submittable": true,
                "pending": a["pending"].as_bool().unwrap_or(false),
                "submitted": a["status"].as_str() == Some("ACTIVE"),
                "quick": false,
                "errored": false,
                "failedChecks": a["failedChecks"],
                "refusedBy": [],
                "settings": {
                    "region": a["region"],
                    "delay": a["delay"],
                    "universe": a["universe"],
                    "neutralization": a["neutralization"],
                    "decay": a["decay"],
                    "truncation": a["truncation"],
                    "maxTrade": a["maxTrade"],
                    "maxPosition": a["maxPosition"],
                }
            })
        })
        .collect();
    Json(Value::Array(rows))
}

fn extract_expression_fields(expr: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let token = &expr[start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let next_ch = bytes.get(j).copied();
            // Operators precede '(' and keyword arguments precede '='; skip constants too.
            if next_ch != Some(b'(') && next_ch != Some(b'=') {
                let lower = token.to_ascii_lowercase();
                if !matches!(
                    lower.as_str(),
                    "true" | "false" | "nan" | "inf" | "null" | "none"
                ) && !fields.contains(&lower)
                {
                    fields.push(lower);
                }
            }
        } else {
            i += 1;
        }
    }
    fields
}

async fn api_catalog_field_search(
    Query(params): Query<std::collections::HashMap<String, String>>,
    State(state): State<Arc<AppState>>,
) -> Json<Value> {
    let q = params
        .get("q")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let fields = state.brain_fields.read().await;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for f in fields.iter() {
        let Some(id) = f["id"].as_str() else {
            continue;
        };
        let id_lower = id.to_ascii_lowercase();
        let desc_lower = f["description"].as_str().unwrap_or("").to_ascii_lowercase();
        if !q.is_empty() && !id_lower.contains(&q) && !desc_lower.contains(&q) {
            continue;
        }
        if seen.insert(id_lower) {
            out.push(json!({
                "id": id,
                "description": f["description"],
                "alphaCount": f["alphaCount"].as_i64().unwrap_or(0),
            }));
            if out.len() >= 40 {
                break;
            }
        }
    }
    Json(Value::Array(out))
}

fn infer_field_taxonomy(
    id: &str,
    field_meta: &std::collections::HashMap<String, (String, String, String)>,
    dataset_meta: &std::collections::HashMap<String, (String, String, String)>,
) -> (String, String, String) {
    let lower = id.to_ascii_lowercase();
    if let Some(meta) = field_meta.get(&lower) {
        return meta.clone();
    }
    if let Some((prefix, _)) = lower.split_once('_')
        && let Some(meta) = dataset_meta.get(prefix)
    {
        return meta.clone();
    }
    if lower.starts_with("fnd") || lower.starts_with("fn_") {
        return (
            "Fundamental".into(),
            "Financial Statements".into(),
            lower.split('_').next().unwrap_or("fundamental").to_string(),
        );
    }
    if lower.starts_with("anl") || lower.starts_with("est") {
        return (
            "Analyst".into(),
            "Analyst Estimates".into(),
            lower.split('_').next().unwrap_or("analyst").to_string(),
        );
    }
    if lower.starts_with("nws") || lower.starts_with("news") {
        return (
            "News".into(),
            "News Data".into(),
            lower.split('_').next().unwrap_or("news").to_string(),
        );
    }
    if lower.starts_with("opt") {
        return (
            "Option".into(),
            "Option Metrics".into(),
            lower.split('_').next().unwrap_or("option").to_string(),
        );
    }
    if lower.starts_with("mdl") {
        return (
            "Model".into(),
            "Risk & Factor Models".into(),
            lower.split('_').next().unwrap_or("model").to_string(),
        );
    }
    if lower.starts_with("scl") || lower.starts_with("snt") || lower.starts_with("social") {
        return (
            "Social Media".into(),
            "Sentiment".into(),
            lower
                .split('_')
                .next()
                .unwrap_or("social_media")
                .to_string(),
        );
    }
    if matches!(
        lower.as_str(),
        "close"
            | "open"
            | "high"
            | "low"
            | "volume"
            | "vwap"
            | "returns"
            | "cap"
            | "adv20"
            | "sharesout"
            | "split"
            | "dividend"
    ) || lower.starts_with("pv")
        || lower.starts_with("adv")
    {
        return (
            "Price Volume".into(),
            "Market Data".into(),
            "Price Volume Data".into(),
        );
    }
    if matches!(
        lower.as_str(),
        "sector" | "industry" | "subindustry" | "country" | "exchange" | "market" | "currency"
    ) {
        return (
            "Grouping & Universe".into(),
            "Classifications".into(),
            "GICS & Market Groups".into(),
        );
    }
    (
        "Other Fields".into(),
        "General".into(),
        "Uncategorized".into(),
    )
}

async fn api_vault(State(state): State<Arc<AppState>>) -> Json<Value> {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    let catalog_fields = state.brain_fields.read().await;
    let catalog_datasets = state.brain_datasets.read().await;
    let mut field_meta: HashMap<String, (String, String, String)> = HashMap::new();
    for f in catalog_fields.iter() {
        let Some(id) = f["id"].as_str() else {
            continue;
        };
        let cat = f["category"]["name"]
            .as_str()
            .unwrap_or("Other Fields")
            .to_string();
        let subcat = f["subcategory"]["name"]
            .as_str()
            .unwrap_or("General")
            .to_string();
        let ds = f["dataset"]["name"]
            .as_str()
            .or_else(|| f["dataset"]["id"].as_str())
            .unwrap_or("Uncategorized")
            .to_string();
        field_meta.insert(id.to_ascii_lowercase(), (cat, subcat, ds));
    }
    let mut dataset_meta: HashMap<String, (String, String, String)> = HashMap::new();
    for d in catalog_datasets.iter() {
        let Some(id) = d["id"].as_str() else {
            continue;
        };
        let cat = d["category"]["name"]
            .as_str()
            .unwrap_or("Other Fields")
            .to_string();
        let subcat = d["subcategory"]["name"]
            .as_str()
            .unwrap_or("General")
            .to_string();
        let name = d["name"].as_str().unwrap_or(id).to_string();
        dataset_meta.insert(id.to_ascii_lowercase(), (cat, subcat, name));
    }
    drop(catalog_datasets);

    let real = state.brain_alphas.read().await;
    if !real.is_empty() {
        let total = real.len();
        let submitted = real
            .iter()
            .filter(|a| a["status"].as_str() == Some("ACTIVE"))
            .count();
        let unsubmitted = total.saturating_sub(submitted);
        let mut scope_map: BTreeMap<(String, i64, String), (usize, f64)> = BTreeMap::new();
        let mut tag_set: BTreeSet<String> = BTreeSet::new();
        let mut field_counts: BTreeMap<String, usize> = BTreeMap::new();
        for a in real.iter() {
            let region = a["region"].as_str().unwrap_or("USA").to_string();
            let delay = a["delay"].as_i64().unwrap_or(1);
            let universe = a["universe"].as_str().unwrap_or("TOP3000").to_string();
            let sharpe = a["sharpe"].as_f64().unwrap_or(0.0);
            let entry = scope_map
                .entry((region, delay, universe))
                .or_insert((0, 0.0));
            entry.0 += 1;
            if sharpe > entry.1 {
                entry.1 = sharpe;
            }
            if let Some(tags) = a["tags"].as_array() {
                for t in tags {
                    if let Some(s) = t.as_str().filter(|s| !s.is_empty()) {
                        tag_set.insert(s.to_string());
                    }
                }
            }
            if let Some(expr) = a["expression"].as_str() {
                for tok in extract_expression_fields(expr) {
                    *field_counts.entry(tok).or_insert(0) += 1;
                }
            }
        }
        let mut field_list: Vec<(String, usize)> = field_counts.into_iter().collect();
        field_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let fields: Vec<Value> = field_list
            .into_iter()
            .take(300)
            .map(|(name, count)| {
                let (cat, subcat, ds) = infer_field_taxonomy(&name, &field_meta, &dataset_meta);
                json!({
                    "name": name,
                    "count": count,
                    "category": cat,
                    "subcategory": subcat,
                    "dataset": ds,
                })
            })
            .collect();
        let scopes: Vec<Value> = scope_map
            .into_iter()
            .map(|((region, delay, universe), (cnt, best_sharpe))| {
                json!({
                    "region": region,
                    "delay": delay,
                    "universe": universe,
                    "instrument_type": "EQUITY",
                    "alphas": cnt,
                    "scored": cnt,
                    "best_sharpe": best_sharpe
                })
            })
            .collect();
        let tags: Vec<String> = tag_set.into_iter().collect();
        return Json(json!({
            "backfilling": false,
            "counts": {
                "total": total,
                "submitted": submitted,
                "unsubmitted": unsubmitted,
                "withPnl": total
            },
            "lastSync": unix_timestamp_string(),
            "scopes": scopes,
            "tags": tags,
            "fields": fields
        }));
    }
    let mut seen_fields = BTreeSet::new();
    let fallback_fields: Vec<Value> = catalog_fields
        .iter()
        .filter_map(|f| f["id"].as_str())
        .filter(|id| seen_fields.insert(id.to_ascii_lowercase()))
        .take(80)
        .map(|id| {
            let (cat, subcat, ds) = infer_field_taxonomy(id, &field_meta, &dataset_meta);
            json!({
                "name": id,
                "count": 0,
                "category": cat,
                "subcategory": subcat,
                "dataset": ds,
            })
        })
        .collect();
    Json(json!({
        "backfilling": false,
        "counts": {
            "total": 0,
            "submitted": 0,
            "unsubmitted": 0,
            "withPnl": 0
        },
        "lastSync": null,
        "scopes": [],
        "tags": [],
        "fields": fallback_fields
    }))
}

fn unix_timestamp_string() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{secs}")
}

async fn api_vault_sync(State(state): State<Arc<AppState>>) -> Json<Value> {
    if *state.signed_in.read().await {
        fetch_brain_account_data(&state).await;
    }
    let count = state.brain_alphas.read().await.len();
    state.engine.emit("sync", json!({ "status": "COMPLETE", "alphas": count }));
    tracing::info!(alphas = count, "vault sync completed");
    Json(json!({
        "taskId": "vault-sync",
        "since": unix_timestamp_string(),
        "alphas": count
    }))
}

async fn api_portfolio_sync(State(state): State<Arc<AppState>>) -> Json<Value> {
    if *state.signed_in.read().await {
        fetch_brain_account_data(&state).await;
    }
    Json(json!({
        "taskId": "portfolio-sync"
    }))
}

async fn api_vault_alphas_query(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let limit = req.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
    let offset = req.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let submitted_filter = req.get("submitted").and_then(|v| v.as_bool());
    let regions: Vec<String> = req
        .get("regions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let delays: Vec<i64> = req
        .get("delays")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    let universes: Vec<String> = req
        .get("universes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let search = req
        .get("search")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let field_filters: Vec<String> = req
        .get("fields")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_lowercase()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let submittable_tiers: Vec<String> = req
        .get("submittable_tiers")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_ascii_lowercase()))
                .collect()
        })
        .unwrap_or_default();
    let tags: Vec<String> = req
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let fields_all = req
        .get("fields_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let tags_all = req
        .get("tags_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let minimum = req.get("minimum").and_then(|v| v.as_object());
    let maximum = req.get("maximum").and_then(|v| v.as_object());
    let sort_by = req
        .get("sort_by")
        .and_then(|v| v.as_str())
        .unwrap_or("date_created");
    let sort_desc = req
        .get("sort_desc")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let mut filtered: Vec<Value> = real
        .iter()
        .filter(|a| {
            if let Some(sub) = submitted_filter {
                let is_active = a["status"].as_str() == Some("ACTIVE");
                if sub != is_active {
                    return false;
                }
            }
            if !regions.is_empty() {
                let r = a["region"].as_str().unwrap_or("");
                if !regions.iter().any(|x| x == r) {
                    return false;
                }
            }
            if !delays.is_empty() {
                let d = a["delay"].as_i64().unwrap_or(-1);
                if !delays.contains(&d) {
                    return false;
                }
            }
            if !universes.is_empty() {
                let u = a["universe"].as_str().unwrap_or("");
                if !universes.iter().any(|x| x == u) {
                    return false;
                }
            }
            if let Some(ref q) = search {
                let id_match = a["alphaId"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(q));
                let name_match = a["name"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(q));
                let expr_match = a["expression"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(q));
                if !id_match && !name_match && !expr_match {
                    return false;
                }
            }
            if !field_filters.is_empty() {
                let expr = a["expression"].as_str().unwrap_or("");
                let tokens = extract_expression_fields(expr);
                let expr_lower = expr.to_ascii_lowercase();
                let matches_field =
                    |f: &str| tokens.iter().any(|t| t == f) || expr_lower.contains(f);
                let matched = if fields_all {
                    field_filters.iter().all(|f| matches_field(f.as_str()))
                } else {
                    field_filters.iter().any(|f| matches_field(f.as_str()))
                };
                if !matched {
                    return false;
                }
            }
            if !submittable_tiers.is_empty() {
                let tier = alpha_submittable_tier(a);
                if !submittable_tiers.iter().any(|t| t == tier) {
                    return false;
                }
            }
            if !tags.is_empty() {
                let item_tags: Vec<&str> = a["tags"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(|t| t.as_str()).collect())
                    .unwrap_or_default();
                let matched = if tags_all {
                    tags.iter().all(|t| item_tags.contains(&t.as_str()))
                } else {
                    tags.iter().any(|t| item_tags.contains(&t.as_str()))
                };
                if !matched {
                    return false;
                }
            }
            if let Some(min_map) = minimum {
                for (k, v) in min_map {
                    if let Some(bound) = v.as_f64()
                        && a[k].as_f64().unwrap_or(f64::NEG_INFINITY) < bound
                    {
                        return false;
                    }
                }
            }
            if let Some(max_map) = maximum {
                for (k, v) in max_map {
                    if let Some(bound) = v.as_f64()
                        && a[k].as_f64().unwrap_or(f64::INFINITY) > bound
                    {
                        return false;
                    }
                }
            }
            true
        })
        .cloned()
        .collect();

    filtered.sort_by(|a, b| {
        let ord = match sort_by {
            "sharpe" | "fitness" | "turnover" | "returns" | "drawdown" | "margin" | "calmar"
            | "decay" => {
                let av = a[sort_by].as_f64().unwrap_or(0.0);
                let bv = b[sort_by].as_f64().unwrap_or(0.0);
                av.partial_cmp(&bv).unwrap_or(std::cmp::Ordering::Equal)
            }
            "name" | "alphaId" => {
                let av = a[sort_by].as_str().unwrap_or("");
                let bv = b[sort_by].as_str().unwrap_or("");
                av.cmp(bv)
            }
            _ => {
                let av = a["dateCreated"].as_str().unwrap_or("");
                let bv = b["dateCreated"].as_str().unwrap_or("");
                av.cmp(bv)
            }
        };
        if sort_desc { ord.reverse() } else { ord }
    });

    let total = filtered.len();
    let slice: Vec<Value> = filtered.into_iter().skip(offset).take(limit).collect();
    Json(json!({
        "total": total,
        "results": slice
    }))
}

async fn api_alphas_summary(State(state): State<Arc<AppState>>) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let local_total = real.len();
    let local_submitted = real
        .iter()
        .filter(|a| a["status"].as_str() == Some("ACTIVE"))
        .count();
    let local_unsubmitted = local_total.saturating_sub(local_submitted);
    let submittable = real
        .iter()
        .filter(|a| a["submittable"].as_bool() == Some(true))
        .count();
    drop(real);

    let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
    let cached = state
        .sync
        .cache_get_json(&format!("alphas_counts:{uid}"))
        .await;
    let submitted = cached
        .as_ref()
        .and_then(|v| v["submitted"].as_u64())
        .map(|n| (n as usize).max(local_submitted))
        .unwrap_or(local_submitted);
    let unsubmitted = cached
        .as_ref()
        .and_then(|v| v["unsubmitted"].as_u64())
        .map(|n| (n as usize).max(local_unsubmitted))
        .unwrap_or(local_unsubmitted);

    Json(json!({
        "total": submitted + unsubmitted,
        "submitted": submitted,
        "active": submitted,
        "decommissioned": 0,
        "unsubmitted": unsubmitted,
        "submittable": submittable
    }))
}

async fn api_tag_groups() -> Json<Value> {
    Json(json!({ "groups": [] }))
}

async fn ws_handler(
    State(state): State<Arc<AppState>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let mut events = state.engine.subscribe();
    // Send the current state immediately so a fresh client is not blank
    // until the next change.
    state.engine.emit_state(&state).await;
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(20));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if socket.send(Message::Text(r#"{"topic":"ping"}"#.into())).await.is_err() {
                    break;
                }
            }
            event = events.recv() => {
                match event {
                    Ok(envelope) => {
                        if socket.send(Message::Text(envelope.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    // Lagged behind a burst: resync with current state.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        state.engine.emit_state(&state).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(_)) => {}
                    _ => break,
                }
            }
        }
    }
}

async fn api_empty_obj() -> Json<Value> {
    Json(json!({}))
}

async fn api_empty_ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn api_empty_arr() -> Json<Value> {
    Json(json!([]))
}

async fn api_power_pool_correlation(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let wanted: Vec<String> = req["alphaIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let real = state.brain_alphas.read().await;
    let pool_size = real
        .iter()
        .filter(|a| a["status"].as_str() == Some("ACTIVE"))
        .count();
    let power_pool_alphas = real
        .iter()
        .filter(|a| {
            a["classifications"].as_array().is_some_and(|arr| {
                arr.iter()
                    .any(|c| c.as_str().is_some_and(|c| c.contains("POWER_POOL")))
            })
        })
        .count();
    let mut without_pnl: Vec<String> = Vec::new();
    let rows: Vec<Value> = wanted
        .iter()
        .map(|alpha_id| {
            let found = real
                .iter()
                .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()));
            let correlation = found.and_then(|a| a["powerPoolCorrelation"].as_f64());
            if correlation.is_none() {
                without_pnl.push(alpha_id.clone());
            }
            json!({
                "alphaId": alpha_id,
                "against": pool_size,
                "closest": null,
                "closestSharpe": null,
                "correlation": correlation,
                "delay": found.and_then(|a| a["delay"].as_i64()),
                "needed": null,
                "passes": correlation.is_some_and(|c| c < 0.7),
                "region": found.and_then(|a| a["region"].as_str()).unwrap_or(""),
                "sharpe": found.and_then(|a| a["sharpe"].as_f64()),
                "universe": found.and_then(|a| a["universe"].as_str()),
                "unmeasured": correlation.is_none(),
                "verdict": match correlation {
                    Some(c) if c < 0.7 => "clear",
                    Some(_) => "blocked",
                    None => "unmeasured",
                }
            })
        })
        .collect();
    Json(json!({
        "ceiling": 0.7,
        "otherAlphas": pool_size,
        "poolSize": pool_size,
        "powerPoolAlphas": power_pool_alphas,
        "sharpeEdge": 0.0,
        "withoutPnl": without_pnl,
        "scopes": [],
        "rows": rows
    }))
}

/// Look an alpha up locally, then on BRAIN when signed in. `None` means it
/// genuinely is not known — callers answer 404 instead of inventing data.
async fn lookup_alpha(state: &Arc<AppState>, alpha_id: &str) -> Option<Value> {
    if let Some(a) = state
        .brain_alphas
        .read()
        .await
        .iter()
        .find(|x| x["alphaId"].as_str() == Some(alpha_id))
        .cloned()
    {
        return Some(a);
    }
    if *state.signed_in.read().await
        && let Ok(raw) = state
            .brain
            .get_json::<Value>(&format!("/alphas/{alpha_id}"))
            .await
        && raw["id"].as_str() == Some(alpha_id)
    {
        let mapped = map_brain_alpha(&raw);
        state.brain_alphas.write().await.insert(0, mapped.clone());
        return Some(mapped);
    }
    None
}

async fn api_vault_alpha_detail(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(a) = lookup_alpha(&state, &alpha_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Alpha not found" })),
        );
    };
    let checks = a.get("checks").cloned().unwrap_or_else(|| json!([]));
    (
        StatusCode::OK,
        Json(json!({
            "alphaId": alpha_id,
            "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{alpha_id}"),
            "expression": a["expression"],
            "sharpe": a["sharpe"],
            "settings": {
                "instrumentType": "EQUITY",
                "region": a["region"],
                "universe": a["universe"],
                "delay": a["delay"],
                "decay": a["decay"],
                "neutralization": a["neutralization"],
                "truncation": a["truncation"],
                "pasteurization": a.get("pasteurization").cloned().unwrap_or(Value::Null),
                "unitHandling": a.get("unitHandling").cloned().unwrap_or(Value::Null),
                "nanHandling": a.get("nanHandling").cloned().unwrap_or(Value::Null),
                "maxTrade": a["maxTrade"],
                "language": "FASTEXPR",
                "visualization": false
            },
            "checks": checks
        })),
    )
}

async fn api_vault_alpha_pnl(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let known = lookup_alpha(&state, &alpha_id).await.is_some();
    if *state.signed_in.read().await {
        let pnl_key = format!("pnl:{alpha_id}");
        let pnl_json = if let Some(cached) = state.sync.cache_get_json(&pnl_key).await {
            Some(cached)
        } else {
            let path = format!("/alphas/{alpha_id}/recordsets/pnl");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    if v.get("records").and_then(|r| r.as_array()).is_some_and(|a| !a.is_empty()) {
                        state.sync.cache_set_json(&pnl_key, &v).await;
                    }
                    Some(v)
                }
                Err(_) => None,
            }
        };
        if let Some(v) = pnl_json
            && let Some(records) = v.get("records").and_then(|r| r.as_array())
        {
            let mut dates = Vec::with_capacity(records.len());
            let mut pnl = Vec::with_capacity(records.len());
            for row in records {
                if let (Some(d), Some(p)) = (row[0].as_str(), row[1].as_f64()) {
                    dates.push(d.to_string());
                    pnl.push(p);
                }
            }
            if !dates.is_empty() {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "dates": dates,
                        "days": dates.len(),
                        "pnl": pnl,
                        "problem": null
                    })),
                );
            }
        }
    }
    if known {
        // The alpha exists but BRAIN returned no PnL series for it.
        return (
            StatusCode::OK,
            Json(json!({
                "dates": [],
                "days": 0,
                "pnl": [],
                "problem": "No PnL data available for this alpha"
            })),
        );
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "Alpha not found" })),
    )
}

async fn api_alpha_info(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(a) = lookup_alpha(&state, &alpha_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Alpha not found" })),
        );
    };
    let full_name = state.full_name.read().await.clone();
    let classifications: Vec<Value> = a["classifications"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str())
                .map(|c| {
                    let id = c.split(':').next().unwrap_or(c);
                    json!({ "id": id, "name": id })
                })
                .collect()
        })
        .unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "alphaId": alpha_id,
            "author": if full_name.is_empty() { Value::Null } else { json!(full_name) },
            "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{alpha_id}"),
            "category": a.get("category").cloned().unwrap_or(Value::Null),
            "children": [],
            "classifications": classifications,
            "code": a["expression"],
            "color": a.get("color").cloned().unwrap_or(Value::Null),
            "combo": null,
            "dateCreated": a["dateCreated"],
            "dateModified": a.get("dateModified").cloned().unwrap_or(Value::Null),
            "description": a.get("description").cloned().unwrap_or(Value::Null),
            "grade": a.get("grade").cloned().unwrap_or(Value::Null),
            "name": a["name"],
            "periods": {
                "IS": {
                    "sharpe": a["sharpe"],
                    "fitness": a["fitness"],
                    "turnover": a["turnover"],
                    "returns": a["returns"],
                    "drawdown": a["drawdown"],
                    "margin": a["margin"]
                }
            },
            "pyramidThemes": null,
            "selection": null,
            "settingLabels": {},
            "settings": {
                "region": a["region"],
                "delay": a["delay"],
                "universe": a["universe"],
                "decay": a["decay"],
                "neutralization": a["neutralization"],
                "truncation": a["truncation"]
            },
            "stage": a.get("stage").cloned().unwrap_or_else(|| json!("IS")),
            "status": a["status"],
            "tags": a.get("tags").cloned().unwrap_or_else(|| json!([])),
            "themes": [],
            "type": a["type"]
        })),
    )
}

async fn api_vault_alphas_group(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let submitted_filter = req.get("submitted").and_then(|v| v.as_bool());
    let mut map: std::collections::BTreeMap<(String, i64, String), usize> =
        std::collections::BTreeMap::new();
    for a in real.iter() {
        if let Some(sub) = submitted_filter {
            let is_active = a["status"].as_str() == Some("ACTIVE");
            if sub != is_active {
                continue;
            }
        }
        let r = a["region"].as_str().unwrap_or("USA").to_string();
        let d = a["delay"].as_i64().unwrap_or(1);
        let u = a["universe"].as_str().unwrap_or("TOP3000").to_string();
        *map.entry((r, d, u)).or_insert(0) += 1;
    }
    let groups: Vec<Value> = map
        .into_iter()
        .map(|((region, delay, universe), count)| {
            json!({
                "key": format!("{region} D{delay} {universe}"),
                "region": region,
                "delay": delay,
                "universe": universe,
                "count": count
            })
        })
        .collect();
    Json(json!({ "groups": groups }))
}

async fn api_vault_after_cost(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let wanted: std::collections::HashSet<String> = req
        .get("alphaIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut figures = serde_json::Map::new();
    for a in real.iter() {
        let Some(id) = a["alphaId"].as_str() else {
            continue;
        };
        if !wanted.is_empty() && !wanted.contains(id) {
            continue;
        }
        let sharpe = a["sharpe"].as_f64().unwrap_or(0.0);
        let turnover = a["turnover"].as_f64().unwrap_or(0.0);
        let returns = a["returns"].as_f64().unwrap_or(0.0);
        let cost_drag = turnover * 252.0 * 0.0005;
        let ac_returns = returns - cost_drag;
        let ac_sharpe = if returns.abs() > 1e-6 {
            (sharpe * (ac_returns / returns)).max(-10.0)
        } else {
            sharpe
        };
        figures.insert(
            id.to_string(),
            json!({
                "sharpe": (ac_sharpe * 100.0).round() / 100.0,
                "returns": (ac_returns * 10000.0).round() / 10000.0
            }),
        );
    }
    Json(json!({ "figures": Value::Object(figures) }))
}

async fn api_vault_submittable(State(state): State<Arc<AppState>>) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    if !real.is_empty() {
        let to_sub_card = |a: &Value| {
            let aid = a["alphaId"].as_str().unwrap_or("");
            json!({
                "alphaId": a["alphaId"],
                "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{aid}"),
                "expression": a["expression"],
                "dateCreated": a["dateCreated"],
                "sharpe": a["sharpe"],
                "fitness": a["fitness"],
                "turnover": a["turnover"],
                "returns": a["returns"],
                "drawdown": a["drawdown"],
                "margin": a["margin"],
                "pnl": [],
                "checks": a.get("checks").cloned().unwrap_or_else(|| json!([])),
                "settings": {
                    "region": a["region"],
                    "delay": a["delay"],
                    "universe": a["universe"],
                    "decay": a["decay"],
                    "neutralization": a["neutralization"],
                    "truncation": a["truncation"],
                    "maxTrade": a["maxTrade"],
                    "maxPosition": a["maxPosition"]
                }
            })
        };
        let subs: Vec<Value> = real
            .iter()
            .filter(|a| a["submittable"].as_bool() == Some(true))
            .map(to_sub_card)
            .collect();
        let near: Vec<Value> = real
            .iter()
            .filter(|a| {
                a["submittable"].as_bool() != Some(true)
                    && a["sharpe"].as_f64().unwrap_or(0.0) >= 1.1
            })
            .take(10)
            .map(to_sub_card)
            .collect();
        let total = subs.len();
        let near_count = near.len();
        return Json(json!({
            "alphas": subs,
            "shortlist": subs.iter().take(5).cloned().collect::<Vec<_>>(),
            "nearMissAlphas": near,
            "nearMisses": near_count,
            "heldOutFailed": 0,
            "correlatedPruned": 0,
            "unvalidated": 0,
            "implausibleHidden": 0,
            "total": total
        }));
    }
    Json(json!({
        "alphas": [],
        "shortlist": [],
        "nearMissAlphas": [],
        "nearMisses": 0,
        "heldOutFailed": 0,
        "correlatedPruned": 0,
        "unvalidated": 0,
        "implausibleHidden": 0,
        "total": 0
    }))
}

async fn api_alphas_tags(State(state): State<Arc<AppState>>) -> Json<Value> {
    let mut tags: Vec<String> = Vec::new();
    for alpha in state.brain_alphas.read().await.iter() {
        if let Some(arr) = alpha["tags"].as_array() {
            for tag in arr.iter().filter_map(|t| t.as_str()) {
                if !tags.iter().any(|t| t == tag) {
                    tags.push(tag.to_string());
                }
            }
        }
    }
    tags.sort();
    Json(json!(tags))
}

async fn api_portfolio_members(State(state): State<Arc<AppState>>) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let members: Vec<Value> = real
        .iter()
        .filter(|a| a["status"].as_str() == Some("ACTIVE") || a["dateSubmitted"].is_string())
        .cloned()
        .map(|mut m| {
            let mt = m["maxTrade"].as_str() == Some("ON");
            let mp = m["maxPosition"].as_str() == Some("ON");
            let inv = match (mt, mp) {
                (true, true) => "both",
                (true, false) => "max_trade",
                (false, true) => "max_position",
                (false, false) => "none",
            };
            if let Some(obj) = m.as_object_mut() {
                obj.entry("investability").or_insert(json!(inv));
            }
            m
        })
        .collect();
    Json(json!({ "members": members }))
}

async fn api_portfolio_compute(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let requested_ids: std::collections::HashSet<String> = body
        .get("alpha_ids")
        .or_else(|| body.get("alphaIds"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let cost_bps = body
        .get("cost_bps")
        .or_else(|| body.get("costBps"))
        .and_then(|v| v.as_f64())
        .unwrap_or(5.0);
    let subs: Vec<Value> = {
        let real = state.brain_alphas.read().await;
        real.iter()
            .filter(|a| {
                if !requested_ids.is_empty() {
                    a["alphaId"]
                        .as_str()
                        .is_some_and(|id| requested_ids.contains(id))
                } else {
                    a["status"].as_str() == Some("ACTIVE") || a["dateSubmitted"].is_string()
                }
            })
            .cloned()
            .collect()
    };
    let count = subs.len();
    let ids: Vec<String> = subs
        .iter()
        .filter_map(|a| a["alphaId"].as_str().map(str::to_string))
        .collect();

    let avg = |key: &str| -> f64 {
        if count == 0 {
            return 0.0;
        }
        let sum: f64 = subs.iter().filter_map(|a| a[key].as_f64()).sum();
        ((sum / count as f64) * 10000.0).round() / 10000.0
    };

    // Collect each alpha's sorted (date, cumulative_pnl) series, then forward-fill across the union
    // of all dates so market-holiday differences never create artificial downward PnL spikes.
    let mut alpha_series: Vec<Vec<(String, f64)>> = Vec::new();
    let mut all_dates: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    if *state.signed_in.read().await && !ids.is_empty() {
        let mut uncached: Vec<String> = Vec::new();
        for id in ids.iter().take(40) {
            let pnl_key = format!("pnl:{id}");
            if let Some(v) = state.sync.cache_get_json(&pnl_key).await
                && let Some(records) = v["records"].as_array()
            {
                let mut pts: Vec<(String, f64)> = records
                    .iter()
                    .filter_map(|row| Some((row[0].as_str()?.to_string(), row[1].as_f64()?)))
                    .collect();
                pts.sort_by(|a, b| a.0.cmp(&b.0));
                if !pts.is_empty() {
                    for (d, _) in &pts {
                        all_dates.insert(d.clone());
                    }
                    alpha_series.push(pts);
                }
            } else {
                uncached.push(id.clone());
            }
        }

        if !uncached.is_empty() && state.brain.cooldown_remaining_secs().await.is_none() {
            for id in uncached.into_iter().take(12) {
                if state.brain.cooldown_remaining_secs().await.is_some() {
                    break;
                }
                let path = format!("/alphas/{id}/recordsets/pnl");
                if let Ok(v) = state.brain.get_json::<Value>(&path).await
                    && let Some(records) = v["records"].as_array()
                {
                    let mut pts: Vec<(String, f64)> = records
                        .iter()
                        .filter_map(|row| Some((row[0].as_str()?.to_string(), row[1].as_f64()?)))
                        .collect();
                    pts.sort_by(|a, b| a.0.cmp(&b.0));
                    if !pts.is_empty() {
                        state.sync.cache_set_json(&format!("pnl:{id}"), &v).await;
                        for (d, _) in &pts {
                            all_dates.insert(d.clone());
                        }
                        alpha_series.push(pts);
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            }
        }
    }

    let dates: Vec<String> = all_dates.into_iter().collect();
    let mut cursors: Vec<usize> = vec![0; alpha_series.len()];
    let mut last_vals: Vec<f64> = vec![0.0; alpha_series.len()];
    let mut curve: Vec<f64> = Vec::with_capacity(dates.len());
    for d in &dates {
        let mut day_sum = 0.0;
        for (i, series) in alpha_series.iter().enumerate() {
            while cursors[i] < series.len() && series[cursors[i]].0.as_str() <= d.as_str() {
                last_vals[i] = series[cursors[i]].1;
                cursors[i] += 1;
            }
            day_sum += last_vals[i];
        }
        curve.push(day_sum);
    }

    let avg_turnover = avg("turnover");
    // Daily turnover * ~252 trading days * cost_bps / 10_000 gives approximate annual cost drag.
    let annual_cost_drag = (cost_bps / 10_000.0) * avg_turnover * 252.0;
    let cost_scale = if avg("returns").abs() > 1e-6 {
        ((avg("returns") - annual_cost_drag) / avg("returns")).clamp(0.35, 1.0)
    } else {
        (1.0 - annual_cost_drag).clamp(0.35, 1.0)
    };
    let after_cost_curve: Vec<f64> = curve.iter().map(|v| v * cost_scale).collect();
    let days = dates.len();
    let total_pnl = curve.last().copied().unwrap_or(0.0);
    let total_after_cost_pnl = after_cost_curve.last().copied().unwrap_or(0.0);

    // Group combined daily PnL deltas by calendar year to populate the Yearly breakdown table.
    let mut yearly: Vec<Value> = Vec::new();
    if !dates.is_empty() {
        let mut by_year: std::collections::BTreeMap<String, Vec<usize>> =
            std::collections::BTreeMap::new();
        for (idx, d) in dates.iter().enumerate() {
            if let Some(y) = d.get(..4) {
                by_year.entry(y.to_string()).or_default().push(idx);
            }
        }
        let book_size = 20_000_000.0;
        let round4 = |x: f64| (x * 10_000.0).round() / 10_000.0;
        for (year_str, idxs) in by_year {
            let Ok(year_num) = year_str.parse::<i64>() else {
                continue;
            };
            let Some(&first_i) = idxs.first() else {
                continue;
            };
            let Some(&last_i) = idxs.last() else {
                continue;
            };
            let prev_cum = if first_i > 0 { curve[first_i - 1] } else { 0.0 };
            let year_pnl = curve[last_i] - prev_cum;
            let mut daily_rets: Vec<f64> = Vec::with_capacity(idxs.len());
            let mut peak = 0.0_f64;
            let mut max_dd = 0.0_f64;
            for &i in &idxs {
                let p = if i > 0 { curve[i - 1] } else { 0.0 };
                daily_rets.push((curve[i] - p) / (book_size * 0.5));
                let rel = curve[i] - prev_cum;
                peak = peak.max(rel);
                let dd = (peak - rel) / (book_size * 0.5);
                if dd > max_dd {
                    max_dd = dd;
                }
            }
            let n = daily_rets.len().max(1) as f64;
            let mean = daily_rets.iter().sum::<f64>() / n;
            let var = daily_rets
                .iter()
                .map(|r| (r - mean).powi(2))
                .sum::<f64>()
                / n;
            let std = var.sqrt();
            let yr_sharpe = if std > 1e-9 {
                (mean / std) * (252.0_f64).sqrt()
            } else {
                avg("sharpe")
            };
            let yr_ret = year_pnl / (book_size * 0.5);
            yearly.push(json!({
                "year": year_num,
                "days": idxs.len(),
                "sharpe": round4(yr_sharpe),
                "fitness": round4(avg("fitness")),
                "turnover": round4(avg_turnover),
                "returns": round4(yr_ret),
                "drawdown": round4(max_dd),
                "margin": round4(avg("margin")),
                "pnl": year_pnl.round()
            }));
        }
    }

    let in_sample_period = match (dates.first(), dates.last()) {
        (Some(start), Some(end)) => json!({ "start": start, "end": end }),
        _ => Value::Null,
    };

    let in_sample_stats = json!({
        "days": days,
        "sharpe": avg("sharpe"),
        "fitness": avg("fitness"),
        "turnover": avg("turnover"),
        "returns": avg("returns"),
        "drawdown": avg("drawdown"),
        "margin": avg("margin"),
        "pnl": total_pnl
    });
    let net_stats = json!({
        "days": days,
        "sharpe": (avg("sharpe") * cost_scale * 10000.0).round() / 10000.0,
        "fitness": (avg("fitness") * cost_scale * 10000.0).round() / 10000.0,
        "turnover": avg("turnover"),
        "returns": (avg("returns") * cost_scale * 10000.0).round() / 10000.0,
        "drawdown": avg("drawdown"),
        "margin": avg("margin"),
        "pnl": total_after_cost_pnl
    });
    let empty_stats = json!({
        "days": 0,
        "sharpe": 0.0,
        "fitness": 0.0,
        "turnover": 0.0,
        "returns": 0.0,
        "drawdown": 0.0,
        "margin": 0.0,
        "pnl": 0.0
    });
    Json(json!({
        "alphas": count,
        "ids": ids,
        "dates": dates,
        "curve": curve,
        "afterCostCurve": after_cost_curve,
        "correlation": [],
        "measuredPairs": 0,
        "missing": [],
        "highest": null,
        "lowest": null,
        "topPairs": [],
        "periods": { "inSample": in_sample_period, "train": null, "test": null },
        "stats": { "inSample": in_sample_stats, "train": empty_stats.clone(), "test": empty_stats.clone() },
        "afterCost": { "inSample": net_stats, "train": empty_stats.clone(), "test": empty_stats },
        "testStart": null,
        "yearly": yearly,
        "problem": null
    }))
}

async fn api_catalog_scopes(State(state): State<Arc<AppState>>) -> Json<Value> {
    let markets = state.brain_markets.read().await;
    if !markets.is_empty() {
        let scopes: Vec<Value> = markets
            .iter()
            .filter(|m| m["fields"].as_u64().unwrap_or(0) > 0)
            .map(|m| {
                json!({
                    "region": m["region"],
                    "delay": m["delay"],
                    "universe": m["universe"],
                    "instrument_type": m.get("instrument_type").and_then(|v| v.as_str()).unwrap_or("EQUITY"),
                    "fields": m["fields"],
                    "synced_at": unix_timestamp_string()
                })
            })
            .collect();
        if !scopes.is_empty() {
            return Json(json!(scopes));
        }
    }
    let fields_cnt = *state.brain_fields_total.read().await;
    if fields_cnt > 0 {
        let first = state.brain_fields.read().await.first().cloned();
        let region = first
            .as_ref()
            .and_then(|f| f["region"].as_str())
            .unwrap_or("USA");
        let delay = first
            .as_ref()
            .and_then(|f| f["delay"].as_i64())
            .unwrap_or(1);
        let universe = first
            .as_ref()
            .and_then(|f| f["universe"].as_str())
            .unwrap_or("TOP3000");
        return Json(json!([
            {
                "region": region,
                "delay": delay,
                "universe": universe,
                "instrument_type": "EQUITY",
                "fields": fields_cnt,
                "synced_at": unix_timestamp_string()
            }
        ]));
    }
    Json(json!([]))
}

async fn api_catalog_size(State(state): State<Arc<AppState>>) -> Json<Value> {
    let used_bytes: i64 = sqlx::query_scalar(
        "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
    )
    .fetch_one(state.db.pool())
    .await
    .unwrap_or(0);
    Json(json!({ "used_bytes": used_bytes }))
}

async fn api_catalog_markets(State(state): State<Arc<AppState>>) -> Json<Value> {
    let markets = state.brain_markets.read().await;
    if !markets.is_empty() {
        return Json(json!(markets.clone()));
    }
    Json(json!([]))
}

async fn api_catalog_sync_all(State(state): State<Arc<AppState>>) -> Json<Value> {
    let already_running = state
        .sync_progress
        .read()
        .await
        .as_ref()
        .and_then(|p| p["status"].as_str())
        == Some("RUNNING");
    if *state.signed_in.read().await && !already_running {
        *state.sync_progress.write().await = Some(json!({
            "status": "RUNNING",
            "totalMarkets": 0,
            "doneMarkets": 0,
            "currentMarket": "Starting sync...",
            "elapsedSeconds": 0,
            "etaSeconds": null,
            "percent": 0
        }));
        state
            .engine
            .emit("sync", state.sync_progress.read().await.clone().unwrap_or(Value::Null));
        let st = state.clone();
        tokio::spawn(async move {
            fetch_brain_account_data(&st).await;
            st.engine.emit(
                "sync",
                st.sync_progress.read().await.clone().unwrap_or(Value::Null),
            );
        });
    }
    Json(json!({
        "taskId": "catalog-sync",
        "runId": 1
    }))
}

async fn api_catalog_sync_progress(State(state): State<Arc<AppState>>) -> Json<Value> {
    let guard = state.sync_progress.read().await;
    if let Some(ref val) = *guard {
        return Json(val.clone());
    }
    Json(json!({
        "status": "IDLE",
        "totalMarkets": 0,
        "doneMarkets": 0,
        "currentMarket": null,
        "elapsedSeconds": 0,
        "etaSeconds": null,
        "percent": 0
    }))
}

async fn api_catalog_counts(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ds = state.brain_datasets.read().await.len();
    let tot_f = *state.brain_fields_total.read().await;
    let fields = if tot_f > 0 {
        tot_f
    } else {
        state.brain_fields.read().await.len()
    };
    let ops = state.brain_operators.read().await.len();
    Json(json!({
        "datasets": ds,
        "fields": fields,
        "operators": ops
    }))
}

async fn api_catalog_stats(State(state): State<Arc<AppState>>) -> Json<Value> {
    let fields = state.brain_fields.read().await;
    let mut coverages: Vec<f64> = fields
        .iter()
        .filter_map(|f| f["coverage"].as_f64())
        .collect();
    coverages.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let alpha_counts: Vec<i64> = fields
        .iter()
        .filter_map(|f| f["alpha_count"].as_i64().or_else(|| f["alphaCount"].as_i64()))
        .collect();
    Json(json!({
        "date_added": [],
        "alpha_count_min": alpha_counts.iter().min().copied().unwrap_or(0),
        "alpha_count_max": alpha_counts.iter().max().copied().unwrap_or(0),
        "coverage_min": coverages.first().copied().unwrap_or(0.0),
        "coverage_median": if coverages.is_empty() { 0.0 } else { coverages[coverages.len() / 2] },
        "coverage_max": coverages.last().copied().unwrap_or(0.0)
    }))
}

async fn fetch_and_store_brain_session(
    state: &Arc<AppState>,
    email_fallback: &str,
    password_opt: Option<String>,
    body_opt: Option<Value>,
) {
    let mut user_id: Option<String> = None;
    let mut full_name = String::new();
    let mut email = email_fallback.to_string();
    let mut perms: Vec<String> = Vec::new();

    if let Some(body) = body_opt {
        if let Some(uid) = body
            .get("user")
            .and_then(|u| u.get("id"))
            .and_then(|v| v.as_str())
        {
            user_id = Some(uid.to_string());
        }
        if let Some(arr) = body.get("permissions").and_then(|v| v.as_array()) {
            perms = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
    }

    if let Ok(u) = state.brain.get_json::<Value>("/users/self").await {
        if let Some(id) = u.get("id").and_then(|v| v.as_str()) {
            user_id = Some(id.to_string());
        }
        if let Some(em) = u.get("email").and_then(|v| v.as_str()) {
            email = em.to_string();
        }
        let first = u.get("firstName").and_then(|v| v.as_str()).unwrap_or("");
        let last = u.get("lastName").and_then(|v| v.as_str()).unwrap_or("");
        let joined = format!("{} {}", first, last).trim().to_string();
        if !joined.is_empty() {
            full_name = joined;
        }
    }

    if full_name.is_empty() && !email.is_empty() {
        full_name = email.split('@').next().unwrap_or("Trader").to_string();
    }

    let final_pw = match password_opt {
        Some(p) if !p.is_empty() => Some(p),
        _ => state.password.read().await.clone(),
    };

    let prev_email = state.email.read().await.clone();
    let switched_account = !prev_email.is_empty() && !prev_email.eq_ignore_ascii_case(&email);
    if switched_account {
        state.brain_alphas.write().await.clear();
        state.brain_datasets.write().await.clear();
        state.brain_fields.write().await.clear();
        state.brain_operators.write().await.clear();
        state.brain_markets.write().await.clear();
        *state.brain_fields_total.write().await = 0;
        state.sync.clear_local_data().await;
    }

    let is_tutorial_only = perms.len() == 1 && perms[0] == "TUTORIAL";
    *state.sims_limit.write().await = if is_tutorial_only { 400 } else { 5000 };
    *state.signed_in.write().await = true;
    *state.email.write().await = email.clone();
    *state.password.write().await = final_pw.clone();
    *state.user_id.write().await = user_id.clone();
    *state.full_name.write().await = full_name.clone();
    *state.permissions.write().await = perms.clone();
    *state.verification_url.write().await = None;

    write_saved_session(&state.data_dir, state.secrets.as_deref(), &SavedSession {
        email,
        password: final_pw,
        user_id,
        full_name,
        permissions: perms,
    });

    state
        .engine
        .emit("session", json!({ "signedIn": true }));
    state.engine.clone().dispatch(state).await;

    // Fetch real alphas, datasets, and fields from WorldQuant BRAIN in background
    let st = state.clone();
    tokio::spawn(async move {
        fetch_brain_account_data(&st).await;
    });
}

fn alpha_submittable_tier(a: &Value) -> &'static str {
    let failed_len = a["failedChecks"].as_array().map(|v| v.len()).unwrap_or(0);
    let has_fail_in_checks = a["checks"].as_array().is_some_and(|arr| {
        arr.iter().any(|c| {
            let r = c["result"].as_str().unwrap_or("");
            r == "FAIL" || r == "ERROR"
        })
    });
    if failed_len > 0 || has_fail_in_checks {
        return "unsubmittable";
    }
    let is_sub = a["submittable"].as_bool() == Some(true)
        || a["status"].as_str() == Some("ACTIVE")
        || a["dateSubmitted"].as_str().is_some_and(|s| !s.is_empty());
    if !is_sub {
        return "unsubmittable";
    }
    let is_power_pool = a["isPowerPoolLab"].as_bool() == Some(true)
        || a["powerPoolCorrelation"].as_f64().is_some_and(|c| c < 0.7)
        || a["classifications"].as_array().is_some_and(|arr| {
            arr.iter().any(|c| {
                c.as_str()
                    .or_else(|| c["id"].as_str())
                    .is_some_and(|s| s.to_ascii_lowercase().contains("power"))
            })
        })
        || a["checks"].as_array().is_some_and(|arr| {
            arr.iter().any(|c| {
                c["name"].as_str() == Some("POWER_POOL_CORRELATION")
                    && c["result"].as_str() == Some("PASS")
            })
        });
    if is_power_pool {
        "power-pool"
    } else {
        "regular"
    }
}

fn map_brain_alpha(raw: &Value) -> Value {
    let id = raw["id"].as_str().unwrap_or("").to_string();
    let settings = &raw["settings"];
    let regular = &raw["regular"];
    let is_stats = &raw["is"];
    let train = &raw["train"];
    let test = &raw["test"];
    let checks = is_stats
        .get("checks")
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    let failed_checks: Vec<Value> = checks
        .iter()
        .filter(|c| {
            let r = c["result"].as_str().unwrap_or("");
            r == "FAIL" || r == "ERROR"
        })
        .filter_map(|c| c["name"].as_str().map(|s| json!(s)))
        .collect();
    let has_fail = !failed_checks.is_empty();
    let pending = checks
        .iter()
        .any(|c| c["result"].as_str() == Some("PENDING"));
    let status = raw["status"].as_str().unwrap_or("UNSUBMITTED");
    let submittable = status == "UNSUBMITTED" && !checks.is_empty() && !has_fail;
    let sharpe = is_stats["sharpe"].as_f64().unwrap_or(0.0);
    let drawdown = is_stats["drawdown"].as_f64().unwrap_or(0.0);
    let returns = is_stats["returns"].as_f64().unwrap_or(0.0);
    let calmar = if drawdown.abs() > 1e-6 {
        (returns / drawdown * 100.0).round() / 100.0
    } else {
        0.0
    };
    let classifications: Vec<Value> = raw["classifications"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c["id"].as_str().map(|s| json!(s)))
                .collect()
        })
        .unwrap_or_default();
    let expr = regular["code"].as_str().unwrap_or("").to_string();
    let name = raw["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| id.clone());
    json!({
        "alphaId": id,
        "name": name,
        "expression": expr,
        "type": raw["type"].as_str().unwrap_or("REGULAR"),
        "status": status,
        "dateCreated": raw["dateCreated"],
        "dateSubmitted": raw["dateSubmitted"],
        "region": settings["region"].as_str().unwrap_or("USA"),
        "delay": settings["delay"].as_i64().unwrap_or(1),
        "universe": settings["universe"].as_str().unwrap_or("TOP3000"),
        "neutralization": settings["neutralization"].as_str().unwrap_or("SUBINDUSTRY"),
        "decay": settings["decay"].as_i64().unwrap_or(0),
        "truncation": settings["truncation"].as_f64().unwrap_or(0.08),
        "maxTrade": settings["maxTrade"].as_str().unwrap_or("OFF"),
        "maxPosition": settings["maxPosition"].as_str().unwrap_or("OFF"),
        "operatorCount": regular["operatorCount"].as_i64().unwrap_or(1),
        "classifications": classifications,
        "tags": raw["tags"],
        "pyramids": [],
        "sharpe": sharpe,
        "fitness": is_stats["fitness"].as_f64().unwrap_or(0.0),
        "turnover": is_stats["turnover"].as_f64().unwrap_or(0.0),
        "returns": returns,
        "drawdown": drawdown,
        "margin": is_stats["margin"].as_f64().unwrap_or(0.0),
        "calmar": calmar,
        "trainSharpe": train["sharpe"].as_f64(),
        "testSharpe": test["sharpe"].as_f64(),
        "longCount": is_stats["longCount"].as_i64().unwrap_or(0),
        "shortCount": is_stats["shortCount"].as_i64().unwrap_or(0),
        "submittable": submittable,
        "failedChecks": failed_checks,
        "pending": pending,
        "hasPnl": true,
        "checks": checks
    })
}

fn resolve_choices(node: &Value, settings: &serde_json::Map<String, Value>) -> Vec<Value> {
    if let Some(arr) = node.as_array() {
        return arr.iter().filter(|c| c.is_object()).cloned().collect();
    }
    if let Some(obj) = node.as_object() {
        for (parent_field, branches) in obj {
            let Some(branches_obj) = branches.as_object() else {
                continue;
            };
            let Some(chosen) = settings.get(parent_field) else {
                continue;
            };
            let key = match chosen {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                other => other.to_string(),
            };
            if let Some(subtree) = branches_obj.get(&key) {
                return resolve_choices(subtree, settings);
            }
            return vec![];
        }
    }
    vec![]
}

fn extract_offered_markets(opts: &Value) -> Vec<(String, i64, String)> {
    let mut children = opts["actions"]["POST"]["settings"]["children"]
        .as_object()
        .cloned()
        .unwrap_or_default();

    if let Some(type_choices) = opts["actions"]["POST"]["type"]["choices"].as_array() {
        for tc in type_choices {
            if tc["value"].as_str() == Some("REGULAR")
                && let Some(over) = tc["settings"]["children"].as_object()
            {
                for (k, v) in over {
                    children.insert(k.clone(), v.clone());
                }
            }
        }
    }

    let mut markets = Vec::new();
    let mut base = serde_json::Map::new();
    base.insert("instrumentType".into(), json!("EQUITY"));

    let region_node = children
        .get("region")
        .and_then(|n| n.get("choices"))
        .unwrap_or(&Value::Null);
    for r_choice in resolve_choices(region_node, &base) {
        let Some(region) = r_choice["value"].as_str().map(str::to_string) else {
            continue;
        };
        if region == "ALL" {
            continue;
        }
        let mut with_region = base.clone();
        with_region.insert("region".into(), json!(region));

        let delay_node = children
            .get("delay")
            .and_then(|n| n.get("choices"))
            .unwrap_or(&Value::Null);
        let delays = resolve_choices(delay_node, &with_region);
        let delay_vals: Vec<i64> = if delays.is_empty() {
            vec![1]
        } else {
            delays.iter().filter_map(|d| d["value"].as_i64()).collect()
        };

        for delay in delay_vals {
            let mut with_delay = with_region.clone();
            with_delay.insert("delay".into(), json!(delay));

            let univ_node = children
                .get("universe")
                .and_then(|n| n.get("choices"))
                .unwrap_or(&Value::Null);
            for u_choice in resolve_choices(univ_node, &with_delay) {
                if let Some(univ) = u_choice["value"].as_str().map(str::to_string) {
                    markets.push((region.clone(), delay, univ));
                }
            }
        }
    }
    markets
}

async fn refresh_account_snapshot(state: &Arc<AppState>) {
    let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
    if let (Ok(unsub), Ok(sub)) = tokio::join!(
        state
            .brain
            .get_json::<Value>("/users/self/alphas?status=UNSUBMITTED&limit=1&offset=0"),
        state
            .brain
            .get_json::<Value>("/users/self/alphas?status=ACTIVE&limit=1&offset=0"),
    ) {
        let u_cnt = unsub["count"].as_u64().unwrap_or(0);
        let s_cnt = sub["count"].as_u64().unwrap_or(0);
        if u_cnt > 0 || s_cnt > 0 {
            state
                .sync
                .cache_set_json(
                    &format!("alphas_counts:{uid}"),
                    &json!({ "unsubmitted": u_cnt, "submitted": s_cnt }),
                )
                .await;
        }
    }
    if let Ok(v) = state
        .brain
        .get_json::<Value>("/users/self/activities/simulations")
        .await
    {
        state
            .sync
            .cache_set_json(&format!("sim_activity:{uid}"), &v)
            .await;
        let (today_str, _) = eastern_date_and_reset_secs();
        let mut used_today = 0;
        if let Some(arr) = v["records"]["records"].as_array() {
            for row in arr {
                if row[0].as_str() == Some(today_str.as_str()) {
                    used_today = row[1].as_i64().unwrap_or(0);
                }
            }
        }
        *state.sims_used_today.write().await = used_today;
    }
    if let Ok(v) = state
        .brain
        .get_json::<Value>("/users/self/activities/pyramid-alphas")
        .await
        && v["pyramids"].as_array().is_some_and(|a| !a.is_empty())
    {
        state
            .sync
            .cache_set_json(&format!("pyramid_alphas:{uid}"), &v)
            .await;
    }
    if state.brain_operators.read().await.is_empty()
        && let Ok(v) = state.brain.get_json::<Value>("/operators").await
    {
        let ops_vec = if let Some(arr) = v.as_array() {
            arr.clone()
        } else if let Some(arr) = v["results"].as_array() {
            arr.clone()
        } else {
            vec![]
        };
        if !ops_vec.is_empty() {
            let _ = state.sync.persist_operators(&ops_vec).await;
            *state.brain_operators.write().await = ops_vec;
        }
    }
}

async fn fetch_brain_account_data(state: &Arc<AppState>) {
    let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
    if let (Ok(unsub), Ok(sub)) = tokio::join!(
        state
            .brain
            .get_json::<Value>("/users/self/alphas?status=UNSUBMITTED&limit=1&offset=0"),
        state
            .brain
            .get_json::<Value>("/users/self/alphas?status=ACTIVE&limit=1&offset=0"),
    ) {
        let u_cnt = unsub["count"].as_u64().unwrap_or(0);
        let s_cnt = sub["count"].as_u64().unwrap_or(0);
        if u_cnt > 0 || s_cnt > 0 {
            state
                .sync
                .cache_set_json(
                    &format!("alphas_counts:{uid}"),
                    &json!({ "unsubmitted": u_cnt, "submitted": s_cnt }),
                )
                .await;
        }
    }

    let mut all_alphas = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let mut sync_error: Option<String> = None;

    // Fetch all submitted alphas (ACTIVE) first, then up to 1,000 recent UNSUBMITTED alphas
    // without exceeding BRAIN's 1,000-offset window.
    for query in [
        "status=ACTIVE",
        "status=ACTIVE&type=SUPER",
        "status=UNSUBMITTED",
    ] {
        for page in 0..10 {
            let offset = page * 100;
            let path = format!("/users/self/alphas?{query}&limit=100&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    if let Some(arr) = v["results"].as_array() {
                        if arr.is_empty() {
                            break;
                        }
                        for item in arr {
                            let mapped = map_brain_alpha(item);
                            if let Some(id) = mapped["alphaId"].as_str()
                                && seen_ids.insert(id.to_string())
                            {
                                all_alphas.push(mapped);
                            }
                        }
                        if arr.len() < 100 {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!(query, offset, error = %e, "alpha pagination stopped");
                    sync_error = Some(e.to_string());
                    break;
                }
            }
        }
    }
    let alphas_count = all_alphas.len();
    if !all_alphas.is_empty()
        && let Err(e) = state.sync.persist_alphas(&all_alphas).await
    {
        tracing::warn!(error = %e, "failed to persist alphas to sqlite");
    }
    if sync_error.is_none() || !all_alphas.is_empty() {
        *state.brain_alphas.write().await = all_alphas;
    }

    // Discover all account regions, delays, and universes from OPTIONS /simulations
    let mut discovered_markets = match state.brain.options_json::<Value>("/simulations").await {
        Ok(opts) => extract_offered_markets(&opts),
        Err(_) => vec![],
    };

    if discovered_markets.is_empty() {
        let alphas_guard = state.brain_alphas.read().await;
        for a in alphas_guard.iter() {
            let r = a["region"].as_str().unwrap_or("USA").to_string();
            let d = a["delay"].as_i64().unwrap_or(1);
            let u = a["universe"].as_str().unwrap_or("TOP3000").to_string();
            if !discovered_markets.contains(&(r.clone(), d, u.clone())) {
                discovered_markets.push((r, d, u));
            }
        }
    }
    if discovered_markets.is_empty() {
        discovered_markets.push(("USA".to_string(), 1, "TOP3000".to_string()));
    }

    let mut all_datasets: Vec<Value> = Vec::new();
    let mut all_fields: Vec<Value> = Vec::new();
    let mut total_fields_sum = 0usize;
    let total_markets = discovered_markets.len();
    let mut market_rows: Vec<Value> = Vec::with_capacity(total_markets);
    let sync_started = std::time::Instant::now();

    *state.sync_progress.write().await = Some(json!({
        "status": "RUNNING",
        "totalMarkets": total_markets,
        "doneMarkets": 0,
        "currentMarket": discovered_markets.first().map(|(r, d, u)| format!("{r} D{d} {u}")),
        "elapsedSeconds": 0,
        "etaSeconds": (total_markets as u64) * 2,
        "percent": 0
    }));

    // Sync datasets & fields across all discovered markets gently (chunks of 2) to stay inside BRAIN rate limits
    for chunk in discovered_markets.chunks(2) {
        if state.brain.cooldown_remaining_secs().await.is_some() {
            sync_error = Some("BRAIN rate limit cooldown active".into());
            break;
        }
        let mut set = tokio::task::JoinSet::new();
        for (idx, (r, d, u)) in chunk.iter().enumerate() {
            let ds_path = format!("/data-sets?region={r}&delay={d}&universe={u}&limit=50");
            let fld_path = format!(
                "/data-fields?instrumentType=EQUITY&region={r}&delay={d}&universe={u}&limit=50&order=-alphaCount"
            );
            let brain = state.brain.clone();
            let r = r.clone();
            let d = *d;
            let u = u.clone();
            set.spawn(async move {
                let (ds_res, fld_res) = tokio::join!(
                    brain.get_json::<Value>(&ds_path),
                    brain.get_json::<Value>(&fld_path),
                );
                (idx, r, d, u, ds_res, fld_res)
            });
        }
        let mut batch = Vec::with_capacity(chunk.len());
        while let Some(res) = set.join_next().await {
            if let Ok(item) = res {
                batch.push(item);
            }
        }
        batch.sort_by_key(|x| x.0);
        for (_, r, d, u, ds_res, fld_res) in batch {
            if let Ok(v) = ds_res
                && let Some(arr) = v["results"].as_array()
            {
                for item in arr {
                    all_datasets.push(item.clone());
                }
            }
            let mut m_fields = 0usize;
            if let Ok(v) = fld_res {
                m_fields = v["count"].as_u64().unwrap_or(0) as usize;
                if let Some(arr) = v["results"].as_array() {
                    if m_fields == 0 {
                        m_fields = arr.len();
                    }
                    for f in arr {
                        all_fields.push(map_brain_field(f));
                    }
                }
            }
            total_fields_sum += m_fields;
            market_rows.push(json!({
                "region": r,
                "delay": d,
                "universe": u,
                "instrument_type": "EQUITY",
                "state": if m_fields > 0 { "done" } else { "waiting" },
                "fields": m_fields
            }));
        }
        let done_markets = market_rows.len();
        let elapsed = sync_started.elapsed().as_secs();
        let eta = if done_markets > 0 && done_markets < total_markets {
            Some((elapsed.max(1) * (total_markets - done_markets) as u64) / (done_markets as u64))
        } else {
            Some(0)
        };
        let percent = if total_markets > 0 {
            (done_markets * 100) / total_markets
        } else {
            100
        };
        *state.sync_progress.write().await = Some(json!({
            "status": "RUNNING",
            "totalMarkets": total_markets,
            "doneMarkets": done_markets,
            "currentMarket": market_rows.last().map(|m| format!("{} D{} {}", m["region"].as_str().unwrap_or(""), m["delay"].as_i64().unwrap_or(1), m["universe"].as_str().unwrap_or(""))),
            "elapsedSeconds": elapsed,
            "etaSeconds": eta,
            "percent": percent
        }));
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }

    let ds_count = all_datasets.len();
    let fld_count = total_fields_sum.max(all_fields.len());
    if !all_datasets.is_empty() {
        if let Err(e) = state.sync.persist_datasets(&all_datasets).await {
            tracing::warn!(error = %e, "failed to persist datasets to sqlite");
        }
        *state.brain_datasets.write().await = all_datasets;
    }
    if !all_fields.is_empty() {
        if let Err(e) = state.sync.persist_fields(&all_fields).await {
            tracing::warn!(error = %e, "failed to persist fields to sqlite");
        }
        *state.brain_fields.write().await = all_fields;
    }
    if fld_count > 0 {
        *state.brain_fields_total.write().await = fld_count;
        state
            .sync
            .cache_set_json("catalog_fields_total", &json!(fld_count))
            .await;
    }
    if !market_rows.is_empty() {
        state
            .sync
            .cache_set_json("catalog_markets", &json!(market_rows))
            .await;
        *state.brain_markets.write().await = market_rows;
    }
    *state.sync_progress.write().await = Some(json!({
        "status": "COMPLETE",
        "totalMarkets": total_markets,
        "doneMarkets": total_markets,
        "currentMarket": null,
        "elapsedSeconds": sync_started.elapsed().as_secs(),
        "etaSeconds": 0,
        "percent": 100
    }));

    let (ops_res, sim_res) = tokio::join!(
        state.brain.get_json::<Value>("/operators"),
        state
            .brain
            .get_json::<Value>("/users/self/activities/simulations"),
    );

    state
        .sync
        .record_sync_run(
            "ALL",
            if sync_error.is_some() {
                "PARTIAL"
            } else {
                "COMPLETE"
            },
            alphas_count,
            ds_count,
            fld_count,
            sync_error.as_deref(),
        )
        .await;

    if let Ok(v) = ops_res {
        let ops_vec = if let Some(arr) = v.as_array() {
            arr.clone()
        } else if let Some(arr) = v["results"].as_array() {
            arr.clone()
        } else {
            vec![]
        };
        if !ops_vec.is_empty() {
            if let Err(e) = state.sync.persist_operators(&ops_vec).await {
                tracing::warn!(error = %e, "failed to persist operators to sqlite");
            }
            *state.brain_operators.write().await = ops_vec;
        }
    }

    let perms = state.permissions.read().await.clone();
    let is_tutorial_only = perms.len() == 1 && perms[0] == "TUTORIAL";
    *state.sims_limit.write().await = if is_tutorial_only { 400 } else { 5000 };

    if let Ok(v) = sim_res {
        let (today_str, _) = eastern_date_and_reset_secs();
        let mut used_today = 0;
        if let Some(arr) = v["records"]["records"].as_array() {
            for row in arr {
                if row[0].as_str() == Some(today_str.as_str()) {
                    used_today = row[1].as_i64().unwrap_or(0);
                }
            }
        }
        *state.sims_used_today.write().await = used_today;
    }
}

fn chrono_today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs / 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm)
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let yr = y + if m <= 2 { 1 } else { 0 };
    format!("{yr:04}-{m:02}-{d:02}")
}

async fn api_auth_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> Json<Value> {
    let req_email = req.email.unwrap_or_default().trim().to_string();
    let req_password = req.password.unwrap_or_default();
    let saved_email = state.email.read().await.clone();
    let email = if !req_email.is_empty() {
        req_email.clone()
    } else {
        saved_email.clone()
    };
    let password = if !req_password.is_empty() {
        req_password
    } else if req_email.is_empty() || req_email.eq_ignore_ascii_case(&saved_email) {
        state.password.read().await.clone().unwrap_or_default()
    } else {
        String::new()
    };
    if email.is_empty() || password.is_empty() {
        return Json(json!({
            "authenticated": false,
            "email": email,
            "userId": null,
            "fullName": null,
            "detail": "Enter your WorldQuant BRAIN email and password.",
            "verificationUrl": null
        }));
    }

    match state.brain.authenticate(&email, &password).await {
        Ok(brain::models::LoginOutcome::Authenticated {
            user_id,
            email: resolved_email,
            full_name,
            permissions,
        }) => {
            let prev_email = state.email.read().await.clone();
            if !prev_email.is_empty() && !prev_email.eq_ignore_ascii_case(&resolved_email) {
                state.brain_alphas.write().await.clear();
                state.brain_datasets.write().await.clear();
                state.brain_fields.write().await.clear();
                state.brain_operators.write().await.clear();
                state.brain_markets.write().await.clear();
                *state.brain_fields_total.write().await = 0;
                state.sync.clear_local_data().await;
            }
            let is_tutorial_only = permissions.len() == 1 && permissions[0] == "TUTORIAL";
            state
                .brain
                .set_biometrics_required(permissions.iter().any(|p| p == "BIOMETRICS_REQUIRED"))
                .await;
            *state.sims_limit.write().await = if is_tutorial_only { 400 } else { 5000 };
            *state.signed_in.write().await = true;
            *state.email.write().await = resolved_email.clone();
            *state.password.write().await = Some(password.clone());
            *state.user_id.write().await = user_id.clone();
            *state.full_name.write().await = full_name.clone();
            *state.permissions.write().await = permissions.clone();
            *state.verification_url.write().await = None;

            write_saved_session(&state.data_dir, state.secrets.as_deref(), &SavedSession {
                email: resolved_email.clone(),
                password: Some(password),
                user_id: user_id.clone(),
                full_name: full_name.clone(),
                permissions,
            });

            state
                .engine
                .emit("session", json!({ "signedIn": true }));
            state.engine.clone().dispatch(&state).await;
            let st = state.clone();
            tokio::spawn(async move {
                fetch_brain_account_data(&st).await;
            });

            Json(json!({
                "authenticated": true,
                "email": resolved_email,
                "userId": user_id,
                "fullName": full_name,
                "detail": null,
                "verificationUrl": null
            }))
        }
        Ok(brain::models::LoginOutcome::PersonaRequired {
            verification_url,
            inquiry,
        }) => {
            *state.email.write().await = email.clone();
            *state.password.write().await = Some(password);
            *state.verification_url.write().await = Some(verification_url.clone());
            Json(json!({
                "authenticated": false,
                "email": email,
                "userId": null,
                "fullName": null,
                "detail": "WorldQuant BRAIN requires persona verification.",
                "verificationUrl": verification_url,
                "inquiry": inquiry
            }))
        }
        Ok(brain::models::LoginOutcome::Rejected { detail }) => Json(json!({
            "authenticated": false,
            "email": email,
            "userId": null,
            "fullName": null,
            "detail": detail,
            "verificationUrl": null
        })),
        Err(err) => Json(json!({
            "authenticated": false,
            "email": email,
            "userId": null,
            "fullName": null,
            "detail": format!("Could not reach WorldQuant BRAIN: {err}"),
            "verificationUrl": null
        })),
    }
}

async fn api_auth_verify(
    State(state): State<Arc<AppState>>,
    Json(req): Json<VerifyRequest>,
) -> Json<Value> {
    let url = if let Some(stored) = state.verification_url.read().await.clone() {
        stored
    } else if let Some(inq) = req.inquiry.as_deref().filter(|s| !s.is_empty()) {
        if inq.starts_with("http") {
            inq.to_string()
        } else {
            format!("https://api.worldquantbrain.com/authentication/persona?inquiry={inq}")
        }
    } else {
        return Json(json!({
            "authenticated": false,
            "detail": "No verification inquiry in progress."
        }));
    };

    let resp = match state.http.post(&url).send().await {
        Ok(r) => r,
        Err(err) => {
            return Json(json!({
                "authenticated": false,
                "detail": format!("Could not reach WorldQuant BRAIN: {err}")
            }));
        }
    };

    if resp.status().is_success() {
        let body = resp.json::<Value>().await.ok();
        let email = state.email.read().await.clone();
        fetch_and_store_brain_session(&state, &email, None, body).await;
        let st = state.clone();
        tokio::spawn(async move {
            fetch_brain_account_data(&st).await;
        });
        let uid = state.user_id.read().await.clone();
        let name = state.full_name.read().await.clone();
        let stored_email = state.email.read().await.clone();
        return Json(json!({
            "authenticated": true,
            "email": stored_email,
            "userId": uid,
            "fullName": name,
            "detail": null,
            "verificationUrl": null
        }));
    }

    Json(json!({
        "authenticated": false,
        "detail": "Waiting for BRAIN persona verification to finish.",
        "verificationUrl": url
    }))
}

async fn api_auth_new_check(State(state): State<Arc<AppState>>) -> Json<Value> {
    api_auth_login(
        State(state),
        Json(LoginRequest {
            email: None,
            password: None,
        }),
    )
    .await
}

async fn api_auth_logout(State(state): State<Arc<AppState>>) -> Json<Value> {
    let _ = state
        .http
        .delete("https://api.worldquantbrain.com/authentication")
        .send()
        .await;
    *state.signed_in.write().await = false;
    *state.user_id.write().await = None;
    *state.permissions.write().await = vec![];
    *state.verification_url.write().await = None;
    state.brain_alphas.write().await.clear();
    state.brain_datasets.write().await.clear();
    state.brain_fields.write().await.clear();
    state.brain_operators.write().await.clear();
    *state.brain_fields_total.write().await = 0;
    state.brain.clear_credentials().await;
    state.sync.clear_local_data().await;
    *state.sims_used_today.write().await = 0;
    state
        .engine
        .emit("session", json!({ "signedIn": false }));
    let email = state.email.read().await.clone();
    let saved_pw = state.password.read().await.clone();
    write_saved_session(&state.data_dir, state.secrets.as_deref(), &SavedSession {
        email: email.clone(),
        password: saved_pw,
        user_id: None,
        full_name: String::new(),
        permissions: vec![],
    });
    Json(json!({
        "authenticated": false,
        "email": if email.is_empty() { Value::Null } else { json!(email) },
        "userId": null,
        "fullName": null,
        "detail": null,
        "verificationUrl": null
    }))
}

/// Session status for the desktop BRAIN window. Cookie values are never
/// returned over HTTP; the desktop shell reads them in-process.
async fn api_auth_brain_window(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "signedIn": *state.signed_in.read().await,
        "hasSession": state.brain.has_session_cookies()
    }))
}

async fn api_settings_options() -> Json<Value> {
    Json(json!({
        "fields": {},
        "missing": [],
        "problems": []
    }))
}

async fn api_catalog_facets(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> Json<Value> {
    use std::collections::BTreeMap;
    let ds = state.brain_datasets.read().await;
    let fields = state.brain_fields.read().await;
    let mut cat_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut subcat_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut ds_facets: BTreeMap<String, (Option<String>, Option<String>, usize)> = BTreeMap::new();

    for d in ds.iter() {
        if let Some(ref r) = q.region
            && d["region"].as_str().is_some_and(|x| x != r.as_str())
        {
            continue;
        }
        if let Some(del) = q.delay
            && d["delay"].as_i64().is_some_and(|x| x != del)
        {
            continue;
        }
        if let Some(ref u) = q.universe
            && d["universe"].as_str().is_some_and(|x| x != u.as_str())
        {
            continue;
        }
        let cat = d["category"]["name"].as_str().map(str::to_string);
        let subcat = d["subcategory"]["name"].as_str().map(str::to_string);
        let fc = d["fieldCount"].as_u64().unwrap_or(1) as usize;
        if let Some(ref c) = cat {
            *cat_counts.entry(c.clone()).or_insert(0) += fc;
        }
        if let (Some(c), Some(sc)) = (&cat, &subcat) {
            *subcat_counts.entry((c.clone(), sc.clone())).or_insert(0) += fc;
        }
        if let Some(id) = d["id"].as_str() {
            ds_facets
                .entry(id.to_string())
                .and_modify(|e| e.2 += fc)
                .or_insert((cat, subcat, fc));
        }
    }

    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut scoped_fields = 0usize;
    for f in fields.iter() {
        if let Some(ref r) = q.region
            && f["region"].as_str() != Some(r.as_str())
        {
            continue;
        }
        if let Some(del) = q.delay
            && f["delay"].as_i64() != Some(del)
        {
            continue;
        }
        if let Some(ref u) = q.universe
            && f["universe"].as_str() != Some(u.as_str())
        {
            continue;
        }
        scoped_fields += 1;
        if let Some(t) = f["field_type"].as_str().or_else(|| f["type"].as_str()) {
            *type_counts.entry(t.to_string()).or_insert(0) += 1;
        }
    }

    let categories: Vec<Value> = cat_counts
        .into_iter()
        .map(|(name, n)| json!({ "id": name, "name": name, "n": n }))
        .collect();
    let subcategories: Vec<Value> = subcat_counts
        .into_iter()
        .map(|((cat, sc), n)| json!({ "id": sc, "name": sc, "category_id": cat, "n": n }))
        .collect();
    let datasets: Vec<Value> = ds_facets
        .into_iter()
        .map(|(id, (cat, subcat, n))| {
            json!({ "id": id, "n": n, "category_id": cat, "subcategory_id": subcat })
        })
        .collect();
    let types: Vec<Value> = type_counts
        .into_iter()
        .map(|(t, n)| json!({ "type": t, "n": n }))
        .collect();

    Json(json!({
        "availability": {
            "fast_d1": scoped_fields,
            "region_agnostic": 0,
            "region_exclusive": 0
        },
        "categories": categories,
        "datasets": datasets,
        "date_added": [],
        "subcategories": subcategories,
        "types": types
    }))
}

#[derive(Deserialize, Default)]
struct CatalogScopeQuery {
    region: Option<String>,
    delay: Option<i64>,
    universe: Option<String>,
}

fn map_brain_field(f: &Value) -> Value {
    let pyramid_mult = f["pyramidMultiplier"]
        .as_f64()
        .or_else(|| f["pyramid_multiplier"].as_f64())
        .or_else(|| f["pyramid"]["multiplier"].as_f64());
    let themes = f["themes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["name"].as_str().or_else(|| t.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty());
    json!({
        "field_id": f["id"],
        "description": f["description"],
        "dataset_id": f["dataset"]["id"],
        "dataset_name": f["dataset"]["name"],
        "category_id": f["category"]["id"],
        "category_name": f["category"]["name"],
        "subcategory_id": f["subcategory"]["id"],
        "subcategory_name": f["subcategory"]["name"],
        "field_type": f["type"],
        "coverage": f["coverage"],
        "date_coverage": f["dateCoverage"].as_f64().or_else(|| f["coverage"].as_f64()),
        "date_created": f["dateCreated"],
        "pyramid_multiplier": pyramid_mult,
        "themes": themes,
        "user_count": f["userCount"],
        "alpha_count": f["alphaCount"],
        "region": f["region"],
        "delay": f["delay"],
        "universe": f["universe"]
    })
}

async fn api_catalog_fields(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let limit = (req.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize).clamp(1, 100);
    let offset = req.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let search = req
        .get("search")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if *state.signed_in.read().await {
        let r = q.region.as_deref().unwrap_or("USA");
        let d = q.delay.unwrap_or(1);
        let u = q.universe.as_deref().unwrap_or("TOP3000");
        let sort_by = req
            .get("sort_by")
            .and_then(|v| v.as_str())
            .unwrap_or("alpha_count");
        let sort_desc = req
            .get("sort_dir")
            .and_then(|v| v.as_str())
            .map(|s| s != "asc")
            .unwrap_or(true);
        let brain_field_sort = match sort_by {
            "user_count" => "userCount",
            "coverage" => "coverage",
            "date_created" => "dateCreated",
            "field_id" => "id",
            _ => "alphaCount",
        };
        let order = if sort_desc {
            format!("-{brain_field_sort}")
        } else {
            brain_field_sort.to_string()
        };
        let mut path = format!(
            "/data-fields?instrumentType=EQUITY&region={r}&delay={d}&universe={u}&limit={limit}&offset={offset}&order={order}"
        );
        if let Some(ref s) = search {
            let enc: String = s
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                        (b as char).to_string()
                    }
                    b' ' => "+".to_string(),
                    _ => format!("%{b:02X}"),
                })
                .collect();
            path.push_str(&format!("&search={enc}"));
        }
        if let Some(ft) = req
            .get("field_types")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            path.push_str(&format!("&type={ft}"));
        }
        if let Some(ds_id) = req
            .get("dataset_ids")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            path.push_str(&format!("&dataset.id={ds_id}"));
        }
        if let Some(cat_id) = req
            .get("category_ids")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            path.push_str(&format!("&category.id={cat_id}"));
        }
        if let Ok(v) = state.brain.get_json::<Value>(&path).await {
            let total = v["count"].as_u64().unwrap_or(0) as usize;
            let results: Vec<Value> = v["results"]
                .as_array()
                .map(|arr| arr.iter().map(map_brain_field).collect())
                .unwrap_or_default();
            return Json(json!({
                "limit": limit,
                "offset": offset,
                "results": results,
                "total": total
            }));
        }
    }

    let fields = state.brain_fields.read().await;
    let search_lc = search.map(|s| s.to_lowercase());
    let filtered: Vec<Value> = fields
        .iter()
        .filter(|f| {
            if let Some(ref r) = q.region
                && f["region"].as_str() != Some(r.as_str())
            {
                return false;
            }
            if let Some(d) = q.delay
                && f["delay"].as_i64() != Some(d)
            {
                return false;
            }
            if let Some(ref u) = q.universe
                && f["universe"].as_str() != Some(u.as_str())
            {
                return false;
            }
            if let Some(ref s) = search_lc {
                let id_m = f["field_id"]
                    .as_str()
                    .is_some_and(|x| x.to_lowercase().contains(s));
                let desc_m = f["description"]
                    .as_str()
                    .is_some_and(|x| x.to_lowercase().contains(s));
                if !id_m && !desc_m {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let total = filtered.len();
    let slice: Vec<Value> = filtered.into_iter().skip(offset).take(limit).collect();
    Json(json!({
        "limit": limit,
        "offset": offset,
        "results": slice,
        "total": total
    }))
}

async fn api_catalog_datasets(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> Json<Value> {
    if *state.signed_in.read().await {
        let r = q.region.as_deref().unwrap_or("USA");
        let d = q.delay.unwrap_or(1);
        let u = q.universe.as_deref().unwrap_or("TOP3000");
        let mut live_ds = Vec::new();
        for page in 0..8 {
            let offset = page * 50;
            let path =
                format!("/data-sets?region={r}&delay={d}&universe={u}&limit=50&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    if let Some(arr) = v["results"].as_array() {
                        if arr.is_empty() {
                            break;
                        }
                        for item in arr {
                            live_ds.push(item.clone());
                        }
                        if arr.len() < 50 {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if !live_ds.is_empty() {
            let mapped: Vec<Value> = live_ds
                .iter()
                .map(|d| {
                    json!({
                        "dataset_id": d["id"],
                        "name": d["name"],
                        "description": d["description"],
                        "category": d["category"]["name"],
                        "subcategory": d["subcategory"]["name"],
                        "field_count": d["fieldCount"],
                        "coverage": d["coverage"],
                        "alpha_count": d["alphaCount"],
                        "user_count": d["userCount"],
                        "region": d["region"],
                        "delay": d["delay"],
                        "universe": d["universe"]
                    })
                })
                .collect();
            return Json(json!(mapped));
        }
    }
    let ds = state.brain_datasets.read().await;
    let mapped: Vec<Value> = ds
        .iter()
        .filter(|d| {
            if let Some(ref r) = q.region
                && d["region"].as_str().is_some_and(|x| x != r.as_str())
            {
                return false;
            }
            if let Some(del) = q.delay
                && d["delay"].as_i64().is_some_and(|x| x != del)
            {
                return false;
            }
            if let Some(ref u) = q.universe
                && d["universe"].as_str().is_some_and(|x| x != u.as_str())
            {
                return false;
            }
            true
        })
        .map(|d| {
            json!({
                "dataset_id": d["id"],
                "name": d["name"],
                "description": d["description"],
                "category": d["category"]["name"],
                "subcategory": d["subcategory"]["name"],
                "field_count": d["fieldCount"],
                "coverage": d["coverage"],
                "alpha_count": d["alphaCount"],
                "user_count": d["userCount"],
                "region": d["region"],
                "delay": d["delay"],
                "universe": d["universe"]
            })
        })
        .collect();
    Json(json!(mapped))
}

async fn api_catalog_tree(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ds = state.brain_datasets.read().await;
    let datasets: Vec<Value> = ds
        .iter()
        .map(|d| {
            json!({
                "dataset_id": d["id"],
                "name": d["name"],
                "category": d["category"]["name"],
                "subcategory": d["subcategory"]["name"],
                "field_count": d["fieldCount"]
            })
        })
        .collect();
    Json(json!({
        "categories": [],
        "subcategories": [],
        "datasets": datasets
    }))
}

#[derive(Debug, Deserialize)]
struct PyramidPeriodParams {
    period: Option<String>,
}

async fn api_catalog_pyramids(
    State(state): State<Arc<AppState>>,
    Query(params): Query<PyramidPeriodParams>,
) -> Json<Value> {
    let quarters_raw = recent_quarters(4);
    let current_q = quarters_raw
        .first()
        .map(|(n, _, _)| n.clone())
        .unwrap_or_else(|| "2026-Q4".to_string());
    let requested_period = params
        .period
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&current_q)
        .to_string();
    let is_all = requested_period.eq_ignore_ascii_case("all");
    let period = if is_all {
        "all".to_string()
    } else {
        requested_period.clone()
    };
    let bounds: Option<(String, String)> = if is_all {
        None
    } else {
        parse_quarter_bounds(&period)
            .or_else(|| quarters_raw.first().cloned())
            .map(|(_, s, e)| (s, e))
    };

    let quarters_json: Vec<Value> = quarters_raw
        .iter()
        .map(|(name, start, end)| {
            json!({
                "name": name,
                "start": start,
                "end": end
            })
        })
        .collect();

    let signed_in = *state.signed_in.read().await;
    if signed_in {
        // Ensure submitted alphas exist for the logged-in user (important on fresh installs before background sync finishes)
        let has_active_alphas = {
            let guard = state.brain_alphas.read().await;
            guard.iter().any(|a| a["status"].as_str() == Some("ACTIVE"))
        };
        if !has_active_alphas {
            let mut fetched = Vec::new();
            for page in 0..5 {
                let path = format!(
                    "/users/self/alphas?status=ACTIVE&limit=100&offset={}",
                    page * 100
                );
                let Ok(v) = state.brain.get_json::<Value>(&path).await else {
                    break;
                };
                let Some(arr) = v["results"].as_array() else {
                    break;
                };
                if arr.is_empty() {
                    break;
                }
                for item in arr {
                    fetched.push(map_brain_alpha(item));
                }
                if arr.len() < 100 {
                    break;
                }
            }
            if !fetched.is_empty() {
                let mut guard = state.brain_alphas.write().await;
                let mut seen: std::collections::HashSet<String> = guard
                    .iter()
                    .filter_map(|a| a["alphaId"].as_str().map(str::to_string))
                    .collect();
                for a in fetched {
                    if let Some(id) = a["alphaId"].as_str()
                        && seen.insert(id.to_string())
                    {
                        guard.push(a);
                    }
                }
            }
        }

        // Collect account submitted alphas matching selected quarter / period
        let mut period_alphas: Vec<Value> = {
            let guard = state.brain_alphas.read().await;
            guard
                .iter()
                .filter(|a| {
                    if a["status"].as_str() != Some("ACTIVE") {
                        return false;
                    }
                    if let Some((ref start, ref end)) = bounds {
                        let d = a["dateSubmitted"]
                            .as_str()
                            .or_else(|| a["dateCreated"].as_str())
                            .and_then(|s| s.get(..10))
                            .unwrap_or("");
                        d >= start.as_str() && d <= end.as_str()
                    } else {
                        true
                    }
                })
                .cloned()
                .collect()
        };
        period_alphas.sort_by(|a, b| {
            let da = a["dateSubmitted"]
                .as_str()
                .or_else(|| a["dateCreated"].as_str())
                .unwrap_or("");
            let db = b["dateSubmitted"]
                .as_str()
                .or_else(|| b["dateCreated"].as_str())
                .unwrap_or("");
            db.cmp(da)
        });

        let mut derived_counts: std::collections::HashMap<(String, String, i64), i64> =
            std::collections::HashMap::new();
        let submitted_summaries: Vec<Value> = period_alphas
            .iter()
            .map(|a| {
                let pyramids = extract_alpha_pyramids(a);
                let fallback_r = a["region"].as_str().unwrap_or("");
                let fallback_d = a["delay"].as_i64().unwrap_or(1);
                for p in &pyramids {
                    let parts: Vec<&str> = p.split('/').collect();
                    if parts.len() >= 3 {
                        let r = parts[0].to_string();
                        let d = parts[1]
                            .trim_start_matches('D')
                            .parse::<i64>()
                            .unwrap_or(fallback_d);
                        let cat_norm = normalize_pyramid_token(parts[2]);
                        *derived_counts.entry((cat_norm, r, d)).or_insert(0) += 1;
                    } else {
                        let cat_norm = normalize_pyramid_token(p);
                        *derived_counts
                            .entry((cat_norm, fallback_r.to_string(), fallback_d))
                            .or_insert(0) += 1;
                    }
                }
                json!({
                    "alphaId": a["alphaId"],
                    "name": a["name"],
                    "expression": a["expression"],
                    "region": a["region"],
                    "delay": a["delay"],
                    "universe": a["universe"],
                    "type": a["type"],
                    "dateSubmitted": a["dateSubmitted"],
                    "sharpe": a["sharpe"],
                    "fitness": a["fitness"],
                    "turnover": a["turnover"],
                    "returns": a["returns"],
                    "margin": a["margin"],
                    "pyramids": pyramids
                })
            })
            .collect();

        let uid = state.user_id.read().await.clone().unwrap_or_else(|| "self".into());
        let mult_key = format!("pyramid_mults:{uid}");
        let alpha_act_key = format!("pyramid_alphas:{uid}");

        let mut mults: Vec<Value> = vec![];
        let mut alphas_activity: Vec<Value> = vec![];
        if let Ok(v) = state
            .brain
            .get_json::<Value>("/users/self/activities/pyramid-multipliers")
            .await
            && let Some(arr) = v["pyramids"].as_array()
            && !arr.is_empty()
        {
            state.sync.cache_set_json(&mult_key, &v).await;
            mults = arr.clone();
        } else if let Some(cached) = state.sync.cache_get_json(&mult_key).await
            && let Some(arr) = cached["pyramids"].as_array()
        {
            mults = arr.clone();
        }
        if period == current_q {
            if let Ok(v) = state
                .brain
                .get_json::<Value>("/users/self/activities/pyramid-alphas")
                .await
                && let Some(arr) = v["pyramids"].as_array()
                && !arr.is_empty()
            {
                state.sync.cache_set_json(&alpha_act_key, &v).await;
                alphas_activity = arr.clone();
            } else if let Some(cached) = state.sync.cache_get_json(&alpha_act_key).await
                && let Some(arr) = cached["pyramids"].as_array()
            {
                alphas_activity = arr.clone();
            }
        }

        if !mults.is_empty() || !alphas_activity.is_empty() {
            use std::collections::BTreeSet;
            let mut cat_set: BTreeSet<String> = BTreeSet::new();
            let mut col_set: BTreeSet<(String, i64)> = BTreeSet::new();
            let mut alpha_map: std::collections::HashMap<(String, String, i64), i64> =
                std::collections::HashMap::new();
            for a in &alphas_activity {
                if let (Some(c), Some(r), Some(d), Some(cnt)) = (
                    a["category"]["name"]
                        .as_str()
                        .or_else(|| a["category"].as_str()),
                    a["region"].as_str(),
                    a["delay"].as_i64(),
                    a["alphaCount"].as_i64(),
                ) {
                    cat_set.insert(c.to_string());
                    col_set.insert((r.to_string(), d));
                    alpha_map.insert((c.to_string(), r.to_string(), d), cnt);
                }
            }
            for m in &mults {
                if let (Some(c), Some(r), Some(d)) = (
                    m["category"]["name"]
                        .as_str()
                        .or_else(|| m["category"].as_str()),
                    m["region"].as_str(),
                    m["delay"].as_i64(),
                ) {
                    cat_set.insert(c.to_string());
                    col_set.insert((r.to_string(), d));
                }
            }
            let categories: Vec<Value> = cat_set
                .iter()
                .map(|c| json!({ "id": c, "name": c }))
                .collect();
            let columns: Vec<Value> = col_set
                .iter()
                .map(|(r, d)| json!({ "region": r, "delay": d, "label": format!("{r} D{d}") }))
                .collect();
            let mut cells: Vec<Value> = Vec::new();
            for m in &mults {
                let c = m["category"]["name"]
                    .as_str()
                    .or_else(|| m["category"].as_str())
                    .unwrap_or("");
                let r = m["region"].as_str().unwrap_or("");
                let d = m["delay"].as_i64().unwrap_or(1);
                let mult = m["multiplier"].as_f64().unwrap_or(1.0);
                let cnt = if period == current_q {
                    alpha_map
                        .get(&(c.to_string(), r.to_string(), d))
                        .copied()
                        .unwrap_or_else(|| {
                            derived_counts
                                .get(&(normalize_pyramid_token(c), r.to_string(), d))
                                .copied()
                                .unwrap_or(0)
                        })
                } else {
                    derived_counts
                        .get(&(normalize_pyramid_token(c), r.to_string(), d))
                        .copied()
                        .unwrap_or(0)
                };
                cells.push(json!({
                    "categoryId": c,
                    "region": r,
                    "delay": d,
                    "multiplier": mult,
                    "alphaCount": cnt,
                    "synced": true
                }));
            }
            return Json(json!({
                "period": period,
                "quarters": quarters_json,
                "alphasPerPyramid": 3,
                "categories": categories,
                "columns": columns,
                "cells": cells,
                "submittedAlphas": submitted_summaries
            }));
        }

        return Json(json!({
            "period": period,
            "quarters": quarters_json,
            "alphasPerPyramid": 3,
            "categories": [],
            "columns": [],
            "cells": [],
            "submittedAlphas": submitted_summaries
        }));
    }

    Json(json!({
        "period": period,
        "quarters": quarters_json,
        "alphasPerPyramid": 3,
        "categories": [],
        "columns": [],
        "cells": [],
        "submittedAlphas": []
    }))
}

async fn api_llm_providers() -> Json<Value> {
    Json(json!({
        "default": "gemini",
        "paidNote": "",
        "providers": [
            {
                "id": "gemini",
                "label": "Google Gemini",
                "keyHint": "AIza...",
                "limitsUrl": "https://ai.google.dev",
                "onboardingUrl": "https://aistudio.google.com",
                "paid": false,
                "tierNote": "Free tier available"
            },
            {
                "id": "groq",
                "label": "Groq",
                "keyHint": "gsk_...",
                "limitsUrl": "https://console.groq.com",
                "onboardingUrl": "https://console.groq.com",
                "paid": false,
                "tierNote": "Free tier available"
            },
            {
                "id": "openrouter",
                "label": "OpenRouter",
                "keyHint": "sk-or-...",
                "limitsUrl": "https://openrouter.ai",
                "onboardingUrl": "https://openrouter.ai",
                "paid": false,
                "tierNote": "Free tier available"
            }
        ],
        "retired": []
    }))
}

async fn api_template_lab_options(State(state): State<Arc<AppState>>) -> Json<Value> {
    let operators = state.brain_operators.read().await.len();
    Json(json!({
        "maxSimulations": 200,
        "operators": {
            "synced": operators > 0,
            "count": operators,
            "syncedAt": null
        },
        "presets": {},
        "reference": [],
        "vector": ["vec_avg", "vec_sum", "vec_max", "vec_min"]
    }))
}

async fn api_template_lab_templates(State(state): State<Arc<AppState>>) -> Json<Value> {
    let templates = state.templates.read().await.clone();
    Json(json!({ "templates": templates }))
}

async fn api_template_lab_create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let id = state.next_template_id.fetch_add(1, Ordering::Relaxed);
    let tpl = json!({
        "id": id,
        "name": body["name"].as_str().unwrap_or("Untitled Template"),
        "description": body.get("description").cloned().unwrap_or(Value::Null),
        "text": body["text"].as_str().unwrap_or(""),
        "variables": body.get("variables").cloned().unwrap_or_else(|| json!({})),
        "updatedAt": now_iso_utc(),
    });
    let mut guard = state.templates.write().await;
    guard.insert(0, tpl.clone());
    save_json_vec("templates.json", &guard);
    Json(tpl)
}

async fn api_template_lab_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut guard = state.templates.write().await;
    let Some(tpl) = guard.iter_mut().find(|t| t["id"].as_u64() == Some(id)) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Template not found" })),
        );
    };
    if let Some(name) = body["name"].as_str() {
        tpl["name"] = json!(name);
    }
    if body.get("description").is_some() {
        tpl["description"] = body["description"].clone();
    }
    if let Some(text) = body["text"].as_str() {
        tpl["text"] = json!(text);
    }
    if body.get("variables").is_some() {
        tpl["variables"] = body["variables"].clone();
    }
    tpl["updatedAt"] = json!(now_iso_utc());
    let out = tpl.clone();
    save_json_vec("templates.json", &guard);
    (StatusCode::OK, Json(out))
}

async fn api_template_lab_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Json<Value> {
    let mut guard = state.templates.write().await;
    guard.retain(|t| t["id"].as_u64() != Some(id));
    save_json_vec("templates.json", &guard);
    Json(json!({ "id": id, "removed": true }))
}

async fn api_template_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let text = body["template"]
        .as_str()
        .or_else(|| body["text"].as_str())
        .unwrap_or("");
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let universes: Vec<String> = body["universes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| {
            vec![
                body["universe"]
                    .as_str()
                    .unwrap_or("TOP3000")
                    .to_string(),
            ]
        });
    let fields = state.brain_fields.read().await.clone();
    let (sample_expression, problems) = if text.trim().is_empty() {
        (
            Value::Null,
            vec!["Template expression cannot be empty.".to_string()],
        )
    } else {
        match engine::expand_template(text, body.get("variables"), &fields) {
            Ok(expanded) => (json!(expanded), vec![]),
            Err(err) => (Value::Null, vec![err]),
        }
    };
    let sample = if sample_expression.is_null() {
        json!([])
    } else {
        json!([{
            "expression": sample_expression,
            "region": region,
            "delay": delay,
            "universe": universes[0],
        }])
    };
    Json(json!({
        "combinations": if problems.is_empty() { 1 } else { 0 },
        "problems": problems,
        "warnings": [],
        "sample": sample,
        "universes": universes,
    }))
}

async fn api_template_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let name = body["template_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Template Study")
        .to_string();
    let sims = body["simulations"].as_u64().unwrap_or(20);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let text = body["template"]
        .as_str()
        .or_else(|| body["text"].as_str())
        .map(String::from);
    let universe = body["universes"][0]
        .as_str()
        .or_else(|| body["universe"].as_str());
    let neutralization = body["neutralizations"][0]
        .as_str()
        .or_else(|| body["neutralization"].as_str())
        .unwrap_or("SUBINDUSTRY");
    let added = enqueue_lab_task(
        &state,
        "template",
        "Template Lab",
        name.clone(),
        "Sharpe",
        body["region"].as_str(),
        body["delay"].as_i64(),
        universe,
        sims,
        cores,
        text.clone(),
        text,
        Some(name),
        vec![],
        json!({
            "variables": body.get("variables").cloned().unwrap_or_else(|| json!({})),
            "neutralization": neutralization,
            "decay": body["decay"].as_i64().unwrap_or(6),
            "truncation": body["truncation"].as_f64().unwrap_or(0.08),
            "pasteurization": body["pasteurization"].as_str().unwrap_or("ON"),
            "nanHandling": body["nan_handling"].as_str().unwrap_or("OFF"),
        }),
    )
    .await;
    Json(added)
}

async fn api_search_lab_options() -> Json<Value> {
    Json(json!({
        "decays": [0, 2, 4, 6, 8, 12],
        "maxSimulations": 200,
        "vector": ["vec_avg", "vec_sum", "vec_max", "vec_min"]
    }))
}

async fn api_search_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let universe = body["universe"].as_str().unwrap_or("TOP3000");
    let fields = state.brain_fields.read().await;
    let matching: Vec<&Value> = fields
        .iter()
        .filter(|f| {
            let r_ok = f["region"].as_str().is_none_or(|r| r == region);
            let d_ok = f["delay"].as_i64().is_none_or(|d| d == delay);
            r_ok && d_ok
        })
        .collect();
    let matrix = matching
        .iter()
        .filter(|f| f["type"].as_str() == Some("MATRIX"))
        .count();
    let vector = matching
        .iter()
        .filter(|f| f["type"].as_str() == Some("VECTOR"))
        .count();
    let group = matching
        .iter()
        .filter(|f| f["type"].as_str() == Some("GROUP"))
        .count();
    let universe_cnt = matching
        .iter()
        .filter(|f| f["type"].as_str() == Some("UNIVERSE"))
        .count();
    let sample: Vec<Value> = matching
        .iter()
        .take(5)
        .filter_map(|f| f["id"].as_str())
        .map(|fid| {
            json!({
                "expression": format!("ts_rank({fid}, 20)"),
                "region": region,
                "delay": delay,
                "universe": universe,
            })
        })
        .collect();
    Json(json!({
        "fields": {
            "matrix": matrix,
            "vector": vector,
            "group": group,
            "universe": universe_cnt,
            "total": matching.len(),
        },
        "leftOut": { "vector": 0 },
        "problems": if matching.is_empty() { vec!["Sync fields for this market first."] } else { vec![] },
        "sample": sample,
        "universes": [universe],
        "warnings": [],
    }))
}

async fn api_search_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let region = body["region"].as_str().unwrap_or("USA");
    let sims = body["simulations"].as_u64().unwrap_or(50);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let added = enqueue_lab_task(
        &state,
        "search",
        "Search Lab",
        format!("Search {region}"),
        "Sharpe",
        Some(region),
        body["delay"].as_i64(),
        body["universe"].as_str(),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_evolution_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let sims = body["simulations"].as_u64().unwrap_or(40);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let added = enqueue_lab_task(
        &state,
        "evolution",
        "Evolution Lab",
        "Evolution Run".to_string(),
        "Fitness",
        body["region"].as_str(),
        body["delay"].as_i64(),
        body["universe"].as_str(),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_power_pool_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let sims = body["simulations"].as_u64().unwrap_or(30);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let added = enqueue_lab_task(
        &state,
        "power-pool",
        "Power Pool Lab",
        "Power Pool Run".to_string(),
        "Sharpe",
        body["region"].as_str(),
        body["delay"].as_i64(),
        body["universe"].as_str(),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_remix_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alpha_id"].as_str().unwrap_or("");
    let alphas = state.brain_alphas.read().await;
    let found = alphas
        .iter()
        .find(|a| a["alphaId"].as_str() == Some(alpha_id));
    let expr = found
        .and_then(|a| a["expression"].as_str())
        .unwrap_or("rank(close)")
        .to_string();
    let region = found.and_then(|a| a["region"].as_str()).unwrap_or("USA");
    let delay = found.and_then(|a| a["delay"].as_i64()).unwrap_or(1);
    let universe = found
        .and_then(|a| a["universe"].as_str())
        .unwrap_or("TOP3000");
    let sharpe = found.and_then(|a| a["sharpe"].as_f64()).unwrap_or(0.0);
    Json(json!({
        "alphaId": alpha_id,
        "axes": [
            { "id": "operators", "label": "Operators", "count": 4 },
            { "id": "windows", "label": "Windows", "count": 3 },
            { "id": "fields", "label": "Fields", "count": 5 },
        ],
        "expression": expr,
        "llmCalls": if body["only_model"].as_bool().unwrap_or(false) { 1 } else { 0 },
        "markets": 1,
        "operators": 3,
        "parentFields": [],
        "problems": if found.is_none() && !alpha_id.is_empty() { vec!["Alpha not found in synced pool; using default template."] } else { vec![] },
        "prompt": null,
        "settings": {
            "region": region,
            "delay": delay,
            "universe": universe,
            "decay": 6,
            "truncation": 0.08,
            "neutralization": "SUBINDUSTRY",
            "pasteurization": "ON",
            "nanHandling": "OFF",
        },
        "stats": { "sharpe": sharpe },
        "tiers": [
            { "id": "safe", "label": "Safe", "count": 5 },
            { "id": "explore", "label": "Explore", "count": 10 },
        ],
        "verdict": "Ready to remix",
        "warnings": [],
    }))
}

async fn api_remix_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alpha_id"].as_str().unwrap_or("alpha");
    let sims = body["simulations"].as_u64().unwrap_or(20);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let added = enqueue_lab_task(
        &state,
        "remix",
        "Remix Lab",
        format!("Remix {alpha_id}"),
        "Sharpe",
        Some("USA"),
        Some(1),
        Some("TOP3000"),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_super_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let sims = body["simulations"].as_u64().unwrap_or(10);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let added = enqueue_lab_task(
        &state,
        "super",
        "Super Lab",
        "Super Alpha Run".to_string(),
        "Sharpe",
        body["region"].as_str(),
        body["delay"].as_i64(),
        body["universe"].as_str(),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_correlation_breaker_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let alphas = state.brain_alphas.read().await;
    let found = alphas
        .iter()
        .find(|a| a["alphaId"].as_str() == Some(alpha_id));
    let expr = found
        .and_then(|a| a["expression"].as_str())
        .unwrap_or("rank(close)")
        .to_string();
    let region = found.and_then(|a| a["region"].as_str()).unwrap_or("USA");
    let delay = found.and_then(|a| a["delay"].as_i64()).unwrap_or(1);
    let universe = found
        .and_then(|a| a["universe"].as_str())
        .unwrap_or("TOP3000");
    Json(json!({
        "alphaId": alpha_id,
        "bound": "0.70",
        "correlation": null,
        "dataFields": 2,
        "expression": expr,
        "operators": 3,
        "powerPool": false,
        "problems": if alpha_id.is_empty() { vec!["Enter an Alpha ID."] } else { vec![] },
        "recipes": [
            { "id": "ts_rank_wrap", "name": "Time-Series Rank Wrap", "blocked": false, "simulations": 4 },
            { "id": "group_neutralize", "name": "Group Neutralize (Subindustry/Sector)", "blocked": false, "simulations": 3 },
            { "id": "decay_sweep", "name": "Decay Sweep", "blocked": false, "simulations": 4 },
            { "id": "winsorize", "name": "Winsorize Outliers", "blocked": false, "simulations": 2 },
        ],
        "settings": {
            "region": region,
            "delay": delay,
            "universe": universe,
            "decay": 6,
            "truncation": 0.08,
            "neutralization": "SUBINDUSTRY",
            "pasteurization": "ON",
            "nanHandling": "OFF",
        },
        "singleDataset": false,
    }))
}

async fn api_correlation_breaker_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alphaId"].as_str().unwrap_or("alpha");
    let cores = body["cores"].as_u64().unwrap_or(4);
    let count = body["recipes"]
        .as_array()
        .map(|a| a.len() as u64 * 3)
        .unwrap_or(6)
        .max(1);
    let added = enqueue_lab_task(
        &state,
        "correlation-breaker",
        "Correlation Breaker",
        format!("Break {alpha_id}"),
        "Prod Corr",
        Some("USA"),
        Some(1),
        Some("TOP3000"),
        count,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_fields_sampler_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let alphas = state.brain_alphas.read().await;
    let found = alphas
        .iter()
        .find(|a| a["alphaId"].as_str() == Some(alpha_id));
    let expr = found
        .and_then(|a| a["expression"].as_str())
        .unwrap_or("rank(close / volume)")
        .to_string();
    let region = found.and_then(|a| a["region"].as_str()).unwrap_or("USA");
    let delay = found.and_then(|a| a["delay"].as_i64()).unwrap_or(1);
    let universe = found
        .and_then(|a| a["universe"].as_str())
        .unwrap_or("TOP3000");
    Json(json!({
        "alphaId": alpha_id,
        "bucketable": true,
        "expression": expr,
        "others": [],
        "problems": if alpha_id.is_empty() { vec!["Enter an Alpha ID."] } else { vec![] },
        "rawSettings": { "region": region, "delay": delay, "universe": universe },
        "settingLabels": { "region": "Region", "delay": "Delay", "universe": "Universe" },
        "settings": {
            "region": region,
            "delay": delay,
            "universe": universe,
            "decay": 6,
            "truncation": 0.08,
            "neutralization": "SUBINDUSTRY",
            "pasteurization": "ON",
            "nanHandling": "OFF",
        },
        "slots": [],
    }))
}

async fn api_fields_sampler_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_id = body["alphaId"].as_str().unwrap_or("alpha");
    let cores = body["cores"].as_u64().unwrap_or(4);
    let sims = body["budget"].as_u64().unwrap_or(20);
    let added = enqueue_lab_task(
        &state,
        "fields-sampler",
        "Fields Sampler",
        format!("Sample Fields {alpha_id}"),
        "Sharpe",
        Some("USA"),
        Some(1),
        Some("TOP3000"),
        sims,
        cores,
        None,
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_paste_alphas_read(Json(body): Json<Value>) -> Json<Value> {
    let started = std::time::Instant::now();
    let text = body["text"].as_str().unwrap_or("");
    let alphas: Vec<Value> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            json!({
                "expression": l,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "neutralization": "SUBINDUSTRY",
                "decay": 6,
                "truncation": 0.08,
            })
        })
        .collect();
    Json(json!({
        "alphas": alphas,
        "model": body.get("model").cloned().unwrap_or(Value::Null),
        "problems": [],
        "seconds": started.elapsed().as_secs_f64(),
        "tokens": 0,
    }))
}

async fn api_paste_alphas_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let count = body["alphas"].as_array().map(|a| a.len()).unwrap_or(0);
    let alphas = body.get("alphas").cloned().unwrap_or_else(|| json!([]));
    let concurrency = state.engine.concurrency();
    Json(json!({
        "alphas": alphas,
        "batches": count.div_ceil(concurrency.max(1)),
        "maxCores": concurrency,
        "problems": if count == 0 { vec!["Paste at least one expression."] } else { vec![] },
        "simulations": count,
    }))
}

async fn api_paste_alphas_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let expressions: Vec<String> = body["alphas"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a["expression"]
                        .as_str()
                        .or_else(|| a.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let count = (expressions.len() as u64).max(1);
    let cores = body["cores"].as_u64().unwrap_or(4);
    let first = expressions.first().cloned();
    let added = enqueue_lab_task(
        &state,
        "paste-alphas",
        "Paste Alphas",
        format!("Paste {count} Alphas"),
        "Sharpe",
        body["fill"]["region"].as_str(),
        body["fill"]["delay"].as_i64(),
        body["fill"]["universe"].as_str(),
        count,
        cores,
        first,
        None,
        None,
        vec![],
        json!({ "expressions": expressions }),
    )
    .await;
    Json(added)
}

async fn api_paste_alphas_copy(Path(_task_id): Path<u64>) -> Json<Value> {
    Json(json!({ "alphas": [] }))
}

async fn api_settings_sampler_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let markets_cnt = body["markets"]
        .as_array()
        .map(|a| a.len() as u64)
        .unwrap_or(1)
        .max(1);
    let neut_cnt = body["neutralizations"]
        .as_array()
        .map(|a| a.len() as u64)
        .unwrap_or(1)
        .max(1);
    let pairs_cnt = body["pairs"]
        .as_array()
        .map(|a| a.len() as u64)
        .unwrap_or(1)
        .max(1);
    let sims = markets_cnt * neut_cnt * pairs_cnt;
    let cores = body["cores"].as_u64().unwrap_or(4);
    let alpha_id = body["alphaId"].as_str().unwrap_or("expr");
    let added = enqueue_lab_task(
        &state,
        "settings-sampler",
        "Settings Sampler",
        format!("Settings {alpha_id}"),
        "Sharpe",
        body["markets"][0]["region"].as_str(),
        body["markets"][0]["delay"].as_i64(),
        body["markets"][0]["universe"].as_str(),
        sims,
        cores,
        body["expression"].as_str().map(String::from),
        None,
        None,
        vec![],
        json!({}),
    )
    .await;
    Json(added)
}

async fn api_template_lab_stats(Json(body): Json<Value>) -> Json<Value> {
    let templates = body["templates"].as_array().cloned().unwrap_or_default();
    let stats: Vec<Value> = templates
        .iter()
        .map(|tpl| {
            let text = tpl["text"].as_str().unwrap_or("");
            let variables = engine::template_variables(text);
            let missing: Vec<String> = variables
                .iter()
                .filter(|name| tpl["variables"].get(name.as_str()).is_none())
                .cloned()
                .collect();
            json!({
                "fields": [0, 0],
                "holes": variables.len(),
                "limits": [0, 0],
                "missing": missing,
                "operators": [0, 0],
                "powerPool": [0, 0],
                "problem": if text.trim().is_empty() {
                    json!("Template expression cannot be empty.")
                } else {
                    Value::Null
                }
            })
        })
        .collect();
    Json(json!({ "stats": stats }))
}

async fn api_evolution_lab_options(State(state): State<Arc<AppState>>) -> Json<Value> {
    let alphas = state.brain_alphas.read().await;
    let mut counts: std::collections::BTreeMap<(String, i64, String), usize> =
        std::collections::BTreeMap::new();
    for alpha in alphas.iter() {
        let key = (
            alpha["region"].as_str().unwrap_or("USA").to_string(),
            alpha["delay"].as_i64().unwrap_or(1),
            alpha["universe"].as_str().unwrap_or("TOP3000").to_string(),
        );
        *counts.entry(key).or_insert(0) += 1;
    }
    let markets: Vec<Value> = counts
        .into_iter()
        .map(|((region, delay, universe), alphas)| {
            json!({ "region": region, "delay": delay, "universe": universe, "alphas": alphas })
        })
        .collect();
    Json(json!({
        "markets": markets,
        "maxSimulations": 200,
        "mutationRates": [0.1, 0.2, 0.3],
        "populations": [10, 20, 40]
    }))
}

async fn api_evolution_lab_preview() -> Json<Value> {
    Json(json!({
        "generations": 2,
        "population": 20,
        "problems": ["Choose seeds first."],
        "sample": [],
        "seeds": [],
        "skipped": []
    }))
}

async fn api_power_pool_lab_options(State(state): State<Arc<AppState>>) -> Json<Value> {
    let has_key = state.llm_keys.read().await.iter().any(|k| k.enabled);
    let models = if has_key {
        vec![json!({
            "ref": "gemini/gemini-3-flash-preview",
            "id": "gemini-3-flash-preview",
            "label": "Gemini 3 Flash Preview",
            "provider": "gemini",
            "rpm": 15,
            "rpd": 1500
        })]
    } else {
        vec![]
    };
    Json(json!({
        "defaultModel": if has_key { json!("gemini/gemini-3-flash-preview") } else { Value::Null },
        "maxSimulations": 100,
        "models": models
    }))
}

async fn api_power_pool_lab_preview(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "fields": state.brain_fields.read().await.len(),
        "llmCalls": 0,
        "neutralizations": ["SUBINDUSTRY", "INDUSTRY", "SECTOR"],
        "problems": [],
        "prompt": null,
        "universes": ["TOP3000"],
        "warnings": []
    }))
}

async fn api_super_lab_plan() -> Json<Value> {
    Json(json!({
        "combos": [
            { "name": "Sharpe IR", "code": "stats = generate_stats(alpha);\nmax(ts_ir(stats.returns, 120), 0)" }
        ],
        "decays": [0, 4, 6],
        "truncation": 0.08,
        "selections": [
            { "name": "Low Corr", "code": "(operator_count <= 100) * (1 - prod_correlation)" }
        ]
    }))
}

async fn api_settings_sampler_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let expr = body
        .get("expression")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let alpha_id = body
        .get("alphaId")
        .and_then(|v| v.as_str())
        .unwrap_or("custom");
    let markets = state.brain_markets.read().await.clone();
    let mut by_region: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    for market in &markets {
        let region = market["region"].as_str().unwrap_or("USA").to_string();
        by_region.entry(region).or_default().push(json!({
            "region": market["region"],
            "instrumentType": market.get("instrument_type").and_then(|v| v.as_str()).unwrap_or("EQUITY"),
            "delay": market["delay"],
            "universe": market["universe"],
            "agentTruncation": 0.08,
            "coverage": market.get("coverage").cloned().unwrap_or(Value::Null),
            "total": 1
        }));
    }
    let total = markets.len();
    let regions: Vec<Value> = by_region
        .into_iter()
        .map(|(region, region_markets)| {
            let delays: Vec<i64> = {
                let mut delays: Vec<i64> = region_markets
                    .iter()
                    .filter_map(|m| m["delay"].as_i64())
                    .collect();
                delays.sort_unstable();
                delays.dedup();
                delays
            };
            let universes: Vec<String> = {
                let mut universes: Vec<String> = region_markets
                    .iter()
                    .filter_map(|m| m["universe"].as_str().map(str::to_string))
                    .collect();
                universes.sort();
                universes.dedup();
                universes
            };
            json!({
                "region": region,
                "cost": region_markets.len(),
                "delays": delays,
                "markets": region_markets,
                "neutralizations": ["SUBINDUSTRY", "INDUSTRY", "SECTOR", "MARKET", "NONE"],
                "pairs": [{ "maxTrade": "OFF", "maxPosition": "OFF" }],
                "positionAvailable": true,
                "total": region_markets.len(),
                "universes": universes
            })
        })
        .collect();
    let concurrency = state.engine.concurrency();
    Json(json!({
        "alphaId": alpha_id,
        "dataFields": [],
        "expression": expr,
        "groupingFields": ["sector", "industry", "subindustry"],
        "maxCores": concurrency,
        "problems": if markets.is_empty() {
            vec!["No markets synced yet; sign in and sync the catalog first."]
        } else if expr.trim().is_empty() {
            vec!["Expression cannot be empty."]
        } else {
            vec![]
        },
        "regions": regions,
        "settings": {
            "region": markets.first().and_then(|m| m["region"].as_str()).unwrap_or("USA"),
            "delay": markets.first().and_then(|m| m["delay"].as_i64()).unwrap_or(1),
            "universe": markets.first().and_then(|m| m["universe"].as_str()).unwrap_or("TOP3000"),
            "neutralization": "SUBINDUSTRY",
            "decay": 4,
            "truncation": 0.08,
            "pasteurization": "ON",
            "nanHandling": "ON",
            "testPeriod": "P1Y0M"
        },
        "totals": {
            "batches": total.div_ceil(concurrency.max(1)),
            "total": total,
            "simulations": total,
            "cost": total,
            "cores": concurrency.min(total)
        },
        "warnings": []
    }))
}

async fn api_account_genius(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    let user_id = state.user_id.read().await.clone();
    let full_name = state.full_name.read().await.clone();
    if !signed_in {
        return Json(json!({
            "signedIn": false,
            "userId": null,
            "fullName": null,
            "level": null,
            "geniusLevel": null,
            "consultantEligible": false,
            "valueFactor": null,
            "osmosis": null,
            "combinedAlphaScore": null,
            "combinedPowerPoolAlpha": null,
            "communityPoints": null,
            "simulationsYtd": null,
            "submissionsYtd": null,
            "note": "Sign in with your WorldQuant BRAIN account to fetch live metrics."
        }));
    }

    let uid = user_id.clone().unwrap_or_else(|| "self".into());
    let has_consultant_perm = state
        .permissions
        .read()
        .await
        .iter()
        .any(|p| p == "CONSULTANT");

    let mut level: Option<String> = None;
    let mut genius_level: Option<String> = None;
    let user_key = format!("user_self:{uid}");
    if let Ok(u) = state.brain.get_json::<Value>("/users/self").await {
        state.sync.cache_set_json(&user_key, &u).await;
        level = u["level"].as_str().map(str::to_string);
        genius_level = u["geniusLevel"].as_str().map(str::to_string);
    } else if let Some(u) = state.sync.cache_get_json(&user_key).await {
        level = u["level"].as_str().map(str::to_string);
        genius_level = u["geniusLevel"].as_str().map(str::to_string);
    }

    let mut sims_ytd: Option<i64> = None;
    let mut sim_records: Vec<Value> = Vec::new();
    let mut max_streak: i64 = 0;
    let sim_key = format!("sim_activity:{uid}");
    let sim_val = match state
        .brain
        .get_json::<Value>("/users/self/activities/simulations")
        .await
    {
        Ok(v) => {
            state.sync.cache_set_json(&sim_key, &v).await;
            Some(v)
        }
        Err(_) => state.sync.cache_get_json(&sim_key).await,
    };
    if let Some(v) = sim_val {
        sims_ytd = v["ytd"]["value"].as_i64();
        if let Some(arr) = v["records"]["records"].as_array() {
            sim_records = arr.clone();
            max_streak = sim_records
                .iter()
                .filter(|r| r[1].as_i64().unwrap_or(0) > 0)
                .count() as i64;
        }
    }

    let mut subs_ytd: Option<i64> = None;
    let mut sub_records: Vec<Value> = Vec::new();
    let sub_key = format!("sub_activity:{uid}");
    let sub_val = match state
        .brain
        .get_json::<Value>("/users/self/activities/submissions")
        .await
    {
        Ok(v) => {
            state.sync.cache_set_json(&sub_key, &v).await;
            Some(v)
        }
        Err(_) => state.sync.cache_get_json(&sub_key).await,
    };
    if let Some(v) = sub_val {
        subs_ytd = v["ytd"]["value"].as_i64();
        if let Some(arr) = v["records"]["records"].as_array() {
            sub_records = arr.clone();
        }
    }

    // Compute real operator & field usage from logged-in account's BRAIN alphas
    let (ops_per_alpha, ops_used, fields_per_alpha, fields_used) = {
        use std::collections::HashSet;
        let alphas = state.brain_alphas.read().await;
        let n = alphas.len();
        let mut total_ops: i64 = 0;
        let mut uniq_ops: HashSet<String> = HashSet::new();
        let mut total_fields: usize = 0;
        let mut uniq_fields: HashSet<String> = HashSet::new();
        for a in alphas.iter() {
            total_ops += a["operatorCount"].as_i64().unwrap_or(0);
            let expr = a["expression"].as_str().unwrap_or("");
            let bytes = expr.as_bytes();
            let mut i = 0;
            let mut alpha_fields: HashSet<String> = HashSet::new();
            while i < bytes.len() {
                if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                    let start = i;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let tok = &expr[start..i];
                    let mut j = i;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'(' {
                        uniq_ops.insert(tok.to_string());
                    } else if tok != "true"
                        && tok != "false"
                        && tok != "subindustry"
                        && tok != "industry"
                        && tok != "sector"
                        && tok != "market"
                        && tok != "country"
                    {
                        alpha_fields.insert(tok.to_string());
                        uniq_fields.insert(tok.to_string());
                    }
                } else {
                    i += 1;
                }
            }
            total_fields += alpha_fields.len();
        }
        if n > 0 {
            (
                ((total_ops as f64 / n as f64) * 100.0).round() / 100.0,
                uniq_ops.len() as i64,
                ((total_fields as f64 / n as f64) * 100.0).round() / 100.0,
                uniq_fields.len() as i64,
            )
        } else {
            (0.0, 0, 0.0, 0)
        }
    };

    let mut consultant_eligible = false;
    let mut value_factor: Option<f64> = None;
    let mut osmosis: Option<f64> = None;
    let mut combined_alpha: Option<f64> = None;
    let mut combined_selected: Option<f64> = None;
    let mut combined_pp: Option<f64> = None;
    let mut community_points: Option<f64> = None;
    let mut note: Option<String> = None;

    let cons_key = format!("consultant_summary:{uid}");
    let cons_val = match state
        .brain
        .get_json::<Value>("/users/self/consultant/summary")
        .await
    {
        Ok(v) => {
            state.sync.cache_set_json(&cons_key, &v).await;
            Some(v)
        }
        Err(_) => state.sync.cache_get_json(&cons_key).await,
    };

    if let Some(v) = cons_val {
        consultant_eligible = true;
        let cur = &v["performance"]["current"];
        value_factor = cur["valueFactor"]
            .as_f64()
            .or_else(|| v["valueFactor"].as_f64());
        osmosis = cur["combinedOsmosisPerformance"]
            .as_f64()
            .or_else(|| v["combinedOsmosisPerformance"].as_f64())
            .or_else(|| v["osmosis"].as_f64());
        combined_alpha = cur["combinedAlphaPerformance"]
            .as_f64()
            .or_else(|| v["combinedAlphaPerformance"].as_f64());
        combined_selected = cur["combinedSelectedAlphaPerformance"]
            .as_f64()
            .or_else(|| v["combinedSelectedAlphaPerformance"].as_f64());
        combined_pp = cur["combinedPowerPoolAlphaPerformance"]
            .as_f64()
            .or_else(|| v["combinedPowerPoolAlphaPerformance"].as_f64());
        community_points = cur["communityActivity"]
            .as_f64()
            .or_else(|| v["communityActivity"].as_f64());
        if let Some(gl) = v["geniusLevel"]
            .as_str()
            .or_else(|| cur["geniusLevel"].as_str())
        {
            genius_level = Some(gl.to_string());
        }
    } else if has_consultant_perm {
        consultant_eligible = true;
        note = Some("BRAIN Consultant summary temporarily unavailable (showing cached tie-breaker & activity metrics).".to_string());
    } else {
        let lvl = level.as_deref().unwrap_or("BRONZE");
        note = Some(format!(
            "WorldQuant BRAIN Consultant tier required for Value Factor, Osmosis, Combined Alpha, and Community Points (current account level: {lvl}). Tie-breaker & activity metrics below are live from your {lvl} account."
        ));
    }

    Json(json!({
        "signedIn": true,
        "userId": user_id,
        "fullName": if full_name.is_empty() { Value::Null } else { json!(full_name) },
        "level": level,
        "geniusLevel": genius_level,
        "consultantEligible": consultant_eligible,
        "valueFactor": value_factor,
        "osmosis": osmosis,
        "combinedAlphaScore": combined_alpha,
        "combinedSelectedAlpha": combined_selected,
        "combinedPowerPoolAlpha": combined_pp,
        "communityPoints": community_points,
        "simulationsYtd": sims_ytd,
        "submissionsYtd": subs_ytd,
        "operatorsPerAlpha": ops_per_alpha,
        "operatorsUsed": ops_used,
        "fieldsPerAlpha": fields_per_alpha,
        "fieldsUsed": fields_used,
        "maxSimulationStreak": max_streak,
        "simulationActivity": sim_records,
        "submissionActivity": sub_records,
        "note": note
    }))
}

async fn api_submission_performance(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    if !signed_in {
        return Json(json!({
            "signedIn": false,
            "submissions": [],
            "series": []
        }));
    }

    let mut subs: Vec<Value> = {
        let alphas = state.brain_alphas.read().await;
        alphas
            .iter()
            .filter(|a| a["status"].as_str() == Some("ACTIVE") || a["dateSubmitted"].is_string())
            .cloned()
            .collect()
    };
    subs.sort_by(|a, b| {
        let da = a["dateSubmitted"].as_str().unwrap_or("");
        let db = b["dateSubmitted"].as_str().unwrap_or("");
        da.cmp(db)
    });

    let mut out_subs = Vec::new();
    let mut handles = Vec::new();

    for a in subs.iter().take(10) {
        let aid = a["alphaId"].as_str().unwrap_or("").to_string();
        let turnover = a["turnover"].as_f64().unwrap_or(0.0);
        let gross_ret = a["returns"].as_f64().unwrap_or(0.0);
        let drag_ratio = (turnover * 0.015).min(0.45);
        let after_cost_ret = gross_ret * (1.0 - drag_ratio);

        out_subs.push(json!({
            "alphaId": aid,
            "name": a["name"],
            "dateSubmitted": a["dateSubmitted"],
            "region": a["region"],
            "universe": a["universe"],
            "sharpe": a["sharpe"],
            "fitness": a["fitness"],
            "turnover": turnover,
            "returns": gross_ret,
            "afterCostReturn": after_cost_ret,
            "drawdown": a["drawdown"]
        }));

        let sync = state.sync.clone();
        let brain = state.brain.clone();
        let aid_clone = aid.clone();
        handles.push(tokio::spawn(async move {
            let pnl_key = format!("pnl:{aid_clone}");
            let v = if let Some(cached) = sync.cache_get_json(&pnl_key).await {
                Some(cached)
            } else {
                let path = format!("/alphas/{aid_clone}/recordsets/pnl");
                match brain.get_json::<Value>(&path).await {
                    Ok(v) => {
                        if v["records"].as_array().is_some_and(|a| !a.is_empty()) {
                            sync.cache_set_json(&pnl_key, &v).await;
                        }
                        Some(v)
                    }
                    Err(_) => None,
                }
            };
            (drag_ratio, v)
        }));
    }

    let mut combined_map: std::collections::BTreeMap<String, (f64, f64)> =
        std::collections::BTreeMap::new();
    for h in handles {
        if let Ok((drag_ratio, Some(v))) = h.await
            && let Some(records) = v["records"].as_array()
        {
            let step = (records.len() / 60).max(1);
            for (idx, row) in records.iter().enumerate() {
                if idx % step != 0 && idx != records.len() - 1 {
                    continue;
                }
                if let (Some(d), Some(p)) = (row[0].as_str(), row[1].as_f64()) {
                    let ac = row[2].as_f64().unwrap_or(p * (1.0 - drag_ratio));
                    let entry = combined_map.entry(d.to_string()).or_insert((0.0, 0.0));
                    entry.0 += p;
                    entry.1 += ac;
                }
            }
        }
    }

    let series: Vec<Value> = combined_map
        .into_iter()
        .map(|(date, (pnl, after_cost))| {
            json!({
                "date": date,
                "pnl": pnl,
                "afterCost": after_cost
            })
        })
        .collect();

    Json(json!({
        "signedIn": true,
        "submissions": out_subs,
        "series": series
    }))
}

async fn api_not_found() -> error::AppError {
    error::AppError::NotFound("API route not found".into())
}

async fn serve_web_fallback(req: Request<Body>) -> Response {
    let raw_path = req.uri().path().trim_start_matches('/');
    let web_dir = std::env::var("ALPHALAB_WEB_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("web"));

    let disk_candidate = if raw_path.is_empty() {
        web_dir.join("index.html")
    } else {
        web_dir.join(raw_path)
    };
    let clean_rel = !raw_path.contains("..") && !raw_path.starts_with('/');
    if clean_rel
        && disk_candidate.is_file()
        && let Ok(bytes) = tokio::fs::read(&disk_candidate).await
    {
        let mime = mime_guess::from_path(&disk_candidate).first_or_octet_stream();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let embed_key = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };
    if clean_rel && let Some(content) = EmbeddedWeb::get(embed_key) {
        let mime = mime_guess::from_path(embed_key).first_or_octet_stream();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .body(Body::from(content.data.into_owned()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let spa_disk = web_dir.join("index.html");
    if spa_disk.is_file()
        && let Ok(bytes) = tokio::fs::read(&spa_disk).await
    {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    if let Some(index) = EmbeddedWeb::get("index.html") {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(index.data.into_owned()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    StatusCode::NOT_FOUND.into_response()
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/today", get(api_today))
        .route("/api/today/bar", get(api_today_bar))
        .route("/api/today/run", post(api_empty_ok))
        .route("/api/quarter", get(api_quarter))
        .route("/api/quarter/operators", get(api_operators))
        .route("/api/simulations/engine", get(api_engine))
        .route("/api/simulations/active", get(api_active_sims))
        .route(
            "/api/simulations/{record_id}/cancel",
            post(api_simulation_cancel),
        )
        .route(
            "/api/simulations/queue",
            axum::routing::delete(api_simulations_drop_queue),
        )
        .route(
            "/api/preferences",
            get(api_preferences).patch(api_preferences_patch),
        )
        .route(
            "/api/preferences/tag-groups",
            get(api_tag_groups)
                .put(api_tag_groups)
                .patch(api_tag_groups),
        )
        .route(
            "/api/preferences/correlation-breaker",
            get(api_empty_obj).put(api_empty_obj).patch(api_empty_obj),
        )
        .route(
            "/api/preferences/super-lab",
            get(api_empty_obj).put(api_empty_obj).patch(api_empty_obj),
        )
        .route("/api/update", get(api_update))
        .route("/api/lab-tasks", get(api_lab_tasks))
        .route("/api/lab-tasks/run-all", post(api_lab_tasks_run_all))
        .route(
            "/api/lab-tasks/{id}",
            patch(api_lab_task_patch).delete(api_lab_task_delete),
        )
        .route("/api/lab-tasks/{id}/run", post(api_lab_task_run))
        .route("/api/lab-tasks/{id}/pause", post(api_lab_task_pause))
        .route("/api/lab-tasks/{id}/stop", post(api_lab_task_stop))
        .route("/api/lab-tasks/{id}/name", put(api_lab_task_rename))
        .route("/api/lab-tasks/{id}/top", get(api_lab_task_top))
        .route("/api/lab-tasks/submittable", get(api_lab_tasks_submittable))
        .route(
            "/api/lab-tasks/power-pool-correlation",
            post(api_power_pool_correlation),
        )
        .route("/api/tasks", get(api_tasks))
        .route("/api/vault", get(api_vault))
        .route("/api/vault/alphas/query", post(api_vault_alphas_query))
        .route("/api/vault/alphas/group", post(api_vault_alphas_group))
        .route("/api/vault/alphas/after-cost", post(api_vault_after_cost))
        .route(
            "/api/vault/alphas/{alpha_id}/detail",
            get(api_vault_alpha_detail),
        )
        .route("/api/vault/alphas/{alpha_id}/pnl", get(api_vault_alpha_pnl))
        .route("/api/vault/submittable", get(api_vault_submittable))
        .route("/api/vault/sync", post(api_vault_sync))
        .route("/api/vault/download-pnl", post(api_empty_obj))
        .route("/api/vault/import-tagged", post(api_empty_obj))
        .route("/api/alphas/summary", get(api_alphas_summary))
        .route("/api/alphas/tags", get(api_alphas_tags))
        .route("/api/alphas/{alpha_id}", get(api_alpha_info))
        .route("/api/portfolio/members", get(api_portfolio_members))
        .route("/api/portfolio/compute", post(api_portfolio_compute))
        .route("/api/portfolio/markdown", post(api_empty_obj))
        .route("/api/portfolio/sync", post(api_portfolio_sync))
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/verify", post(api_auth_verify))
        .route("/api/auth/new-check", post(api_auth_new_check))
        .route("/api/auth/logout", post(api_auth_logout))
        .route("/api/auth/brain-window", post(api_auth_brain_window))
        .route("/api/auth/settings-options", post(api_settings_options))
        .route("/api/catalog/scopes", get(api_catalog_scopes))
        .route("/api/catalog/size", get(api_catalog_size))
        .route("/api/catalog/markets", get(api_catalog_markets))
        .route("/api/catalog/sync-all", post(api_catalog_sync_all))
        .route("/api/catalog/sync-progress", get(api_catalog_sync_progress))
        .route("/api/catalog/counts", get(api_catalog_counts))
        .route("/api/catalog/stats", get(api_catalog_stats))
        .route("/api/catalog/facets", post(api_catalog_facets))
        .route("/api/catalog/fields", post(api_catalog_fields))
        .route("/api/catalog/datasets", get(api_catalog_datasets))
        .route("/api/catalog/tree", get(api_catalog_tree))
        .route("/api/catalog/pyramids", get(api_catalog_pyramids))
        .route("/api/catalog/field-search", get(api_catalog_field_search))
        .route("/api/llm/keys", get(api_llm_keys).post(api_llm_keys_add))
        .route("/api/llm/keys/check", post(api_empty_arr))
        .route(
            "/api/llm/keys/{id}",
            axum::routing::put(api_llm_keys_update).delete(api_llm_keys_delete),
        )
        .route("/api/llm/keys/{id}/check", post(api_llm_keys_check))
        .route(
            "/api/llm/custom-connect",
            get(api_llm_custom_connect_get).post(api_llm_custom_connect),
        )
        .route(
            "/api/llm/models",
            get(api_llm_models)
                .put(api_llm_models_set)
                .delete(api_llm_models_del),
        )
        .route("/api/llm/providers", get(api_llm_providers))
        .route(
            "/api/llm/providers/{provider}/models",
            get(api_llm_provider_models),
        )
        .route("/api/llm/prompts", get(api_llm_prompts))
        .route(
            "/api/chat",
            post(api_chat).layer(axum::extract::DefaultBodyLimit::max(25 * 1024 * 1024)),
        )
        .route("/api/chat/options", get(api_chat_options))
        .route(
            "/api/chat/threads",
            get(api_chat_threads).delete(api_chat_threads_clear),
        )
        .route("/api/search-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/search-lab/options", get(api_search_lab_options))
        .route("/api/search-lab/preview", post(api_search_lab_preview))
        .route("/api/search-lab/tasks", post(api_search_lab_tasks))
        .route("/api/template-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/template-lab/options", get(api_template_lab_options))
        .route(
            "/api/template-lab/templates",
            get(api_template_lab_templates).post(api_template_lab_create),
        )
        .route(
            "/api/template-lab/templates/{id}",
            put(api_template_lab_update).delete(api_template_lab_delete),
        )
        .route("/api/template-lab/stats", post(api_template_lab_stats))
        .route("/api/template-lab/preview", post(api_template_lab_preview))
        .route("/api/template-lab/tasks", post(api_template_lab_tasks))
        .route("/api/evolution-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/evolution-lab/options", get(api_evolution_lab_options))
        .route(
            "/api/evolution-lab/preview",
            post(api_evolution_lab_preview),
        )
        .route("/api/evolution-lab/tasks", post(api_evolution_lab_tasks))
        .route(
            "/api/power-pool-lab",
            get(api_empty_obj).post(api_empty_obj),
        )
        .route(
            "/api/power-pool-lab/options",
            get(api_power_pool_lab_options),
        )
        .route(
            "/api/power-pool-lab/preview",
            post(api_power_pool_lab_preview),
        )
        .route("/api/power-pool-lab/tasks", post(api_power_pool_lab_tasks))
        .route("/api/remix-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/remix-lab/preview", post(api_remix_lab_preview))
        .route("/api/remix-lab/tasks", post(api_remix_lab_tasks))
        .route(
            "/api/super-lab/plan",
            get(api_super_lab_plan).post(api_super_lab_plan),
        )
        .route(
            "/api/super-lab/tasks",
            get(api_empty_arr).post(api_super_lab_tasks),
        )
        .route(
            "/api/tools/settings-sampler",
            get(api_empty_obj).post(api_empty_obj),
        )
        .route(
            "/api/tools/settings-sampler/preview",
            post(api_settings_sampler_preview),
        )
        .route(
            "/api/tools/settings-sampler/tasks",
            post(api_settings_sampler_tasks),
        )
        .route(
            "/api/tools/correlation-breaker",
            get(api_empty_obj).post(api_empty_obj),
        )
        .route(
            "/api/tools/correlation-breaker/preview",
            post(api_correlation_breaker_preview),
        )
        .route(
            "/api/tools/correlation-breaker/tasks",
            post(api_correlation_breaker_tasks),
        )
        .route(
            "/api/tools/fields-sampler",
            get(api_empty_obj).post(api_empty_obj),
        )
        .route(
            "/api/tools/fields-sampler/preview",
            post(api_fields_sampler_preview),
        )
        .route(
            "/api/tools/fields-sampler/tasks",
            post(api_fields_sampler_tasks),
        )
        .route(
            "/api/tools/paste-alphas",
            get(api_empty_obj).post(api_empty_obj),
        )
        .route("/api/tools/paste-alphas/read", post(api_paste_alphas_read))
        .route(
            "/api/tools/paste-alphas/preview",
            post(api_paste_alphas_preview),
        )
        .route(
            "/api/tools/paste-alphas/tasks",
            post(api_paste_alphas_tasks),
        )
        .route(
            "/api/tools/paste-alphas/tasks/{id}/copy",
            post(api_paste_alphas_copy),
        )
        .route("/api/competitions", get(api_competitions))
        .route("/api/account/genius", get(api_account_genius))
        .route(
            "/api/account/submission-performance",
            get(api_submission_performance),
        )
        .route("/api/goals", get(get_goal).post(set_goal))
        .route("/api/alphas", get(list_alphas))
        .route("/api/validate", post(validate_expr))
        .route("/api/{*rest}", any(api_not_found))
        .fallback(serve_web_fallback)
        .layer(middleware::from_fn(local_api_guard))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    async fn test_state() -> Arc<AppState> {
        static TEST_DB_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_DB_SEQ.fetch_add(1, Ordering::Relaxed);
        let db_path =
            std::env::temp_dir().join(format!("alphalabs_test_{}_{}.db", std::process::id(), seq));
        let db = db::Database::connect(&db_path).await.expect("test sqlite");
        let http = reqwest::Client::builder().build().expect("reqwest client");
        let brain = brain::BrainClient::new(http.clone());
        let sync = sync::SyncEngine::new(brain.clone(), db.clone());
        let data_dir = std::env::temp_dir()
            .join(format!("alphalabs_test_data_{}_{}", std::process::id(), seq));
        let secrets = SecretStore::load_or_create(&data_dir);
        Arc::new(AppState {
            data_dir,
            secrets,
            db,
            brain,
            sync,
            goal: RwLock::new(ResearchGoal {
                mode: GoalMode::Quarter,
                scope: "2026-Q4".into(),
                target_alphas: 30,
                target_sharpe: 2.0,
                submitted: 0,
            }),
            saved_goal: RwLock::new(None),
            engine: Arc::new(engine::Engine::new(engine::EngineConfig::default())),
            http,
            signed_in: RwLock::new(false),
            email: RwLock::new(String::new()),
            password: RwLock::new(None),
            user_id: RwLock::new(None),
            full_name: RwLock::new(String::new()),
            permissions: RwLock::new(vec![]),
            verification_url: RwLock::new(None),
            llm_keys: RwLock::new(vec![]),
            llm_models: RwLock::new(vec![]),
            brain_alphas: RwLock::new(vec![]),
            brain_datasets: RwLock::new(vec![]),
            brain_fields: RwLock::new(vec![]),
            brain_operators: RwLock::new(vec![]),
            brain_markets: RwLock::new(vec![]),
            brain_fields_total: RwLock::new(0),
            sync_progress: RwLock::new(None),
            sims_used_today: RwLock::new(0),
            sims_limit: RwLock::new(400),
            chat_history: RwLock::new(vec![]),
            lab_tasks: RwLock::new(vec![]),
            next_task_id: AtomicU64::new(1),
            templates: RwLock::new(vec![]),
            next_template_id: AtomicU64::new(1),
        })
    }

    #[tokio::test]
    async fn health_returns_ok() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&body[..], b"ok");
    }

    #[tokio::test]
    async fn unknown_api_route_returns_404() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn settings_sampler_preview_returns_valid_market_rows() {
        let state = test_state().await;
        // No synced markets: honest empty preview, no invented rows/totals.
        let app = build_router(state.clone());
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tools/settings-sampler/preview")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"expression":"rank(close)"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(val["regions"].as_array().map(|a| a.len()), Some(0));
        assert_eq!(val["totals"]["simulations"], 0);

        *state.brain_markets.write().await = vec![json!({
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "instrument_type": "EQUITY", "fields": 100
        })];
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tools/settings-sampler/preview")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"expression":"rank(close)"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            val["regions"][0]["markets"]
                .as_array()
                .is_some_and(|m| !m.is_empty())
        );
        assert!(val["regions"][0]["markets"][0]["agentTruncation"].is_number());
        assert!(val["totals"]["batches"].is_number());
        assert_eq!(val["totals"]["simulations"], 1);
    }

    #[tokio::test]
    async fn template_lab_stats_returns_tuple_arrays() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/template-lab/stats")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"region":"USA","delay":1,"templates":[{"text":"rank($field)","variables":{}}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        let stat = &val["stats"][0];
        assert!(stat["limits"].as_array().is_some_and(|a| a.len() == 2));
        assert!(stat["fields"].as_array().is_some_and(|a| a.len() == 2));
        assert!(stat["operators"].as_array().is_some_and(|a| a.len() == 2));
        assert!(stat["missing"].is_array());
        assert_eq!(stat["holes"], 1);
        assert_eq!(stat["missing"][0], "field");
    }

    async fn get_json(app: Router, uri: &str) -> (StatusCode, Value) {
        let resp = app
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap_or(Value::Null);
        (status, val)
    }

    async fn post_json(app: Router, uri: &str, body: &str) -> (StatusCode, Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap_or(Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn unknown_alpha_is_404_and_no_fabricated_data() {
        let app = build_router(test_state().await);
        for uri in [
            "/api/alphas/doesnotexist",
            "/api/vault/alphas/doesnotexist/detail",
            "/api/vault/alphas/doesnotexist/pnl",
        ] {
            let (status, _) = get_json(app.clone(), uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        // Empty catalog/alphas report real zeros and empty lists.
        let (_, counts) = get_json(app.clone(), "/api/catalog/counts").await;
        assert_eq!(counts, json!({ "datasets": 0, "fields": 0, "operators": 0 }));
        let (_, alphas) = get_json(app.clone(), "/api/alphas").await;
        assert_eq!(alphas.as_array().map(|a| a.len()), Some(0));
        let (_, tags) = get_json(app.clone(), "/api/alphas/tags").await;
        assert_eq!(tags.as_array().map(|a| a.len()), Some(0));
        // Power-pool correlation for an unknown alpha is unmeasured.
        let (_, corr) = post_json(
            app.clone(),
            "/api/lab-tasks/power-pool-correlation",
            r#"{"alphaIds":["doesnotexist"]}"#,
        )
        .await;
        assert_eq!(corr["poolSize"], 0);
        assert_eq!(corr["rows"][0]["unmeasured"], true);
        assert!(corr["rows"][0]["correlation"].is_null());
    }

    #[tokio::test]
    async fn engine_status_and_active_are_real() {
        let state = test_state().await;
        *state.lab_tasks.write().await = vec![
            json!({ "id": 1, "lab": "template", "status": "queued" }),
            json!({ "id": 2, "lab": "search", "status": "waiting" }),
            json!({ "id": 3, "lab": "search", "status": "complete" }),
        ];
        let app = build_router(state);
        let (status, engine) = get_json(app.clone(), "/api/simulations/engine").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(engine["slots"], 3);
        assert_eq!(engine["slotsUsed"], 0);
        assert_eq!(engine["slotsFree"], 3);
        assert_eq!(engine["queuedTotal"], 2);
        assert_eq!(engine["connection"]["state"], "DISCONNECTED");
        let (_, active) = get_json(app, "/api/simulations/active").await;
        assert_eq!(active.as_array().map(|a| a.len()), Some(0));
    }

    #[tokio::test]
    async fn task_run_without_sign_in_waits_instead_of_running_forever() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let (_, added) = post_json(
            app.clone(),
            "/api/template-lab/tasks",
            r#"{"template_name":"T","template":"rank($field)","variables":{"field":{"kind":"values","values":"close, open"}},"region":"USA","delay":1,"universes":["TOP3000"],"neutralizations":["INDUSTRY"],"simulations":5,"cores":2}"#,
        )
        .await;
        let id = added["id"].as_u64().expect("task id");
        // Template + variables are stored for expansion at dispatch time.
        let stored = state.lab_tasks.read().await[0].clone();
        assert_eq!(stored["template"], "rank($field)");
        assert_eq!(stored["variables"]["field"]["kind"], "values");
        assert_eq!(stored["neutralization"], "INDUSTRY");

        let (status, task) = post_json(app.clone(), &format!("/api/lab-tasks/{id}/run"), "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(task["status"], "waiting");
        assert!(
            task["message"].as_str().unwrap_or("").contains("sign in"),
            "{}",
            task["message"]
        );

        // run-all also dispatches through the engine (still waiting).
        let (_, all) = post_json(app.clone(), "/api/lab-tasks/run-all", "{}").await;
        assert_eq!(all["slots"], 3);
        assert_eq!(all["tasks"][0]["status"], "waiting");

        // Cancelling an unknown simulation is a 404; dropping the queue
        // settles the waiting task as cancelled.
        let (status, _) = post_json(app.clone(), "/api/simulations/99999/cancel", "{}").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/simulations/queue")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let dropped: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(dropped["dropped"], 1);
        assert_eq!(state.lab_tasks.read().await[0]["status"], "cancelled");
    }

    #[tokio::test]
    async fn boot_reconcile_fails_stale_running_tasks() {
        let state = test_state().await;
        *state.lab_tasks.write().await = vec![
            json!({ "id": 1, "lab": "template", "status": "running", "message": "x",
                    "failures": [], "simulated": 0, "failed": 0 }),
            json!({ "id": 2, "lab": "template", "status": "queued", "message": "x",
                    "failures": [], "simulated": 0, "failed": 0 }),
        ];
        state.engine.clone().reconcile_on_boot(&state).await;
        let tasks = state.lab_tasks.read().await;
        assert_eq!(tasks[0]["status"], "failed");
        assert!(tasks[0]["finishedAt"].is_string());
        assert!(
            tasks[0]["error"]
                .as_str()
                .unwrap_or("")
                .contains("Interrupted")
        );
        assert_eq!(tasks[1]["status"], "queued");
    }

    #[test]
    fn now_iso_utc_is_real_system_time() {
        let now = now_iso_utc();
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let (year, month, day) = civil_from_days(secs.div_euclid(86400));
        assert!(
            now.starts_with(&format!("{year:04}-{month:02}-{day:02}T")),
            "{now}"
        );
        assert!(now.ends_with('Z'));
    }

    #[tokio::test]
    async fn vault_alphas_query_filters_submitted_and_unsubmitted() {
        let state = test_state().await;
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "a1", "status": "ACTIVE", "region": "USA", "delay": 1, "universe": "TOP3000", "sharpe": 2.1, "dateCreated": "2026-12-01"}),
            json!({"alphaId": "a2", "status": "UNSUBMITTED", "region": "USA", "delay": 1, "universe": "TOP3000", "sharpe": 1.4, "dateCreated": "2026-12-02"}),
        ];
        let app = build_router(state.clone());
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/alphas/query")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"submitted":true,"limit":10,"offset":0}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(val["total"], 1);
        assert_eq!(val["results"][0]["alphaId"], "a1");

        let resp2 = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/alphas/query")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"submitted":false,"limit":10,"offset":0}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let val2: Value =
            serde_json::from_slice(&to_bytes(resp2.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(val2["total"], 1);
        assert_eq!(val2["results"][0]["alphaId"], "a2");
    }

    #[tokio::test]
    async fn vault_sync_returns_sync_started() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/sync")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(val["taskId"], "vault-sync");
        assert!(val["since"].is_string());
    }

    #[test]
    fn extract_offered_markets_parses_nested_simulation_options() {
        let opts = json!({
            "actions": {
                "POST": {
                    "type": {
                        "choices": [{
                            "value": "REGULAR",
                            "settings": {
                                "children": {
                                    "region": {
                                        "choices": {
                                            "instrumentType": {
                                                "EQUITY": [
                                                    {"value": "USA"},
                                                    {"value": "CHN"},
                                                    {"value": "ALL"}
                                                ]
                                            }
                                        }
                                    },
                                    "delay": {
                                        "choices": {
                                            "instrumentType": {
                                                "EQUITY": {
                                                    "region": {
                                                        "USA": [{"value": 1}],
                                                        "CHN": [{"value": 0}, {"value": 1}]
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    "universe": {
                                        "choices": {
                                            "instrumentType": {
                                                "EQUITY": {
                                                    "region": {
                                                        "USA": {
                                                            "delay": {
                                                                "1": [{"value": "TOP3000"}, {"value": "TOP1000"}]
                                                            }
                                                        },
                                                        "CHN": {
                                                            "delay": {
                                                                "0": [{"value": "TOP2000U"}],
                                                                "1": [{"value": "TOP2000U"}]
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }]
                    }
                }
            }
        });
        let markets = extract_offered_markets(&opts);
        assert_eq!(
            markets,
            vec![
                ("USA".into(), 1, "TOP3000".into()),
                ("USA".into(), 1, "TOP1000".into()),
                ("CHN".into(), 0, "TOP2000U".into()),
                ("CHN".into(), 1, "TOP2000U".into()),
            ]
        );
    }

    #[test]
    fn eastern_date_and_reset_secs_is_valid() {
        let (date, reset) = eastern_date_and_reset_secs();
        assert_eq!(date.len(), 10);
        assert!((1..=86400).contains(&reset));
    }

    #[tokio::test]
    async fn portfolio_members_includes_investability() {
        let state = test_state().await;
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "p1", "status": "ACTIVE", "maxTrade": "ON", "maxPosition": "OFF"}),
            json!({"alphaId": "p2", "status": "ACTIVE", "maxTrade": "OFF", "maxPosition": "OFF"}),
        ];
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/portfolio/members")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(val["members"][0]["investability"], "max_trade");
        assert_eq!(val["members"][1]["investability"], "none");
    }

    #[tokio::test]
    async fn vault_after_cost_computes_5bps() {
        let state = test_state().await;
        *state.brain_alphas.write().await =
            vec![json!({"alphaId": "ac1", "sharpe": 2.0, "turnover": 0.2, "returns": 0.1})];
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/alphas/after-cost")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"alphaIds":["ac1"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert!(val["figures"]["ac1"]["sharpe"].is_number());
        assert!(val["figures"]["ac1"]["returns"].is_number());
    }

    #[tokio::test]
    async fn lab_tasks_enqueue_and_lifecycle_works() {
        let app = build_router(test_state().await);
        let add_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/search-lab/tasks")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"region":"USA","delay":1,"universe":"TOP3000","simulations":25,"cores":4}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add_resp.status(), StatusCode::OK);
        let added: Value =
            serde_json::from_slice(&to_bytes(add_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let id = added["id"].as_u64().expect("task id");

        let list_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/lab-tasks")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let listed: Value =
            serde_json::from_slice(&to_bytes(list_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(listed["tasks"].as_array().map(|a| a.len()), Some(1));
        assert_eq!(listed["tasks"][0]["id"].as_u64(), Some(id));
    }

    #[tokio::test]
    async fn paste_alphas_read_and_preview_works() {
        let app = build_router(test_state().await);
        let read_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tools/paste-alphas/read")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"rank(close)\nts_rank(volume, 20)"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(read_resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(read_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(val["alphas"].as_array().map(|a| a.len()), Some(2));
    }

    #[tokio::test]
    async fn vault_extracts_and_filters_by_fields() {
        let state = test_state().await;
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "f1", "status": "UNSUBMITTED", "region": "USA", "delay": 1, "universe": "TOP3000", "expression": "ts_rank(close / volume, 20)", "dateCreated": "2026-12-01"}),
            json!({"alphaId": "f2", "status": "UNSUBMITTED", "region": "USA", "delay": 1, "universe": "TOP3000", "expression": "rank(vwap)", "dateCreated": "2026-12-02"}),
        ];
        let app = build_router(state);

        let vault_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/vault")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(vault_resp.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(vault_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let field_names: Vec<&str> = v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["name"].as_str())
            .collect();
        assert!(field_names.contains(&"close"));
        assert!(field_names.contains(&"volume"));
        assert!(field_names.contains(&"vwap"));
        assert!(!field_names.contains(&"ts_rank"));

        let query_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/alphas/query")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"submitted":false,"fields":["close","vwap"],"fields_all":false,"limit":10,"offset":0}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(query_resp.status(), StatusCode::OK);
        let q: Value =
            serde_json::from_slice(&to_bytes(query_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(q["total"].as_u64(), Some(2));
    }

    #[tokio::test]
    async fn vault_filters_by_submittable_tiers() {
        let state = test_state().await;
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "reg1", "status": "UNSUBMITTED", "submittable": true, "pending": true, "classifications": ["REGULAR:REGULAR"], "region": "USA", "delay": 1, "universe": "TOP3000", "dateCreated": "2026-12-01"}),
            json!({"alphaId": "pp1", "status": "UNSUBMITTED", "submittable": true, "pending": false, "classifications": ["POWER_POOL:POWER_POOL"], "region": "USA", "delay": 1, "universe": "TOP3000", "dateCreated": "2026-12-02"}),
            json!({"alphaId": "fail1", "status": "UNSUBMITTED", "submittable": false, "pending": true, "failedChecks": ["LOW_SHARPE"], "region": "USA", "delay": 1, "universe": "TOP3000", "dateCreated": "2026-12-03"}),
        ];
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/vault/alphas/query")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"submitted":false,"submittable_tiers":["regular"],"limit":10,"offset":0}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(val["total"].as_u64(), Some(1));
        assert_eq!(val["results"][0]["alphaId"].as_str(), Some("reg1"));
    }

    #[tokio::test]
    async fn chat_accepts_pdf_and_document_attachments() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"text":"Generate an alpha","model":"local-fastexpr","attachments":[{"name":"hypothesis.pdf","mimeType":"application/pdf","data":"JVBERi0xLjQK"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert!(val["reply"].as_str().is_some_and(|s| !s.is_empty()));
    }

    #[tokio::test]
    async fn portfolio_compute_respects_alpha_ids() {
        let state = test_state().await;
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "p1", "status": "ACTIVE", "sharpe": 2.0, "fitness": 1.5, "turnover": 0.2}),
            json!({"alphaId": "p2", "status": "ACTIVE", "sharpe": 1.0, "fitness": 0.8, "turnover": 0.1}),
        ];
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/portfolio/compute")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"alpha_ids":["p1"],"cost_bps":5}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(val["alphas"].as_u64(), Some(1));
        assert_eq!(val["ids"][0].as_str(), Some("p1"));
        assert_eq!(val["stats"]["inSample"]["sharpe"].as_f64(), Some(2.0));
    }

    #[tokio::test]
    async fn embedded_web_serves_index_and_spa_routes() {
        let app = build_router(test_state().await);
        for uri in ["/", "/dashboard", "/pool/stored"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "failed on {uri}");
            let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let html = String::from_utf8_lossy(&body);
            assert!(html.contains("<html"), "expected html for {uri}");
        }
    }

    #[tokio::test]
    async fn research_goal_save_and_dynamic_submitted_count_works() {
        let state = test_state().await;
        let (cur_q, cur_start, _) = recent_quarters(1).into_iter().next().unwrap();
        *state.brain_alphas.write().await = vec![
            json!({"alphaId": "a1", "status": "ACTIVE", "dateSubmitted": format!("{cur_start}T10:00:00-05:00")}),
            json!({"alphaId": "a2", "status": "UNSUBMITTED", "dateCreated": format!("{cur_start}T11:00:00-05:00")}),
        ];
        let app = build_router(state);

        let initial = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/goals")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(initial.status(), StatusCode::OK);
        let v0: Value =
            serde_json::from_slice(&to_bytes(initial.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(v0["saved"].as_bool(), Some(false));
        assert_eq!(v0["submitted"].as_u64(), Some(1));

        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/goals")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"mode":"quarter","scope":"{cur_q}","targetAlphas":45,"targetSharpe":2.1,"targetPyramids":10,"note":"Focus Analyst & Model"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);
        let v1: Value =
            serde_json::from_slice(&to_bytes(save_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(v1["saved"].as_bool(), Some(true));
        assert_eq!(v1["scope"].as_str(), Some(cur_q.as_str()));
        assert_eq!(v1["targetAlphas"].as_u64(), Some(45));
        assert_eq!(v1["targetPyramids"].as_u64(), Some(10));
        assert_eq!(v1["submitted"].as_u64(), Some(1));
    }

    #[tokio::test]
    async fn pyramids_returns_recent_quarters_with_names() {
        let app = build_router(test_state().await);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/catalog/pyramids")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        let quarters = val["quarters"].as_array().unwrap();
        assert!(!quarters.is_empty());
        assert!(quarters[0]["name"].as_str().is_some());
        assert!(val["submittedAlphas"].is_array());
    }

    #[tokio::test]
    async fn llm_keys_are_masked_in_api_and_encrypted_on_disk() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let dummy = "dummy-llm-key-1234567890";
        let (status, added) = post_json(
            app.clone(),
            "/api/llm/keys",
            &format!(r#"{{"key":"{dummy}","provider":"gemini"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!added.to_string().contains(dummy));
        assert_eq!(added["hint"], "••••7890");

        let (status, listed) = get_json(app, "/api/llm/keys").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            !listed.to_string().contains(dummy),
            "key list must never contain the raw key"
        );

        let on_disk =
            std::fs::read_to_string(state.data_dir.join("llm_keys.json")).unwrap();
        assert!(!on_disk.contains(dummy), "key must be encrypted at rest");
        assert!(on_disk.contains("enc:v1:"));
    }

    #[tokio::test]
    async fn custom_llm_connect_stores_key_server_side_encrypted() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let dummy = "dummy-custom-key-abcdef";
        let (status, resp) = post_json(
            app.clone(),
            "/api/llm/custom-connect",
            &format!(
                r#"{{"preset":"custom","baseUrl":"http://localhost:9999/v1","model":"m1","apiKey":"{dummy}"}}"#
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(resp["ok"], true);

        let (status, status_body) = get_json(app, "/api/llm/custom-connect").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(status_body["connected"], true);
        assert_eq!(status_body["hasApiKey"], true);
        assert_eq!(status_body["baseUrl"], "http://localhost:9999/v1");
        assert!(!status_body.to_string().contains(dummy));

        let on_disk =
            std::fs::read_to_string(state.data_dir.join("llm_keys.json")).unwrap();
        assert!(!on_disk.contains(dummy));
        assert!(on_disk.contains("enc:v1:"));
    }

    #[tokio::test]
    async fn brain_window_endpoint_returns_status_not_cookies() {
        let app = build_router(test_state().await);
        let (status, body) = post_json(app, "/api/auth/brain-window", "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.get("cookies").is_none(), "raw cookies must not be served");
        assert_eq!(body["hasSession"], false);
    }

    #[tokio::test]
    async fn cross_origin_and_rebinding_requests_are_rejected() {
        let app = build_router(test_state().await);
        let evil = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/llm/keys")
                    .header("origin", "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(evil.status(), StatusCode::FORBIDDEN);

        let rebound = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/llm/keys")
                    .header("host", "evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rebound.status(), StatusCode::FORBIDDEN);

        let local = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .header("origin", "http://127.0.0.1:8080")
                    .header("host", "127.0.0.1:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(local.status(), StatusCode::OK);
        assert_eq!(
            local.headers().get("x-content-type-options").unwrap(),
            "nosniff"
        );
        assert!(local.headers().get("access-control-allow-origin").is_none());
    }

    #[test]
    fn plaintext_session_and_llm_keys_migrate_to_encrypted() {
        let dir = std::env::temp_dir().join(format!(
            "alphalabs_migrate_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("session.json"),
            r#"{"email":"dummy@example.com","password":"dummy-plain-password","user_id":null,"full_name":"Dummy","permissions":[]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("llm_keys.json"),
            r#"[{"id":1,"provider":"gemini","label":null,"hint":"dumm…key1","key":"dummy-plain-key1","enabled":true,"dailyLimit":null,"usedToday":0,"createdAt":""}]"#,
        )
        .unwrap();
        let store = SecretStore::load_or_create(&dir).unwrap();

        let session = load_saved_session(&dir, Some(&store)).unwrap();
        assert_eq!(session.password.as_deref(), Some("dummy-plain-password"));
        let session_disk = std::fs::read_to_string(dir.join("session.json")).unwrap();
        assert!(!session_disk.contains("dummy-plain-password"));
        assert!(session_disk.contains("enc:v1:"));

        let keys = load_llm_keys(&dir, Some(&store));
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].key, "dummy-plain-key1");
        assert_eq!(keys[0].hint, "••••key1");
        let keys_disk = std::fs::read_to_string(dir.join("llm_keys.json")).unwrap();
        assert!(!keys_disk.contains("dummy-plain-key1"));
        assert!(keys_disk.contains("enc:v1:"));

        // A different (wrong) key: values drop out gracefully, no crash,
        // and nothing is rewritten in plaintext.
        let other_dir = dir.join("other");
        let wrong = SecretStore::load_or_create(&other_dir).unwrap();
        let session = load_saved_session(&dir, Some(&wrong)).unwrap();
        assert_eq!(session.email, "dummy@example.com");
        assert_eq!(session.password, None);
        assert!(load_llm_keys(&dir, Some(&wrong)).is_empty());
        let session_disk = std::fs::read_to_string(dir.join("session.json")).unwrap();
        assert!(!session_disk.contains("dummy-plain-password"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
