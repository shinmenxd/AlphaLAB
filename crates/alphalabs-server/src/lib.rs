#![recursion_limit = "256"]

mod brain;
mod cache;
mod catalog;
mod config;
mod db;
mod engine;
mod error;
mod labs;
mod llm;
mod secrets;
mod sync;
mod updater;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use alphalabs_core::{AlphaRecord, GoalMode, ResearchGoal, classify_alpha};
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
pub use updater::apply_pending_update_on_startup;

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
    llm_models: RwLock<Vec<llm::ModelConfig>>,
    brain_alphas: RwLock<Vec<Value>>,
    brain_datasets: RwLock<Vec<Value>>,
    brain_fields: RwLock<Vec<Value>>,
    brain_operators: RwLock<Vec<Value>>,
    brain_markets: RwLock<Vec<Value>>,
    brain_fields_total: RwLock<usize>,
    sync_progress: RwLock<Option<Value>>,
    sims_used_today: RwLock<i64>,
    sims_limit: RwLock<i64>,
    lab_tasks: RwLock<Vec<Value>>,
    next_task_id: AtomicU64,
    templates: RwLock<Vec<Value>>,
    next_template_id: AtomicU64,
    preferences: RwLock<Value>,
    kept_preferences: RwLock<Value>,
    jobs: RwLock<Vec<Value>>,
    next_job_id: AtomicU64,
    sync_cancelled: RwLock<bool>,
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

fn load_llm_keys(data_dir: &std::path::Path, secrets: Option<&SecretStore>) -> Vec<StoredLlmKey> {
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

fn save_llm_keys(data_dir: &std::path::Path, secrets: Option<&SecretStore>, keys: &[StoredLlmKey]) {
    // Encrypt each key for disk; without a usable secret store, write the
    // entries with blank keys rather than ever writing plaintext.
    let on_disk: Vec<StoredLlmKey> = keys
        .iter()
        .map(|k| {
            let mut k = k.clone();
            k.key = if k.key.is_empty() {
                String::new()
            } else {
                secrets.and_then(|s| s.encrypt(&k.key)).unwrap_or_default()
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
    #[serde(default)]
    remember: Option<bool>,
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
    let sync = SyncEngine::new(db.clone());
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
    // Set-up models persist in SQLite. Seed the connections that predate
    // model setup (a Gemini key, a custom/local endpoint with a model)
    // once, so they show up with real budgets instead of running unseen.
    let mut initial_models = llm::load_models(db.pool()).await;
    let seed_model = |model: llm::ModelConfig, initial: &mut Vec<llm::ModelConfig>| {
        if !initial
            .iter()
            .any(|m| m.provider == model.provider && m.id == model.id)
        {
            initial.push(model);
        }
    };
    if saved_keys
        .iter()
        .any(|k| k.enabled && k.provider == "gemini")
    {
        let mut model = llm::ModelConfig::synthesized("gemini", "gemini-3-flash-preview");
        model.max_prompt_tokens = Some(40000);
        seed_model(model, &mut initial_models);
    }
    for key in saved_keys.iter().filter(|k| k.enabled) {
        if let Some(model_id) = key
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            seed_model(
                llm::ModelConfig::synthesized(&key.provider, model_id),
                &mut initial_models,
            );
        }
    }
    for model in &initial_models {
        llm::upsert_model(db.pool(), model).await;
    }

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
        lab_tasks: RwLock::new(initial_tasks),
        next_task_id: AtomicU64::new(max_task_id + 1),
        templates: RwLock::new(initial_templates),
        next_template_id: AtomicU64::new(max_template_id + 1),
        preferences: RwLock::new(json!({})),
        kept_preferences: RwLock::new(json!({})),
        jobs: RwLock::new(vec![]),
        next_job_id: AtomicU64::new(1),
        sync_cancelled: RwLock::new(false),
    });
    load_preferences(&state).await;

    let app = build_router(state.clone());

    // Restore existing cookie session via GET /authentication (never POST /authentication on startup, to avoid burning Persona quota)
    if let Ok(auth_val) = state.brain.get_json::<Value>("/authentication").await
        && auth_val["user"]["id"].as_str().is_some()
    {
        if let Some(exp) = auth_val["token"]["expiry"].as_f64().filter(|e| *e > 0.0) {
            state
                .brain
                .set_session_expiry_secs(exp.round() as i64)
                .await;
        }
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
        state.engine.configure_from_permissions(&perms);
        *state.permissions.write().await = perms;
        let st = state.clone();
        let needs_full_catalog = cached_markets.is_empty()
            || st.brain_datasets.read().await.is_empty()
            || st.brain_alphas.read().await.is_empty();
        tokio::spawn(async move {
            let _ = seed_offered_markets(&st).await;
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
    let reset_secs = snap.reset_secs.unwrap_or(default_reset);
    if let Some(rem) = snap.effective_remaining() {
        let lim = snap.limit.unwrap_or(base_limit);
        let rem_i = rem;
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
    let keys = state.llm_keys.read().await.clone();
    let total_keys = keys.len();
    let enabled_keys = keys.iter().filter(|k| k.enabled).count();
    // Stored fields: what is actually available offline, not the
    // total BRAIN reported for markets that may be partly synced.
    let field_count = catalog::total_stored_fields(state.db.pool()).await as usize;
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
    let budget = llm::budget_rows(
        state.db.pool(),
        &key_infos(&keys),
        &state.llm_models.read().await.clone(),
        epoch_secs(),
    )
    .await;
    let requests_remaining: i64 = budget
        .iter()
        .filter_map(|b| b["remainingToday"].as_i64())
        .sum();
    let budget_reset = budget
        .iter()
        .filter_map(|b| b["resetInSeconds"].as_i64())
        .min();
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
            "headline": format!("{sim_remaining} simulations remaining today")
        },
        "assistant": {
            "keys": total_keys,
            "enabledKeys": enabled_keys,
            "requestsRemainingToday": requests_remaining,
            "budget": budget,
            "resetsInSeconds": budget_reset,
            "headline": format!("{enabled_keys} enabled keys ready.")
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
    let dropped = state.engine.drop_queue(&state, query.task.as_deref()).await;
    Json(json!({ "dropped": dropped }))
}

async fn api_quarter(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (label, start, end) = recent_quarters(1)
        .into_iter()
        .next()
        .unwrap_or_else(|| quarter_bounds(2026, 4));
    let quarter_alphas: Vec<Value> = {
        let real = state.brain_alphas.read().await;
        real.iter()
            .filter(|a| {
                a["status"].as_str() == Some("ACTIVE")
                    && a["dateSubmitted"]
                        .as_str()
                        .and_then(|d| d.get(..10))
                        .is_some_and(|d| d >= start.as_str() && d <= end.as_str())
            })
            .cloned()
            .collect()
    };
    let submitted = quarter_alphas.len();
    let mut quarter_pyramid_counts: std::collections::HashMap<(String, String, i64), usize> =
        std::collections::HashMap::new();
    for a in &quarter_alphas {
        let fallback_r = a["region"].as_str().unwrap_or("");
        let fallback_d = a["delay"].as_i64().unwrap_or(1);
        for p in extract_alpha_pyramids(a) {
            let parts: Vec<&str> = p.split('/').collect();
            if parts.len() >= 3 {
                let r = parts[0].to_string();
                let d = parts[1]
                    .trim_start_matches('D')
                    .parse::<i64>()
                    .unwrap_or(fallback_d);
                let cat_norm = normalize_pyramid_token(parts[2]);
                *quarter_pyramid_counts.entry((cat_norm, r, d)).or_insert(0) += 1;
            } else {
                let cat_norm = normalize_pyramid_token(&p);
                *quarter_pyramid_counts
                    .entry((cat_norm, fallback_r.to_string(), fallback_d))
                    .or_insert(0) += 1;
            }
        }
    }
    let mut pyramids_formulated = quarter_pyramid_counts.values().filter(|&&c| c >= 3).count();
    let mut pyramids_started = quarter_pyramid_counts.values().filter(|&&c| c >= 1).count();
    if quarter_pyramid_counts.is_empty() && *state.signed_in.read().await {
        let uid = state
            .user_id
            .read()
            .await
            .clone()
            .unwrap_or_else(|| "self".into());
        let cache_key = format!("pyramid_alphas:{uid}");
        let pyramid_val = match state
            .brain
            .get_json::<Value>("/users/self/activities/pyramid-alphas")
            .await
        {
            Ok(v) if v["pyramids"].as_array().is_some_and(|a| !a.is_empty()) => {
                state.sync.cache_set_json(&cache_key, &v).await;
                Some(v)
            }
            _ => state.sync.cache_get_json(&cache_key).await,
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

/// Uniform API error body the frontend's `normalise` understands.
fn api_error(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    let message = message.into();
    (
        status,
        Json(json!({
            "error": message,
            "message": message,
            "detail": message,
            "code": format!("http_{}", status.as_u16()),
        })),
    )
}

fn bad_request(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    api_error(StatusCode::BAD_REQUEST, message)
}

// ---------------------------------------------------------------------------
// Preferences (persisted in SQLite app_preferences)
// ---------------------------------------------------------------------------

fn default_preferences(state: &Arc<AppState>) -> Value {
    json!({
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
    })
}

async fn load_preferences(state: &Arc<AppState>) {
    for (key, slot) in [
        ("preferences", &state.preferences),
        ("kept", &state.kept_preferences),
    ] {
        let row: Result<Option<(String,)>, _> =
            sqlx::query_as("SELECT value FROM app_preferences WHERE key = ?1")
                .bind(key)
                .fetch_optional(state.db.pool())
                .await;
        if let Ok(Some((raw,))) = row
            && let Ok(value) = serde_json::from_str::<Value>(&raw)
        {
            *slot.write().await = value;
        }
    }
}

async fn save_preference(state: &Arc<AppState>, key: &str, value: &Value) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let _ = sqlx::query(
        "INSERT INTO app_preferences (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value.to_string())
    .bind(now)
    .execute(state.db.pool())
    .await;
}

async fn merged_preferences(state: &Arc<AppState>) -> Value {
    let mut out = default_preferences(state);
    let stored = state.preferences.read().await.clone();
    if let (Some(out_obj), Some(stored_obj)) = (out.as_object_mut(), stored.as_object()) {
        for (key, value) in stored_obj {
            out_obj.insert(key.clone(), value.clone());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Background jobs (the /api/tasks summary + WS `tasks` topic)
// ---------------------------------------------------------------------------

fn epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

async fn start_job(state: &Arc<AppState>, kind: &str, label: &str) -> String {
    let seq = state.next_job_id.fetch_add(1, Ordering::Relaxed);
    let id = format!("{kind}-{seq}");
    let mut jobs = state.jobs.write().await;
    jobs.push(json!({
        "id": id,
        "kind": kind,
        "label": label,
        "state": "running",
        "detail": "",
        "error": null,
        "progress": null,
        "meta": {},
        "_startedEpoch": epoch_secs(),
        "_finishedEpoch": null,
    }));
    // Keep the registry bounded; finished jobs are history, not state.
    if jobs.len() > 50 {
        let excess = jobs.len() - 50;
        jobs.drain(..excess);
    }
    drop(jobs);
    emit_jobs(state).await;
    id
}

async fn update_job(
    state: &Arc<AppState>,
    id: &str,
    job_state: &str,
    detail: &str,
    error: Option<&str>,
    progress: Option<f64>,
) {
    {
        let mut jobs = state.jobs.write().await;
        if let Some(job) = jobs.iter_mut().find(|j| j["id"].as_str() == Some(id)) {
            job["state"] = json!(job_state);
            job["detail"] = json!(detail);
            job["error"] = json!(error);
            if progress.is_some() {
                job["progress"] = json!(progress);
            }
            if job_state != "running" {
                job["_finishedEpoch"] = json!(epoch_secs());
                if job["progress"].is_null() && job_state == "done" {
                    job["progress"] = json!(1.0);
                }
            }
        }
    }
    emit_jobs(state).await;
}

pub(crate) async fn jobs_summary(state: &AppState) -> Value {
    let now = epoch_secs();
    let jobs: Vec<Value> = state
        .jobs
        .read()
        .await
        .iter()
        .map(|job| {
            let started = job["_startedEpoch"].as_i64().unwrap_or(now);
            let finished = job["_finishedEpoch"].as_i64().unwrap_or(now);
            json!({
                "id": job["id"],
                "kind": job["kind"],
                "label": job["label"],
                "state": job["state"],
                "detail": job["detail"],
                "error": job["error"],
                "progress": job["progress"],
                "elapsedSeconds": (finished - started).max(0),
                "meta": job["meta"],
            })
        })
        .collect();
    let running = jobs.iter().filter(|j| j["state"] == "running").count();
    let failed = jobs.iter().filter(|j| j["state"] == "failed").count();
    json!({
        "busy": running > 0,
        "running": running,
        "failed": failed,
        "progress": null,
        "tasks": jobs,
    })
}

async fn emit_jobs(state: &Arc<AppState>) {
    state.engine.emit("tasks", jobs_summary(state).await);
}

/// Stop flag for workflow jobs: a job whose state was set to cancelled
/// by a stop endpoint should wind down at its next checkpoint.
async fn job_cancelled(state: &Arc<AppState>, id: &str) -> bool {
    state
        .jobs
        .read()
        .await
        .iter()
        .any(|j| j["id"].as_str() == Some(id) && j["state"] == "cancelled")
}

async fn stop_jobs_of_kind(state: &Arc<AppState>, kind: &str) -> usize {
    let ids: Vec<String> = state
        .jobs
        .read()
        .await
        .iter()
        .filter(|j| j["kind"].as_str() == Some(kind) && j["state"] == "running")
        .filter_map(|j| j["id"].as_str().map(str::to_string))
        .collect();
    for id in &ids {
        update_job(state, id, "cancelled", "Stopped", None, None).await;
    }
    ids.len()
}

// ---------------------------------------------------------------------------
// LLM access through the provider registry (never fabricates: no usable
// provider, or an exhausted budget, is a clear error)
// ---------------------------------------------------------------------------

fn key_infos(keys: &[StoredLlmKey]) -> Vec<llm::KeyInfo> {
    keys.iter()
        .map(|k| llm::KeyInfo {
            id: k.id,
            provider: k.provider.clone(),
            enabled: k.enabled,
            daily_limit: k.daily_limit,
            base_url: k.base_url.clone(),
            model: k.model.clone(),
            has_key: !k.key.trim().is_empty(),
        })
        .collect()
}

struct LlmReply {
    text: String,
    /// `provider/model` that actually answered.
    model_ref: String,
    tokens: i64,
    /// Set when part of the request could not be honoured (for example
    /// binary attachments on a provider without a multimodal path).
    note: Option<String>,
}

/// Call the selected provider/model (or, with no hint, the first set-up
/// model with budget left) and return its text. Candidates whose daily
/// or per-minute budget is exhausted are skipped; if every candidate is
/// exhausted or unreachable, the error says so with the wait involved.
/// `gemini_parts` carries multimodal parts for the Gemini native path.
async fn llm_complete(
    state: &Arc<AppState>,
    prompt: &str,
    model_hint: Option<&str>,
    gemini_parts: Option<Vec<Value>>,
) -> Result<LlmReply, String> {
    let keys = state.llm_keys.read().await.clone();
    let models = state.llm_models.read().await.clone();
    let infos = key_infos(&keys);
    let candidates = llm::candidates(&infos, &models, model_hint);
    if candidates.is_empty() {
        return Err(llm::no_access_message(&infos, model_hint));
    }
    let now = epoch_secs();
    let mut problems: Vec<String> = Vec::new();
    let mut soonest_retry: Option<i64> = None;
    for candidate in &candidates {
        let (headroom, _) = llm::headroom(
            state.db.pool(),
            candidate.key_id,
            candidate.daily_limit,
            &candidate.model,
            now,
        )
        .await;
        if !headroom.available() {
            let retry = headroom.retry_after_secs.unwrap_or(60);
            soonest_retry = Some(soonest_retry.map_or(retry, |r: i64| r.min(retry)));
            problems.push(format!(
                "{} budget exhausted for {} (retry in {}s)",
                headroom.exhausted.unwrap_or("request"),
                candidate.reference(),
                retry
            ));
            continue;
        }
        let Some(key) = keys.iter().find(|k| k.id == candidate.key_id) else {
            continue;
        };
        // Counted at dispatch: the provider counts the request whether
        // or not it answers, so the budget must too.
        llm::record_request(state.db.pool(), candidate.key_id, &candidate.model, now).await;
        match llm_dispatch(state, candidate, &key.key, prompt, gemini_parts.as_deref()).await {
            Ok((text, tokens, note)) => {
                llm::record_tokens(
                    state.db.pool(),
                    candidate.key_id,
                    &candidate.model,
                    now,
                    tokens,
                )
                .await;
                return Ok(LlmReply {
                    text,
                    model_ref: candidate.reference(),
                    tokens,
                    note,
                });
            }
            Err(message) => problems.push(message),
        }
    }
    let mut message = format!(
        "No configured model could answer: {}. Nothing was generated.",
        problems.join("; ")
    );
    if let Some(retry) = soonest_retry {
        message.push_str(&format!(" Soonest budget reset in {retry}s."));
    }
    Err(message)
}

/// One HTTP call to one candidate. The key travels in a header, never
/// the URL, and is only sent when the provider needs one.
async fn llm_dispatch(
    state: &Arc<AppState>,
    candidate: &llm::Candidate,
    api_key: &str,
    prompt: &str,
    gemini_parts: Option<&[Value]>,
) -> Result<(String, i64, Option<String>), String> {
    let label = llm::provider_label(&candidate.provider);
    // Local models can take a while to load and answer.
    let timeout = std::time::Duration::from_secs(
        if candidate.base_url.contains("127.0.0.1") || candidate.base_url.contains("localhost") {
            180
        } else {
            60
        },
    );
    match candidate.kind {
        llm::ProviderKind::GeminiNative => {
            let url = format!(
                "{}/models/{}:generateContent",
                candidate.base_url, candidate.model.id
            );
            let parts = match gemini_parts {
                Some(parts) => parts.to_vec(),
                None => vec![json!({ "text": prompt })],
            };
            let resp = state
                .http
                .post(&url)
                .header("x-goog-api-key", api_key)
                .timeout(timeout)
                .json(&json!({ "contents": [{ "parts": parts }] }))
                .send()
                .await
                .map_err(|e| format!("{label} request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("{label} returned HTTP {}", resp.status()));
            }
            let value: Value = resp
                .json()
                .await
                .map_err(|e| format!("{label} response was not JSON: {e}"))?;
            let (text, tokens) =
                llm::parse_gemini(&value).ok_or_else(|| format!("{label} returned no text"))?;
            Ok((text, tokens, None))
        }
        llm::ProviderKind::OpenAiCompat => {
            if candidate.base_url.is_empty() {
                return Err(format!("{label} connection has no base URL configured"));
            }
            let url = format!("{}/chat/completions", candidate.base_url);
            let payload = json!({
                "model": candidate.model.id,
                "messages": [{ "role": "user", "content": prompt }],
            });
            let mut request = state.http.post(&url).timeout(timeout).json(&payload);
            if !api_key.trim().is_empty() {
                request = request.bearer_auth(api_key);
            }
            let resp = request
                .send()
                .await
                .map_err(|e| format!("{label} request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("{label} returned HTTP {}", resp.status()));
            }
            let value: Value = resp
                .json()
                .await
                .map_err(|e| format!("{label} response was not JSON: {e}"))?;
            let (text, tokens) = llm::parse_openai_compat(&value)
                .ok_or_else(|| format!("{label} returned no text"))?;
            let note = gemini_parts.map(|_| {
                format!(
                    "{label} was sent the text only; binary attachments need the Gemini \
                     multimodal path"
                )
            });
            Ok((text, tokens, note))
        }
        llm::ProviderKind::Anthropic => {
            let url = format!("{}/messages", candidate.base_url);
            let payload = json!({
                "model": candidate.model.id,
                "max_tokens": 4096,
                "messages": [{ "role": "user", "content": prompt }],
            });
            let resp = state
                .http
                .post(&url)
                .header("x-api-key", api_key)
                .header("anthropic-version", "2023-06-01")
                .timeout(timeout)
                .json(&payload)
                .send()
                .await
                .map_err(|e| format!("{label} request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("{label} returned HTTP {}", resp.status()));
            }
            let value: Value = resp
                .json()
                .await
                .map_err(|e| format!("{label} response was not JSON: {e}"))?;
            let (text, tokens) =
                llm::parse_anthropic(&value).ok_or_else(|| format!("{label} returned no text"))?;
            let note = gemini_parts.map(|_| {
                format!(
                    "{label} was sent the text only; binary attachments need the Gemini \
                     multimodal path"
                )
            });
            Ok((text, tokens, note))
        }
    }
}

/// Is there any provider/model combination that could answer right now
/// (ignoring budget)? Used to label local fallbacks honestly.
async fn has_llm_access(state: &Arc<AppState>) -> bool {
    let keys = state.llm_keys.read().await;
    let models = state.llm_models.read().await;
    llm::has_access(&key_infos(&keys), &models)
}

/// Extract FastExpr expressions from LLM text (fenced blocks or lines
/// that validate), so LLM lab output becomes real runs, not prose.
fn expressions_from_llm_text(text: &str, operators: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut fence: Vec<String> = Vec::new();
    let consider = |candidate: &str, out: &mut Vec<String>| {
        let candidate = candidate.trim().trim_matches('`').trim();
        if candidate.is_empty() || candidate.len() > 2000 {
            return;
        }
        if labs::validate_expression(candidate, operators).is_ok()
            && !labs::identifiers(candidate).0.is_empty()
            && !out.iter().any(|e| e == candidate)
        {
            out.push(candidate.to_string());
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if in_fence {
                consider(&fence.join("\n"), &mut out);
                fence.clear();
            }
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            fence.push(line.to_string());
        } else if trimmed.contains('(') {
            consider(trimmed.trim_start_matches(['-', '*', ' ']), &mut out);
        }
    }
    if in_fence && !fence.is_empty() {
        consider(&fence.join("\n"), &mut out);
    }
    out
}

async fn api_preferences(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(merged_preferences(&state).await)
}

async fn api_preferences_put(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    if body.is_object() {
        *state.preferences.write().await = body.clone();
        save_preference(&state, "preferences", &body).await;
    }
    Json(merged_preferences(&state).await)
}

async fn api_preferences_patch(
    State(state): State<Arc<AppState>>,
    Json(patch): Json<Value>,
) -> Json<Value> {
    if let Some(patch_obj) = patch.as_object() {
        let mut stored = state.preferences.write().await;
        if !stored.is_object() {
            *stored = json!({});
        }
        if let Some(obj) = stored.as_object_mut() {
            for (key, value) in patch_obj {
                obj.insert(key.clone(), value.clone());
            }
        }
        let snapshot = stored.clone();
        drop(stored);
        save_preference(&state, "preferences", &snapshot).await;
    }
    Json(merged_preferences(&state).await)
}

/// Kept per-screen state (tag groups, super-lab recipes, correlation
/// breaker reshapes): GET returns what was PUT, persisted in SQLite.
async fn api_kept_get(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Json<Value> {
    let kept = state.kept_preferences.read().await;
    Json(kept.get(&name).cloned().unwrap_or(Value::Null))
}

async fn api_kept_put(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let snapshot = {
        let mut kept = state.kept_preferences.write().await;
        if !kept.is_object() {
            *kept = json!({});
        }
        if let Some(obj) = kept.as_object_mut() {
            obj.insert(name, body.clone());
        }
        kept.clone()
    };
    save_preference(&state, "kept", &snapshot).await;
    Json(body)
}

fn iso_from_epoch(secs: i64) -> String {
    let (year, month, day) = civil_from_days(secs.div_euclid(86400));
    let tod = secs.rem_euclid(86400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod / 60) % 60,
        tod % 60
    )
}

pub(crate) fn now_iso_utc() -> String {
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

// Internal enqueue helper; callers pass lab metadata positionally.
#[allow(clippy::too_many_arguments)]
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
    // A generated run set defines the real target: one simulation per run.
    let runs = extras["runs"].as_array().cloned().unwrap_or_default();
    let target = if runs.is_empty() {
        target
    } else {
        runs.len() as u64
    };
    let expression = expression.or_else(|| {
        runs.first()
            .and_then(|r| r["expression"].as_str().map(str::to_string))
    });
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
        "runs": runs,
        "results": [],
        "runIndex": 0,
        "fields": 0,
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

/// Create a lab task from a generated run set, or surface the generation
/// error honestly instead of queueing an empty task.
#[allow(clippy::too_many_arguments)]
async fn add_generated_task(
    state: &Arc<AppState>,
    lab: &str,
    lab_name: &str,
    name: String,
    objective_label: &str,
    body: &Value,
    runs: Result<Vec<Value>, String>,
    mut extras: Value,
) -> (StatusCode, Json<Value>) {
    let runs = match runs {
        Ok(runs) if !runs.is_empty() => runs,
        Ok(_) => return bad_request("This lab generated no simulations for that request"),
        Err(message) => return bad_request(message),
    };
    let first_settings = runs[0]["settings"].clone();
    if !extras.is_object() {
        extras = json!({});
    }
    extras["runs"] = json!(runs);
    let added = enqueue_lab_task(
        state,
        lab,
        lab_name,
        name,
        objective_label,
        body["region"]
            .as_str()
            .or_else(|| first_settings["region"].as_str()),
        body["delay"]
            .as_i64()
            .or_else(|| first_settings["delay"].as_i64()),
        body["universe"]
            .as_str()
            .or_else(|| body["universes"][0].as_str())
            .or_else(|| first_settings["universe"].as_str()),
        runs.len() as u64,
        body["cores"].as_u64().unwrap_or(4),
        None,
        None,
        None,
        body["dataset_ids"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        extras,
    )
    .await;
    (StatusCode::OK, Json(added))
}

fn sample_rows(runs: &[Value], limit: usize) -> Vec<Value> {
    runs.iter()
        .take(limit)
        .map(|run| {
            json!({
                "expression": run["expression"],
                "settings": run["settings"],
                "region": run["settings"]["region"],
                "delay": run["settings"]["delay"],
                "universe": run["settings"]["universe"],
            })
        })
        .collect()
}

async fn catalog_snapshot(state: &Arc<AppState>) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    (
        state.brain_fields.read().await.clone(),
        state.brain_operators.read().await.clone(),
        state.brain_alphas.read().await.clone(),
    )
}

fn parent_alpha(alphas: &[Value], alpha_id: &str) -> Option<Value> {
    alphas
        .iter()
        .find(|a| a["alphaId"].as_str() == Some(alpha_id))
        .cloned()
}

fn alpha_settings(alpha: &Value) -> Value {
    json!({
        "region": alpha["region"].as_str().unwrap_or("USA"),
        "delay": alpha["delay"].as_i64().unwrap_or(1),
        "universe": alpha["universe"].as_str().unwrap_or("TOP3000"),
        "neutralization": alpha["neutralization"].as_str().unwrap_or("SUBINDUSTRY"),
        "decay": alpha["decay"].as_i64().unwrap_or(6),
        "truncation": alpha["truncation"].as_f64().unwrap_or(0.08),
        "pasteurization": alpha.get("pasteurization").and_then(|v| v.as_str()).unwrap_or("ON"),
        "nanHandling": alpha.get("nanHandling").and_then(|v| v.as_str()).unwrap_or("OFF"),
        "maxTrade": alpha["maxTrade"].as_str().unwrap_or("OFF"),
        "maxPosition": alpha["maxPosition"].as_str().unwrap_or("OFF"),
    })
}

async fn api_lab_tasks(State(state): State<Arc<AppState>>) -> Json<Value> {
    let tasks = state.lab_tasks.read().await.clone();
    Json(json!({ "slots": state.engine.concurrency(), "tasks": engine::public_tasks(&tasks) }))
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
    Json(json!({ "slots": state.engine.concurrency(), "tasks": engine::public_tasks(&tasks) }))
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
        Some(task) => (StatusCode::OK, Json(engine::public_task(&task))),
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
            let was_paused = task["status"].as_str() == Some("paused");
            task["status"] = json!("queued");
            task["message"] = json!("Queued");
            task["finishedAt"] = Value::Null;
            task["error"] = Value::Null;
            task["stopping"] = json!(false);
            // A fresh run re-runs the whole generated set from the top;
            // waiting (quota/slot) and paused tasks resume where they
            // stopped, keeping progress and any platform id.
            if !was_waiting && !was_paused {
                task["simulationId"] = Value::Null;
                task["platformSimulationId"] = Value::Null;
                task["simulated"] = json!(0);
                task["failed"] = json!(0);
                task["results"] = json!([]);
                task["failures"] = json!([]);
                task["runIndex"] = json!(0);
                task["best"] = Value::Null;
                task["result"] = Value::Null;
                task["alphaId"] = Value::Null;
                task["progress"] = Value::Null;
                let total = engine::task_runs(task).len() as u64;
                task["target"] = json!(total.max(1));
                task["queued"] = json!(total);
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
    state
        .engine
        .clone()
        .cancel_task_simulation(&state, id)
        .await;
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
    let out = engine::public_task(task);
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
    let out = engine::public_task(task);
    save_json_vec("lab_tasks.json", &tasks);
    (StatusCode::OK, Json(out))
}

async fn api_lab_task_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Json<Value> {
    state
        .engine
        .clone()
        .cancel_task_simulation(&state, id)
        .await;
    let mut tasks = state.lab_tasks.write().await;
    tasks.retain(|t| t["id"].as_u64() != Some(id));
    save_json_vec("lab_tasks.json", &tasks);
    drop(tasks);
    state.engine.emit_state(&state).await;
    Json(json!({ "id": id, "removed": true }))
}

/// One row of the frontend's `RankedAlpha` / `TaskAlpha` contract.
///
/// Task results store their metrics flat on the result row (see
/// `engine::apply_run_result`); a synced BRAIN alpha stores the same
/// figures flat too. This reads both, preferring the result's own stored
/// figures, and fills every field the frontend requires with an honest
/// default (empty array / false / null) when nothing was stored — never
/// an invented figure. `number` is the row's 1-based position in its
/// task (or in the synced pool).
fn ranked_alpha_row(number: usize, result: &Value, stored: Option<&Value>) -> Value {
    let pick = |key: &str| -> Value {
        for source in [Some(result), stored] {
            let Some(source) = source else { continue };
            if source[key].is_number() {
                return source[key].clone();
            }
            // Legacy rows nested their metrics; current ones are flat.
            if source["metrics"][key].is_number() {
                return source["metrics"][key].clone();
            }
        }
        Value::Null
    };
    let flag = |key: &str| -> Option<bool> {
        result[key]
            .as_bool()
            .or_else(|| stored.and_then(|a| a[key].as_bool()))
    };
    let checks: Vec<Value> = [Some(result), stored]
        .into_iter()
        .flatten()
        .find_map(|source| {
            source["checks"]
                .as_array()
                .filter(|c| !c.is_empty())
                .cloned()
        })
        .unwrap_or_default();
    let check_names = |wanted: &[&str]| -> Vec<Value> {
        checks
            .iter()
            .filter(|c| wanted.contains(&c["result"].as_str().unwrap_or("")))
            .filter_map(|c| c["name"].as_str().map(|name| json!(name)))
            .collect()
    };
    let stored_names = |key: &str| -> Option<Vec<Value>> {
        [Some(result), stored]
            .into_iter()
            .flatten()
            .find_map(|source| {
                source[key].as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|name| json!(name)))
                        .collect()
                })
            })
    };
    let failed_checks = if checks.is_empty() {
        stored_names("failedChecks").unwrap_or_default()
    } else {
        check_names(&["FAIL", "ERROR"])
    };
    let refused_by = stored_names("refusedBy").unwrap_or_else(|| failed_checks.clone());
    let pending = if checks.is_empty() {
        flag("pending").unwrap_or(false)
    } else {
        checks
            .iter()
            .any(|c| c["result"].as_str() == Some("PENDING"))
    };
    let errored = result["error"].as_str().is_some_and(|e| !e.is_empty())
        || flag("errored").unwrap_or(false)
        || checks.iter().any(|c| c["result"].as_str() == Some("ERROR"));
    let submitted = flag("submitted").unwrap_or_else(|| {
        stored.is_some_and(|a| {
            a["status"].as_str() == Some("ACTIVE")
                || a["dateSubmitted"].as_str().is_some_and(|d| !d.is_empty())
        })
    });
    // Same rule the BRAIN sync applies: checks came back and none failed.
    let submittable =
        flag("submittable").unwrap_or(!checks.is_empty() && failed_checks.is_empty() && !submitted);
    let metrics = json!({
        "sharpe": pick("sharpe"),
        "fitness": pick("fitness"),
        "turnover": pick("turnover"),
        "returns": pick("returns"),
        "drawdown": pick("drawdown"),
        "margin": pick("margin"),
    });
    let value = ["objective", "value"]
        .into_iter()
        .find_map(|key| pick(key).as_f64())
        .unwrap_or_else(|| {
            if metrics
                .as_object()
                .is_some_and(|m| m.values().any(Value::is_number))
            {
                (crate::labs::objective(&metrics) * 1000.0).round() / 1000.0
            } else {
                0.0
            }
        });
    let settings = if result["settings"].is_object() {
        result["settings"].clone()
    } else if let Some(alpha) = stored {
        let mut settings = serde_json::Map::new();
        for key in [
            "region",
            "delay",
            "universe",
            "neutralization",
            "decay",
            "truncation",
            "pasteurization",
            "nanHandling",
            "maxTrade",
            "maxPosition",
        ] {
            if !alpha[key].is_null() {
                settings.insert(key.to_string(), alpha[key].clone());
            }
        }
        if settings.is_empty() {
            Value::Null
        } else {
            Value::Object(settings)
        }
    } else {
        Value::Null
    };
    let expression = [Some(result), stored]
        .into_iter()
        .flatten()
        .find_map(|source| source["expression"].as_str().filter(|e| !e.is_empty()))
        .map_or(Value::Null, |e| json!(e));
    let alpha_id = [Some(result), stored]
        .into_iter()
        .flatten()
        .find_map(|source| source["alphaId"].as_str().filter(|id| !id.is_empty()))
        .map_or(Value::Null, |id| json!(id));
    let limits = [Some(result), stored]
        .into_iter()
        .flatten()
        .find_map(|source| source["limits"].as_object().cloned())
        .map_or_else(|| json!({}), Value::Object);
    json!({
        "trialId": number,
        "number": number,
        "alphaId": alpha_id,
        "expression": expression,
        "sharpe": metrics["sharpe"],
        "fitness": metrics["fitness"],
        "turnover": metrics["turnover"],
        "returns": metrics["returns"],
        "drawdown": metrics["drawdown"],
        "margin": metrics["margin"],
        "afterCostSharpe": pick("afterCostSharpe"),
        "testSharpe": pick("testSharpe"),
        "testFitness": pick("testFitness"),
        "trainSharpe": pick("trainSharpe"),
        "longCount": pick("longCount"),
        "shortCount": pick("shortCount"),
        "prodCorrelation": pick("prodCorrelation"),
        "powerPoolCorrelation": pick("powerPoolCorrelation"),
        "value": value,
        "objective": value,
        "submittable": submittable,
        "pending": pending,
        "submitted": submitted,
        "quick": flag("quick").unwrap_or(false),
        "errored": errored,
        "failedChecks": failed_checks,
        "refusedBy": refused_by,
        "limits": limits,
        "settings": settings,
    })
}

async fn api_lab_task_top(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    // The frontend asks for up to TOP_LIMIT (5000) rows.
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(25)
        .clamp(1, 5000);
    let tasks = state.lab_tasks.read().await;
    let Some(task) = tasks.iter().find(|t| t["id"].as_u64() == Some(id)) else {
        return Json(json!([]));
    };
    let alphas = state.brain_alphas.read().await;
    let mut results: Vec<(usize, Value)> = task["results"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter(|(_, r)| r["alphaId"].as_str().is_some())
        .map(|(index, r)| (index + 1, r))
        .collect();
    results.sort_by(|(_, a), (_, b)| {
        b["objective"]
            .as_f64()
            .unwrap_or(f64::MIN)
            .partial_cmp(&a["objective"].as_f64().unwrap_or(f64::MIN))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let top: Vec<Value> = results
        .into_iter()
        .take(limit)
        .map(|(number, r)| {
            let alpha_id = r["alphaId"].as_str().unwrap_or("");
            let stored = alphas
                .iter()
                .find(|a| a["alphaId"].as_str() == Some(alpha_id));
            ranked_alpha_row(number, &r, stored)
        })
        .collect();
    Json(json!(top))
}

async fn api_today_bar(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    let full_name = state.full_name.read().await.clone();
    let mut expires_in = state.brain.session_expires_in_secs().await;
    if signed_in
        && expires_in.is_none()
        && !cfg!(test)
        && let Ok(auth_val) = state.brain.get_json::<Value>("/authentication").await
        && let Some(exp) = auth_val["token"]["expiry"].as_f64().filter(|e| *e > 0.0)
    {
        let secs = exp.round() as i64;
        state.brain.set_session_expiry_secs(secs).await;
        expires_in = Some(secs);
    }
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
        "expiresInSeconds": expires_in,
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
    Json(jobs_summary(&state).await)
}

/// Public shape of a stored key: masked hint and budget facts only,
/// never the key itself.
async fn public_key_json(
    state: &Arc<AppState>,
    k: &StoredLlmKey,
    models: &[llm::ModelConfig],
) -> Value {
    let now = epoch_secs();
    let mut remaining_today = serde_json::Map::new();
    let mut remaining_minute = serde_json::Map::new();
    let mut usage_rows = Vec::new();
    let mut used_today = 0i64;
    for model in models.iter().filter(|m| m.provider == k.provider) {
        let (headroom, usage) =
            llm::headroom(state.db.pool(), k.id, k.daily_limit, model, now).await;
        remaining_today.insert(model.id.clone(), json!(headroom.remaining_today));
        remaining_minute.insert(model.id.clone(), json!(headroom.remaining_minute));
        used_today += usage.used_today;
        if usage.used_today > 0 || usage.tokens_today > 0 {
            usage_rows.push(json!({
                "keyId": k.id,
                "model": model.id,
                "day": llm::quota_day(&model.reset_timezone, now),
                "requests": usage.used_today,
                "tokens": usage.tokens_today,
                "lastRequestAt": null,
            }));
        }
    }
    json!({
        "id": k.id,
        "provider": k.provider,
        "label": k.label.clone().unwrap_or_else(|| {
            if llm::preset(&k.provider).is_some_and(|p| !p.requires_key) {
                llm::provider_label(&k.provider)
            } else {
                format!("{} Key", llm::provider_label(&k.provider))
            }
        }),
        "hint": k.hint,
        "enabled": k.enabled,
        "dailyLimit": k.daily_limit,
        "usedToday": used_today,
        "createdAt": if k.created_at.is_empty() { Value::Null } else { json!(k.created_at) },
        "lastError": null,
        "lastOkAt": null,
        "retired": llm::retired_note(&k.provider),
        "baseUrl": k.base_url,
        "model": k.model,
        "remainingToday": remaining_today,
        "remainingMinute": remaining_minute,
        "usage": usage_rows,
    })
}

async fn api_llm_keys(State(state): State<Arc<AppState>>) -> Json<Value> {
    let keys = state.llm_keys.read().await.clone();
    let models = state.llm_models.read().await.clone();
    let enabled = keys.iter().filter(|k| k.enabled).count();
    let mut public_keys = Vec::new();
    for k in &keys {
        public_keys.push(public_key_json(&state, k, &models).await);
    }
    let budget = llm::budget_rows(state.db.pool(), &key_infos(&keys), &models, epoch_secs()).await;
    let reset_in = budget
        .iter()
        .filter_map(|b| b["resetInSeconds"].as_i64())
        .min();
    Json(json!({
        "keys": public_keys,
        "enabled": enabled,
        "budget": budget,
        "resetInSeconds": reset_in
    }))
}

#[derive(Deserialize)]
struct AddKeyPayload {
    key: String,
    label: Option<String>,
    provider: Option<String>,
    daily_limit: Option<i64>,
    /// Editable endpoint; empty means the provider preset's base URL.
    #[serde(default, alias = "baseUrl")]
    base_url: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

async fn api_llm_keys_add(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AddKeyPayload>,
) -> Json<Value> {
    let raw = req.key.trim().to_string();
    let provider = req.provider.unwrap_or_else(|| "gemini".into());
    let Some(preset) = llm::preset(&provider) else {
        return Json(json!({
            "ok": false,
            "error": format!("{provider} is not a provider AlphaLAB knows; pick one from the list.")
        }));
    };
    if preset.requires_key && raw.is_empty() {
        return Json(json!({
            "ok": false,
            "error": format!("{} needs an API key; nothing was saved.", preset.label)
        }));
    }
    if provider == "custom" && req.base_url.as_deref().is_none_or(|u| u.trim().is_empty()) {
        return Json(json!({
            "ok": false,
            "error": "A custom provider needs its base URL; nothing was saved."
        }));
    }
    if !raw.is_empty() && state.secrets.is_none() {
        return Json(json!({
            "ok": false,
            "error": "Secure key storage is unavailable (secret key file unreadable); the key was not saved."
        }));
    }
    let base_url = req
        .base_url
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty() && u != preset.base_url);
    let model = req
        .model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let hint = if raw.is_empty() {
        "no key".to_string()
    } else {
        masked_hint(&raw)
    };
    let item = {
        let mut keys = state.llm_keys.write().await;
        let next_id = keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        let item = StoredLlmKey {
            id: next_id,
            provider,
            label: req.label.filter(|s| !s.trim().is_empty()),
            hint,
            key: raw,
            enabled: true,
            daily_limit: req.daily_limit.filter(|limit| *limit >= 1),
            used_today: 0,
            created_at: now_iso_utc(),
            base_url,
            model: model.clone(),
            preset: None,
        };
        keys.push(item.clone());
        save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
        item
    };
    // A model named at connect time (Ollama, custom) is set up with the
    // preset's guardrails so it can answer straight away.
    if let Some(model_id) = &model {
        ensure_model_config(&state, &item.provider, model_id).await;
    }
    let models = state.llm_models.read().await.clone();
    Json(public_key_json(&state, &item, &models).await)
}

/// Set up `provider/model` with preset guardrails if it is not set up yet.
async fn ensure_model_config(state: &Arc<AppState>, provider: &str, model_id: &str) {
    let mut models = state.llm_models.write().await;
    if models
        .iter()
        .any(|m| m.provider == provider && m.id == model_id)
    {
        return;
    }
    let config = llm::ModelConfig::synthesized(provider, model_id);
    llm::upsert_model(state.db.pool(), &config).await;
    models.push(config);
}

#[derive(Deserialize)]
struct UpdateKeyPayload {
    enabled: Option<bool>,
    daily_limit: Option<i64>,
    clear_daily_limit: Option<bool>,
    label: Option<String>,
    #[serde(default, alias = "baseUrl")]
    base_url: Option<String>,
    model: Option<String>,
}

async fn api_llm_keys_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
    Json(req): Json<UpdateKeyPayload>,
) -> Json<Value> {
    let updated = {
        let mut keys = state.llm_keys.write().await;
        let Some(k) = keys.iter_mut().find(|k| k.id == id) else {
            return Json(json!({}));
        };
        if let Some(en) = req.enabled {
            k.enabled = en;
        }
        if req.clear_daily_limit.unwrap_or(false) {
            k.daily_limit = None;
        } else if let Some(lim) = req.daily_limit {
            k.daily_limit = Some(lim);
        }
        if let Some(label) = req.label {
            k.label = Some(label).filter(|s| !s.trim().is_empty());
        }
        if let Some(base_url) = req.base_url {
            k.base_url =
                Some(base_url.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty());
        }
        if let Some(model) = req.model {
            k.model = Some(model.trim().to_string()).filter(|m| !m.is_empty());
        }
        let snapshot = k.clone();
        save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
        snapshot
    };
    if let Some(model_id) = &updated.model {
        ensure_model_config(&state, &updated.provider, model_id).await;
    }
    let models = state.llm_models.read().await.clone();
    Json(public_key_json(&state, &updated, &models).await)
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

/// Ask the provider whether this connection works: Gemini's model list,
/// or `GET {base}/models` for OpenAI-compatible providers (Ollama
/// included). The key travels in a header, never the URL.
async fn api_llm_keys_check(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
) -> Json<Value> {
    let found = {
        let keys = state.llm_keys.read().await;
        keys.iter().find(|k| k.id == id).cloned()
    };
    let Some(k) = found else {
        return Json(json!({ "id": id, "keyId": id, "ok": false, "error": "Key not found" }));
    };
    let label = llm::provider_label(&k.provider);
    let info = key_infos(std::slice::from_ref(&k)).into_iter().next();
    let Some(info) = info.filter(|i| llm::preset(&i.provider).is_some()) else {
        return Json(json!({
            "id": k.id, "keyId": k.id, "ok": false,
            "error": llm::retired_note(&k.provider).unwrap_or_else(|| "Unknown provider".into())
        }));
    };
    let base = info.resolved_base_url();
    if base.is_empty() {
        return Json(json!({
            "id": k.id, "keyId": k.id, "ok": false,
            "error": format!("{label} has no base URL configured")
        }));
    }
    let url = format!("{base}/models");
    let mut request = state
        .http
        .get(&url)
        .timeout(std::time::Duration::from_secs(8));
    match llm::preset(&k.provider).map(|p| p.kind) {
        Some(llm::ProviderKind::GeminiNative) => {
            request = request.header("x-goog-api-key", &k.key);
        }
        Some(llm::ProviderKind::Anthropic) => {
            request = request
                .header("x-api-key", &k.key)
                .header("anthropic-version", "2023-06-01");
        }
        _ if !k.key.trim().is_empty() => {
            request = request.bearer_auth(&k.key);
        }
        _ => {}
    }
    match request.send().await {
        Ok(resp) if resp.status().is_success() => {
            let models = resp
                .json::<Value>()
                .await
                .map(|v| {
                    let listed = llm::parse_model_list(&v);
                    if listed.is_empty() {
                        v["models"].as_array().map(|a| a.len()).unwrap_or(0)
                    } else {
                        listed.len()
                    }
                })
                .unwrap_or(0);
            Json(json!({
                "id": k.id,
                "keyId": k.id,
                "ok": true,
                "provider": k.provider,
                "hint": k.hint,
                "models": models
            }))
        }
        Ok(resp) => {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            Json(json!({
                "id": k.id,
                "keyId": k.id,
                "ok": false,
                "error": format!("{label} returned {status}: {}", err_body.chars().take(180).collect::<String>())
            }))
        }
        Err(e) => Json(json!({
            "id": k.id,
            "keyId": k.id,
            "ok": false,
            "error": format!("Could not reach {label} at {base}: {e}")
        })),
    }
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
    let base_url = req
        .base_url
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty())
        .or_else(|| {
            (req.preset.as_deref() == Some("ollama"))
                .then(|| "http://127.0.0.1:11434/v1".to_string())
        });
    let mut model = req
        .model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let mut effective_key = api_key.clone();
    if effective_key.is_empty() {
        let keys = state.llm_keys.read().await;
        if let Some(existing) = keys.iter().find(|k| k.provider == "custom") {
            effective_key = existing.key.clone();
        }
    }
    let mut fetched_models: Vec<String> = Vec::new();
    if let Some(ref base) = base_url
        && !cfg!(test)
    {
        let url = format!("{base}/models");
        let mut request = state
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(6));
        if !effective_key.trim().is_empty() {
            request = request.bearer_auth(&effective_key);
        }
        if let Ok(resp) = request.send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
        {
            fetched_models = llm::parse_model_list(&val);
            if model.is_none() {
                model = fetched_models.first().cloned();
            }
        }
    }
    {
        let mut keys = state.llm_keys.write().await;
        if let Some(existing) = keys.iter_mut().find(|k| k.provider == "custom") {
            existing.preset = req.preset;
            existing.base_url = base_url;
            existing.model = model.clone();
            existing.enabled = true;
            if !api_key.is_empty() {
                existing.hint = masked_hint(&api_key);
                existing.key = api_key;
            }
        } else {
            let next_id = keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
            keys.push(StoredLlmKey {
                id: next_id,
                provider: "custom".into(),
                label: Some("Third-Party Provider".into()),
                hint: if api_key.is_empty() {
                    "no key".into()
                } else {
                    masked_hint(&api_key)
                },
                key: api_key,
                enabled: true,
                daily_limit: None,
                used_today: 0,
                created_at: now_iso_utc(),
                base_url,
                model: model.clone(),
                preset: req.preset,
            });
        }
        save_llm_keys(&state.data_dir, state.secrets.as_deref(), &keys);
    }
    for m_id in fetched_models.iter().take(8) {
        ensure_model_config(&state, "custom", m_id).await;
    }
    if let Some(model_id) = &model {
        ensure_model_config(&state, "custom", model_id).await;
    }
    Json(json!({ "ok": true, "model": model, "models": fetched_models }))
}

async fn api_llm_models(State(state): State<Arc<AppState>>) -> Json<Value> {
    let models = state.llm_models.read().await;
    Json(json!({
        "models": models.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
        "defaultPromptTokens": 40000,
        "note": "Requests per day is the limit that ends a session."
    }))
}

async fn api_llm_models_set(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("gemini")
        .trim()
        .to_string();
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if llm::preset(&provider).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("{provider} is not a provider AlphaLAB knows") })),
        );
    }
    if model.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "A model ID is needed" })),
        );
    }
    let preset = llm::preset(&provider).expect("checked above");
    let rpm = body
        .get("requests_per_minute")
        .and_then(|v| v.as_i64())
        .unwrap_or(preset.default_rpm);
    let rpd = body
        .get("requests_per_day")
        .and_then(|v| v.as_i64())
        .unwrap_or(preset.default_rpd);
    if rpm < 1 || rpd < 1 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Requests per minute and per day must both be at least 1" })),
        );
    }
    let tz = body
        .get("reset_timezone")
        .and_then(|v| v.as_str())
        .unwrap_or(preset.reset_timezone)
        .trim()
        .to_string();
    if !llm::valid_timezone(&tz) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("{tz} is not a time zone this machine knows") })),
        );
    }
    let config = llm::ModelConfig {
        provider,
        id: model,
        rpm,
        rpd,
        reset_timezone: tz,
        max_prompt_tokens: body
            .get("max_prompt_tokens")
            .and_then(|v| v.as_i64())
            .filter(|n| *n >= 1),
    };
    llm::upsert_model(state.db.pool(), &config).await;
    let mut models = state.llm_models.write().await;
    models.retain(|m| !(m.provider == config.provider && m.id == config.id));
    models.push(config.clone());
    (StatusCode::OK, Json(config.to_json()))
}

#[derive(Deserialize)]
struct DeleteModelQuery {
    provider: Option<String>,
    model: Option<String>,
}

async fn api_llm_models_del(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DeleteModelQuery>,
) -> StatusCode {
    // With provider+model, remove just that model (today's counts are
    // kept); without them, clear the whole set-up list.
    match (query.provider, query.model) {
        (Some(provider), Some(model)) => {
            llm::delete_model(state.db.pool(), &provider, &model).await;
            state
                .llm_models
                .write()
                .await
                .retain(|m| !(m.provider == provider && m.id == model));
        }
        _ => {
            llm::delete_all_models(state.db.pool()).await;
            state.llm_models.write().await.clear();
        }
    }
    StatusCode::NO_CONTENT
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProviderModelsQuery {
    base_url: Option<String>,
    key: Option<String>,
}

/// Models a provider offers: the live list from a connected key when it
/// answers, otherwise the preset's starter list (labelled by `source`).
async fn api_llm_provider_models(
    State(state): State<Arc<AppState>>,
    Path(provider): Path<String>,
    Query(query): Query<ProviderModelsQuery>,
) -> Json<Value> {
    let Some(preset) = llm::preset(&provider) else {
        return Json(json!({
            "error": format!("{provider} is not a provider AlphaLAB knows"),
            "models": [],
            "source": "preset"
        }));
    };
    let saved_key = {
        let keys = state.llm_keys.read().await;
        keys.iter()
            .find(|k| k.enabled && k.provider == provider)
            .cloned()
    };
    let query_base = query
        .base_url
        .as_deref()
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    let query_key = query
        .key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string);

    let effective_base = query_base
        .or_else(|| {
            saved_key.as_ref().and_then(|k| {
                key_infos(std::slice::from_ref(k))
                    .into_iter()
                    .next()
                    .map(|i| i.resolved_base_url())
                    .filter(|u| !u.is_empty())
            })
        })
        .unwrap_or_else(|| preset.base_url.to_string());

    let effective_key = query_key
        .or_else(|| saved_key.map(|k| k.key))
        .unwrap_or_default();

    if !effective_base.is_empty()
        && (!effective_key.is_empty() || provider == "ollama" || query.base_url.is_some())
    {
        let url = format!("{effective_base}/models");
        let mut request = state
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(6));
        match preset.kind {
            llm::ProviderKind::GeminiNative => {
                request = request.header("x-goog-api-key", &effective_key);
            }
            llm::ProviderKind::Anthropic => {
                request = request
                    .header("x-api-key", &effective_key)
                    .header("anthropic-version", "2023-06-01");
            }
            llm::ProviderKind::OpenAiCompat if !effective_key.trim().is_empty() => {
                request = request.bearer_auth(&effective_key);
            }
            _ => {}
        }
        if let Ok(resp) = request.send().await
            && resp.status().is_success()
            && let Ok(value) = resp.json::<Value>().await
        {
            let mut listed = llm::parse_model_list(&value);
            if listed.is_empty()
                && let Some(rows) = value["models"].as_array()
            {
                // Gemini lists `models/{id}` names.
                listed = rows
                    .iter()
                    .filter_map(|r| r["name"].as_str())
                    .map(|name| name.trim_start_matches("models/").to_string())
                    .collect();
                listed.sort();
            }
            if !listed.is_empty() {
                return Json(json!({ "error": null, "models": listed, "source": "live" }));
            }
        }
    }
    Json(json!({ "error": null, "models": preset.models, "source": "preset" }))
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
    if matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    ) {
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
        "note": "Powered by the provider and model you select in AI settings",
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
    scope: Option<Value>,
    dataset_ids: Option<Vec<String>>,
    images: Option<Vec<ChatAttachment>>,
    attachments: Option<Vec<ChatAttachment>>,
}

fn default_chat_scope() -> Value {
    json!({
        "region": "USA",
        "delay": 1,
        "universe": "TOP3000",
        "instrumentType": "EQUITY",
    })
}

async fn chat_thread_scope(state: &Arc<AppState>, thread_id: &str) -> Value {
    let row: Result<Option<(String,)>, _> =
        sqlx::query_as("SELECT scope_json FROM chat_thread_meta WHERE thread_id = ?1")
            .bind(thread_id)
            .fetch_optional(state.db.pool())
            .await;
    match row {
        Ok(Some((raw,))) => serde_json::from_str(&raw).unwrap_or_else(|_| default_chat_scope()),
        _ => default_chat_scope(),
    }
}

async fn api_chat(State(state): State<Arc<AppState>>, Json(req): Json<ChatReq>) -> Json<Value> {
    let reasoning = req.reasoning.clone().unwrap_or_else(|| "medium".into());
    let scope = req.scope.clone().unwrap_or_else(default_chat_scope);
    let now = epoch_secs();
    // Resolve or create the thread row (persisted in SQLite).
    let thread_id: i64 = {
        let existing = match req.thread_id {
            Some(id) => {
                let row: Result<Option<(String,)>, _> =
                    sqlx::query_as("SELECT id FROM chat_threads WHERE id = ?1")
                        .bind(id.to_string())
                        .fetch_optional(state.db.pool())
                        .await;
                matches!(row, Ok(Some(_))).then_some(id)
            }
            None => None,
        };
        match existing {
            Some(id) => id,
            None => {
                let title: String = req.text.chars().take(60).collect();
                let result = sqlx::query(
                    "INSERT INTO chat_threads (id, title, created_at, updated_at)
                     VALUES ((SELECT COALESCE(MAX(CAST(id AS INTEGER)), 0) + 1 FROM chat_threads), ?1, ?2, ?2)
                     RETURNING CAST(id AS INTEGER)",
                )
                .bind(if title.trim().is_empty() { "New chat".to_string() } else { title })
                .bind(now)
                .fetch_one(state.db.pool())
                .await;
                match result {
                    Ok(row) => {
                        use sqlx::Row;
                        row.try_get::<i64, _>(0).unwrap_or(1)
                    }
                    Err(_) => 1,
                }
            }
        }
    };
    let _ = sqlx::query(
        "INSERT INTO chat_thread_meta (thread_id, scope_json) VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET scope_json = excluded.scope_json",
    )
    .bind(thread_id.to_string())
    .bind(scope.to_string())
    .execute(state.db.pool())
    .await;
    let _ = sqlx::query(
        "INSERT INTO chat_messages (thread_id, role, text, model, created_at) VALUES (?1, 'user', ?2, NULL, ?3)",
    )
    .bind(thread_id.to_string())
    .bind(&req.text)
    .bind(now)
    .execute(state.db.pool())
    .await;

    // The selected model arrives as a `provider/model` ref; no model
    // means automatic (first set-up model with budget left).
    let requested_model = req
        .model
        .clone()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let mut catalog_note: Option<String> = None;
    let mut used_model = "local-fastexpr".to_string();
    let mut reply_text: Option<String> = None;
    let mut reply_tokens: i64 = 0;

    let mut combined_attachments: Vec<&ChatAttachment> = Vec::new();
    if let Some(imgs) = &req.images {
        combined_attachments.extend(imgs.iter());
    }
    if let Some(atts) = &req.attachments {
        combined_attachments.extend(atts.iter());
    }
    let mut extra_text = String::new();
    for att in combined_attachments.iter().take(6) {
        if let Some(txt) = &att.text_content
            && !txt.trim().is_empty()
        {
            let label = att.name.as_deref().unwrap_or("document");
            extra_text.push_str(&format!("\n\n[Attached file: {label}]\n{txt}"));
        }
    }
    let has_binary_attachments = combined_attachments.iter().any(|a| !a.data.is_empty());

    if requested_model.as_deref() != Some("local-fastexpr") {
        let field_sample: Vec<String> = state
            .brain_fields
            .read()
            .await
            .iter()
            .take(24)
            .filter_map(|f| labs::field_id(f).map(str::to_string))
            .collect();
        let ctx = if field_sample.is_empty() {
            String::new()
        } else {
            format!(
                " Available account fields include: {}.",
                field_sample.join(", ")
            )
        };
        let dataset_note = match &req.dataset_ids {
            Some(ids) if !ids.is_empty() => format!(" Focus datasets: {}.", ids.join(", ")),
            _ => String::new(),
        };
        let prompt = format!(
            "You are Alpha Chatbox inside AlphaLAB, a WorldQuant BRAIN FastExpr quantitative \
             research assistant. Market scope: {} D{} {}. Answer concisely and provide valid \
             FastExpr ideas when asked, in ```fastexpr blocks, using only real field names.{ctx}{dataset_note}\n\nUser: {}{extra_text}",
            scope["region"].as_str().unwrap_or("USA"),
            scope["delay"].as_i64().unwrap_or(1),
            scope["universe"].as_str().unwrap_or("TOP3000"),
            req.text
        );
        // Binary attachments ride the Gemini multimodal path
        // (inlineData parts) when a Gemini candidate answers; other
        // providers get the text and a note saying so.
        let gemini_parts = has_binary_attachments.then(|| {
            let mut parts = vec![json!({ "text": prompt })];
            for att in combined_attachments.iter().take(6) {
                if !att.data.is_empty() {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": if att.mime_type.is_empty() { "application/pdf" } else { att.mime_type.as_str() },
                            "data": att.data,
                        }
                    }));
                }
            }
            parts
        });
        match llm_complete(&state, &prompt, requested_model.as_deref(), gemini_parts).await {
            Ok(reply) => {
                reply_text = Some(reply.text);
                used_model = reply.model_ref;
                reply_tokens = reply.tokens;
                catalog_note = reply.note;
            }
            Err(message) => {
                catalog_note = Some(message);
            }
        }
    }

    let final_reply = reply_text.unwrap_or_else(|| {
        // Honest local fallback: no model ran, so say why and only do
        // deterministic checks on what the user pasted.
        let reason = catalog_note.clone().unwrap_or_else(|| {
            "No AI provider is connected yet. Add a key or connect a local Ollama in \
             AI settings."
                .to_string()
        });
        let operators = Vec::new();
        let trimmed = req.text.trim();
        if trimmed.contains('(') {
            match labs::validate_expression(trimmed, &operators) {
                Ok(()) => format!(
                    "{reason} This is the local checker, not a model answer: your \
                     expression `{trimmed}` is structurally valid FastExpr (balanced, \
                     no template holes)."
                ),
                Err(problem) => format!(
                    "{reason} This is the local checker, not a model answer: your \
                     expression has a problem: {problem}."
                ),
            }
        } else {
            format!("{reason} Locally, paste a FastExpr expression and I will check its structure.")
        }
    });

    let _ = sqlx::query(
        "INSERT INTO chat_messages (thread_id, role, text, model, created_at) VALUES (?1, 'assistant', ?2, ?3, ?4)",
    )
    .bind(thread_id.to_string())
    .bind(&final_reply)
    .bind(&used_model)
    .bind(epoch_secs())
    .execute(state.db.pool())
    .await;
    let _ = sqlx::query("UPDATE chat_threads SET updated_at = ?1 WHERE id = ?2")
        .bind(epoch_secs())
        .bind(thread_id.to_string())
        .execute(state.db.pool())
        .await;

    Json(json!({
        "catalogNote": catalog_note,
        "datasets": req.dataset_ids.clone().unwrap_or_default(),
        "dropped": [],
        "model": used_model,
        "picks": [],
        "reasoning": reasoning,
        "reply": final_reply,
        "threadId": thread_id,
        "usage": { "inputTokens": 0, "outputTokens": 0, "totalTokens": reply_tokens }
    }))
}

#[derive(Deserialize)]
struct ChatThreadsQuery {
    limit: Option<i64>,
}

async fn api_chat_threads(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ChatThreadsQuery>,
) -> Json<Value> {
    let limit = query.limit.unwrap_or(30).clamp(1, 200);
    let rows: Result<Vec<(String, String, i64)>, _> = sqlx::query_as(
        "SELECT id, title, updated_at FROM chat_threads ORDER BY updated_at DESC, CAST(id AS INTEGER) DESC LIMIT ?1",
    )
    .bind(limit)
    .fetch_all(state.db.pool())
    .await;
    let mut summaries = Vec::new();
    for (id, title, updated_at) in rows.unwrap_or_default() {
        let scope = chat_thread_scope(&state, &id).await;
        summaries.push(json!({
            "id": id.parse::<i64>().unwrap_or(0),
            "scope": format!(
                "{} D{} {}",
                scope["region"].as_str().unwrap_or("USA"),
                scope["delay"].as_i64().unwrap_or(1),
                scope["universe"].as_str().unwrap_or("TOP3000")
            ),
            "title": title,
            "updatedAt": iso_from_epoch(updated_at),
        }));
    }
    Json(json!(summaries))
}

async fn api_chat_thread_get(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let row: Result<Option<(String,)>, _> =
        sqlx::query_as("SELECT title FROM chat_threads WHERE id = ?1")
            .bind(&thread_id)
            .fetch_optional(state.db.pool())
            .await;
    let Ok(Some((title,))) = row else {
        return api_error(StatusCode::NOT_FOUND, "Chat thread not found");
    };
    let messages: Vec<(i64, String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT id, role, text, model, created_at FROM chat_messages WHERE thread_id = ?1 ORDER BY id",
    )
    .bind(&thread_id)
    .fetch_all(state.db.pool())
    .await
    .unwrap_or_default();
    let scope = chat_thread_scope(&state, &thread_id).await;
    (
        StatusCode::OK,
        Json(json!({
            "id": thread_id.parse::<i64>().unwrap_or(0),
            "title": title,
            "scope": scope,
            "messages": messages.iter().map(|(id, role, text, model, created_at)| json!({
                "id": id,
                "role": role,
                "text": text,
                "meta": { "model": model },
                "createdAt": iso_from_epoch(*created_at),
            })).collect::<Vec<_>>(),
        })),
    )
}

async fn api_chat_thread_delete(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
) -> StatusCode {
    let _ = sqlx::query("DELETE FROM chat_messages WHERE thread_id = ?1")
        .bind(&thread_id)
        .execute(state.db.pool())
        .await;
    let _ = sqlx::query("DELETE FROM chat_thread_meta WHERE thread_id = ?1")
        .bind(&thread_id)
        .execute(state.db.pool())
        .await;
    let result = sqlx::query("DELETE FROM chat_threads WHERE id = ?1")
        .bind(&thread_id)
        .execute(state.db.pool())
        .await;
    match result {
        Ok(done) if done.rows_affected() > 0 => StatusCode::NO_CONTENT,
        _ => StatusCode::NOT_FOUND,
    }
}

async fn api_chat_threads_clear(State(state): State<Arc<AppState>>) -> StatusCode {
    let _ = sqlx::query("DELETE FROM chat_messages")
        .execute(state.db.pool())
        .await;
    let _ = sqlx::query("DELETE FROM chat_thread_meta")
        .execute(state.db.pool())
        .await;
    let _ = sqlx::query("DELETE FROM chat_threads")
        .execute(state.db.pool())
        .await;
    StatusCode::NO_CONTENT
}

async fn api_competitions(State(state): State<Arc<AppState>>) -> Json<Value> {
    if *state.signed_in.read().await {
        let mut all_comps: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for page in 0..6 {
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
        for page in 0..3 {
            let offset = page * 50;
            let Ok(mine) = state
                .brain
                .get_json::<Value>(&format!(
                    "/users/self/competitions?limit=50&offset={offset}"
                ))
                .await
            else {
                break;
            };
            let Some(results) = mine.get("results").and_then(|v| v.as_array()) else {
                break;
            };
            if results.is_empty() {
                break;
            }
            for c in results {
                if let Some(id) = c["id"].as_str() {
                    enrolled_ids.insert(id.to_string());
                    if seen.insert(id.to_string()) {
                        all_comps.push(c.clone());
                    }
                }
            }
            if results.len() < 50 {
                break;
            }
        }
        let uid = state
            .user_id
            .read()
            .await
            .clone()
            .unwrap_or_else(|| "self".into());
        let comp_cache_key = format!("competitions:{uid}");
        let (today_str, _) = eastern_date_and_reset_secs();
        if !all_comps.is_empty() {
            let mut enriched: Vec<Value> = all_comps
                .into_iter()
                .map(|mut c| {
                    let id = c["id"].as_str().unwrap_or("");
                    let status = c["status"].as_str().unwrap_or("");
                    let end_date = c["endDate"].as_str().and_then(|d| d.get(..10));
                    let not_expired = end_date.is_none_or(|d| d >= today_str.as_str());
                    let is_enrolled = enrolled_ids.contains(id) || status == "ACCEPTED";
                    let is_ongoing = status != "COMPLETE" && status != "ENDED" && not_expired;
                    if let Some(obj) = c.as_object_mut() {
                        obj.insert("enrolled".into(), json!(is_enrolled));
                        obj.insert("ongoing".into(), json!(is_ongoing));
                    }
                    c
                })
                .collect();
            enriched.sort_by(|a, b| {
                let oa = a["ongoing"].as_bool().unwrap_or(false);
                let ob = b["ongoing"].as_bool().unwrap_or(false);
                let ea = a["enrolled"].as_bool().unwrap_or(false);
                let eb = b["enrolled"].as_bool().unwrap_or(false);
                let da = a["endDate"].as_str().unwrap_or("");
                let db = b["endDate"].as_str().unwrap_or("");
                ob.cmp(&oa).then(eb.cmp(&ea)).then(db.cmp(da))
            });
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
            let is_power_pool = a["classifications"].as_array().is_some_and(|arr| {
                arr.iter()
                    .any(|c| c.as_str().is_some_and(|c| c.contains("POWER_POOL")))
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

async fn validate_expr(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ValidateRequest>,
) -> Json<ValidateResponse> {
    let operators = state.brain_operators.read().await.clone();
    match labs::validate_expression(&req.expression, &operators) {
        Ok(()) => Json(ValidateResponse {
            valid: true,
            length: Some(req.expression.chars().count()),
            error: None,
        }),
        Err(msg) => Json(ValidateResponse {
            valid: false,
            length: None,
            error: Some(msg),
        }),
    }
}

async fn api_lab_tasks_submittable(State(state): State<Arc<AppState>>) -> Json<Value> {
    let real = state.brain_alphas.read().await;
    let mut rows: Vec<Value> = real
        .iter()
        .filter(|a| a["submittable"].as_bool() == Some(true))
        .enumerate()
        .map(|(i, a)| {
            let tier = alpha_submittable_tier(a);
            let mut row = ranked_alpha_row(i + 1, a, Some(a));
            row["taskId"] = json!(0);
            row["taskName"] = json!(if tier == "power-pool" {
                "Power Pool Pool"
            } else {
                "Synced Pool"
            });
            row
        })
        .collect();
    // Task-produced alphas that BRAIN marked submittable join the list
    // under their real task, unless already in the synced pool above.
    let seen: std::collections::HashSet<String> = rows
        .iter()
        .filter_map(|r| r["alphaId"].as_str().map(str::to_string))
        .collect();
    let tasks = state.lab_tasks.read().await;
    for task in tasks.iter() {
        let Some(results) = task["results"].as_array() else {
            continue;
        };
        for (index, result) in results.iter().enumerate() {
            let Some(alpha_id) = result["alphaId"].as_str() else {
                continue;
            };
            if seen.contains(alpha_id) {
                continue;
            }
            let Some(alpha) = real
                .iter()
                .find(|a| a["alphaId"].as_str() == Some(alpha_id))
            else {
                continue;
            };
            if alpha["submittable"].as_bool() != Some(true) {
                continue;
            }
            let mut row = ranked_alpha_row(index + 1, result, Some(alpha));
            row["trialId"] = json!(rows.len() + 1);
            row["taskId"] = task["id"].clone();
            row["taskName"] = task["name"].clone();
            rows.push(row);
        }
    }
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
) -> CatalogResult {
    let search = params
        .get("q")
        .or_else(|| params.get("search"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(40);
    let hits = catalog::field_search(state.db.pool(), state.db.fts_available(), &search, limit)
        .await
        .map_err(catalog_error)?;
    Ok(Json(json!(hits)))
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
        let Some(id) = labs::field_id(f) else {
            continue;
        };
        let cat = labs::field_category(f)
            .unwrap_or("Other Fields")
            .to_string();
        let subcat = f["subcategory_name"]
            .as_str()
            .or_else(|| f["subcategory"]["name"].as_str())
            .unwrap_or("General")
            .to_string();
        let ds = labs::field_dataset(f)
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
            for tag in labs::auto_tags(a, &catalog_fields) {
                tag_set.insert(tag);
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
        let with_pnl: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM api_cache WHERE key LIKE 'pnl:%'")
                .fetch_one(state.db.pool())
                .await
                .unwrap_or(0);
        return Json(json!({
            "backfilling": false,
            "counts": {
                "total": total,
                "submitted": submitted,
                "unsubmitted": unsubmitted,
                "withPnl": with_pnl
            },
            "yields": labs::vault_yields(&real, &catalog_fields),
            "lastSync": unix_timestamp_string(),
            "scopes": scopes,
            "tags": tags,
            "fields": fields
        }));
    }
    let mut seen_fields = BTreeSet::new();
    let fallback_fields: Vec<Value> = catalog_fields
        .iter()
        .filter_map(|f| labs::field_id(f))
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
    let job_id = start_job(&state, "alphas-sync", "Syncing alphas from BRAIN").await;
    if *state.signed_in.read().await {
        *state.sync_cancelled.write().await = false;
        let st = state.clone();
        let id = job_id.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            sync_alphas_only(&st).await;
            let count = st.brain_alphas.read().await.len();
            let elapsed = started.elapsed().as_secs();
            update_job(
                &st,
                &id,
                "done",
                &format!("Synced {count} alphas in {elapsed}s"),
                None,
                Some(1.0),
            )
            .await;
            st.engine
                .emit("sync", json!({ "status": "COMPLETE", "alphas": count }));
            tracing::info!(alphas = count, "vault sync completed");
        });
    } else {
        update_job(
            &state,
            &job_id,
            "failed",
            "",
            Some("Sign in to BRAIN to sync"),
            None,
        )
        .await;
    }
    let count = state.brain_alphas.read().await.len();
    Json(json!({
        "taskId": job_id,
        "since": unix_timestamp_string(),
        "alphas": count
    }))
}

async fn api_portfolio_sync(State(state): State<Arc<AppState>>) -> Json<Value> {
    let job_id = start_job(&state, "portfolio-sync", "Syncing submitted alphas").await;
    if *state.signed_in.read().await {
        *state.sync_cancelled.write().await = false;
        let st = state.clone();
        let id = job_id.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            sync_alphas_only(&st).await;
            let count = st.brain_alphas.read().await.len();
            let elapsed = started.elapsed().as_secs();
            update_job(
                &st,
                &id,
                "done",
                &format!("Synced {count} alphas in {elapsed}s"),
                None,
                Some(1.0),
            )
            .await;
        });
    } else {
        update_job(
            &state,
            &job_id,
            "failed",
            "",
            Some("Sign in to BRAIN to sync"),
            None,
        )
        .await;
    }
    Json(json!({
        "taskId": job_id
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

    let uid = state
        .user_id
        .read()
        .await
        .clone()
        .unwrap_or_else(|| "self".into());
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

async fn ws_handler(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> impl IntoResponse {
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
                    if v.get("records")
                        .and_then(|r| r.as_array())
                        .is_some_and(|a| !a.is_empty())
                    {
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
                "lab": a["lab"],
                "sharpe": a["sharpe"],
                "trainSharpe": a["trainSharpe"],
                "testSharpe": a["testSharpe"],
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
            let var = daily_rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / n;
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

type CatalogResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn catalog_error(error: sqlx::Error) -> (StatusCode, Json<Value>) {
    tracing::warn!(error = %error, "catalog query failed");
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not read the local catalog",
    )
}

/// Markets synced before BRAIN totals were recorded in SQLite only
/// have them in the legacy market cache. Where that cache reported
/// more fields than are stored, the difference is a real BRAIN
/// total from that sync, so completeness can still be shown.
fn merge_legacy_market_totals(markets: &mut [Value], legacy: &[Value]) {
    for market in markets.iter_mut() {
        let Some(old) = legacy.iter().find(|old| {
            old["region"] == market["region"]
                && old["delay"] == market["delay"]
                && old["universe"] == market["universe"]
        }) else {
            continue;
        };
        for (brain_key, stored_key, completeness_key, legacy_key) in [
            (
                "brainFields",
                "fieldsStored",
                "fieldsCompleteness",
                "fields",
            ),
            (
                "brainDatasets",
                "datasetsStored",
                "datasetsCompleteness",
                "datasets",
            ),
        ] {
            if market[brain_key].is_null()
                && let (Some(reported), Some(stored)) =
                    (old[legacy_key].as_i64(), market[stored_key].as_i64())
                && reported > stored
            {
                market[brain_key] = json!(reported);
                market[completeness_key] = json!(stored as f64 / reported as f64);
                market["complete"] = json!(false);
            }
        }
    }
}

async fn api_catalog_scopes(State(state): State<Arc<AppState>>) -> CatalogResult {
    let scopes = catalog::scopes(state.db.pool())
        .await
        .map_err(catalog_error)?;
    Ok(Json(json!(scopes)))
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

async fn api_catalog_markets(State(state): State<Arc<AppState>>) -> CatalogResult {
    let mut markets = catalog::markets(state.db.pool())
        .await
        .map_err(catalog_error)?;
    if markets.len() < 4 && *state.signed_in.read().await && !cfg!(test) {
        let _ = seed_offered_markets(&state).await;
        markets = catalog::markets(state.db.pool())
            .await
            .map_err(catalog_error)?;
    }
    let legacy = state.brain_markets.read().await;
    if markets.is_empty() && !legacy.is_empty() {
        // Synced by an older build: the cache is all we have.
        return Ok(Json(json!(legacy.clone())));
    }
    merge_legacy_market_totals(&mut markets, &legacy);
    Ok(Json(json!(markets)))
}

async fn api_catalog_status(State(state): State<Arc<AppState>>) -> CatalogResult {
    let mut status = catalog::sync_status(state.db.pool(), state.db.fts_available())
        .await
        .map_err(catalog_error)?;
    if let Some(markets) = status["markets"].as_array_mut() {
        let legacy = state.brain_markets.read().await;
        merge_legacy_market_totals(markets, &legacy);
    }
    if status["totals"]["brainFields"].is_null() {
        // Older syncs recorded only the grand BRAIN field total.
        let reported = *state.brain_fields_total.read().await as i64;
        let stored = status["totals"]["fieldsStored"].as_i64().unwrap_or(0);
        if reported > stored {
            status["totals"]["brainFields"] = json!(reported);
            status["totals"]["fieldsCompleteness"] = json!(stored as f64 / reported as f64);
        }
    }
    Ok(Json(status))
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
        state.engine.emit(
            "sync",
            state
                .sync_progress
                .read()
                .await
                .clone()
                .unwrap_or(Value::Null),
        );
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

async fn api_catalog_counts(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> CatalogResult {
    let counts = catalog::counts(state.db.pool(), &q.scope())
        .await
        .map_err(catalog_error)?;
    Ok(Json(counts))
}

async fn api_catalog_stats(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> CatalogResult {
    let stats = catalog::stats(state.db.pool(), &q.scope())
        .await
        .map_err(catalog_error)?;
    Ok(Json(stats))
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
        if let Some(exp) = body["token"]["expiry"].as_f64().filter(|e| *e > 0.0) {
            state
                .brain
                .set_session_expiry_secs(exp.round() as i64)
                .await;
        }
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
    state.engine.configure_from_permissions(&perms);
    *state.permissions.write().await = perms.clone();
    *state.verification_url.write().await = None;

    write_saved_session(
        &state.data_dir,
        state.secrets.as_deref(),
        &SavedSession {
            email,
            password: final_pw,
            user_id,
            full_name,
            permissions: perms,
        },
    );

    state.engine.emit("session", json!({ "signedIn": true }));
    state.engine.clone().dispatch(state).await;

    // Seed offered markets immediately so Sync shows all available markets on login,
    // then sync account alphas in the background without blocking login.
    let st = state.clone();
    tokio::spawn(async move {
        let _ = seed_offered_markets(&st).await;
        sync_alphas_only(&st).await;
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
    let turnover = is_stats["turnover"].as_f64().unwrap_or(0.0);
    let drawdown = is_stats["drawdown"].as_f64().unwrap_or(0.0);
    let returns = is_stats["returns"].as_f64().unwrap_or(0.0);
    let annual_cost_drag = (5.0 / 10_000.0) * turnover * 252.0;
    let cost_scale = if returns.abs() > 1e-6 {
        ((returns - annual_cost_drag) / returns).clamp(0.35, 1.0)
    } else {
        (1.0 - annual_cost_drag).clamp(0.35, 1.0)
    };
    let after_cost_sharpe = is_stats["afterCost"]["sharpe"]
        .as_f64()
        .unwrap_or_else(|| (sharpe * cost_scale * 100.0).round() / 100.0);
    let after_cost_returns = (returns - annual_cost_drag).max(-1.0);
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
    // Measured correlation figures ride on the correlation checks;
    // copy them out so ranked rows and workflows can read them
    // without re-parsing checks. Absent checks stay null.
    let check_summary = engine::checks_summary(&json!(checks));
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
        "afterCostSharpe": after_cost_sharpe,
        "afterCostReturns": (after_cost_returns * 10000.0).round() / 10000.0,
        "fitness": is_stats["fitness"].as_f64().unwrap_or(0.0),
        "turnover": turnover,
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
        "prodCorrelation": check_summary["prodCorrelation"],
        "selfCorrelation": check_summary["selfCorrelation"],
        "powerPoolCorrelation": check_summary["powerPoolCorrelation"],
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

fn extract_offered_markets_all(opts: &Value, include_agnostic: bool) -> Vec<(String, i64, String)> {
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
        if region == "ALL" && !include_agnostic {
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
                if let Some(univ) = u_choice["value"].as_str().map(str::to_string)
                    && !markets.contains(&(region.clone(), delay, univ.clone()))
                {
                    markets.push((region.clone(), delay, univ));
                }
            }
        }
    }
    markets
}

fn extract_offered_markets(opts: &Value) -> Vec<(String, i64, String)> {
    extract_offered_markets_all(opts, false)
}

async fn seed_offered_markets(state: &Arc<AppState>) -> Vec<(String, i64, String)> {
    let Ok(opts) = state.brain.options_json::<Value>("/simulations").await else {
        return vec![];
    };
    let all = extract_offered_markets_all(&opts, true);
    if !all.is_empty() {
        let rows: Vec<Value> = all
            .iter()
            .map(|(r, d, u)| {
                json!({
                    "region": r,
                    "delay": d,
                    "universe": u,
                    "instrument_type": "EQUITY",
                    "state": "waiting",
                })
            })
            .collect();
        let _ = state.sync.seed_catalog_markets(&rows).await;
    }
    all.into_iter().filter(|(r, _, _)| r != "ALL").collect()
}

async fn refresh_account_snapshot(state: &Arc<AppState>) {
    let uid = state
        .user_id
        .read()
        .await
        .clone()
        .unwrap_or_else(|| "self".into());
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

fn item_has_underutilized(v: &Value) -> bool {
    if v["underutilized"].as_bool() == Some(true) || v["isUnderutilized"].as_bool() == Some(true) {
        return true;
    }
    for key in ["themes", "tags", "attributes"] {
        if let Some(arr) = v[key].as_array()
            && arr.iter().any(|t| {
                t["name"]
                    .as_str()
                    .or_else(|| t["id"].as_str())
                    .or_else(|| t.as_str())
                    .is_some_and(|s| s.to_ascii_lowercase().contains("underutil"))
            })
        {
            return true;
        }
        if let Some(s) = v[key].as_str()
            && s.to_ascii_lowercase().contains("underutil")
        {
            return true;
        }
    }
    false
}

fn collect_theme_string(v: &Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for key in ["themes", "tags", "attributes"] {
        if let Some(arr) = v[key].as_array() {
            for t in arr {
                if let Some(s) = t["name"]
                    .as_str()
                    .or_else(|| t["id"].as_str())
                    .or_else(|| t.as_str())
                {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed))
                    {
                        parts.push(trimmed.to_string());
                    }
                }
            }
        } else if let Some(s) = v[key].as_str() {
            for seg in s.split(',') {
                let trimmed = seg.trim();
                if !trimmed.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
                    parts.push(trimmed.to_string());
                }
            }
        }
    }
    if item_has_underutilized(v)
        && !parts
            .iter()
            .any(|p| p.to_ascii_lowercase().contains("underutil"))
    {
        parts.push("Underutilized".to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

async fn sync_alphas_only(state: &Arc<AppState>) {
    let uid = state
        .user_id
        .read()
        .await
        .clone()
        .unwrap_or_else(|| "self".into());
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
    let mut had_error = false;

    for query in [
        "status=ACTIVE&order=-dateSubmitted",
        "status=ACTIVE&type=SUPER&order=-dateSubmitted",
        "status=UNSUBMITTED",
    ] {
        for page in 0..10 {
            let offset = page * 100;
            let path = format!("/users/self/alphas?{query}&limit=100&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    let Some(arr) = v["results"].as_array() else {
                        break;
                    };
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
                }
                Err(e) => {
                    tracing::warn!(query, offset, error = %e, "alpha-only sync pagination stopped");
                    had_error = true;
                    break;
                }
            }
        }
    }

    if !all_alphas.is_empty() {
        let _ = state.sync.persist_alphas(&all_alphas).await;
        if had_error {
            let mut merged = all_alphas;
            let existing = state.brain_alphas.read().await.clone();
            for a in existing {
                if let Some(id) = a["alphaId"].as_str()
                    && seen_ids.insert(id.to_string())
                {
                    merged.push(a);
                }
            }
            *state.brain_alphas.write().await = merged;
        } else {
            *state.brain_alphas.write().await = all_alphas;
        }
    }
    refresh_account_snapshot(state).await;
}

async fn sync_region_agnostic_catalog(state: &Arc<AppState>) {
    let sync_started = std::time::Instant::now();
    let opts = state.brain.options_json::<Value>("/simulations").await.ok();
    let mut agnostic_markets: Vec<(String, i64, String)> = opts
        .as_ref()
        .map(|o| {
            extract_offered_markets_all(o, true)
                .into_iter()
                .filter(|(r, _, _)| r == "ALL")
                .collect()
        })
        .unwrap_or_default();
    if agnostic_markets.is_empty() {
        agnostic_markets = vec![
            ("ALL".into(), 1, "LARGE".into()),
            ("ALL".into(), 1, "MEDIUM".into()),
            ("ALL".into(), 1, "SMALL".into()),
        ];
    }

    let total_markets = agnostic_markets.len();
    *state.sync_progress.write().await = Some(json!({
        "status": "RUNNING",
        "totalMarkets": total_markets,
        "doneMarkets": 0,
        "currentMarket": "ALL D1 LARGE",
        "elapsedSeconds": 0,
        "etaSeconds": (total_markets as u64) * 4,
        "percent": 0
    }));

    let mut new_datasets: Vec<Value> = Vec::new();
    let mut new_fields: Vec<Value> = Vec::new();
    let mut market_rows: Vec<Value> = Vec::with_capacity(total_markets);
    let mut seen_ds = std::collections::HashSet::new();
    let mut seen_f = std::collections::HashSet::new();
    let mut sync_error: Option<String> = None;

    for (idx, (r, d, u)) in agnostic_markets.iter().enumerate() {
        if *state.sync_cancelled.read().await {
            sync_error = Some("Catalog sync cancelled".into());
            break;
        }
        let mut ds_themes_map: std::collections::HashMap<String, (Option<String>, bool)> =
            std::collections::HashMap::new();
        let mut market_dataset_total: Option<usize> = None;
        let mut market_datasets_stored = 0usize;
        let mut offset = 0usize;
        loop {
            let path =
                format!("/data-sets?region={r}&delay={d}&universe={u}&limit=50&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    let count = v["count"].as_u64().unwrap_or(0) as usize;
                    market_dataset_total = Some(count);
                    let results = v["results"].as_array().cloned().unwrap_or_default();
                    let got = results.len();
                    for item in results {
                        if let Some(ds_id) = item["id"].as_str() {
                            ds_themes_map.insert(
                                ds_id.to_string(),
                                (collect_theme_string(&item), item_has_underutilized(&item)),
                            );
                        }
                        let key = format!("{}|{r}|{d}|{u}", item["id"].as_str().unwrap_or(""));
                        if seen_ds.insert(key) {
                            let mut item = item;
                            item["region"] = json!(r);
                            item["delay"] = json!(d);
                            item["universe"] = json!(u);
                            new_datasets.push(item);
                            market_datasets_stored += 1;
                        }
                    }
                    offset += got;
                    if got < 50 || (count > 0 && offset >= count) || offset >= 1000 {
                        break;
                    }
                }
                Err(e) => {
                    sync_error = Some(e.to_string());
                    break;
                }
            }
        }

        let mut market_total = 0usize;
        let mut market_field_total: Option<usize> = None;
        let mut market_stored = 0usize;
        let mut offset = 0usize;
        loop {
            let path = format!(
                "/data-fields?instrumentType=EQUITY&region={r}&delay={d}&universe={u}&limit=50&offset={offset}&order=-alphaCount"
            );
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    market_total = v["count"].as_u64().unwrap_or(0) as usize;
                    market_field_total = Some(market_total);
                    let results = v["results"].as_array().cloned().unwrap_or_default();
                    let got = results.len();
                    for f in &results {
                        let mut mapped = map_brain_field(f);
                        mapped["region"] = json!(r);
                        mapped["delay"] = json!(d);
                        mapped["universe"] = json!(u);
                        if let Some(ds_id) = mapped["dataset_id"].as_str()
                            && let Some((ds_theme, ds_underutil)) = ds_themes_map.get(ds_id)
                        {
                            if mapped["themes"].is_null() && ds_theme.is_some() {
                                mapped["themes"] = json!(ds_theme);
                            }
                            if *ds_underutil {
                                mapped["underutilized"] = json!(true);
                            }
                        }
                        let key =
                            format!("{}|{r}|{d}|{u}", mapped["field_id"].as_str().unwrap_or(""));
                        if seen_f.insert(key) {
                            new_fields.push(mapped);
                            market_stored += 1;
                        }
                    }
                    offset += got;
                    let elapsed = sync_started.elapsed().as_secs();
                    let done = idx;
                    let eta = if done > 0 && done < total_markets {
                        Some(((elapsed * (total_markets - done) as u64) / done as u64).max(1))
                    } else {
                        Some(((total_markets - done) as u64) * 3)
                    };
                    *state.sync_progress.write().await = Some(json!({
                        "status": "RUNNING",
                        "totalMarkets": total_markets,
                        "doneMarkets": done,
                        "currentMarket": format!("{r} D{d} {u}"),
                        "fieldsSynced": new_fields.len(),
                        "fieldsTotal": market_total,
                        "elapsedSeconds": elapsed,
                        "etaSeconds": eta,
                        "percent": ((idx * 100) / total_markets.max(1)).min(95)
                    }));
                    if got == 0 || (market_total > 0 && offset >= market_total) || offset >= 15000 {
                        break;
                    }
                }
                Err(e) => {
                    sync_error = Some(e.to_string());
                    break;
                }
            }
        }
        market_rows.push(json!({
            "region": r,
            "delay": d,
            "universe": u,
            "instrument_type": "EQUITY",
            "state": if market_stored > 0 || market_datasets_stored > 0 { "done" } else { "waiting" },
            "fields": market_total.max(market_stored),
            "fieldsStored": market_stored,
            "brainFields": market_field_total,
            "datasets": market_dataset_total
                .map(|total| total.max(market_datasets_stored))
                .unwrap_or(market_datasets_stored),
            "datasetsStored": market_datasets_stored,
            "brainDatasets": market_dataset_total
        }));
    }

    if !new_datasets.is_empty() {
        let _ = state.sync.persist_datasets(&new_datasets).await;
        let mut guard = state.brain_datasets.write().await;
        for d in new_datasets {
            if !guard.iter().any(|x| {
                x["id"] == d["id"]
                    && x["region"] == d["region"]
                    && x["delay"] == d["delay"]
                    && x["universe"] == d["universe"]
            }) {
                guard.push(d);
            }
        }
    }
    if !new_fields.is_empty() {
        let _ = state.sync.persist_fields(&new_fields).await;
        let mut guard = state.brain_fields.write().await;
        let mut keys: std::collections::HashSet<String> = guard
            .iter()
            .map(|f| {
                format!(
                    "{}|{}|{}|{}",
                    f["field_id"].as_str().unwrap_or(""),
                    f["region"].as_str().unwrap_or(""),
                    f["delay"].as_i64().unwrap_or(1),
                    f["universe"].as_str().unwrap_or("")
                )
            })
            .collect();
        for f in new_fields {
            let key = format!(
                "{}|{}|{}|{}",
                f["field_id"].as_str().unwrap_or(""),
                f["region"].as_str().unwrap_or(""),
                f["delay"].as_i64().unwrap_or(1),
                f["universe"].as_str().unwrap_or("")
            );
            if keys.insert(key) {
                guard.push(f);
            }
        }
    }
    if !market_rows.is_empty() {
        let _ = state.sync.persist_catalog_markets(&market_rows).await;
        let mut guard = state.brain_markets.write().await;
        for row in &market_rows {
            guard.retain(|m| {
                !(m["region"] == row["region"]
                    && m["delay"] == row["delay"]
                    && m["universe"] == row["universe"])
            });
            guard.push(row.clone());
        }
        state
            .sync
            .cache_set_json("catalog_markets", &json!(*guard))
            .await;
    }

    if state.brain_alphas.read().await.is_empty() {
        sync_alphas_only(state).await;
    }

    *state.sync_progress.write().await = Some(json!({
        "status": if *state.sync_cancelled.read().await { "CANCELLED" } else if sync_error.is_some() { "PARTIAL" } else { "COMPLETE" },
        "totalMarkets": total_markets,
        "doneMarkets": market_rows.len(),
        "currentMarket": null,
        "elapsedSeconds": sync_started.elapsed().as_secs(),
        "etaSeconds": 0,
        "percent": 100
    }));
}

async fn fetch_brain_account_data(state: &Arc<AppState>) {
    let uid = state
        .user_id
        .read()
        .await
        .clone()
        .unwrap_or_else(|| "self".into());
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
        "status=ACTIVE&order=-dateSubmitted",
        "status=ACTIVE&type=SUPER&order=-dateSubmitted",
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

    // Full catalog sync: page datasets and fields per market until
    // BRAIN's count is reached (or a sane cap), sequentially to stay
    // inside rate limits, honouring cancel + cooldown between pages.
    let mut seen_datasets = std::collections::HashSet::new();
    let mut seen_fields = std::collections::HashSet::new();
    for (r, d, u) in &discovered_markets {
        if *state.sync_cancelled.read().await {
            sync_error = Some("Catalog sync cancelled".into());
            break;
        }
        if state.brain.cooldown_remaining_secs().await.is_some() {
            sync_error = Some("BRAIN rate limit cooldown active".into());
            break;
        }
        // Datasets, paged. BRAIN's reported total is kept per
        // market so sync completeness is stored-vs-BRAIN, and stays
        // unknown (None) when no page ever succeeded.
        let mut market_dataset_total: Option<usize> = None;
        let mut market_datasets_stored = 0usize;
        let mut ds_themes_map: std::collections::HashMap<String, (Option<String>, bool)> =
            std::collections::HashMap::new();
        let mut offset = 0usize;
        loop {
            let path =
                format!("/data-sets?region={r}&delay={d}&universe={u}&limit=50&offset={offset}");
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    let count = v["count"].as_u64().unwrap_or(0) as usize;
                    market_dataset_total = Some(count);
                    let results = v["results"].as_array().cloned().unwrap_or_default();
                    let got = results.len();
                    for item in results {
                        if let Some(ds_id) = item["id"].as_str() {
                            ds_themes_map.insert(
                                ds_id.to_string(),
                                (collect_theme_string(&item), item_has_underutilized(&item)),
                            );
                        }
                        let key = format!("{}|{r}|{d}|{u}", item["id"].as_str().unwrap_or(""));
                        if seen_datasets.insert(key) {
                            let mut item = item;
                            item["region"] = json!(r);
                            item["delay"] = json!(d);
                            item["universe"] = json!(u);
                            all_datasets.push(item);
                            market_datasets_stored += 1;
                        }
                    }
                    offset += got;
                    if got < 50 || (count > 0 && offset >= count) || offset >= 2000 {
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!(market = %format!("{r} D{d} {u}"), offset, error = %e, "dataset pagination stopped");
                    sync_error = Some(e.to_string());
                    break;
                }
            }
            if *state.sync_cancelled.read().await {
                break;
            }
        }
        // Fields, paged to BRAIN's full count for the market.
        let mut market_total = 0usize;
        let mut market_field_total: Option<usize> = None;
        let mut market_stored = 0usize;
        let mut offset = 0usize;
        loop {
            let path = format!(
                "/data-fields?instrumentType=EQUITY&region={r}&delay={d}&universe={u}&limit=50&offset={offset}&order=-alphaCount"
            );
            match state.brain.get_json::<Value>(&path).await {
                Ok(v) => {
                    market_total = v["count"].as_u64().unwrap_or(0) as usize;
                    market_field_total = Some(market_total);
                    let results = v["results"].as_array().cloned().unwrap_or_default();
                    let got = results.len();
                    for f in &results {
                        let mut mapped = map_brain_field(f);
                        if mapped["region"].is_null() {
                            mapped["region"] = json!(r);
                        }
                        if mapped["delay"].is_null() {
                            mapped["delay"] = json!(d);
                        }
                        if mapped["universe"].is_null() {
                            mapped["universe"] = json!(u);
                        }
                        if let Some(ds_id) = mapped["dataset_id"].as_str()
                            && let Some((ds_theme, ds_underutil)) = ds_themes_map.get(ds_id)
                        {
                            if mapped["themes"].is_null() && ds_theme.is_some() {
                                mapped["themes"] = json!(ds_theme);
                            }
                            if *ds_underutil {
                                mapped["underutilized"] = json!(true);
                            }
                        }
                        let key =
                            format!("{}|{r}|{d}|{u}", mapped["field_id"].as_str().unwrap_or(""));
                        if seen_fields.insert(key) {
                            all_fields.push(mapped);
                            market_stored += 1;
                        }
                    }
                    offset += got;
                    let elapsed = sync_started.elapsed().as_secs();
                    let done = market_rows.len();
                    let eta_seconds = if done > 0 && done < total_markets {
                        Some(((elapsed * (total_markets - done) as u64) / done as u64).max(1))
                    } else if market_total > 0 && got > 0 {
                        let frac = (offset as f64 / market_total as f64).clamp(0.05, 1.0);
                        Some(
                            (((elapsed.max(1) as f64) / frac)
                                * (total_markets.saturating_sub(done) as f64))
                                .round() as u64,
                        )
                    } else {
                        Some((total_markets.saturating_sub(done) as u64) * 4)
                    };
                    *state.sync_progress.write().await = Some(json!({
                        "status": "RUNNING",
                        "totalMarkets": total_markets,
                        "doneMarkets": done,
                        "currentMarket": format!("{r} D{d} {u}"),
                        "fieldsSynced": all_fields.len(),
                        "fieldsTotal": total_fields_sum + market_total,
                        "elapsedSeconds": elapsed,
                        "etaSeconds": eta_seconds,
                        "percent": (done * 100).checked_div(total_markets).unwrap_or(100)
                    }));
                    if got == 0 || (market_total > 0 && offset >= market_total) || offset >= 20000 {
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!(market = %format!("{r} D{d} {u}"), offset, error = %e, "field pagination stopped");
                    sync_error = Some(e.to_string());
                    break;
                }
            }
            if *state.sync_cancelled.read().await {
                sync_error = Some("Catalog sync cancelled".into());
                break;
            }
        }
        total_fields_sum += market_total.max(market_stored);
        market_rows.push(json!({
            "region": r,
            "delay": d,
            "universe": u,
            "instrument_type": "EQUITY",
            "state": if market_stored > 0 { "done" } else { "waiting" },
            "fields": market_total.max(market_stored),
            "fieldsStored": market_stored,
            "brainFields": market_field_total,
            "datasets": market_dataset_total
                .map(|total| total.max(market_datasets_stored))
                .unwrap_or(market_datasets_stored),
            "datasetsStored": market_datasets_stored,
            "brainDatasets": market_dataset_total
        }));
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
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
        if sync_error.is_some() {
            // Partial sync must not shrink a fuller stored catalog.
            let existing = state.brain_fields.read().await.clone();
            let mut keys: std::collections::HashSet<String> = all_fields
                .iter()
                .map(|f| {
                    format!(
                        "{}|{}|{}|{}",
                        f["field_id"].as_str().unwrap_or(""),
                        f["region"].as_str().unwrap_or(""),
                        f["delay"].as_i64().unwrap_or(1),
                        f["universe"].as_str().unwrap_or("")
                    )
                })
                .collect();
            for field in existing {
                let key = format!(
                    "{}|{}|{}|{}",
                    field["field_id"].as_str().unwrap_or(""),
                    field["region"].as_str().unwrap_or(""),
                    field["delay"].as_i64().unwrap_or(1),
                    field["universe"].as_str().unwrap_or("")
                );
                if keys.insert(key) {
                    all_fields.push(field);
                }
            }
        }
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
        if let Err(e) = state.sync.persist_catalog_markets(&market_rows).await {
            tracing::warn!(error = %e, "failed to persist catalog market totals");
        }
        state
            .sync
            .cache_set_json("catalog_markets", &json!(market_rows))
            .await;
        *state.brain_markets.write().await = market_rows.clone();
    }
    *state.sync_progress.write().await = Some(json!({
        "status": if *state.sync_cancelled.read().await { "CANCELLED" } else if sync_error.is_some() { "PARTIAL" } else { "COMPLETE" },
        "totalMarkets": total_markets,
        "doneMarkets": market_rows.len(),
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

async fn api_auth_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> Json<Value> {
    let remember = req.remember.unwrap_or(true);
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
            state.brain.set_persist_cookies(remember);
            let is_tutorial_only = permissions.len() == 1 && permissions[0] == "TUTORIAL";
            state
                .brain
                .set_biometrics_required(permissions.iter().any(|p| p == "BIOMETRICS_REQUIRED"))
                .await;
            *state.sims_limit.write().await = if is_tutorial_only { 400 } else { 5000 };
            *state.signed_in.write().await = true;
            *state.email.write().await = resolved_email.clone();
            *state.password.write().await = if remember {
                Some(password.clone())
            } else {
                None
            };
            *state.user_id.write().await = user_id.clone();
            *state.full_name.write().await = full_name.clone();
            state.engine.configure_from_permissions(&permissions);
            *state.permissions.write().await = permissions.clone();
            *state.verification_url.write().await = None;

            write_saved_session(
                &state.data_dir,
                state.secrets.as_deref(),
                &SavedSession {
                    email: resolved_email.clone(),
                    password: if remember { Some(password) } else { None },
                    user_id: user_id.clone(),
                    full_name: full_name.clone(),
                    permissions,
                },
            );

            state.engine.emit("session", json!({ "signedIn": true }));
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
            remember: None,
        }),
    )
    .await
}

async fn api_auth_logout(
    State(state): State<Arc<AppState>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let forget = query.get("forget").is_some_and(|v| v == "true" || v == "1");
    let _ = state
        .http
        .delete("https://api.worldquantbrain.com/authentication")
        .send()
        .await;
    *state.signed_in.write().await = false;
    *state.password.write().await = None;
    *state.user_id.write().await = None;
    *state.full_name.write().await = String::new();
    state.engine.configure_from_permissions(&[]);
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
    state.engine.emit("session", json!({ "signedIn": false }));
    if forget {
        *state.email.write().await = String::new();
    }
    let email = state.email.read().await.clone();
    write_saved_session(
        &state.data_dir,
        state.secrets.as_deref(),
        &SavedSession {
            email: email.clone(),
            password: None,
            user_id: None,
            full_name: String::new(),
            permissions: vec![],
        },
    );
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
    body: Option<Json<Value>>,
) -> CatalogResult {
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let filter = catalog::FieldFilter::from_value(&req);
    let facets = catalog::facets(
        state.db.pool(),
        state.db.fts_available(),
        &q.scope(),
        &filter,
    )
    .await
    .map_err(catalog_error)?;
    Ok(Json(facets))
}

#[derive(Deserialize, Default)]
struct CatalogScopeQuery {
    region: Option<String>,
    delay: Option<i64>,
    universe: Option<String>,
    #[serde(rename = "instrumentType")]
    _instrument_type: Option<String>,
    search: Option<String>,
    category: Option<String>,
    sort: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

impl CatalogScopeQuery {
    fn scope(&self) -> catalog::Scope {
        catalog::Scope::new(self.region.clone(), self.delay, self.universe.clone())
    }
}

fn map_brain_field(f: &Value) -> Value {
    let pyramid_mult = f["pyramidMultiplier"]
        .as_f64()
        .or_else(|| f["pyramid_multiplier"].as_f64())
        .or_else(|| f["pyramid"]["multiplier"].as_f64());
    let themes = collect_theme_string(f);
    let underutilized = item_has_underutilized(f);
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
        "underutilized": underutilized,
        "user_count": f["userCount"],
        "alpha_count": f["alphaCount"],
        "region": f["region"],
        "delay": f["delay"],
        "universe": f["universe"]
    })
}

/// Offline-first: the Data Explorer reads the synced SQLite copy
/// only. BRAIN is contacted by the explicit catalog sync, never by
/// browsing, so filtering works signed out and offline.
async fn api_catalog_fields(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
    body: Option<Json<Value>>,
) -> CatalogResult {
    let req = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let filter = catalog::FieldFilter::from_value(&req);
    let page = catalog::fields_page(
        state.db.pool(),
        state.db.fts_available(),
        &q.scope(),
        &filter,
    )
    .await
    .map_err(catalog_error)?;
    Ok(Json(page))
}

async fn api_catalog_datasets(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> CatalogResult {
    let datasets = catalog::datasets(
        state.db.pool(),
        &q.scope(),
        q.search.as_deref(),
        q.category.as_deref(),
        q.sort.as_deref(),
        q.limit,
        q.offset.unwrap_or(0),
    )
    .await
    .map_err(catalog_error)?;
    Ok(Json(json!(datasets)))
}

async fn api_catalog_dataset_detail(
    State(state): State<Arc<AppState>>,
    Path(dataset_id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> CatalogResult {
    match catalog::dataset_detail(state.db.pool(), &q.scope(), &dataset_id)
        .await
        .map_err(catalog_error)?
    {
        Some(dataset) => Ok(Json(dataset)),
        None => Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Dataset {dataset_id} is not in the synced catalog for that market"),
        )),
    }
}

async fn api_catalog_tree(State(state): State<Arc<AppState>>) -> CatalogResult {
    let datasets = catalog::datasets(
        state.db.pool(),
        &catalog::Scope::default(),
        None,
        None,
        None,
        None,
        0,
    )
    .await
    .map_err(catalog_error)?;
    let mut categories: Vec<Value> = Vec::new();
    let mut subcategories: Vec<Value> = Vec::new();
    for dataset in &datasets {
        if let Some(id) = dataset["category_id"]
            .as_str()
            .or_else(|| dataset["category"].as_str())
            && !categories.iter().any(|c| c["id"] == id)
        {
            categories.push(json!({ "id": id, "name": dataset["category"] }));
        }
        if let Some(id) = dataset["subcategory_id"]
            .as_str()
            .or_else(|| dataset["subcategory"].as_str())
            && !subcategories.iter().any(|c| c["id"] == id)
        {
            subcategories.push(json!({
                "id": id,
                "name": dataset["subcategory"],
                "category_id": dataset["category_id"],
            }));
        }
    }
    let datasets: Vec<Value> = datasets
        .iter()
        .map(|d| {
            json!({
                "dataset_id": d["dataset_id"],
                "name": d["name"],
                "category": d["category"],
                "subcategory": d["subcategory"],
                "field_count": d["field_count"],
                "fields_stored": d["fields_stored"],
            })
        })
        .collect();
    Ok(Json(json!({
        "categories": categories,
        "subcategories": subcategories,
        "datasets": datasets
    })))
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
            for page in 0..8 {
                let path = format!(
                    "/users/self/alphas?status=ACTIVE&order=-dateSubmitted&limit=100&offset={}",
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
                    "afterCostSharpe": a["afterCostSharpe"],
                    "afterCostReturns": a["afterCostReturns"],
                    "fitness": a["fitness"],
                    "turnover": a["turnover"],
                    "returns": a["returns"],
                    "margin": a["margin"],
                    "pyramids": pyramids
                })
            })
            .collect();

        let uid = state
            .user_id
            .read()
            .await
            .clone()
            .unwrap_or_else(|| "self".into());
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
                let cnt = if !period_alphas.is_empty() || period != current_q {
                    derived_counts
                        .get(&(normalize_pyramid_token(c), r.to_string(), d))
                        .copied()
                        .unwrap_or(0)
                } else {
                    alpha_map
                        .get(&(c.to_string(), r.to_string(), d))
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
    // Free and local providers first, billed ones last; each preset's
    // base URL and starter models are editable when a key is added and
    // when a model is set up.
    let mut providers: Vec<&llm::ProviderPreset> = llm::PROVIDERS.iter().collect();
    providers.sort_by_key(|p| p.paid);
    Json(json!({
        "default": "gemini",
        "paidNote": "These providers bill per use. Add a key with a daily cap and \
                     AlphaLAB stops at it, every day, until each model's day resets.",
        "providers": providers.iter().map(|p| llm::provider_json(p)).collect::<Vec<_>>(),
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
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let combinations = labs::template_combinations(&body, &fields);
    let generated = labs::template_generate(&body, &fields, &operators, 5);
    let (sample, problems) = match &generated {
        Ok(runs) => (sample_rows(runs, 5), vec![]),
        Err(message) => (vec![], vec![message.clone()]),
    };
    let variables: Vec<Value> = labs::template_variables(
        body["template"]
            .as_str()
            .or_else(|| body["text"].as_str())
            .unwrap_or(""),
    )
    .into_iter()
    .map(|name| {
        let def = body["variables"].get(&name).cloned().unwrap_or(Value::Null);
        let candidates = labs::variable_candidates(
            &name,
            &def,
            &fields,
            body["region"].as_str().unwrap_or("USA"),
            body["delay"].as_i64().unwrap_or(1),
        );
        json!({
            "name": name,
            "kind": def["kind"].as_str().unwrap_or("values"),
            "values": candidates.as_ref().map(|c| c.len()).unwrap_or(0),
            "fieldTypes": [],
            "fields": null,
            "operator": false,
            "problems": candidates.err().map(|e| vec![e]).unwrap_or_default(),
        })
    })
    .collect();
    Json(json!({
        "combinations": combinations.unwrap_or(0),
        "problems": problems,
        "templateProblems": problems,
        "settingsProblems": [],
        "warnings": [],
        "sample": sample,
        "universes": body["universes"].as_array().cloned().unwrap_or_else(|| vec![json!(body["universe"].as_str().unwrap_or("TOP3000"))]),
        "investability": body["investability"].as_array().cloned().unwrap_or_else(|| vec![json!("none")]),
        "variables": variables,
        "stats": null,
    }))
}

async fn api_template_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let name = body["template_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Template Study")
        .to_string();
    let target = body["simulations"].as_u64().unwrap_or(20).clamp(1, 500) as usize;
    let runs = labs::template_generate(&body, &fields, &operators, target);
    let extras = json!({
        "template": body["template"].as_str().or_else(|| body["text"].as_str()),
        "templateName": name,
        "variables": body.get("variables").cloned().unwrap_or_else(|| json!({})),
        "neutralization": body["neutralizations"][0].as_str().unwrap_or("SUBINDUSTRY"),
        "decay": body["decay"].as_i64().unwrap_or(6),
        "truncation": body["truncation"].as_f64().unwrap_or(0.08),
        "pasteurization": body["pasteurization"].as_str().unwrap_or("ON"),
        "nanHandling": body["nan_handling"].as_str().unwrap_or("OFF"),
    });
    add_generated_task(
        &state,
        "template",
        "Template Lab",
        name,
        "Sharpe",
        &body,
        runs,
        extras,
    )
    .await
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
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let dataset_ids: Vec<String> = body["dataset_ids"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let pool = labs::scoped_fields(
        &fields,
        region,
        delay,
        &dataset_ids,
        body["field_filter"]["search"].as_str(),
    );
    let count_type = |kind: &str| pool.iter().filter(|f| labs::field_type(f) == kind).count();
    let generated = labs::search_generate(&body, &fields, &operators, 5);
    let (sample, problems) = match &generated {
        Ok(runs) => (sample_rows(runs, 5), vec![]),
        Err(message) => (vec![], vec![message.clone()]),
    };
    Json(json!({
        "fields": {
            "matrix": count_type("MATRIX"),
            "vector": count_type("VECTOR"),
            "group": count_type("GROUP"),
            "universe": count_type("UNIVERSE"),
            "total": pool.len(),
        },
        "leftOut": { "vector": 0 },
        "problems": problems,
        "sample": sample,
        "universes": [body["universe"].as_str().unwrap_or("TOP3000")],
        "warnings": [],
    }))
}

async fn api_search_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let region = body["region"].as_str().unwrap_or("USA").to_string();
    let target = body["simulations"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
    let runs = labs::search_generate(&body, &fields, &operators, target);
    add_generated_task(
        &state,
        "search",
        "Search Lab",
        format!("Search {region}"),
        "Sharpe",
        &body,
        runs,
        json!({ "request": body }),
    )
    .await
}

async fn api_evolution_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let target = body["simulations"].as_u64().unwrap_or(40).clamp(1, 500) as usize;
    let runs = labs::evolution_generate(&body, &fields, &operators, &alphas, target);
    let seeds = body["alpha_ids"].as_array().map(|a| a.len()).unwrap_or(0);
    add_generated_task(
        &state,
        "evolution",
        "Evolution Lab",
        "Evolution Run".to_string(),
        "Fitness",
        &body,
        runs,
        json!({
            "seeds": seeds,
            "population": body["population"],
            "mutationRate": body["mutation_rate"],
            "request": body,
        }),
    )
    .await
}

async fn api_evolution_seeds_auto(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let job_id = start_job(&state, "evolution-seeds", "Choosing evolution seeds").await;
    let st = state.clone();
    let id = job_id.clone();
    tokio::spawn(async move {
        let alphas = st.brain_alphas.read().await.clone();
        let region = body["region"].as_str().unwrap_or("USA");
        let delay = body["delay"].as_i64().unwrap_or(1);
        let universe = body["universe"].as_str().unwrap_or("TOP3000");
        let count = body["count"].as_u64().unwrap_or(10).clamp(1, 100) as usize;
        let (seeds, skipped) = labs::evolution_seeds(&alphas, region, delay, universe, &[], count);
        let result = json!({
            "seeds": seeds,
            "reasons": skipped,
            "examined": alphas.len(),
            "pool": alphas.len(),
            "wanted": count,
        });
        {
            let mut jobs = st.jobs.write().await;
            if let Some(job) = jobs
                .iter_mut()
                .find(|j| j["id"].as_str() == Some(id.as_str()))
            {
                job["meta"]["result"] = result;
            }
        }
        update_job(
            &st,
            &id,
            "done",
            "Seeds chosen from stored alphas",
            None,
            Some(1.0),
        )
        .await;
    });
    Json(json!({ "jobId": job_id }))
}

async fn api_evolution_seeds_job(
    State(state): State<Arc<AppState>>,
    Path(job_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let jobs = state.jobs.read().await;
    match jobs
        .iter()
        .find(|j| j["id"].as_str() == Some(job_id.as_str()))
    {
        Some(job) => (
            StatusCode::OK,
            Json(json!({
                "state": job["state"],
                "detail": job["detail"],
                "error": job["error"],
                "progress": job["progress"],
                "result": job["meta"]["result"],
            })),
        ),
        None => api_error(StatusCode::NOT_FOUND, "Seed job not found"),
    }
}

async fn api_power_pool_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let target = body["simulations"].as_u64().unwrap_or(30).clamp(1, 500) as usize;
    // only_model means the user asked for LLM-written alphas: without a
    // key that is a clear error, never a silent local substitute.
    if body["only_model"].as_bool().unwrap_or(false) {
        return match llm_lab_runs(&state, &body, &fields, &operators, target, "power-pool").await {
            Ok(runs) => {
                add_generated_task(
                    &state,
                    "power-pool",
                    "Power Pool Lab",
                    "Power Pool Run".to_string(),
                    "Sharpe",
                    &body,
                    Ok(runs),
                    json!({ "source": "llm", "request": body }),
                )
                .await
            }
            Err(message) => bad_request(message),
        };
    }
    if has_llm_access(&state).await
        && body["model"].is_string()
        && let Ok(runs) =
            llm_lab_runs(&state, &body, &fields, &operators, target, "power-pool").await
        && !runs.is_empty()
    {
        return add_generated_task(
            &state,
            "power-pool",
            "Power Pool Lab",
            "Power Pool Run".to_string(),
            "Sharpe",
            &body,
            Ok(runs),
            json!({ "source": "llm", "request": body }),
        )
        .await;
    }
    let runs = labs::power_pool_generate(&body, &fields, &operators, target);
    add_generated_task(
        &state,
        "power-pool",
        "Power Pool Lab",
        "Power Pool Run".to_string(),
        "Sharpe",
        &body,
        runs,
        json!({ "source": "local-generation", "request": body }),
    )
    .await
}

/// LLM-written runs for Remix / Power Pool when a stored key exists.
/// The model sees real catalog fields; its expressions are validated
/// locally before they can become runs.
async fn llm_lab_runs(
    state: &Arc<AppState>,
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
    lab: &str,
) -> Result<Vec<Value>, String> {
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let dataset_ids: Vec<String> = body["dataset_ids"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let pool = labs::scoped_fields(fields, region, delay, &dataset_ids, None);
    let field_lines: Vec<String> = pool
        .iter()
        .take(60)
        .filter_map(|f| {
            let id = labs::field_id(f)?;
            Some(match f["description"].as_str() {
                Some(desc) if !desc.trim().is_empty() => format!("{id} ({})", desc.trim()),
                _ => id.to_string(),
            })
        })
        .collect();
    let parent = body["alpha_id"].as_str().unwrap_or("");
    let parent_expr = if parent.is_empty() {
        String::new()
    } else {
        let alphas = state.brain_alphas.read().await;
        alphas
            .iter()
            .find(|a| a["alphaId"].as_str() == Some(parent))
            .and_then(|a| a["expression"].as_str().map(str::to_string))
            .unwrap_or_default()
    };
    let idea = body["idea"]
        .as_str()
        .or_else(|| body["hypothesis"].as_str())
        .unwrap_or("");
    let prompt = format!(
        "You write WorldQuant BRAIN FastExpr alphas. Reply with exactly {target} expressions, \
         each in its own ```fastexpr fenced block, nothing else. Use only these data fields: {}. \
         Keep each expression under 5 operators, single dataset, valid FastExpr. {} {}",
        if field_lines.is_empty() {
            "close, volume, returns".to_string()
        } else {
            field_lines.join(", ")
        },
        if parent_expr.is_empty() {
            format!("Lab: {lab}. Market {region} delay {delay}.")
        } else {
            format!("Remix this parent alpha expression into varied children: {parent_expr}")
        },
        if idea.is_empty() {
            String::new()
        } else {
            format!("Idea: {idea}")
        }
    );
    let model_hint = body["model"].as_str();
    let reply = llm_complete(state, &prompt, model_hint, None).await?;
    let expressions = expressions_from_llm_text(&reply.text, operators);
    if expressions.is_empty() {
        return Err(
            "The LLM reply contained no valid FastExpr expression; nothing was queued".into(),
        );
    }
    let settings = labs::base_settings(body);
    Ok(expressions
        .into_iter()
        .take(target)
        .map(|expr| {
            let mut run = labs::make_run(&expr, settings.clone());
            run["source"] = json!("llm");
            run
        })
        .collect())
}

async fn api_remix_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alpha_id"].as_str().unwrap_or("");
    let found = parent_alpha(&alphas, alpha_id);
    let Some(alpha) = found else {
        return Json(json!({
            "alphaId": alpha_id,
            "axes": [],
            "expression": "",
            "llmCalls": 0,
            "markets": 0,
            "operators": 0,
            "parentFields": [],
            "problems": [format!("Alpha {alpha_id} is not in the synced pool; sync alphas first")],
            "prompt": null,
            "settings": labs::base_settings(&body),
            "stats": {},
            "tiers": [],
            "verdict": null,
            "warnings": [],
        }));
    };
    let expression = alpha["expression"].as_str().unwrap_or("").to_string();
    let parent_fields: Vec<Value> = labs::expression_fields(&expression)
        .into_iter()
        .map(|name| {
            let meta = fields
                .iter()
                .find(|f| labs::field_id(f) == Some(name.as_str()));
            json!({
                "field": name,
                "dataset": meta.and_then(labs::field_dataset),
                "category": meta.and_then(labs::field_category),
                "subcategory": meta.and_then(|f| f["subcategory_name"].as_str()),
                "description": meta.and_then(|f| f["description"].as_str()),
                "type": meta.map(labs::field_type),
            })
        })
        .collect();
    let (called, _) = labs::identifiers(&expression);
    let llm_ready = has_llm_access(&state).await;
    let only_model = body["only_model"].as_bool().unwrap_or(false);
    let mut problems = Vec::new();
    if only_model && !llm_ready {
        problems.push("Remix with only-model needs a connected AI provider; add a key or connect Ollama in AI settings, or turn only-model off for labelled local variations".to_string());
    }
    let _ = operators;
    Json(json!({
        "alphaId": alpha_id,
        "axes": [
            { "id": "operators", "label": "Operators" },
            { "id": "windows", "label": "Windows" },
            { "id": "fields", "label": "Fields" },
            { "id": "settings", "label": "Settings" },
        ],
        "expression": expression,
        "llmCalls": if llm_ready { 1 } else { 0 },
        "markets": 1,
        "operators": called.len(),
        "parentFields": parent_fields,
        "problems": problems,
        "prompt": null,
        "settings": alpha_settings(&alpha),
        "stats": { "sharpe": alpha["sharpe"].as_f64().unwrap_or(0.0) },
        "tiers": [
            { "id": "safe", "fields": 0 },
            { "id": "explore", "fields": 0 },
        ],
        "verdict": if llm_ready {
            "Ready to remix with the configured LLM"
        } else {
            "No AI provider connected: local deterministic variations will be generated and labelled"
        },
        "warnings": [],
    }))
}

async fn api_remix_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alpha_id"].as_str().unwrap_or("");
    let Some(alpha) = parent_alpha(&alphas, alpha_id) else {
        return bad_request(format!(
            "Alpha {alpha_id} is not in the synced pool; sync alphas first"
        ));
    };
    let target = body["simulations"].as_u64().unwrap_or(20).clamp(1, 500) as usize;
    let only_model = body["only_model"].as_bool().unwrap_or(false);
    if has_llm_access(&state).await {
        let mut llm_body = body.clone();
        let parent = alpha_settings(&alpha);
        for key in [
            "region",
            "delay",
            "universe",
            "neutralization",
            "decay",
            "truncation",
        ] {
            if llm_body[key].is_null() {
                llm_body[key] = parent[key].clone();
            }
        }
        match llm_lab_runs(&state, &llm_body, &fields, &operators, target, "remix").await {
            Ok(runs) if !runs.is_empty() => {
                let mut task_body = body.clone();
                task_body["region"] = alpha["region"].clone();
                task_body["delay"] = alpha["delay"].clone();
                task_body["universe"] = alpha["universe"].clone();
                return add_generated_task(
                    &state,
                    "remix",
                    "Remix Lab",
                    format!("Remix {alpha_id}"),
                    "Sharpe",
                    &task_body,
                    Ok(runs),
                    json!({ "source": "llm", "parentAlphaId": alpha_id }),
                )
                .await;
            }
            Ok(_) => {}
            Err(message) => {
                if only_model {
                    return bad_request(message);
                }
            }
        }
    } else if only_model {
        return bad_request(
            "Remix with only-model needs a connected AI provider. Add a key or connect Ollama in AI settings, or turn only-model off to use labelled local variations.",
        );
    }
    let runs = labs::remix_local_generate(
        alpha["expression"].as_str().unwrap_or(""),
        &alpha_settings(&alpha),
        &body,
        &fields,
        &operators,
        target,
    );
    let mut task_body = body.clone();
    task_body["region"] = alpha["region"].clone();
    task_body["delay"] = alpha["delay"].clone();
    task_body["universe"] = alpha["universe"].clone();
    add_generated_task(
        &state,
        "remix",
        "Remix Lab",
        format!("Remix {alpha_id}"),
        "Sharpe",
        &task_body,
        runs,
        json!({ "source": "local-variation", "parentAlphaId": alpha_id }),
    )
    .await
}

async fn api_super_lab_tasks_list(State(state): State<Arc<AppState>>) -> Json<Value> {
    let tasks = state.lab_tasks.read().await;
    let supers: Vec<Value> = tasks
        .iter()
        .filter(|task| task["lab"].as_str() == Some("super"))
        .map(engine::public_task)
        .collect();
    Json(json!(supers))
}

async fn api_super_lab_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (_, operators, alphas) = catalog_snapshot(&state).await;
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let submitted = alphas
        .iter()
        .filter(|a| {
            a["status"].as_str() == Some("ACTIVE")
                && a["region"].as_str().is_none_or(|r| r == region)
                && a["delay"].as_i64().is_none_or(|d| d == delay)
        })
        .count();
    if submitted == 0 {
        return bad_request(format!(
            "Super Lab combines your submitted ACTIVE alphas, but none are synced for {region} D{delay}; sync alphas first"
        ));
    }
    let runs = labs::super_generate(&body, &operators);
    add_generated_task(
        &state,
        "super",
        "Super Lab",
        "Super Alpha Run".to_string(),
        "Sharpe",
        &body,
        runs,
        json!({ "submittedPool": submitted, "request": body }),
    )
    .await
}

async fn api_correlation_breaker_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, _operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let found = parent_alpha(&alphas, alpha_id);
    let Some(alpha) = found else {
        return Json(json!({
            "alphaId": alpha_id,
            "bound": "0.70",
            "correlation": null,
            "dataFields": null,
            "expression": "",
            "operators": null,
            "powerPool": false,
            "problems": [if alpha_id.is_empty() { "Enter an Alpha ID.".to_string() } else { format!("Alpha {alpha_id} is not in the synced pool; sync alphas first") }],
            "recipes": [],
            "settings": labs::base_settings(&body),
            "singleDataset": false,
        }));
    };
    let expression = alpha["expression"].as_str().unwrap_or("").to_string();
    let used_fields = labs::expression_fields(&expression);
    let datasets: std::collections::BTreeSet<&str> = used_fields
        .iter()
        .filter_map(|name| {
            fields
                .iter()
                .find(|f| labs::field_id(f) == Some(name.as_str()))
                .and_then(labs::field_dataset)
        })
        .collect();
    let (called, _) = labs::identifiers(&expression);
    // Measured correlation only: stored figures, never estimated here.
    let correlation = alpha["prodCorrelation"]
        .as_f64()
        .or_else(|| alpha["powerPoolCorrelation"].as_f64());
    let recipes: Vec<Value> = labs::breaker_recipes()
        .into_iter()
        .map(|mut recipe| {
            recipe["blocked"] = json!("");
            recipe["caution"] = json!("");
            recipe["custom"] = json!(false);
            recipe["dataFields"] = json!(used_fields.len());
            recipe["operators"] = json!(called.len());
            recipe["overPowerPool"] = json!(if called.len() > 8 || used_fields.len() > 3 {
                "Over Power Pool limits"
            } else {
                ""
            });
            recipe["overSingleDataset"] = json!(if datasets.len() > 1 {
                "Uses more than one dataset"
            } else {
                ""
            });
            recipe
        })
        .collect();
    Json(json!({
        "alphaId": alpha_id,
        "bound": "0.70",
        "correlation": correlation.map(|c| json!({ "value": c, "measured": true })),
        "dataFields": used_fields.len(),
        "expression": expression,
        "operators": called.len(),
        "powerPool": alpha["classifications"].as_array().is_some_and(|arr| {
            arr.iter().any(|c| c.as_str().is_some_and(|c| c.contains("POWER_POOL")))
        }),
        "problems": [],
        "recipes": recipes,
        "settings": alpha_settings(&alpha),
        "singleDataset": datasets.len() <= 1,
    }))
}

async fn api_correlation_breaker_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let Some(alpha) = parent_alpha(&alphas, alpha_id) else {
        return bad_request(format!(
            "Alpha {alpha_id} is not in the synced pool; sync alphas first"
        ));
    };
    let runs = labs::correlation_breaker_generate(
        alpha["expression"].as_str().unwrap_or(""),
        &alpha_settings(&alpha),
        &body,
        &fields,
        &operators,
    );
    let mut task_body = body.clone();
    task_body["region"] = alpha["region"].clone();
    task_body["delay"] = alpha["delay"].clone();
    task_body["universe"] = alpha["universe"].clone();
    add_generated_task(
        &state,
        "correlation-breaker",
        "Correlation Breaker",
        format!("Break {alpha_id}"),
        "Prod Corr",
        &task_body,
        runs,
        json!({ "parentAlphaId": alpha_id }),
    )
    .await
}

async fn api_fields_sampler_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, _operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let found = parent_alpha(&alphas, alpha_id);
    let Some(alpha) = found else {
        return Json(json!({
            "alphaId": alpha_id,
            "bucketable": false,
            "expression": "",
            "others": [],
            "problems": [if alpha_id.is_empty() { "Enter an Alpha ID.".to_string() } else { format!("Alpha {alpha_id} is not in the synced pool; sync alphas first") }],
            "rawSettings": {},
            "settingLabels": {},
            "settings": labs::base_settings(&body),
            "slots": [],
        }));
    };
    let expression = alpha["expression"].as_str().unwrap_or("").to_string();
    let slots: Vec<Value> = labs::expression_fields(&expression)
        .into_iter()
        .map(|slot| {
            let candidates = labs::swap_candidates(&slot, &fields, 10);
            json!({
                "field": slot,
                "candidates": candidates,
                "problem": if candidates.is_empty() {
                    "No swap candidates in the synced catalog"
                } else {
                    ""
                },
            })
        })
        .collect();
    let bucketable = slots.iter().any(|s| {
        s["candidates"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| x["tier"] == "same-dataset"))
    });
    Json(json!({
        "alphaId": alpha_id,
        "bucketable": bucketable,
        "expression": expression,
        "others": [],
        "problems": [],
        "rawSettings": alpha_settings(&alpha),
        "settingLabels": { "region": "Region", "delay": "Delay", "universe": "Universe", "neutralization": "Neutralization", "decay": "Decay", "truncation": "Truncation" },
        "settings": alpha_settings(&alpha),
        "slots": slots,
    }))
}

async fn api_fields_sampler_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let Some(alpha) = parent_alpha(&alphas, alpha_id) else {
        return bad_request(format!(
            "Alpha {alpha_id} is not in the synced pool; sync alphas first"
        ));
    };
    let target = body["budget"].as_u64().unwrap_or(20).clamp(1, 500) as usize;
    let runs = labs::fields_sampler_generate(
        alpha["expression"].as_str().unwrap_or(""),
        &alpha_settings(&alpha),
        &body,
        &fields,
        &operators,
        target,
    );
    let mut task_body = body.clone();
    task_body["region"] = alpha["region"].clone();
    task_body["delay"] = alpha["delay"].clone();
    task_body["universe"] = alpha["universe"].clone();
    add_generated_task(
        &state,
        "fields-sampler",
        "Fields Sampler",
        format!("Sample Fields {alpha_id}"),
        "Sharpe",
        &task_body,
        runs,
        json!({ "parentAlphaId": alpha_id, "mode": body["mode"] }),
    )
    .await
}

async fn api_paste_alphas_read(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let started = std::time::Instant::now();
    let text = body["text"].as_str().unwrap_or("");
    let model = body["model"].as_str().map(str::to_string);
    // AI reader only when a model was asked for AND that provider is
    // connected; otherwise the local parser, labelled in `problems`.
    if model.is_some() && has_llm_access(&state).await {
        let prompt = format!(
            "Extract every WorldQuant BRAIN alpha from this text. Reply with one JSON array only: \
             [{{\"expression\": \"...\", \"given\": {{\"region\": \"USA\", \"decay\": \"6\"}}}}] \
             including any settings stated for each alpha. Text:\n{text}"
        );
        match llm_complete(&state, &prompt, model.as_deref(), None).await {
            Ok(reply) => {
                let (reply_text, used_model, tokens) = (reply.text, reply.model_ref, reply.tokens);
                let json_start = reply_text.find('[');
                let json_end = reply_text.rfind(']');
                if let (Some(start), Some(end)) = (json_start, json_end)
                    && end > start
                    && let Ok(alphas) = serde_json::from_str::<Value>(&reply_text[start..=end])
                    && alphas.as_array().is_some_and(|a| !a.is_empty())
                {
                    return Json(json!({
                        "alphas": alphas,
                        "model": used_model,
                        "problems": [],
                        "seconds": started.elapsed().as_secs_f64(),
                        "tokens": tokens,
                    }));
                }
                return Json(json!({
                    "alphas": labs::parse_pasted(text),
                    "model": null,
                    "problems": ["The AI reader reply could not be parsed; the local parser was used instead"],
                    "seconds": started.elapsed().as_secs_f64(),
                    "tokens": 0,
                }));
            }
            Err(message) => {
                return Json(json!({
                    "alphas": labs::parse_pasted(text),
                    "model": null,
                    "problems": [format!("AI reader unavailable ({message}); the local parser was used instead")],
                    "seconds": started.elapsed().as_secs_f64(),
                    "tokens": 0,
                }));
            }
        }
    }
    let alphas = labs::parse_pasted(text);
    Json(json!({
        "alphas": alphas,
        "model": null,
        "problems": if model.is_some() {
            vec!["No AI provider is connected for that model; the local parser was used".to_string()]
        } else {
            vec![]
        },
        "seconds": started.elapsed().as_secs_f64(),
        "tokens": 0,
    }))
}

/// "Everywhere" paste runs expand across every synced market.
async fn expand_everywhere(state: &Arc<AppState>, runs: Vec<Value>) -> Vec<Value> {
    if !runs
        .iter()
        .any(|r| r["settings"]["everywhere"].as_bool() == Some(true))
    {
        return runs;
    }
    let markets = state.brain_markets.read().await.clone();
    if markets.is_empty() {
        return runs;
    }
    let mut out = Vec::new();
    for run in runs {
        if run["settings"]["everywhere"].as_bool() == Some(true) {
            for market in &markets {
                let mut expanded = run.clone();
                expanded["settings"]["region"] = market["region"].clone();
                expanded["settings"]["delay"] = market["delay"].clone();
                expanded["settings"]["universe"] = market["universe"].clone();
                if let Some(settings) = expanded["settings"].as_object_mut() {
                    settings.remove("everywhere");
                }
                out.push(expanded);
                if out.len() >= 500 {
                    return out;
                }
            }
        } else {
            out.push(run);
        }
    }
    out
}

async fn api_paste_alphas_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (_, operators, _) = catalog_snapshot(&state).await;
    let concurrency = state.engine.concurrency();
    match labs::paste_generate(&body, &operators) {
        Ok((runs, planned)) => {
            let runs = expand_everywhere(&state, runs).await;
            Json(json!({
            "alphas": planned,
            "batches": runs.len().div_ceil(concurrency.max(1)),
            "maxCores": concurrency,
            "problems": [],
            "simulations": runs.len(),
            }))
        }
        Err(message) => Json(json!({
            "alphas": [],
            "batches": 0,
            "maxCores": concurrency,
            "problems": [message],
            "simulations": 0,
        })),
    }
}

async fn api_paste_alphas_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (_, operators, _) = catalog_snapshot(&state).await;
    let generated = match labs::paste_generate(&body, &operators) {
        Ok((runs, _)) => Ok(expand_everywhere(&state, runs).await),
        Err(message) => Err(message),
    };
    let count = body["alphas"].as_array().map(|a| a.len()).unwrap_or(0);
    let mut task_body = body.clone();
    task_body["region"] = body["fill"]["region"].clone();
    task_body["delay"] = body["fill"]["delay"].clone();
    task_body["universe"] = body["fill"]["universe"].clone();
    add_generated_task(
        &state,
        "paste-alphas",
        "Paste Alphas",
        format!("Paste {count} Alphas"),
        "Sharpe",
        &task_body,
        generated,
        json!({ "source": body["source"] }),
    )
    .await
}

async fn api_paste_alphas_copy(
    State(state): State<Arc<AppState>>,
    Path(task_id): Path<u64>,
) -> (StatusCode, Json<Value>) {
    let tasks = state.lab_tasks.read().await;
    let Some(task) = tasks.iter().find(|t| t["id"].as_u64() == Some(task_id)) else {
        return api_error(StatusCode::NOT_FOUND, "Task not found");
    };
    let results = task["results"].as_array().cloned().unwrap_or_default();
    let lines: Vec<String> = results
        .iter()
        .filter_map(|r| {
            let alpha_id = r["alphaId"].as_str()?;
            Some(format!(
                "{alpha_id}\t{}\tSharpe {}",
                r["expression"].as_str().unwrap_or(""),
                r["sharpe"]
                    .as_f64()
                    .map(|s| format!("{s:.2}"))
                    .unwrap_or_else(|| "-".into())
            ))
        })
        .collect();
    (
        StatusCode::OK,
        Json(json!({
            "alphas": lines.len(),
            "downloading": 0,
            "failed": task["failed"].as_u64().unwrap_or(0),
            "text": lines.join("\n"),
            "unsynced": 0,
            "waiting": task["queued"].as_u64().unwrap_or(0),
        })),
    )
}

async fn api_settings_sampler_tasks(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (_, operators, alphas) = catalog_snapshot(&state).await;
    let expression =
        if let Some(expr) = body["expression"].as_str().filter(|e| !e.trim().is_empty()) {
            expr.to_string()
        } else if let Some(alpha_id) = body["alphaId"].as_str() {
            match parent_alpha(&alphas, alpha_id) {
                Some(alpha) => alpha["expression"].as_str().unwrap_or("").to_string(),
                None => {
                    return bad_request(format!(
                        "Alpha {alpha_id} is not in the synced pool; sync alphas first"
                    ));
                }
            }
        } else {
            return bad_request("Settings Sampler needs an expression or an Alpha ID");
        };
    let runs = labs::settings_sampler_generate(&expression, &body, &operators);
    let label = body["alphaId"].as_str().unwrap_or("expression");
    add_generated_task(
        &state,
        "settings-sampler",
        "Settings Sampler",
        format!("Settings {label}"),
        "Sharpe",
        &body,
        runs,
        json!({ "expression": expression, "request": body }),
    )
    .await
}

async fn api_template_lab_stats(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let templates = body["templates"].as_array().cloned().unwrap_or_default();
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let stats: Vec<Value> = templates
        .iter()
        .map(|tpl| {
            let text = tpl["text"].as_str().unwrap_or("");
            let variables = labs::template_variables(text);
            let missing: Vec<String> = variables
                .iter()
                .filter(|name| tpl["variables"].get(name.as_str()).is_none())
                .cloned()
                .collect();
            let mut field_values = 0usize;
            for name in &variables {
                if let Some(def) = tpl["variables"].get(name.as_str())
                    && def["kind"].as_str() == Some("fields")
                {
                    field_values += labs::variable_candidates(name, def, &fields, region, delay)
                        .map(|c| c.len())
                        .unwrap_or(0);
                }
            }
            let (called, _) = labs::identifiers(text);
            let combinations = labs::template_combinations(
                &json!({
                    "template": text,
                    "variables": tpl["variables"],
                    "region": region,
                    "delay": delay,
                    "universes": ["TOP3000"],
                    "neutralizations": ["SUBINDUSTRY"],
                }),
                &fields,
            )
            .unwrap_or(0);
            let _ = &operators;
            json!({
                "fields": [field_values, field_values],
                "holes": variables.len(),
                "limits": [combinations, combinations],
                "missing": missing,
                "operators": [called.len(), called.len()],
                "powerPool": [0, 0],
                "problem": if text.trim().is_empty() {
                    json!("Template expression cannot be empty.")
                } else if !missing.is_empty() {
                    json!(format!("Missing variable definitions: {}", missing.join(", ")))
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
        "maxSimulations": 500,
        "mutationRates": [0.1, 0.2, 0.3],
        "populations": [10, 20, 40]
    }))
}

async fn api_evolution_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let universe = body["universe"].as_str().unwrap_or("TOP3000");
    let wanted: Vec<String> = body["alpha_ids"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let population = body["population"].as_u64().unwrap_or(20).clamp(2, 200) as usize;
    let (seeds, skipped) =
        labs::evolution_seeds(&alphas, region, delay, universe, &wanted, population);
    let target = body["simulations"].as_u64().unwrap_or(40).clamp(1, 500) as usize;
    let generated = labs::evolution_generate(&body, &fields, &operators, &alphas, target.min(10));
    let (sample, problems) = match &generated {
        Ok(runs) => (sample_rows(runs, 5), vec![]),
        Err(message) => (vec![], vec![message.clone()]),
    };
    Json(json!({
        "generations": target.div_ceil(population.max(1)),
        "population": population,
        "problems": problems,
        "sample": sample,
        "seeds": seeds,
        "skipped": skipped,
    }))
}

async fn api_power_pool_lab_options(State(state): State<Arc<AppState>>) -> Json<Value> {
    // Every set-up model with a usable connection, in set-up order.
    let keys = state.llm_keys.read().await.clone();
    let infos = key_infos(&keys);
    let models: Vec<Value> = state
        .llm_models
        .read()
        .await
        .iter()
        .filter(|m| infos.iter().any(|k| k.usable() && k.provider == m.provider))
        .map(|m| {
            json!({
                "ref": m.reference(),
                "id": m.id,
                "label": format!("{} · {}", m.id, llm::provider_label(&m.provider)),
                "provider": m.provider,
                "rpm": m.rpm,
                "rpd": m.rpd
            })
        })
        .collect();
    let default_model = models
        .first()
        .map(|m| m["ref"].clone())
        .unwrap_or(Value::Null);
    Json(json!({
        "defaultModel": default_model,
        "maxSimulations": 500,
        "models": models
    }))
}

async fn api_power_pool_lab_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (fields, operators, _) = catalog_snapshot(&state).await;
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let dataset_ids: Vec<String> = body["dataset_ids"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let pool = labs::scoped_fields(
        &fields,
        region,
        delay,
        &dataset_ids,
        body["field_filter"]["search"].as_str(),
    );
    let sims = body["simulations"].as_u64().unwrap_or(100).max(1);
    let generated = labs::power_pool_generate(&body, &fields, &operators, 5);
    let mut problems = match &generated {
        Ok(_) => vec![],
        Err(message) => vec![message.clone()],
    };
    if body["only_model"].as_bool().unwrap_or(false) && !has_llm_access(&state).await {
        problems.push("Only-model Power Pool needs a connected AI provider; add a key or connect Ollama in AI settings, or turn only-model off for local generation".to_string());
    }
    Json(json!({
        "datasets": dataset_ids.len(),
        "fields": pool.len(),
        "llmCalls": if has_llm_access(&state).await && body["model"].is_string() { sims.div_ceil(20) } else { 0 },
        "neutralizations": body["neutralizations"].as_array().cloned().unwrap_or_else(|| vec![json!("SUBINDUSTRY")]),
        "problems": problems,
        "prompt": null,
        "sample": generated.as_ref().map(|runs| sample_rows(runs, 5)).unwrap_or_default(),
        "universes": body["universes"].as_array().cloned().unwrap_or_else(|| vec![json!(body["universe"].as_str().unwrap_or("TOP3000"))]),
        "warnings": [],
    }))
}

async fn api_super_lab_plan(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let (_, operators, alphas) = catalog_snapshot(&state).await;
    let limit = body["selectionLimit"].as_i64().unwrap_or(30);
    let (selections, combos) = labs::super_recipes(limit, &operators);
    let activation = body["activation"].as_str().unwrap_or("BOTH");
    let activations = if activation == "BOTH" { 2 } else { 1 };
    let simulations = selections.len() * combos.len() * 2 * activations;
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let submitted = alphas
        .iter()
        .filter(|a| {
            a["status"].as_str() == Some("ACTIVE")
                && a["region"].as_str().is_none_or(|r| r == region)
                && a["delay"].as_i64().is_none_or(|d| d == delay)
        })
        .count();
    Json(json!({
        "combos": combos,
        "decays": [4, 10],
        "truncation": 0.05,
        "selections": selections,
        "simulations": simulations,
        "submittedPool": submitted,
    }))
}

async fn api_settings_sampler_preview(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let (_, _operators, alphas) = catalog_snapshot(&state).await;
    let alpha_id = body["alphaId"].as_str().unwrap_or("");
    let parent = if alpha_id.is_empty() {
        None
    } else {
        parent_alpha(&alphas, alpha_id)
    };
    let expr = body["expression"]
        .as_str()
        .filter(|e| !e.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            parent
                .as_ref()
                .and_then(|a| a["expression"].as_str().map(str::to_string))
        })
        .unwrap_or_default();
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
                "pairs": [{ "maxTrade": "OFF", "maxPosition": "OFF" }, { "maxTrade": "ON", "maxPosition": "OFF" }, { "maxTrade": "OFF", "maxPosition": "ON" }],
                "positionAvailable": true,
                "total": region_markets.len(),
                "universes": universes
            })
        })
        .collect();
    let concurrency = state.engine.concurrency();
    let mut problems = Vec::new();
    if markets.is_empty() {
        problems.push("No markets synced yet; sign in and sync the catalog first.".to_string());
    }
    if expr.trim().is_empty() {
        problems.push(if alpha_id.is_empty() {
            "Expression cannot be empty.".to_string()
        } else {
            format!("Alpha {alpha_id} is not in the synced pool; sync alphas first")
        });
    }
    let settings = parent
        .as_ref()
        .map(alpha_settings)
        .unwrap_or_else(|| labs::base_settings(&body));
    Json(json!({
        "alphaId": if alpha_id.is_empty() { "custom" } else { alpha_id },
        "dataFields": labs::expression_fields(&expr),
        "expression": expr,
        "groupingFields": ["sector", "industry", "subindustry"],
        "maxCores": concurrency,
        "problems": problems,
        "regions": regions,
        "settings": settings,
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

    let as_num = |val: &Value| -> Option<f64> {
        val.as_f64()
            .or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok()))
    };
    if let Some(v) = cons_val {
        consultant_eligible = true;
        let cur = &v["performance"]["current"];
        let lb = &v["leaderboard"];
        value_factor = as_num(&cur["valueFactor"])
            .or_else(|| as_num(&lb["valueFactor"]))
            .or_else(|| as_num(&v["valueFactor"]));
        osmosis = as_num(&cur["combinedOsmosisPerformance"])
            .or_else(|| as_num(&lb["combinedOsmosisPerformance"]))
            .or_else(|| as_num(&v["combinedOsmosisPerformance"]))
            .or_else(|| as_num(&v["osmosis"]));
        combined_alpha = as_num(&cur["combinedAlphaPerformance"])
            .or_else(|| as_num(&lb["combinedAlphaPerformance"]))
            .or_else(|| as_num(&v["combinedAlphaPerformance"]));
        combined_selected = as_num(&cur["combinedSelectedAlphaPerformance"])
            .or_else(|| as_num(&lb["combinedSelectedAlphaPerformance"]))
            .or_else(|| as_num(&v["combinedSelectedAlphaPerformance"]));
        combined_pp = as_num(&cur["combinedPowerPoolAlphaPerformance"])
            .or_else(|| as_num(&lb["combinedPowerPoolAlphaPerformance"]))
            .or_else(|| as_num(&v["combinedPowerPoolAlphaPerformance"]));
        community_points = as_num(&cur["communityActivity"])
            .or_else(|| as_num(&lb["communityActivity"]))
            .or_else(|| as_num(&v["communityActivity"]));
        if let Some(gl) = v["geniusLevel"]
            .as_str()
            .or_else(|| lb["geniusLevel"].as_str())
            .or_else(|| cur["geniusLevel"].as_str())
        {
            genius_level = Some(gl.to_string());
        }
    }
    if value_factor.is_none() && (consultant_eligible || has_consultant_perm) {
        let vf_key = format!("value_factor:{uid}");
        for endpoint in [
            "/users/self/consultant",
            "/users/self/consultant/value-factor",
            "/users/self/activities/value-factor",
            "/users/self/value-factor",
        ] {
            if let Ok(vf) = state.brain.get_json::<Value>(endpoint).await {
                let candidate = as_num(&vf["valueFactor"])
                    .or_else(|| as_num(&vf["value"]))
                    .or_else(|| as_num(&vf["performance"]["current"]["valueFactor"]))
                    .or_else(|| as_num(&vf["leaderboard"]["valueFactor"]))
                    .or_else(|| {
                        as_num(
                            vf["records"]
                                .as_array()
                                .and_then(|a| a.last())
                                .and_then(|r| r.get(1))
                                .unwrap_or(&Value::Null),
                        )
                    });
                if candidate.is_some() {
                    value_factor = candidate;
                    state
                        .sync
                        .cache_set_json(&vf_key, &json!({ "valueFactor": candidate }))
                        .await;
                    break;
                }
            }
        }
        if value_factor.is_none()
            && let Some(cached_vf) = state.sync.cache_get_json(&vf_key).await
        {
            value_factor = as_num(&cached_vf["valueFactor"]);
        }
    }
    if !consultant_eligible && has_consultant_perm {
        consultant_eligible = true;
        note = Some("BRAIN Consultant summary temporarily unavailable (showing cached tie-breaker & activity metrics).".to_string());
    } else if !consultant_eligible {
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

// ---------------------------------------------------------------------------
// Alpha detail sub-routes
// ---------------------------------------------------------------------------

fn alpha_info_value(state_name: &str, a: &Value) -> Value {
    let alpha_id = a["alphaId"].as_str().unwrap_or("");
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
    json!({
        "alphaId": alpha_id,
        "author": if state_name.is_empty() { Value::Null } else { json!(state_name) },
        "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{alpha_id}"),
        "category": a.get("category").cloned().unwrap_or(Value::Null),
        "children": [],
        "classifications": classifications,
        "code": a["expression"],
        "color": a.get("color").cloned().unwrap_or(Value::Null),
        "combo": a.get("combo").cloned().unwrap_or(Value::Null),
        "dateCreated": a["dateCreated"],
        "dateModified": a.get("dateModified").cloned().unwrap_or(Value::Null),
        "description": a.get("description").cloned().unwrap_or(Value::Null),
        "grade": a.get("grade").cloned().unwrap_or(Value::Null),
        "name": a["name"],
        "periods": {
            "is": {
                "sharpe": a["sharpe"],
                "fitness": a["fitness"],
                "turnover": a["turnover"],
                "returns": a["returns"],
                "drawdown": a["drawdown"],
                "margin": a["margin"],
                "checks": a.get("checks").cloned().unwrap_or_else(|| json!([])),
            },
            "train": { "sharpe": a["trainSharpe"] },
            "test": { "sharpe": a["testSharpe"], "fitness": a["testFitness"] }
        },
        "pyramidThemes": null,
        "selection": a.get("selection").cloned().unwrap_or(Value::Null),
        "settingLabels": {},
        "settings": alpha_settings(a),
        "stage": a.get("stage").cloned().unwrap_or_else(|| json!("IS")),
        "status": a["status"],
        "tags": a.get("tags").cloned().unwrap_or_else(|| json!([])),
        "themes": [],
        "type": a["type"]
    })
}

async fn api_alpha_page(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match lookup_alpha(&state, &alpha_id).await {
        Some(a) => {
            let name = state.full_name.read().await.clone();
            (
                StatusCode::OK,
                Json(json!({ "alpha": alpha_info_value(&name, &a), "problems": [] })),
            )
        }
        None => api_error(StatusCode::NOT_FOUND, "Alpha not found"),
    }
}

async fn api_alpha_patch(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if lookup_alpha(&state, &alpha_id).await.is_none() {
        return api_error(StatusCode::NOT_FOUND, "Alpha not found");
    }
    // BRAIN first when signed in: a rejected save must not look saved.
    if *state.signed_in.read().await {
        let mut properties = serde_json::Map::new();
        for key in ["name", "category", "color", "tags", "description"] {
            if let Some(value) = body.get(key) {
                properties.insert(key.to_string(), value.clone());
            }
        }
        if let Err(err) = state
            .brain
            .request_json(
                reqwest::Method::PATCH,
                &format!("/alphas/{alpha_id}"),
                Some(&Value::Object(properties)),
            )
            .await
        {
            return api_error(
                StatusCode::BAD_GATEWAY,
                format!("BRAIN did not save the alpha properties: {err}"),
            );
        }
    }
    let updated = {
        let mut alphas = state.brain_alphas.write().await;
        let Some(alpha) = alphas
            .iter_mut()
            .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()))
        else {
            return api_error(StatusCode::NOT_FOUND, "Alpha not found");
        };
        for key in ["name", "category", "color", "tags", "description"] {
            if let Some(value) = body.get(key) {
                alpha[key] = value.clone();
            }
        }
        alpha.clone()
    };
    let _ = state
        .sync
        .persist_alphas(std::slice::from_ref(&updated))
        .await;
    let name = state.full_name.read().await.clone();
    (StatusCode::OK, Json(alpha_info_value(&name, &updated)))
}

async fn api_alphas_tags_add(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_ids: Vec<String> = body["alpha_ids"]
        .as_array()
        .or_else(|| body["alphaIds"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let new_tags: Vec<String> = body["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut tagged = Vec::new();
    let mut failed = serde_json::Map::new();
    for alpha_id in &alpha_ids {
        let Some(alpha) = lookup_alpha(&state, alpha_id).await else {
            failed.insert(
                alpha_id.clone(),
                json!("Alpha not found in the synced pool"),
            );
            continue;
        };
        let mut tags: Vec<String> = alpha["tags"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for tag in &new_tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        if *state.signed_in.read().await
            && let Err(err) = state
                .brain
                .request_json(
                    reqwest::Method::PATCH,
                    &format!("/alphas/{alpha_id}"),
                    Some(&json!({ "tags": tags })),
                )
                .await
        {
            failed.insert(
                alpha_id.clone(),
                json!(format!("BRAIN rejected the tags: {err}")),
            );
            continue;
        }
        let updated = {
            let mut alphas = state.brain_alphas.write().await;
            match alphas
                .iter_mut()
                .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()))
            {
                Some(entry) => {
                    entry["tags"] = json!(tags);
                    Some(entry.clone())
                }
                None => None,
            }
        };
        if let Some(updated) = updated {
            let _ = state.sync.persist_alphas(&[updated]).await;
            tagged.push(alpha_id.clone());
        } else {
            failed.insert(
                alpha_id.clone(),
                json!("Alpha not found in the synced pool"),
            );
        }
    }
    Json(json!({ "tagged": tagged, "failed": Value::Object(failed) }))
}

async fn api_alpha_check(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    if *state.signed_in.read().await {
        match state
            .brain
            .poll_json(&format!("/alphas/{alpha_id}/check"))
            .await
        {
            Ok(body) if body.is_object() && !body.as_object().is_some_and(|o| o.is_empty()) => {
                return (StatusCode::OK, Json(body));
            }
            Ok(_) => {}
            Err(err) => {
                return api_error(
                    StatusCode::BAD_GATEWAY,
                    format!("BRAIN check failed: {err}"),
                );
            }
        }
    }
    match lookup_alpha(&state, &alpha_id).await {
        Some(a) => (
            StatusCode::OK,
            Json(json!({
                "is": { "checks": a.get("checks").cloned().unwrap_or_else(|| json!([])) },
                "cached": true,
            })),
        ),
        None => api_error(StatusCode::NOT_FOUND, "Alpha not found"),
    }
}

#[derive(Deserialize)]
struct ReadQuery {
    cached_only: Option<bool>,
    refresh: Option<bool>,
}

async fn api_alpha_correlations(
    State(state): State<Arc<AppState>>,
    Path((alpha_id, kind)): Path<(String, String)>,
    Query(query): Query<ReadQuery>,
) -> (StatusCode, Json<Value>) {
    if !matches!(kind.as_str(), "self" | "power-pool" | "prod") {
        return bad_request(format!("Unknown correlation kind: {kind}"));
    }
    let cache_key = format!("correlation:{kind}:{alpha_id}");
    if query.refresh != Some(true)
        && let Some(cached) = state.sync.cache_get_json(&cache_key).await
    {
        let mut out = cached;
        out["cached"] = json!(true);
        return (StatusCode::OK, Json(out));
    }
    if query.cached_only == Some(true) {
        // Stored figure, if any, is a measured answer worth showing.
        if let Some(a) = lookup_alpha(&state, &alpha_id).await {
            let stored = match kind.as_str() {
                "prod" => a["prodCorrelation"].as_f64(),
                "power-pool" => a["powerPoolCorrelation"].as_f64(),
                _ => a["selfCorrelation"].as_f64(),
            };
            if let Some(value) = stored {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "cached": true,
                        "fetchedAt": now_iso_utc(),
                        "records": [[alpha_id, value]],
                        "min": value,
                        "max": value,
                    })),
                );
            }
        }
        return (StatusCode::OK, Json(json!({ "cached": false })));
    }
    if !*state.signed_in.read().await {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "Sign in to BRAIN to measure correlation; nothing is estimated locally",
        );
    }
    match state
        .brain
        .poll_json(&format!("/alphas/{alpha_id}/correlations/{kind}"))
        .await
    {
        Ok(mut body) => {
            body["cached"] = json!(true);
            body["fetchedAt"] = json!(now_iso_utc());
            state.sync.cache_set_json(&cache_key, &body).await;
            (StatusCode::OK, Json(body))
        }
        Err(err) => api_error(
            StatusCode::BAD_GATEWAY,
            format!("BRAIN correlation failed: {err}"),
        ),
    }
}

async fn api_alpha_performance(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
    Query(query): Query<ReadQuery>,
) -> (StatusCode, Json<Value>) {
    let cache_key = format!("performance:{alpha_id}");
    if query.refresh != Some(true)
        && let Some(cached) = state.sync.cache_get_json(&cache_key).await
    {
        let mut out = cached;
        out["cached"] = json!(true);
        return (StatusCode::OK, Json(out));
    }
    if query.cached_only == Some(true) {
        return (StatusCode::OK, Json(json!({ "cached": false })));
    }
    if !*state.signed_in.read().await {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "Sign in to BRAIN to read before/after performance",
        );
    }
    match state
        .brain
        .poll_json(&format!(
            "/users/self/alphas/{alpha_id}/before-and-after-performance"
        ))
        .await
    {
        Ok(mut body) => {
            body["cached"] = json!(true);
            body["fetchedAt"] = json!(now_iso_utc());
            state.sync.cache_set_json(&cache_key, &body).await;
            (StatusCode::OK, Json(body))
        }
        Err(err) => api_error(
            StatusCode::BAD_GATEWAY,
            format!("BRAIN performance read failed: {err}"),
        ),
    }
}

async fn api_alpha_recordset(
    State(state): State<Arc<AppState>>,
    Path((alpha_id, name)): Path<(String, String)>,
) -> (StatusCode, Json<Value>) {
    if !matches!(
        name.as_str(),
        "pnl" | "sharpe" | "turnover" | "yearly-stats"
    ) {
        return bad_request(format!("Unknown recordset: {name}"));
    }
    let cache_key = format!("recordset:{name}:{alpha_id}");
    if let Some(cached) = state.sync.cache_get_json(&cache_key).await {
        return (StatusCode::OK, Json(cached));
    }
    if !*state.signed_in.read().await {
        if lookup_alpha(&state, &alpha_id).await.is_some() {
            return (
                StatusCode::OK,
                Json(json!({
                    "records": [],
                    "problem": "Sign in to BRAIN to fetch this series; no local copy is stored",
                })),
            );
        }
        return api_error(StatusCode::NOT_FOUND, "Alpha not found");
    }
    match state
        .brain
        .poll_json(&format!("/alphas/{alpha_id}/recordsets/{name}"))
        .await
    {
        Ok(body) => {
            if body["records"].as_array().is_some_and(|r| !r.is_empty()) {
                state.sync.cache_set_json(&cache_key, &body).await;
                if name == "pnl" {
                    state
                        .sync
                        .cache_set_json(&format!("pnl:{alpha_id}"), &body)
                        .await;
                }
            }
            (StatusCode::OK, Json(body))
        }
        Err(err) => api_error(
            StatusCode::BAD_GATEWAY,
            format!("BRAIN recordset failed: {err}"),
        ),
    }
}

async fn api_alpha_description(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(alpha) = lookup_alpha(&state, &alpha_id).await else {
        return api_error(StatusCode::NOT_FOUND, "Alpha not found");
    };
    let fields = state.brain_fields.read().await.clone();
    if has_llm_access(&state).await {
        let expression = alpha["expression"].as_str().unwrap_or("");
        let used = labs::expression_fields(expression);
        let field_lines: Vec<String> = used
            .iter()
            .map(|name| {
                let desc = fields
                    .iter()
                    .find(|f| labs::field_id(f) == Some(name.as_str()))
                    .and_then(|f| f["description"].as_str())
                    .unwrap_or("");
                format!("{name}: {desc}")
            })
            .collect();
        let prompt = format!(
            "Write a Power Pool alpha description for BRAIN in its usual template \
             (Idea, Data used, Expression, Settings). Be factual, invent nothing. \
             Expression: {expression}\nFields:\n{}\nSettings: {}",
            field_lines.join("\n"),
            alpha_settings(&alpha)
        );
        let model_hint = merged_preferences(&state).await["descriptionModel"]
            .as_str()
            .map(str::to_string);
        match llm_complete(&state, &prompt, model_hint.as_deref(), None).await {
            Ok(reply) => {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "description": reply.text,
                        "model": reply.model_ref,
                        "tokens": reply.tokens
                    })),
                );
            }
            Err(message) => {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "description": labs::template_description(&alpha, &fields),
                        "model": "template (LLM failed)",
                        "tokens": 0,
                        "problem": message,
                    })),
                );
            }
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "description": labs::template_description(&alpha, &fields),
            "model": "template (no AI provider connected)",
            "tokens": 0,
        })),
    )
}

async fn api_alpha_flip(
    State(state): State<Arc<AppState>>,
    Path(alpha_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(alpha) = lookup_alpha(&state, &alpha_id).await else {
        return api_error(StatusCode::NOT_FOUND, "Alpha not found");
    };
    let expression = alpha["expression"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if expression.is_empty() {
        return bad_request("Alpha has no stored expression to flip");
    }
    // Negate only the last statement; setup steps keep their sign.
    let flipped = match expression.rfind(';') {
        Some(idx) => format!(
            "{}; -({})",
            &expression[..idx],
            expression[idx + 1..].trim()
        ),
        None => format!("-({expression})"),
    };
    let settings = alpha_settings(&alpha);
    let mut run = labs::make_run(&flipped, settings);
    run["source"] = json!("flip");
    let body = json!({
        "region": alpha["region"],
        "delay": alpha["delay"],
        "universe": alpha["universe"],
        "cores": 1,
    });
    add_generated_task(
        &state,
        "flip",
        "Flip Sign",
        format!("Flip {alpha_id}"),
        "Sharpe",
        &body,
        Ok(vec![run]),
        json!({ "parentAlphaId": alpha_id }),
    )
    .await
}

// ---------------------------------------------------------------------------
// Catalog field detail / outline / sync control
// ---------------------------------------------------------------------------

async fn api_catalog_field_detail(
    State(state): State<Arc<AppState>>,
    Path(field_id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
) -> CatalogResult {
    match catalog::field_detail(state.db.pool(), &q.scope(), &field_id)
        .await
        .map_err(catalog_error)?
    {
        Some(field) => Ok(Json(field)),
        None => Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Field {field_id} is not in the synced catalog for that market"),
        )),
    }
}

async fn api_catalog_field_anywhere(
    State(state): State<Arc<AppState>>,
    Path(field_id): Path<String>,
) -> CatalogResult {
    match catalog::field_detail(state.db.pool(), &catalog::Scope::default(), &field_id)
        .await
        .map_err(catalog_error)?
    {
        Some(field) => Ok(Json(field)),
        None => Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Field {field_id} is not in the synced catalog"),
        )),
    }
}

async fn api_catalog_field_availability(
    State(state): State<Arc<AppState>>,
    Path(field_id): Path<String>,
) -> CatalogResult {
    let rows = catalog::field_availability(state.db.pool(), &field_id)
        .await
        .map_err(catalog_error)?;
    Ok(Json(json!(rows)))
}

async fn api_catalog_fields_outline(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<CatalogScopeQuery>,
    Json(body): Json<Value>,
) -> CatalogResult {
    let ids = |key: &str| -> Vec<String> {
        body[key]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let outline = catalog::fields_outline(
        state.db.pool(),
        &q.scope(),
        &ids("field_ids"),
        &ids("dataset_ids"),
    )
    .await
    .map_err(catalog_error)?;
    Ok(Json(outline))
}

async fn api_catalog_sync_region_agnostic(State(state): State<Arc<AppState>>) -> Json<Value> {
    let job_id = start_job(&state, "catalog-sync", "Syncing region-agnostic catalog").await;
    if *state.signed_in.read().await {
        *state.sync_cancelled.write().await = false;
        let st = state.clone();
        let id = job_id.clone();
        tokio::spawn(async move {
            sync_region_agnostic_catalog(&st).await;
            update_job(
                &st,
                &id,
                "done",
                "Region-agnostic catalog synced",
                None,
                Some(1.0),
            )
            .await;
        });
    } else {
        update_job(
            &state,
            &job_id,
            "failed",
            "",
            Some("Sign in to BRAIN to sync"),
            None,
        )
        .await;
    }
    Json(json!({ "taskId": job_id, "runId": 1 }))
}

async fn api_catalog_sync_cancel(
    State(state): State<Arc<AppState>>,
    Path(_run_id): Path<String>,
) -> Json<Value> {
    *state.sync_cancelled.write().await = true;
    {
        let mut progress = state.sync_progress.write().await;
        if let Some(value) = progress.as_mut() {
            value["status"] = json!("CANCELLED");
        }
    }
    stop_jobs_of_kind(&state, "catalog-sync").await;
    Json(json!({ "cancelled": true }))
}

// ---------------------------------------------------------------------------
// Diagnostics / update / quit
// ---------------------------------------------------------------------------

async fn api_diagnostics_export(State(state): State<Arc<AppState>>) -> (StatusCode, Json<Value>) {
    let tasks = state.lab_tasks.read().await;
    let report = json!({
        "app": "AlphaLAB",
        "version": env!("CARGO_PKG_VERSION"),
        "exportedAt": now_iso_utc(),
        "signedIn": *state.signed_in.read().await,
        "counts": {
            "alphas": state.brain_alphas.read().await.len(),
            "datasets": state.brain_datasets.read().await.len(),
            "fields": state.brain_fields.read().await.len(),
            "operators": state.brain_operators.read().await.len(),
            "labTasks": tasks.len(),
            "llmKeysConfigured": state.llm_keys.read().await.len(),
        },
        "taskStates": tasks.iter().fold(serde_json::Map::new(), |mut acc, task| {
            let key = task["status"].as_str().unwrap_or("unknown").to_string();
            let count = acc.get(&key).and_then(|v| v.as_u64()).unwrap_or(0);
            acc.insert(key, json!(count + 1));
            acc
        }),
        "syncProgress": state.sync_progress.read().await.clone(),
        "engine": state.engine.status_json(&state).await,
        "note": "Scrubbed: no credentials, cookies, keys, email or alpha expressions are included.",
    });
    drop(tasks);
    let dir = state.data_dir.join("diagnostics");
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not create diagnostics folder: {err}"),
        );
    }
    let path = dir.join(format!("diagnostics-{}.json", epoch_secs()));
    match tokio::fs::write(
        &path,
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    )
    .await
    {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "path": path.display().to_string() })),
        ),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not write diagnostics: {err}"),
        ),
    }
}

async fn api_diagnostics_open_logs(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<Value>) {
    let dir = state.data_dir.join("logs");
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not create log folder: {err}"),
        );
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    match std::process::Command::new(opener).arg(&dir).spawn() {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({ "path": dir.display().to_string() })),
        ),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "Could not open the log folder ({opener}): {err}. It is at {}",
                dir.display()
            ),
        ),
    }
}

async fn fetch_latest_release(state: &AppState) -> Result<Value, String> {
    let resp = state
        .http
        .get("https://api.github.com/repos/shinmenxd/AlphaLAB/releases/latest")
        .header("User-Agent", "AlphaLAB")
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|err| format!("Update check failed: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Update check failed: GitHub returned HTTP {}",
            resp.status()
        ));
    }
    resp.json::<Value>()
        .await
        .map_err(|_| "GitHub release response could not be read".to_string())
}

async fn api_update_status(
    State(state): State<Arc<AppState>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let current = env!("CARGO_PKG_VERSION");
    let launcher = std::env::var("ALPHALAB_LAUNCHER")
        .ok()
        .filter(|v| !v.is_empty());
    let pending = updater::pending_update(&state.data_dir);
    let mut out = json!({
        "current": current,
        "isRelease": launcher.is_some(),
        "latest": null,
        "available": false,
        // Self-install needs the desktop launcher (it swaps the binary on
        // restart) and a release asset for this platform.
        "canInstall": launcher.is_some() && updater::current_platform_asset().is_some(),
        "pending": pending.as_ref().and_then(|p| p["version"].as_str()),
        "notes": "",
        "url": "",
        "publishedAt": null,
        "problem": null,
        "checkedAt": null,
        "launcher": launcher,
        "launcherFile": "",
        "launcherOutdated": false,
        "releasesUrl": "https://github.com/shinmenxd/AlphaLAB/releases",
    });
    let refresh = query.get("refresh").is_some_and(|v| v == "true");
    let now = epoch_secs();
    if !refresh
        && let Some(mut cached) = state.sync.cache_get_json("update_status").await
        && cached["current"].as_str() == Some(current)
        && cached["problem"].is_null()
        && cached["checkedAtEpoch"]
            .as_i64()
            .is_some_and(|ts| now.saturating_sub(ts) < 900)
    {
        // Pending/canInstall reflect this process, not the cached check.
        cached["pending"] = out["pending"].clone();
        cached["canInstall"] = out["canInstall"].clone();
        cached["isRelease"] = out["isRelease"].clone();
        cached["launcher"] = out["launcher"].clone();
        return Json(cached);
    }
    if cfg!(test) && !refresh {
        return Json(out);
    }
    // Check the public GitHub releases API automatically when stale or requested.
    match fetch_latest_release(&state).await {
        Ok(release) => {
            let latest = release["tag_name"]
                .as_str()
                .unwrap_or("")
                .trim_start_matches('v')
                .to_string();
            let available = !latest.is_empty()
                && updater::version_tuple(&latest) > updater::version_tuple(current);
            out["latest"] = json!(latest);
            out["available"] = json!(available);
            out["notes"] = release["body"].clone();
            out["url"] = release["html_url"].clone();
            out["publishedAt"] = release["published_at"].clone();
            out["checkedAt"] = json!(now_iso_utc());
            out["checkedAtEpoch"] = json!(now);
        }
        Err(problem) => {
            out["problem"] = json!(problem);
            out["checkedAt"] = json!(now_iso_utc());
        }
    }
    state.sync.cache_set_json("update_status", &out).await;
    Json(out)
}

async fn api_update_apply(
    State(state): State<Arc<AppState>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if std::env::var("ALPHALAB_LAUNCHER").is_err() {
        return api_error(
            StatusCode::CONFLICT,
            "This copy was not started by the AlphaLAB desktop launcher, so it cannot install updates itself. Download the new version from https://github.com/shinmenxd/AlphaLAB/releases",
        );
    }
    let stage_only = query.get("stage").is_some_and(|v| v == "true" || v == "1");
    // Never cut a simulation run short for an update restart.
    if !stage_only && state.engine.has_active_work().await {
        return api_error(
            StatusCode::CONFLICT,
            "Simulations are still running; the update will wait until they finish",
        );
    }
    let release = match fetch_latest_release(&state).await {
        Ok(release) => release,
        Err(problem) => return api_error(StatusCode::BAD_GATEWAY, problem),
    };
    let latest = release["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if latest.is_empty()
        || updater::version_tuple(&latest) <= updater::version_tuple(env!("CARGO_PKG_VERSION"))
    {
        return api_error(StatusCode::CONFLICT, "No update is available");
    }
    let pending_version = updater::pending_update(&state.data_dir)
        .and_then(|p| p["version"].as_str().map(str::to_string))
        .filter(|v| v == &latest);
    let version = if let Some(v) = pending_version {
        v
    } else {
        match updater::stage_update(&state.http, &state.data_dir, &release).await {
            Ok(pending) => pending["version"].as_str().unwrap_or(&latest).to_string(),
            Err(problem) => return api_error(StatusCode::BAD_GATEWAY, problem),
        }
    };
    if stage_only {
        return (
            StatusCode::OK,
            Json(json!({
                "version": version,
                "restarting": false,
                "staged": true,
                "restartRequired": false,
            })),
        );
    }
    // Restart into the staged update: a detached helper relaunches
    // this executable after we exit, and the desktop startup path
    // applies it before serving.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        if let Ok(exe) = std::env::current_exe() {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = std::process::Command::new("cmd")
                    .args([
                        "/C",
                        "ping",
                        "-n",
                        "2",
                        "127.0.0.1",
                        ">nul",
                        "&",
                        "start",
                        "",
                        &exe.to_string_lossy(),
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            }
            #[cfg(not(windows))]
            let _ = std::process::Command::new("sh")
                .args(["-c", "sleep 1; exec \"$0\"", &exe.to_string_lossy()])
                .spawn();
        }
        std::process::exit(0);
    });
    (
        StatusCode::OK,
        Json(json!({
            "version": version,
            "restarting": true,
            "staged": true,
            "restartRequired": true,
        })),
    )
}

async fn api_quit() -> (StatusCode, Json<Value>) {
    if std::env::var("ALPHALAB_LAUNCHER").is_ok_and(|v| !v.is_empty()) {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            std::process::exit(0);
        });
        (StatusCode::OK, Json(json!({ "stopping": true })))
    } else {
        api_error(
            StatusCode::CONFLICT,
            "AlphaLAB was not started by the desktop launcher, so it cannot quit itself; close the terminal or window instead",
        )
    }
}

// ---------------------------------------------------------------------------
// Task workflows (power-pool order / correlation jobs)
// ---------------------------------------------------------------------------

async fn pnl_daily_returns(state: &Arc<AppState>, alpha_id: &str) -> Option<Vec<f64>> {
    let cached = state
        .sync
        .cache_get_json(&format!("pnl:{alpha_id}"))
        .await?;
    let records = cached["records"].as_array()?;
    let cumulative: Vec<f64> = records.iter().filter_map(|row| row[1].as_f64()).collect();
    if cumulative.len() < 11 {
        return None;
    }
    Some(cumulative.windows(2).map(|w| w[1] - w[0]).collect())
}

async fn api_power_pool_order(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_ids: Vec<String> = body["alphaIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let alphas = state.brain_alphas.read().await.clone();
    let mut candidates: Vec<Value> = alpha_ids
        .iter()
        .filter_map(|id| {
            alphas
                .iter()
                .find(|a| a["alphaId"].as_str() == Some(id.as_str()))
                .cloned()
        })
        .collect();
    candidates.sort_by(|a, b| {
        b["sharpe"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["sharpe"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut picks: Vec<Value> = Vec::new();
    let mut pick_returns: Vec<(String, f64, Option<Vec<f64>>)> = Vec::new();
    let mut blocked: Vec<Value> = Vec::new();
    let mut unmeasured: Vec<Value> = Vec::new();
    for alpha in &candidates {
        let alpha_id = alpha["alphaId"].as_str().unwrap_or("").to_string();
        let sharpe = alpha["sharpe"].as_f64().unwrap_or(0.0);
        let returns = pnl_daily_returns(&state, &alpha_id).await;
        // Pairwise measured correlation against earlier picks wins; the
        // stored pool figure is the fallback; otherwise unmeasured.
        let mut blocker: Option<(String, f64, f64)> = None;
        if let Some(mine) = &returns {
            for (pick_id, pick_sharpe, pick_ret) in &pick_returns {
                if let Some(theirs) = pick_ret
                    && let Some(corr) = labs::pearson(mine, theirs)
                    && corr >= 0.7
                {
                    blocker = Some((pick_id.clone(), *pick_sharpe, corr));
                    break;
                }
            }
        }
        if let Some((by, by_sharpe, corr)) = blocker {
            blocked.push(json!({
                "alphaId": alpha_id,
                "sharpe": sharpe,
                "by": by,
                "bySharpe": by_sharpe,
                "correlation": corr,
                "passesFirst": sharpe > 1.1 * by_sharpe,
            }));
            continue;
        }
        let stored = alpha["powerPoolCorrelation"].as_f64();
        let measured = returns.is_some() || stored.is_some();
        if !measured {
            unmeasured.push(json!({ "alphaId": alpha_id, "sharpe": sharpe }));
            continue;
        }
        if stored.is_some_and(|c| c >= 0.7) && returns.is_none() {
            blocked.push(json!({
                "alphaId": alpha_id,
                "sharpe": sharpe,
                "by": null,
                "bySharpe": null,
                "correlation": stored,
                "passesFirst": false,
            }));
            continue;
        }
        picks.push(json!({
            "alphaId": alpha_id,
            "region": alpha["region"],
            "sharpe": sharpe,
            "afterCostSharpe": alpha["afterCostSharpe"].as_f64().unwrap_or(sharpe),
            "correlation": stored,
            "blocks": 0,
        }));
        pick_returns.push((alpha_id, sharpe, returns));
    }
    // Fill in how many blocked alphas each pick blocks.
    for pick in picks.iter_mut() {
        let id = pick["alphaId"].as_str().unwrap_or("");
        pick["blocks"] = json!(
            blocked
                .iter()
                .filter(|b| b["by"].as_str() == Some(id))
                .count()
        );
    }
    Json(json!({
        "picks": picks,
        "blocked": blocked,
        "unmeasured": unmeasured,
    }))
}

async fn run_correlation_workflow(
    state: Arc<AppState>,
    job_id: String,
    kind: &'static str,
    alpha_ids: Vec<String>,
) {
    let total = alpha_ids.len().max(1);
    let mut measured = 0usize;
    let mut unmeasured = 0usize;
    for (index, alpha_id) in alpha_ids.iter().enumerate() {
        if job_cancelled(&state, &job_id).await {
            return;
        }
        update_job(
            &state,
            &job_id,
            "running",
            &format!("Measuring {alpha_id} ({}/{total})", index + 1),
            None,
            Some(index as f64 / total as f64),
        )
        .await;
        let mut value: Option<f64> = None;
        if kind == "prod-correlation"
            && *state.signed_in.read().await
            && let Ok(body) = state
                .brain
                .poll_json(&format!("/alphas/{alpha_id}/correlations/prod"))
                .await
        {
            value = body["max"].as_f64().or_else(|| {
                body["records"].as_array().and_then(|records| {
                    records
                        .iter()
                        .filter_map(|row| row[1].as_f64())
                        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))
                })
            });
            state
                .sync
                .cache_set_json(&format!("correlation:prod:{alpha_id}"), &body)
                .await;
        }
        if value.is_none() {
            // Measured from stored PnL against submitted alphas.
            if let Some(mine) = pnl_daily_returns(&state, alpha_id).await {
                let submitted: Vec<String> = state
                    .brain_alphas
                    .read()
                    .await
                    .iter()
                    .filter(|a| {
                        a["status"].as_str() == Some("ACTIVE")
                            && a["alphaId"].as_str() != Some(alpha_id.as_str())
                    })
                    .filter_map(|a| a["alphaId"].as_str().map(str::to_string))
                    .collect();
                for other in submitted.iter().take(40) {
                    if let Some(theirs) = pnl_daily_returns(&state, other).await
                        && let Some(corr) = labs::pearson(&mine, &theirs)
                    {
                        value = Some(value.map_or(corr, |v: f64| v.max(corr)));
                    }
                }
            }
        }
        match value {
            Some(corr) => {
                measured += 1;
                let key = if kind == "prod-correlation" {
                    "prodCorrelation"
                } else {
                    "powerPoolCorrelation"
                };
                let updated = {
                    let mut alphas = state.brain_alphas.write().await;
                    match alphas
                        .iter_mut()
                        .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()))
                    {
                        Some(entry) => {
                            entry[key] = json!(corr);
                            Some(entry.clone())
                        }
                        None => None,
                    }
                };
                if let Some(updated) = updated {
                    let _ = state.sync.persist_alphas(&[updated]).await;
                }
            }
            None => unmeasured += 1,
        }
    }
    update_job(
        &state,
        &job_id,
        "done",
        &format!("Measured {measured} of {total}; {unmeasured} had no stored PnL or BRAIN answer"),
        None,
        Some(1.0),
    )
    .await;
}

async fn api_correlation_workflow(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(kind): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (job_kind, label): (&'static str, &str) = match kind.as_str() {
        "power-pool-workflow" => ("power-pool-workflow", "Power Pool correlation workflow"),
        "prod-correlation" => ("prod-correlation", "Production correlation check"),
        _ => return bad_request(format!("Unknown workflow: {kind}")),
    };
    let alpha_ids: Vec<String> = body["alphaIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let job_id = start_job(&state, job_kind, label).await;
    let st = state.clone();
    let id = job_id.clone();
    tokio::spawn(async move {
        run_correlation_workflow(st, id, job_kind, alpha_ids).await;
    });
    (StatusCode::OK, Json(json!({ "taskId": job_id })))
}

async fn api_correlation_workflow_stop(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(kind): axum::extract::Path<String>,
) -> StatusCode {
    stop_jobs_of_kind(&state, &kind).await;
    StatusCode::NO_CONTENT
}

async fn api_power_pool_workflow(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    api_correlation_workflow(
        State(state),
        axum::extract::Path("power-pool-workflow".to_string()),
        Json(body),
    )
    .await
}

async fn api_prod_correlation_workflow(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    api_correlation_workflow(
        State(state),
        axum::extract::Path("prod-correlation".to_string()),
        Json(body),
    )
    .await
}

async fn api_power_pool_workflow_stop(State(state): State<Arc<AppState>>) -> StatusCode {
    api_correlation_workflow_stop(
        State(state),
        axum::extract::Path("power-pool-workflow".to_string()),
    )
    .await
}

async fn api_prod_correlation_workflow_stop(State(state): State<Arc<AppState>>) -> StatusCode {
    api_correlation_workflow_stop(
        State(state),
        axum::extract::Path("prod-correlation".to_string()),
    )
    .await
}

// ---------------------------------------------------------------------------
// Vault jobs / portfolio markdown / today run / LLM check-all
// ---------------------------------------------------------------------------

async fn api_vault_download_pnl(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_ids: Vec<String> = body["alphaIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let job_id = start_job(&state, "download-pnl", "Downloading PnL series").await;
    let st = state.clone();
    let id = job_id.clone();
    tokio::spawn(async move {
        if !*st.signed_in.read().await {
            update_job(
                &st,
                &id,
                "failed",
                "",
                Some("Sign in to BRAIN to download PnL"),
                None,
            )
            .await;
            return;
        }
        let total = alpha_ids.len().max(1);
        let mut done = 0usize;
        for (index, alpha_id) in alpha_ids.iter().enumerate() {
            if job_cancelled(&st, &id).await {
                return;
            }
            if let Ok(body) = st
                .brain
                .poll_json(&format!("/alphas/{alpha_id}/recordsets/pnl"))
                .await
                && body["records"].as_array().is_some_and(|r| !r.is_empty())
            {
                st.sync
                    .cache_set_json(&format!("pnl:{alpha_id}"), &body)
                    .await;
                done += 1;
            }
            update_job(
                &st,
                &id,
                "running",
                &format!("Downloaded {done} of {total} PnL series"),
                None,
                Some((index + 1) as f64 / total as f64),
            )
            .await;
        }
        update_job(
            &st,
            &id,
            "done",
            &format!("Downloaded {done} of {total} PnL series"),
            None,
            Some(1.0),
        )
        .await;
    });
    Json(json!({ "taskId": job_id }))
}

async fn api_vault_import_tagged(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let tags: Vec<String> = body["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let job_id = start_job(&state, "tagged", "Importing tagged alphas").await;
    let st = state.clone();
    let id = job_id.clone();
    tokio::spawn(async move {
        if *st.signed_in.read().await {
            fetch_brain_account_data(&st).await;
        }
        // Auto-tag everything synced (fields/dataset/tier/market), then
        // report how many carry the requested tags.
        let fields = st.brain_fields.read().await.clone();
        let updated: Vec<Value> = {
            let mut alphas = st.brain_alphas.write().await;
            for alpha in alphas.iter_mut() {
                alpha["tags"] = json!(labs::auto_tags(alpha, &fields));
            }
            alphas.clone()
        };
        let _ = st.sync.persist_alphas(&updated).await;
        let matched = updated
            .iter()
            .filter(|a| {
                tags.is_empty()
                    || a["tags"].as_array().is_some_and(|arr| {
                        arr.iter()
                            .any(|t| t.as_str().is_some_and(|t| tags.iter().any(|w| w == t)))
                    })
            })
            .count();
        update_job(
            &st,
            &id,
            "done",
            &format!(
                "Auto-tagged {} alphas; {matched} carry the requested tags",
                updated.len()
            ),
            None,
            Some(1.0),
        )
        .await;
    });
    Json(json!({ "taskId": job_id }))
}

async fn api_vault_yields(State(state): State<Arc<AppState>>) -> Json<Value> {
    let (fields, _, alphas) = catalog_snapshot(&state).await;
    Json(labs::vault_yields(&alphas, &fields))
}

async fn api_portfolio_markdown(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let alpha_ids: Vec<String> = body["alpha_ids"]
        .as_array()
        .or_else(|| body["alphaIds"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let alphas = state.brain_alphas.read().await;
    let mut lines = vec![
        "| Alpha | Sharpe | Fitness | Turnover | Expression |".to_string(),
        "|---|---|---|---|---|".to_string(),
    ];
    let mut unsynced = 0usize;
    for alpha_id in &alpha_ids {
        match alphas
            .iter()
            .find(|a| a["alphaId"].as_str() == Some(alpha_id.as_str()))
        {
            Some(a) => lines.push(format!(
                "| {alpha_id} | {} | {} | {} | `{}` |",
                a["sharpe"]
                    .as_f64()
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                a["fitness"]
                    .as_f64()
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                a["turnover"]
                    .as_f64()
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                a["expression"].as_str().unwrap_or(""),
            )),
            None => unsynced += 1,
        }
    }
    Json(json!({ "text": lines.join("\n"), "unsynced": unsynced }))
}

async fn api_today_run(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let simulations = body["simulations"].as_u64().unwrap_or(0).clamp(1, 5000) as usize;
    let (fields, operators, alphas) = catalog_snapshot(&state).await;
    if fields.is_empty() && alphas.is_empty() {
        return bad_request(
            "Sync the catalog and alphas first; there is nothing to build today's run from",
        );
    }
    let mut tasks: Vec<Value> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut remaining = simulations;
    // Half evolution from the best stored alphas, half search.
    if !alphas.is_empty() {
        let share = (simulations / 2).clamp(1, 500);
        let body_evo = json!({
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "alpha_ids": [], "neutralizations": ["SUBINDUSTRY", "INDUSTRY"],
            "population": 20, "mutation_rate": 0.2, "cores": 4,
        });
        match labs::evolution_generate(&body_evo, &fields, &operators, &alphas, share) {
            Ok(runs) => {
                remaining = remaining.saturating_sub(runs.len());
                let (status, added) = add_generated_task(
                    &state,
                    "evolution",
                    "Evolution Lab",
                    "Today: Evolution".to_string(),
                    "Fitness",
                    &body_evo,
                    Ok(runs),
                    json!({ "source": "today-run" }),
                )
                .await;
                if status == StatusCode::OK {
                    if let Some(id) = added.0["id"].as_u64() {
                        let _ = api_lab_task_run(State(state.clone()), Path(id)).await;
                    }
                    tasks.push(added.0);
                }
            }
            Err(message) => notes.push(format!("Evolution half skipped: {message}")),
        }
    }
    if remaining > 0 && !fields.is_empty() {
        let share = remaining.min(500);
        let body_search = json!({
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "dataset_ids": [], "neutralizations": ["SUBINDUSTRY", "INDUSTRY"],
            "decays": [0, 4, 6], "cores": 4,
        });
        match labs::search_generate(&body_search, &fields, &operators, share) {
            Ok(runs) => {
                let (status, added) = add_generated_task(
                    &state,
                    "search",
                    "Search Lab",
                    "Today: Search".to_string(),
                    "Sharpe",
                    &body_search,
                    Ok(runs),
                    json!({ "source": "today-run" }),
                )
                .await;
                if status == StatusCode::OK {
                    if let Some(id) = added.0["id"].as_u64() {
                        let _ = api_lab_task_run(State(state.clone()), Path(id)).await;
                    }
                    tasks.push(added.0);
                }
            }
            Err(message) => notes.push(format!("Search half skipped: {message}")),
        }
    }
    if tasks.is_empty() {
        return bad_request(format!(
            "Today's run could not be built: {}",
            notes.join("; ")
        ));
    }
    (
        StatusCode::OK,
        Json(json!({
            "tasks": tasks,
            "simulations": simulations,
            "notes": notes,
        })),
    )
}

async fn api_llm_keys_check_all(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ids: Vec<usize> = state.llm_keys.read().await.iter().map(|k| k.id).collect();
    let mut results = Vec::new();
    for id in ids {
        let (_, Json(value)) = ((), api_llm_keys_check(State(state.clone()), Path(id)).await);
        results.push(value);
    }
    Json(json!(results))
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/today", get(api_today))
        .route("/api/today/bar", get(api_today_bar))
        .route("/api/today/run", post(api_today_run))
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
            get(api_preferences)
                .put(api_preferences_put)
                .patch(api_preferences_patch),
        )
        .route(
            "/api/preferences/{name}",
            get(api_kept_get).put(api_kept_put).patch(api_kept_put),
        )
        .route("/api/update", get(api_update_status).post(api_update_apply))
        .route("/api/quit", post(api_quit))
        .route("/api/diagnostics/export", post(api_diagnostics_export))
        .route(
            "/api/diagnostics/open-logs",
            post(api_diagnostics_open_logs),
        )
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
        .route(
            "/api/lab-tasks/power-pool-order",
            post(api_power_pool_order),
        )
        .route(
            "/api/lab-tasks/power-pool-workflow",
            post(api_power_pool_workflow),
        )
        .route(
            "/api/lab-tasks/power-pool-workflow/stop",
            post(api_power_pool_workflow_stop),
        )
        .route(
            "/api/lab-tasks/prod-correlation",
            post(api_prod_correlation_workflow),
        )
        .route(
            "/api/lab-tasks/prod-correlation/stop",
            post(api_prod_correlation_workflow_stop),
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
        .route("/api/vault/download-pnl", post(api_vault_download_pnl))
        .route("/api/vault/yields", get(api_vault_yields))
        .route("/api/vault/import-tagged", post(api_vault_import_tagged))
        .route("/api/alphas/summary", get(api_alphas_summary))
        .route(
            "/api/alphas/tags",
            get(api_alphas_tags).post(api_alphas_tags_add),
        )
        .route(
            "/api/alphas/{alpha_id}",
            get(api_alpha_info).patch(api_alpha_patch),
        )
        .route("/api/alphas/{alpha_id}/page", get(api_alpha_page))
        .route("/api/alphas/{alpha_id}/check", get(api_alpha_check))
        .route(
            "/api/alphas/{alpha_id}/correlations/{kind}",
            get(api_alpha_correlations),
        )
        .route(
            "/api/alphas/{alpha_id}/performance",
            get(api_alpha_performance),
        )
        .route(
            "/api/alphas/{alpha_id}/recordsets/{name}",
            get(api_alpha_recordset),
        )
        .route(
            "/api/alphas/{alpha_id}/description",
            post(api_alpha_description),
        )
        .route("/api/alphas/{alpha_id}/flip", post(api_alpha_flip))
        .route("/api/portfolio/members", get(api_portfolio_members))
        .route("/api/portfolio/compute", post(api_portfolio_compute))
        .route("/api/portfolio/markdown", post(api_portfolio_markdown))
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
        .route("/api/catalog/status", get(api_catalog_status))
        .route("/api/catalog/sync-all", post(api_catalog_sync_all))
        .route("/api/catalog/sync-progress", get(api_catalog_sync_progress))
        .route("/api/catalog/counts", get(api_catalog_counts))
        .route("/api/catalog/stats", get(api_catalog_stats))
        .route("/api/catalog/facets", post(api_catalog_facets))
        .route("/api/catalog/fields", post(api_catalog_fields))
        .route("/api/catalog/datasets", get(api_catalog_datasets))
        .route(
            "/api/catalog/datasets/{dataset_id}",
            get(api_catalog_dataset_detail),
        )
        .route("/api/catalog/tree", get(api_catalog_tree))
        .route("/api/catalog/pyramids", get(api_catalog_pyramids))
        .route("/api/catalog/field-search", get(api_catalog_field_search))
        .route(
            "/api/catalog/fields/outline",
            post(api_catalog_fields_outline),
        )
        .route(
            "/api/catalog/fields/{field_id}",
            get(api_catalog_field_detail),
        )
        .route(
            "/api/catalog/fields/{field_id}/anywhere",
            get(api_catalog_field_anywhere),
        )
        .route(
            "/api/catalog/fields/{field_id}/availability",
            get(api_catalog_field_availability),
        )
        .route(
            "/api/catalog/sync-region-agnostic",
            post(api_catalog_sync_region_agnostic),
        )
        .route(
            "/api/catalog/sync/runs/{run_id}/cancel",
            post(api_catalog_sync_cancel),
        )
        .route("/api/llm/keys", get(api_llm_keys).post(api_llm_keys_add))
        .route("/api/llm/keys/check", post(api_llm_keys_check_all))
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
        .route(
            "/api/chat/threads/{thread_id}",
            get(api_chat_thread_get).delete(api_chat_thread_delete),
        )
        .route("/api/search-lab/options", get(api_search_lab_options))
        .route("/api/search-lab/preview", post(api_search_lab_preview))
        .route("/api/search-lab/tasks", post(api_search_lab_tasks))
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
        .route("/api/evolution-lab/options", get(api_evolution_lab_options))
        .route(
            "/api/evolution-lab/preview",
            post(api_evolution_lab_preview),
        )
        .route("/api/evolution-lab/tasks", post(api_evolution_lab_tasks))
        .route(
            "/api/evolution-lab/seeds/auto",
            post(api_evolution_seeds_auto),
        )
        .route(
            "/api/evolution-lab/seeds/auto/{job_id}",
            get(api_evolution_seeds_job),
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
        .route("/api/remix-lab/preview", post(api_remix_lab_preview))
        .route("/api/remix-lab/tasks", post(api_remix_lab_tasks))
        .route(
            "/api/super-lab/plan",
            get(api_super_lab_plan).post(api_super_lab_plan),
        )
        .route(
            "/api/super-lab/tasks",
            get(api_super_lab_tasks_list).post(api_super_lab_tasks),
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
            "/api/tools/correlation-breaker/preview",
            post(api_correlation_breaker_preview),
        )
        .route(
            "/api/tools/correlation-breaker/tasks",
            post(api_correlation_breaker_tasks),
        )
        .route(
            "/api/tools/fields-sampler/preview",
            post(api_fields_sampler_preview),
        )
        .route(
            "/api/tools/fields-sampler/tasks",
            post(api_fields_sampler_tasks),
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
        let sync = sync::SyncEngine::new(db.clone());
        let data_dir = std::env::temp_dir().join(format!(
            "alphalabs_test_data_{}_{}",
            std::process::id(),
            seq
        ));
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
            lab_tasks: RwLock::new(vec![]),
            next_task_id: AtomicU64::new(1),
            templates: RwLock::new(vec![]),
            next_template_id: AtomicU64::new(1),
            preferences: RwLock::new(json!({})),
            kept_preferences: RwLock::new(json!({})),
            jobs: RwLock::new(vec![]),
            next_job_id: AtomicU64::new(1),
            sync_cancelled: RwLock::new(false),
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
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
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
        assert_eq!(
            counts,
            json!({
                "datasets": 0, "fields": 0, "categories": 0,
                "subcategories": 0, "operators": 0, "synced": false
            })
        );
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
            json!({ "id": 1, "lab": "template", "status": "queued", "target": 2,
                    "runs": [{ "expression": "rank(close)", "settings": {} },
                             { "expression": "rank(open)", "settings": {} }],
                    "results": [] }),
            json!({ "id": 2, "lab": "search", "status": "waiting", "target": 1,
                    "runs": [{ "expression": "rank(volume)", "settings": {} }],
                    "results": [] }),
            json!({ "id": 3, "lab": "search", "status": "complete" }),
        ];
        let app = build_router(state);
        let (status, engine) = get_json(app.clone(), "/api/simulations/engine").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(engine["slots"], 8);
        assert_eq!(engine["slotsUsed"], 0);
        assert_eq!(engine["slotsFree"], 8);
        assert_eq!(engine["queuedTotal"], 3);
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

        let (status, task) =
            post_json(app.clone(), &format!("/api/lab-tasks/{id}/run"), "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(task["status"], "QUEUED");
        assert!(
            task["message"].as_str().unwrap_or("").contains("sign in"),
            "{}",
            task["message"]
        );

        // run-all also dispatches through the engine (still waiting).
        let (_, all) = post_json(app.clone(), "/api/lab-tasks/run-all", "{}").await;
        assert_eq!(all["slots"], 8);
        assert_eq!(all["tasks"][0]["status"], "QUEUED");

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
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(dropped["dropped"], 1);
        assert_eq!(state.lab_tasks.read().await[0]["status"], "cancelled");
    }

    #[tokio::test]
    async fn task_top_returns_full_ranked_alpha_contract_with_stored_metrics() {
        // Regression: /top used to omit refusedBy/submittable/quick/etc.
        // (crashing the task-results screen) and read metrics from a
        // nested "metrics" object the engine never writes, so stored
        // flat metrics came back null unless the alpha had also synced.
        let state = test_state().await;
        *state.lab_tasks.write().await = vec![json!({
            "id": 7,
            "lab": "template",
            "name": "Done",
            "status": "complete",
            "results": [
                {
                    "alphaId": "weak1",
                    "expression": "rank(close)",
                    "settings": { "region": "USA", "delay": 1, "universe": "TOP3000" },
                    "sharpe": 0.42, "fitness": 0.31, "turnover": 0.44,
                    "returns": 0.03, "drawdown": 0.09, "margin": 0.0004,
                    "objective": 0.265,
                    "checks": [
                        { "name": "LOW_SHARPE", "result": "FAIL" },
                        { "name": "LOW_FITNESS", "result": "FAIL" }
                    ],
                    "error": null
                },
                {
                    "alphaId": "strong1",
                    "expression": "rank(ts_delta(close, 5))",
                    "settings": { "region": "USA", "delay": 1, "universe": "TOP3000" },
                    "sharpe": 1.87, "fitness": 1.24, "turnover": 0.21,
                    "returns": 0.14, "drawdown": 0.05, "margin": 0.0012,
                    "longCount": 812, "shortCount": 790,
                    "objective": 2.0,
                    "checks": [{ "name": "LOW_SHARPE", "result": "PASS" }],
                    "error": null
                },
                {
                    "alphaId": "synced1",
                    "expression": "rank(volume)",
                    "settings": null,
                    "objective": 1.1,
                    "error": null
                }
            ]
        })];
        // Only synced1 also exists in the synced pool; the other two must
        // still report their own stored metrics and checks.
        *state.brain_alphas.write().await = vec![json!({
            "alphaId": "synced1",
            "expression": "rank(volume)",
            "status": "UNSUBMITTED",
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "neutralization": "INDUSTRY",
            "sharpe": 1.5, "fitness": 1.0, "turnover": 0.3,
            "returns": 0.1, "drawdown": 0.04, "margin": 0.0009,
            "submittable": true, "pending": false, "failedChecks": []
        })];
        let app = build_router(state);
        let (status, top) = get_json(app.clone(), "/api/lab-tasks/7/top?limit=5000").await;
        assert_eq!(status, StatusCode::OK);
        let rows = top.as_array().expect("top rows");
        assert_eq!(rows.len(), 3);
        // Every field the frontend's RankedAlpha type requires.
        for row in rows {
            for field in [
                "alphaId",
                "drawdown",
                "errored",
                "expression",
                "failedChecks",
                "fitness",
                "margin",
                "number",
                "pending",
                "quick",
                "refusedBy",
                "returns",
                "settings",
                "sharpe",
                "submittable",
                "submitted",
                "trialId",
                "turnover",
                "value",
            ] {
                assert!(row.get(field).is_some(), "missing {field} in {row}");
            }
            assert!(row["refusedBy"].is_array(), "{row}");
            assert!(row["failedChecks"].is_array(), "{row}");
            for field in ["errored", "pending", "quick", "submittable", "submitted"] {
                assert!(row[field].is_boolean(), "{field} in {row}");
            }
            assert!(row["value"].is_number(), "{row}");
            assert!(
                row["number"].is_number() && row["trialId"].is_number(),
                "{row}"
            );
        }
        // Best objective first; numbers keep their place in the task.
        assert_eq!(rows[0]["alphaId"], "strong1");
        assert_eq!(rows[0]["number"], 2);
        assert_eq!(rows[0]["sharpe"], 1.87);
        assert_eq!(rows[0]["fitness"], 1.24);
        assert_eq!(rows[0]["turnover"], 0.21);
        assert_eq!(rows[0]["value"], 2.0);
        assert_eq!(rows[0]["submittable"], true);
        assert_eq!(rows[0]["refusedBy"], json!([]));
        assert_eq!(rows[0]["longCount"], 812);
        assert_eq!(rows[1]["alphaId"], "synced1");
        assert_eq!(rows[1]["sharpe"], 1.5);
        assert_eq!(rows[1]["submittable"], true);
        assert_eq!(rows[1]["settings"]["region"], "USA");
        assert_eq!(rows[2]["alphaId"], "weak1");
        assert_eq!(rows[2]["sharpe"], 0.42);
        assert_eq!(rows[2]["submittable"], false);
        assert_eq!(rows[2]["refusedBy"], json!(["LOW_SHARPE", "LOW_FITNESS"]));
        assert_eq!(
            rows[2]["failedChecks"],
            json!(["LOW_SHARPE", "LOW_FITNESS"])
        );

        // The submittable list shares the contract (plus taskId/taskName).
        let (status, subs) = get_json(app, "/api/lab-tasks/submittable").await;
        assert_eq!(status, StatusCode::OK);
        let subs = subs.as_array().expect("submittable rows");
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0]["alphaId"], "synced1");
        assert!(subs[0]["value"].is_number(), "{}", subs[0]);
        assert_eq!(subs[0]["refusedBy"], json!([]));
        assert_eq!(subs[0]["failedChecks"], json!([]));
        assert!(subs[0].get("taskId").is_some() && subs[0].get("taskName").is_some());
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
                .contains("no expression")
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
        assert!(
            val["taskId"]
                .as_str()
                .is_some_and(|id| id.starts_with("alphas-sync"))
        );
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
        let state = test_state().await;
        seed_catalog(&state).await;
        let app = build_router(state);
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

        let on_disk = std::fs::read_to_string(state.data_dir.join("llm_keys.json")).unwrap();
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

        let on_disk = std::fs::read_to_string(state.data_dir.join("llm_keys.json")).unwrap();
        assert!(!on_disk.contains(dummy));
        assert!(on_disk.contains("enc:v1:"));
    }

    #[tokio::test]
    async fn llm_provider_registry_lists_presets_with_editable_endpoints() {
        let app = build_router(test_state().await);
        let (status, body) = get_json(app.clone(), "/api/llm/providers").await;
        assert_eq!(status, StatusCode::OK);
        let providers = body["providers"].as_array().expect("providers");
        let ids: Vec<&str> = providers.iter().filter_map(|p| p["id"].as_str()).collect();
        for id in [
            "gemini",
            "groq",
            "openrouter",
            "ollama",
            "openai",
            "together",
            "deepseek",
            "custom",
        ] {
            assert!(ids.contains(&id), "{id} missing from {ids:?}");
        }
        let ollama = providers.iter().find(|p| p["id"] == "ollama").unwrap();
        assert_eq!(ollama["requiresKey"], false);
        assert_eq!(ollama["baseUrl"], "http://127.0.0.1:11434/v1");
        assert!(ollama["models"].as_array().is_some_and(|m| !m.is_empty()));
        let openai = providers.iter().find(|p| p["id"] == "openai").unwrap();
        assert_eq!(openai["paid"], true);
        assert_eq!(openai["baseUrl"], "https://api.openai.com/v1");
        // Free/local first, billed last.
        assert_eq!(providers[0]["paid"], false);
        assert_eq!(providers[providers.len() - 2]["paid"], true);

        let (status, offered) = get_json(app, "/api/llm/providers/deepseek/models").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(offered["source"], "preset");
        assert!(
            offered["models"]
                .as_array()
                .is_some_and(|m| m.iter().any(|x| x == "deepseek-chat"))
        );
    }

    #[tokio::test]
    async fn ollama_connects_without_a_key_and_paid_providers_require_one() {
        let state = test_state().await;
        let app = build_router(state.clone());
        // A paid provider with no key is refused, nothing saved.
        let (_, refused) = post_json(
            app.clone(),
            "/api/llm/keys",
            r#"{"key":"","provider":"openai","daily_limit":100}"#,
        )
        .await;
        assert_eq!(refused["ok"], false);
        assert_eq!(state.llm_keys.read().await.len(), 0);

        // Ollama needs no key; naming a model sets it up with guardrails.
        let (status, added) = post_json(
            app.clone(),
            "/api/llm/keys",
            r#"{"key":"","provider":"ollama","model":"llama3.1"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{added}");
        assert_eq!(added["provider"], "ollama");
        assert_eq!(added["hint"], "no key");
        assert!(has_llm_access(&state).await);

        let (_, models) = get_json(app.clone(), "/api/llm/models").await;
        let rows = models["models"].as_array().expect("models");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["ref"], "ollama/llama3.1");
        assert_eq!(rows[0]["rpm"], 600);
        assert_eq!(rows[0]["retired"], Value::Null);

        // Budget surface shows the full allowance before any request.
        let (_, keys) = get_json(app, "/api/llm/keys").await;
        let budget = keys["budget"].as_array().expect("budget");
        assert_eq!(budget.len(), 1);
        assert_eq!(budget[0]["ref"], "ollama/llama3.1");
        assert_eq!(budget[0]["remainingToday"], budget[0]["allowedToday"]);
        assert!(keys["resetInSeconds"].as_i64().is_some_and(|s| s > 0));
    }

    #[tokio::test]
    async fn llm_models_persist_and_budget_counts_requests() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let (_, added) = post_json(
            app.clone(),
            "/api/llm/keys",
            r#"{"key":"dummy-groq-key-1234","provider":"groq"}"#,
        )
        .await;
        let key_id = added["id"].as_u64().expect("key id") as usize;
        let (status, saved) = request_json(
            app.clone(),
            "PUT",
            "/api/llm/models",
            Some(
                r#"{"provider":"groq","model":"llama-3.3-70b-versatile","requests_per_minute":2,"requests_per_day":3,"reset_timezone":"Asia/Kolkata","max_prompt_tokens":null}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["ref"], "groq/llama-3.3-70b-versatile");
        assert_eq!(saved["rpm"], 2);
        assert_eq!(saved["rpd"], 3);
        assert_eq!(saved["resetTimezone"], "Asia/Kolkata");

        // Persisted in SQLite, not just memory.
        let persisted = llm::load_models(state.db.pool()).await;
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].rpd, 3);

        // Two dispatched requests count against day and minute alike.
        let model = persisted[0].clone();
        let now = epoch_secs();
        llm::record_request(state.db.pool(), key_id, &model, now).await;
        llm::record_request(state.db.pool(), key_id, &model, now).await;
        llm::record_tokens(state.db.pool(), key_id, &model, now, 99).await;

        let (_, keys) = get_json(app.clone(), "/api/llm/keys").await;
        let budget = &keys["budget"][0];
        assert_eq!(budget["allowedToday"], 3);
        assert_eq!(budget["remainingToday"], 1);
        assert_eq!(budget["remainingMinute"], 0);
        assert_eq!(
            keys["keys"][0]["remainingToday"]["llama-3.3-70b-versatile"],
            1
        );
        assert_eq!(keys["keys"][0]["usage"][0]["requests"], 2);
        assert_eq!(keys["keys"][0]["usage"][0]["tokens"], 99);

        // Minute budget exhausted: llm_complete refuses before any HTTP.
        let err = llm_complete(
            &state,
            "rank(close)",
            Some("groq/llama-3.3-70b-versatile"),
            None,
        )
        .await
        .err()
        .expect("budget must stop the call");
        assert!(err.contains("minute budget exhausted"), "{err}");

        // Removing one model keeps today's counts.
        let (status, _) = request_json(
            app.clone(),
            "DELETE",
            "/api/llm/models?provider=groq&model=llama-3.3-70b-versatile",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(llm::load_models(state.db.pool()).await.is_empty());
        let usage = llm::usage(state.db.pool(), key_id, &model, now).await;
        assert_eq!(usage.used_today, 2, "counts survive model removal");
    }

    #[tokio::test]
    async fn llm_model_setup_validates_provider_limits_and_timezone() {
        let app = build_router(test_state().await);
        for (body, needle) in [
            (
                r#"{"provider":"nope","model":"m","requests_per_minute":1,"requests_per_day":1,"reset_timezone":"UTC"}"#,
                "not a provider",
            ),
            (
                r#"{"provider":"groq","model":"m","requests_per_minute":0,"requests_per_day":1,"reset_timezone":"UTC"}"#,
                "at least 1",
            ),
            (
                r#"{"provider":"groq","model":"m","requests_per_minute":1,"requests_per_day":1,"reset_timezone":"Mars/Olympus"}"#,
                "not a time zone",
            ),
        ] {
            let (status, resp) =
                request_json(app.clone(), "PUT", "/api/llm/models", Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
            assert!(
                resp["error"].as_str().unwrap_or("").contains(needle),
                "{resp}"
            );
        }
    }

    #[tokio::test]
    async fn llm_key_base_url_override_is_stored_and_key_stays_encrypted() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let dummy = "dummy-openrouter-key-9876";
        let (status, added) = post_json(
            app.clone(),
            "/api/llm/keys",
            &format!(
                r#"{{"key":"{dummy}","provider":"openrouter","base_url":"https://proxy.example.test/v1/"}}"#
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{added}");
        assert_eq!(added["baseUrl"], "https://proxy.example.test/v1");
        assert!(!added.to_string().contains(dummy));
        let on_disk = std::fs::read_to_string(state.data_dir.join("llm_keys.json")).unwrap();
        assert!(!on_disk.contains(dummy));
        assert!(on_disk.contains("enc:v1:"));
        assert!(on_disk.contains("proxy.example.test"));
    }

    #[tokio::test]
    async fn brain_window_endpoint_returns_status_not_cookies() {
        let app = build_router(test_state().await);
        let (status, body) = post_json(app, "/api/auth/brain-window", "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.get("cookies").is_none(),
            "raw cookies must not be served"
        );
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
    // --- Batch 3 fixtures -------------------------------------------------

    async fn seed_catalog(state: &Arc<AppState>) {
        let field = |id: &str, dataset: &str, category: &str, ty: &str, coverage: f64| {
            json!({
                "field_id": id,
                "description": format!("{id} description"),
                "dataset_id": dataset,
                "category_id": category,
                "category_name": category,
                "subcategory_name": "General",
                "field_type": ty,
                "coverage": coverage,
                "alpha_count": 10,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
            })
        };
        *state.brain_fields.write().await = vec![
            field("close", "pv1", "Price Volume", "MATRIX", 1.0),
            field("open", "pv1", "Price Volume", "MATRIX", 1.0),
            field("volume", "pv1", "Price Volume", "MATRIX", 0.99),
            field("vwap", "pv1", "Price Volume", "MATRIX", 0.98),
            field("returns", "pv1", "Price Volume", "MATRIX", 0.97),
            field("assets", "fundamental6", "Fundamental", "MATRIX", 0.8),
            field("sales", "fundamental6", "Fundamental", "MATRIX", 0.75),
            field("news_sentiment", "news12", "News", "VECTOR", 0.5),
        ];
        *state.brain_datasets.write().await = vec![
            json!({ "id": "pv1", "name": "Price Volume", "region": "USA", "delay": 1, "universe": "TOP3000" }),
            json!({ "id": "fundamental6", "name": "Fundamentals", "region": "USA", "delay": 1, "universe": "TOP3000" }),
            json!({ "id": "news12", "name": "News", "region": "USA", "delay": 1, "universe": "TOP3000" }),
        ];
        *state.brain_operators.write().await = [
            "rank",
            "ts_rank",
            "ts_zscore",
            "ts_delta",
            "ts_std_dev",
            "ts_sum",
            "ts_mean",
            "ts_decay_linear",
            "decay_linear",
            "group_neutralize",
            "winsorize",
            "vec_avg",
            "vec_sum",
            "abs",
            "log",
            "sign",
            "power",
        ]
        .iter()
        .map(|name| json!({ "name": name }))
        .collect();
        *state.brain_markets.write().await = vec![json!({
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "instrument_type": "EQUITY", "state": "done", "fields": 8
        })];
        // Catalog handlers read SQLite, so seed it as a sync would.
        let fields = state.brain_fields.read().await.clone();
        state
            .sync
            .persist_fields(&fields)
            .await
            .expect("seed fields");
        let datasets = state.brain_datasets.read().await.clone();
        state
            .sync
            .persist_datasets(&datasets)
            .await
            .expect("seed datasets");
        state
            .sync
            .persist_catalog_markets(&[json!({
                "region": "USA", "delay": 1, "universe": "TOP3000",
                "instrument_type": "EQUITY", "state": "done",
                "brainDatasets": 3, "brainFields": 8
            })])
            .await
            .expect("seed catalog markets");
    }

    async fn seed_alphas(state: &Arc<AppState>) {
        let alpha = |id: &str, expr: &str, sharpe: f64, status: &str| {
            json!({
                "alphaId": id,
                "name": id,
                "expression": expr,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "neutralization": "SUBINDUSTRY",
                "decay": 6,
                "truncation": 0.08,
                "status": status,
                "type": "REGULAR",
                "sharpe": sharpe,
                "fitness": sharpe * 0.8,
                "turnover": 0.2,
                "returns": 0.1,
                "drawdown": 0.05,
                "margin": 0.001,
                "tags": [],
                "checks": [],
                "submittable": true,
                "powerPoolCorrelation": 0.3,
                "dateCreated": "2026-12-01",
            })
        };
        *state.brain_alphas.write().await = vec![
            alpha(
                "a1",
                "group_neutralize(ts_rank(close, 20), subindustry)",
                1.8,
                "ACTIVE",
            ),
            alpha("a2", "rank(ts_delta(volume, 5))", 1.2, "UNSUBMITTED"),
            alpha("a3", "rank(assets / sales)", 0.9, "UNSUBMITTED"),
        ];
    }

    async fn request_json(
        app: Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(text) => {
                builder = builder.header("content-type", "application/json");
                Body::from(text.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.oneshot(builder.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let val: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap_or(Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn each_lab_creates_generated_queued_task() {
        let state = test_state().await;
        seed_catalog(&state).await;
        seed_alphas(&state).await;
        let app = build_router(state.clone());
        let cases: Vec<(&str, &str)> = vec![
            (
                "/api/search-lab/tasks",
                r#"{"region":"USA","delay":1,"universe":"TOP3000","dataset_ids":[],"neutralizations":["SUBINDUSTRY"],"decays":[0,4],"simulations":12,"cores":2}"#,
            ),
            (
                "/api/template-lab/tasks",
                r#"{"template":"rank($field)","variables":{"field":{"kind":"values","values":"close, open, volume"}},"region":"USA","delay":1,"universes":["TOP3000"],"neutralizations":["SUBINDUSTRY","INDUSTRY"],"simulations":20,"cores":2}"#,
            ),
            (
                "/api/evolution-lab/tasks",
                r#"{"region":"USA","delay":1,"universe":"TOP3000","alpha_ids":[],"neutralizations":["SUBINDUSTRY"],"population":8,"mutation_rate":0.2,"simulations":16,"cores":2}"#,
            ),
            (
                "/api/power-pool-lab/tasks",
                r#"{"region":"USA","delay":1,"universe":"TOP3000","dataset_ids":[],"neutralizations":["SUBINDUSTRY"],"universes":["TOP3000"],"simulations":10,"cores":2}"#,
            ),
            (
                "/api/remix-lab/tasks",
                r#"{"alpha_id":"a1","axes":["operators","windows"],"tiers":["safe"],"simulations":8,"cores":2}"#,
            ),
            (
                "/api/super-lab/tasks",
                r#"{"settings":{"region":"USA","delay":1,"universe":"TOP3000","neutralization":"SUBINDUSTRY","selectionLimit":20,"activation":"BOTH","cores":2},"selections":[],"combos":[]}"#,
            ),
            (
                "/api/tools/settings-sampler/tasks",
                r#"{"alphaId":"a1","markets":[{"region":"USA","delay":1,"universe":"TOP3000"}],"neutralizations":["SUBINDUSTRY","INDUSTRY"],"pairs":[{"maxTrade":"OFF","maxPosition":"OFF"}],"cores":2}"#,
            ),
            (
                "/api/tools/fields-sampler/tasks",
                r#"{"alphaId":"a1","mode":"sweep","budget":6,"cores":2}"#,
            ),
            (
                "/api/tools/correlation-breaker/tasks",
                r#"{"alphaId":"a2","recipes":["ts_rank_wrap","decay_sweep"],"custom":[],"cores":2}"#,
            ),
            (
                "/api/tools/paste-alphas/tasks",
                r#"{"alphas":[{"expression":"rank(close)","given":{},"verbatim":true},{"expression":"ts_rank(volume, 20)","given":{"decay":"4"},"verbatim":true}],"fill":{"region":"USA","delay":1,"universe":"TOP3000"},"cores":2}"#,
            ),
        ];
        for (uri, body) in &cases {
            let (status, added) = post_json(app.clone(), uri, body).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {added}");
            assert!(added["id"].as_u64().is_some(), "{uri}");
        }
        let tasks = state.lab_tasks.read().await;
        assert_eq!(tasks.len(), cases.len());
        for task in tasks.iter() {
            let runs = task["runs"].as_array().expect("runs");
            assert!(!runs.is_empty(), "{} generated no runs", task["lab"]);
            assert_eq!(
                task["target"].as_u64(),
                Some(runs.len() as u64),
                "{}",
                task["lab"]
            );
            for run in runs {
                let expr = run["expression"].as_str().unwrap_or("");
                assert!(!expr.contains('$'), "{}: {expr}", task["lab"]);
                assert!(!expr.is_empty(), "{}", task["lab"]);
            }
            assert_eq!(engine::public_task(task)["status"], "QUEUED");
        }
        drop(tasks);
        // Only-model paths without a key fail honestly.
        let (status, err) = post_json(
            app.clone(),
            "/api/remix-lab/tasks",
            r#"{"alpha_id":"a1","only_model":true,"simulations":5}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            err["error"]
                .as_str()
                .unwrap_or("")
                .contains("connected AI provider"),
            "{err}"
        );
        let (status, _) = post_json(
            app.clone(),
            "/api/power-pool-lab/tasks",
            r#"{"region":"USA","delay":1,"universe":"TOP3000","only_model":true,"simulations":5}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn chat_threads_crud_persisted() {
        let state = test_state().await;
        let app = build_router(state);
        let (status, reply) = post_json(
            app.clone(),
            "/api/chat",
            r#"{"text":"rank(close)","scope":{"region":"USA","delay":1,"universe":"TOP3000","instrumentType":"EQUITY"}}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let thread_id = reply["threadId"].as_i64().expect("threadId");
        assert!(
            reply["reply"]
                .as_str()
                .unwrap_or("")
                .contains("No AI provider is connected"),
            "{reply}"
        );
        let (status, threads) = get_json(app.clone(), "/api/chat/threads?limit=10").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(threads.as_array().map(|a| a.len()), Some(1));
        assert_eq!(threads[0]["id"].as_i64(), Some(thread_id));
        assert_eq!(threads[0]["scope"], "USA D1 TOP3000");
        let (status, detail) =
            get_json(app.clone(), &format!("/api/chat/threads/{thread_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["messages"].as_array().map(|a| a.len()), Some(2));
        assert_eq!(detail["scope"]["region"], "USA");
        let (status, _) = request_json(
            app.clone(),
            "DELETE",
            &format!("/api/chat/threads/{thread_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = get_json(app.clone(), &format!("/api/chat/threads/{thread_id}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = request_json(app, "DELETE", "/api/chat/threads", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn preferences_and_kept_state_persist() {
        let state = test_state().await;
        let app = build_router(state.clone());
        let (status, _) = request_json(
            app.clone(),
            "PUT",
            "/api/preferences",
            Some(r#"{"cores":7,"autoTag":true}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, prefs) = get_json(app.clone(), "/api/preferences").await;
        assert_eq!(prefs["cores"], 7);
        assert_eq!(prefs["autoTag"], true);
        let (status, _) = request_json(
            app.clone(),
            "PUT",
            "/api/preferences/tag-groups",
            Some(r#"{"groups":[{"name":"mine"}]}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, kept) = get_json(app.clone(), "/api/preferences/tag-groups").await;
        assert_eq!(kept["groups"][0]["name"], "mine");
        // A fresh state over the same DB reads them back.
        load_preferences(&state).await;
        let (_, prefs) = get_json(app, "/api/preferences").await;
        assert_eq!(prefs["cores"], 7);
    }

    #[tokio::test]
    async fn alpha_subroutes_and_catalog_field_detail() {
        let state = test_state().await;
        seed_catalog(&state).await;
        seed_alphas(&state).await;
        let app = build_router(state.clone());
        let (status, page) = get_json(app.clone(), "/api/alphas/a1/page").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["alpha"]["alphaId"], "a1");
        let (status, check) = get_json(app.clone(), "/api/alphas/a1/check").await;
        assert_eq!(status, StatusCode::OK);
        assert!(check["is"]["checks"].is_array());
        let (status, desc) = post_json(app.clone(), "/api/alphas/a1/description", "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            desc["description"]
                .as_str()
                .unwrap_or("")
                .contains("Template-generated"),
            "{desc}"
        );
        let (status, flipped) = post_json(app.clone(), "/api/alphas/a1/flip", "{}").await;
        assert_eq!(status, StatusCode::OK, "{flipped}");
        let tasks = state.lab_tasks.read().await;
        assert_eq!(
            tasks[0]["runs"][0]["expression"],
            "-(group_neutralize(ts_rank(close, 20), subindustry))"
        );
        drop(tasks);
        let (status, tagged) = post_json(
            app.clone(),
            "/api/alphas/tags",
            r#"{"alpha_ids":["a1","nope"],"tags":["mine"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(tagged["tagged"][0], "a1");
        assert!(tagged["failed"]["nope"].is_string());
        let (status, corr) = get_json(
            app.clone(),
            "/api/alphas/a1/correlations/power-pool?cached_only=true",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(corr["cached"], true);
        let (status, perf) =
            get_json(app.clone(), "/api/alphas/a1/performance?cached_only=true").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(perf["cached"], false);
        let (status, rec) = get_json(app.clone(), "/api/alphas/a1/recordsets/pnl").await;
        assert_eq!(status, StatusCode::OK);
        assert!(rec["problem"].is_string());
        let (status, field) = get_json(
            app.clone(),
            "/api/catalog/fields/close?region=USA&delay=1&universe=TOP3000",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{field}");
        assert_eq!(field["field_id"], "close");
        assert_eq!(field["dataset_id"], "pv1");
        let (status, avail) = get_json(app.clone(), "/api/catalog/fields/close/availability").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(avail.as_array().map(|a| a.len()), Some(1));
        let (status, outline) = post_json(
            app.clone(),
            "/api/catalog/fields/outline",
            r#"{"field_ids":["close","missing_field"]}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(outline["fields"], 1);
        assert_eq!(outline["missing"][0], "missing_field");
        // Vault yields + auto-tags from stored data.
        let (status, vault) = get_json(app.clone(), "/api/vault").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(vault["yields"]["total"], 3);
        assert_eq!(vault["counts"]["withPnl"], 0);
        assert!(
            vault["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|t| t.as_str() == Some("dataset:pv1"))),
            "{}",
            vault["tags"]
        );
        // Diagnostics export is scrubbed and written under the data dir.
        let (status, diag) = post_json(app.clone(), "/api/diagnostics/export", "{}").await;
        assert_eq!(status, StatusCode::OK, "{diag}");
        let path = diag["path"].as_str().expect("path");
        let contents = std::fs::read_to_string(path).expect("diagnostics file");
        assert!(
            !contents.contains('@'),
            "diagnostics must not carry an email"
        );
        assert!(contents.contains("Scrubbed"));
    }

    #[tokio::test]
    async fn api_cache_ttl_expires_stale_rows() {
        let state = test_state().await;
        state
            .sync
            .cache_set_json("pnl:a1", &json!({ "records": [] }))
            .await;
        assert!(state.sync.cache_get_json("pnl:a1").await.is_some());
        // Backdate beyond the 7-day TTL: reads as absent.
        let _ =
            sqlx::query("UPDATE api_cache SET updated_at = updated_at - ?1 WHERE key = 'pnl:a1'")
                .bind(8 * 24 * 3600)
                .execute(state.db.pool())
                .await;
        assert!(state.sync.cache_get_json("pnl:a1").await.is_none());
        // Catalog hydration never expires.
        state
            .sync
            .cache_set_json("catalog_markets", &json!([]))
            .await;
        let _ = sqlx::query(
            "UPDATE api_cache SET updated_at = updated_at - ?1 WHERE key = 'catalog_markets'",
        )
        .bind(365 * 24 * 3600)
        .execute(state.db.pool())
        .await;
        assert!(state.sync.cache_get_json("catalog_markets").await.is_some());
    }

    /// Every /api/* path+method the frontend calls (generated.ts plus
    /// screen api.ts files) must be routed: no 404/405 from the router.
    /// Honest 400/409 answers are allowed where listed.
    #[tokio::test]
    async fn frontend_route_inventory_has_no_404() {
        let state = test_state().await;
        seed_catalog(&state).await;
        seed_alphas(&state).await;
        let app = build_router(state.clone());
        // Create one lab task + chat thread + template for id routes.
        let (_, added) = post_json(
            app.clone(),
            "/api/search-lab/tasks",
            r#"{"region":"USA","delay":1,"universe":"TOP3000","simulations":4,"cores":1}"#,
        )
        .await;
        let task_id = added["id"].as_u64().unwrap_or(1);
        let (_, reply) = post_json(app.clone(), "/api/chat", r#"{"text":"hello"}"#).await;
        let thread_id = reply["threadId"].as_i64().unwrap_or(1);
        let (_, template) = post_json(
            app.clone(),
            "/api/template-lab/templates",
            r#"{"name":"T","text":"rank($field)","variables":{}}"#,
        )
        .await;
        let template_id = template["id"].as_u64().unwrap_or(1);

        let routes: Vec<(&str, String, Option<&str>)> = vec![
            ("GET", "/api/health".into(), None),
            ("GET", "/api/today".into(), None),
            ("GET", "/api/today/bar".into(), None),
            (
                "POST",
                "/api/today/run".into(),
                Some(r#"{"simulations":4}"#),
            ),
            ("GET", "/api/quarter".into(), None),
            ("GET", "/api/quarter/operators".into(), None),
            ("GET", "/api/simulations/engine".into(), None),
            ("GET", "/api/simulations/active".into(), None),
            // Simulation cancel with an unknown id is a legit handler 404.
            ("GET", "/api/preferences".into(), None),
            ("PUT", "/api/preferences".into(), Some("{}")),
            ("PATCH", "/api/preferences".into(), Some("{}")),
            ("GET", "/api/preferences/tag-groups".into(), None),
            ("PUT", "/api/preferences/tag-groups".into(), Some("{}")),
            ("GET", "/api/preferences/correlation-breaker".into(), None),
            (
                "PUT",
                "/api/preferences/correlation-breaker".into(),
                Some("{}"),
            ),
            ("GET", "/api/preferences/super-lab".into(), None),
            ("PUT", "/api/preferences/super-lab".into(), Some("{}")),
            ("GET", "/api/update".into(), None),
            ("POST", "/api/update".into(), Some("{}")),
            ("POST", "/api/quit".into(), Some("{}")),
            ("POST", "/api/diagnostics/export".into(), Some("{}")),
            ("POST", "/api/diagnostics/open-logs".into(), Some("{}")),
            ("GET", "/api/lab-tasks".into(), None),
            ("POST", "/api/lab-tasks/run-all".into(), Some("{}")),
            ("PATCH", format!("/api/lab-tasks/{task_id}"), Some("{}")),
            ("POST", format!("/api/lab-tasks/{task_id}/run"), Some("{}")),
            (
                "POST",
                format!("/api/lab-tasks/{task_id}/pause"),
                Some("{}"),
            ),
            ("POST", format!("/api/lab-tasks/{task_id}/stop"), Some("{}")),
            (
                "PUT",
                format!("/api/lab-tasks/{task_id}/name"),
                Some(r#"{"name":"x"}"#),
            ),
            ("GET", format!("/api/lab-tasks/{task_id}/top"), None),
            ("GET", "/api/lab-tasks/submittable".into(), None),
            (
                "POST",
                "/api/lab-tasks/power-pool-correlation".into(),
                Some(r#"{"alphaIds":["a1"]}"#),
            ),
            (
                "POST",
                "/api/lab-tasks/power-pool-order".into(),
                Some(r#"{"alphaIds":["a1","a2"]}"#),
            ),
            (
                "POST",
                "/api/lab-tasks/power-pool-workflow".into(),
                Some(r#"{"alphaIds":["a1"]}"#),
            ),
            (
                "POST",
                "/api/lab-tasks/power-pool-workflow/stop".into(),
                Some("{}"),
            ),
            (
                "POST",
                "/api/lab-tasks/prod-correlation".into(),
                Some(r#"{"alphaIds":["a1"]}"#),
            ),
            (
                "POST",
                "/api/lab-tasks/prod-correlation/stop".into(),
                Some("{}"),
            ),
            ("GET", "/api/tasks".into(), None),
            ("GET", "/api/vault".into(), None),
            ("POST", "/api/vault/alphas/query".into(), Some("{}")),
            ("POST", "/api/vault/alphas/group".into(), Some("{}")),
            (
                "POST",
                "/api/vault/alphas/after-cost".into(),
                Some(r#"{"alphaIds":["a1"]}"#),
            ),
            ("GET", "/api/vault/alphas/a1/detail".into(), None),
            ("GET", "/api/vault/alphas/a1/pnl".into(), None),
            ("GET", "/api/vault/submittable".into(), None),
            ("POST", "/api/vault/sync".into(), Some("{}")),
            (
                "POST",
                "/api/vault/download-pnl".into(),
                Some(r#"{"alphaIds":["a1"]}"#),
            ),
            (
                "POST",
                "/api/vault/import-tagged".into(),
                Some(r#"{"tags":[]}"#),
            ),
            ("GET", "/api/alphas/summary".into(), None),
            ("GET", "/api/alphas/tags".into(), None),
            (
                "POST",
                "/api/alphas/tags".into(),
                Some(r#"{"alpha_ids":["a1"],"tags":["x"]}"#),
            ),
            ("GET", "/api/alphas/a1".into(), None),
            ("PATCH", "/api/alphas/a1".into(), Some(r#"{"name":"A1"}"#)),
            ("GET", "/api/alphas/a1/page".into(), None),
            ("GET", "/api/alphas/a1/check".into(), None),
            (
                "GET",
                "/api/alphas/a1/correlations/self?cached_only=true".into(),
                None,
            ),
            (
                "GET",
                "/api/alphas/a1/performance?cached_only=true".into(),
                None,
            ),
            ("GET", "/api/alphas/a1/recordsets/pnl".into(), None),
            ("POST", "/api/alphas/a1/description".into(), Some("{}")),
            ("POST", "/api/alphas/a1/flip".into(), Some("{}")),
            ("GET", "/api/portfolio/members".into(), None),
            (
                "POST",
                "/api/portfolio/compute".into(),
                Some(r#"{"alpha_ids":["a1"]}"#),
            ),
            (
                "POST",
                "/api/portfolio/markdown".into(),
                Some(r#"{"alpha_ids":["a1"]}"#),
            ),
            ("POST", "/api/portfolio/sync".into(), Some("{}")),
            ("POST", "/api/auth/settings-options".into(), Some("{}")),
            ("POST", "/api/auth/login".into(), Some("{}")),
            ("POST", "/api/auth/verify".into(), Some("{}")),
            ("POST", "/api/auth/new-check".into(), Some("{}")),
            ("POST", "/api/auth/brain-window".into(), Some("{}")),
            ("GET", "/api/catalog/scopes".into(), None),
            ("GET", "/api/catalog/size".into(), None),
            ("GET", "/api/catalog/markets".into(), None),
            ("GET", "/api/catalog/status".into(), None),
            ("POST", "/api/catalog/sync-all".into(), Some("{}")),
            ("GET", "/api/catalog/sync-progress".into(), None),
            ("GET", "/api/catalog/counts".into(), None),
            ("GET", "/api/catalog/stats".into(), None),
            ("POST", "/api/catalog/facets".into(), Some("{}")),
            ("POST", "/api/catalog/fields".into(), Some("{}")),
            ("GET", "/api/catalog/datasets".into(), None),
            ("GET", "/api/catalog/datasets/pv1".into(), None),
            ("GET", "/api/catalog/tree".into(), None),
            ("GET", "/api/catalog/pyramids".into(), None),
            ("GET", "/api/catalog/field-search?q=close".into(), None),
            (
                "POST",
                "/api/catalog/fields/outline".into(),
                Some(r#"{"field_ids":["close"]}"#),
            ),
            ("GET", "/api/catalog/fields/close".into(), None),
            ("GET", "/api/catalog/fields/close/anywhere".into(), None),
            ("GET", "/api/catalog/fields/close/availability".into(), None),
            (
                "POST",
                "/api/catalog/sync-region-agnostic".into(),
                Some("{}"),
            ),
            ("POST", "/api/catalog/sync/runs/1/cancel".into(), Some("{}")),
            ("GET", "/api/llm/keys".into(), None),
            ("POST", "/api/llm/keys/check".into(), Some("{}")),
            ("GET", "/api/llm/custom-connect".into(), None),
            ("GET", "/api/llm/models".into(), None),
            ("GET", "/api/llm/providers".into(), None),
            ("GET", "/api/llm/providers/gemini/models".into(), None),
            ("PUT", "/api/llm/models".into(), Some("[]")),
            ("DELETE", "/api/llm/models".into(), None),
            ("DELETE", "/api/simulations/queue".into(), None),
            ("GET", "/api/llm/prompts".into(), None),
            ("POST", "/api/chat".into(), Some(r#"{"text":"hi"}"#)),
            ("GET", "/api/chat/options".into(), None),
            ("GET", "/api/chat/threads".into(), None),
            ("GET", format!("/api/chat/threads/{thread_id}"), None),
            ("GET", "/api/search-lab/options".into(), None),
            (
                "POST",
                "/api/search-lab/preview".into(),
                Some(r#"{"region":"USA","delay":1,"universe":"TOP3000"}"#),
            ),
            ("GET", "/api/template-lab/options".into(), None),
            ("GET", "/api/template-lab/templates".into(), None),
            (
                "PUT",
                format!("/api/template-lab/templates/{template_id}"),
                Some(r#"{"name":"T2"}"#),
            ),
            (
                "POST",
                "/api/template-lab/stats".into(),
                Some(r#"{"template":"rank($field)","variables":{}}"#),
            ),
            (
                "POST",
                "/api/template-lab/preview".into(),
                Some(
                    r#"{"template":"rank($field)","variables":{"field":{"kind":"values","values":"close"}},"universes":["TOP3000"],"neutralizations":["SUBINDUSTRY"]}"#,
                ),
            ),
            ("GET", "/api/evolution-lab/options".into(), None),
            (
                "POST",
                "/api/evolution-lab/preview".into(),
                Some(
                    r#"{"region":"USA","delay":1,"universe":"TOP3000","alpha_ids":[],"population":8}"#,
                ),
            ),
            (
                "POST",
                "/api/evolution-lab/seeds/auto".into(),
                Some(r#"{"region":"USA","delay":1,"universe":"TOP3000","count":3}"#),
            ),
            ("GET", "/api/power-pool-lab/options".into(), None),
            (
                "POST",
                "/api/power-pool-lab/preview".into(),
                Some(
                    r#"{"region":"USA","delay":1,"universe":"TOP3000","dataset_ids":[],"simulations":5}"#,
                ),
            ),
            (
                "POST",
                "/api/remix-lab/preview".into(),
                Some(r#"{"alpha_id":"a1"}"#),
            ),
            ("GET", "/api/super-lab/plan".into(), None),
            (
                "POST",
                "/api/super-lab/plan".into(),
                Some(r#"{"region":"USA","delay":1,"universe":"TOP3000"}"#),
            ),
            ("GET", "/api/super-lab/tasks".into(), None),
            (
                "POST",
                "/api/tools/settings-sampler/preview".into(),
                Some(r#"{"alphaId":"a1"}"#),
            ),
            (
                "POST",
                "/api/tools/correlation-breaker/preview".into(),
                Some(r#"{"alphaId":"a1"}"#),
            ),
            (
                "POST",
                "/api/tools/fields-sampler/preview".into(),
                Some(r#"{"alphaId":"a1"}"#),
            ),
            (
                "POST",
                "/api/tools/paste-alphas/read".into(),
                Some(r#"{"text":"rank(close)"}"#),
            ),
            (
                "POST",
                "/api/tools/paste-alphas/preview".into(),
                Some(
                    r#"{"alphas":[{"expression":"rank(close)","given":{},"verbatim":true}],"fill":{}}"#,
                ),
            ),
            (
                "POST",
                format!("/api/tools/paste-alphas/tasks/{task_id}/copy"),
                Some("{}"),
            ),
            ("GET", "/api/competitions".into(), None),
            ("GET", "/api/account/genius".into(), None),
            ("GET", "/api/account/submission-performance".into(), None),
            ("GET", "/api/goals".into(), None),
            (
                "POST",
                "/api/goals".into(),
                Some(
                    r#"{"mode":"quarter","scope":"2026-Q4","target_alphas":30,"target_sharpe":2.0}"#,
                ),
            ),
            ("GET", "/api/alphas".into(), None),
            (
                "POST",
                "/api/validate".into(),
                Some(r#"{"expression":"rank(close)"}"#),
            ),
            (
                "DELETE",
                format!("/api/template-lab/templates/{template_id}"),
                None,
            ),
            ("DELETE", format!("/api/lab-tasks/{task_id}"), None),
            ("DELETE", format!("/api/chat/threads/{thread_id}"), None),
            ("DELETE", "/api/chat/threads".into(), None),
            // Logout last: it clears synced state by design.
            ("POST", "/api/auth/logout".into(), Some("{}")),
        ];
        for (method, uri, body) in &routes {
            let (status, value) = request_json(app.clone(), method, uri, *body).await;
            assert_ne!(
                status,
                StatusCode::NOT_FOUND,
                "{method} {uri} 404s: {value}"
            );
            assert_ne!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {uri} 405s: {value}"
            );
        }
        // Evolution auto-seeds job resolves (re-seed: logout cleared alphas).
        seed_alphas(&state).await;
        let (_, started) = post_json(
            app.clone(),
            "/api/evolution-lab/seeds/auto",
            r#"{"region":"USA","delay":1,"universe":"TOP3000","count":2}"#,
        )
        .await;
        let job_id = started["jobId"].as_str().expect("jobId").to_string();
        let mut job = Value::Null;
        for _ in 0..50 {
            let (status, value) = get_json(
                app.clone(),
                &format!("/api/evolution-lab/seeds/auto/{job_id}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            job = value;
            if job["state"] == "done" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(job["state"], "done", "{job}");
        assert!(
            job["result"]["seeds"]
                .as_array()
                .is_some_and(|s| !s.is_empty())
        );
    }
}
