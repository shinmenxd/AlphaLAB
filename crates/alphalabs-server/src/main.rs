use std::{path::PathBuf, sync::Arc};

use alphalabs_core::{
    AlphaRecord, CompetitionInfo, GoalMode, ResearchGoal, classify_alpha, validate_fastexpr,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{
        Path, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tower_http::services::{ServeDir, ServeFile};

struct AppState {
    goal: RwLock<ResearchGoal>,
    alphas: RwLock<Vec<AlphaRecord>>,
    competitions: Vec<CompetitionInfo>,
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
}

fn llm_keys_file_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("AlphaLAB").join("llm_keys.json")
}

fn load_llm_keys() -> Vec<StoredLlmKey> {
    let raw = match std::fs::read_to_string(llm_keys_file_path()) {
        Ok(r) => r,
        Err(_) => return vec![],
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_llm_keys(keys: &[StoredLlmKey]) {
    let path = llm_keys_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json_str) = serde_json::to_string_pretty(keys) {
        let _ = std::fs::write(path, json_str);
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

fn session_file_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("AlphaLAB").join("session.json")
}

fn load_saved_session() -> Option<SavedSession> {
    let raw = std::fs::read_to_string(session_file_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_saved_session(s: &SavedSession) {
    let path = session_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json_str) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(path, json_str);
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

#[tokio::main]
async fn main() {
    let sample_alphas = vec![
        AlphaRecord {
            id: "AL-9042".into(),
            expression: "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)".into(),
            universe: "TOP3000 · D1".into(),
            sharpe: 2.48,
            fitness: 1.92,
            turnover_pct: 14.2,
            power_pool_corr: Some(0.41),
            submittable: true,
            is_power_pool_task: true,
            tier: classify_alpha(true, true, Some(0.41)),
        },
        AlphaRecord {
            id: "AL-9039".into(),
            expression: "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)".into(),
            universe: "TOP3000 · D1".into(),
            sharpe: 1.78,
            fitness: 1.24,
            turnover_pct: 28.4,
            power_pool_corr: None,
            submittable: true,
            is_power_pool_task: false,
            tier: classify_alpha(true, false, None),
        },
        AlphaRecord {
            id: "AL-9031".into(),
            expression: "ts_delta(close, 1) * -1".into(),
            universe: "TOP3000 · D1".into(),
            sharpe: 0.84,
            fitness: 0.39,
            turnover_pct: 88.6,
            power_pool_corr: Some(0.86),
            submittable: false,
            is_power_pool_task: false,
            tier: classify_alpha(false, false, Some(0.86)),
        },
    ];

    let http = reqwest::Client::builder()
        .cookie_store(true)
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("AlphaLAB-Rust/0.1")
        .build()
        .expect("reqwest client");

    let saved = load_saved_session().unwrap_or_default();
    let saved_keys = load_llm_keys();

    let state = Arc::new(AppState {
        goal: RwLock::new(ResearchGoal {
            mode: GoalMode::Quarter,
            scope: "Q4".into(),
            target_alphas: 30,
            target_sharpe: 2.0,
            submitted: 12,
        }),
        alphas: RwLock::new(sample_alphas),
        http,
        signed_in: RwLock::new(false),
        email: RwLock::new(saved.email.clone()),
        password: RwLock::new(saved.password.clone()),
        user_id: RwLock::new(saved.user_id.clone()),
        full_name: RwLock::new(saved.full_name.clone()),
        permissions: RwLock::new(saved.permissions.clone()),
        verification_url: RwLock::new(None),
        llm_keys: RwLock::new(saved_keys),
        llm_models: RwLock::new(vec![]),
        competitions: vec![
            CompetitionInfo {
                id: "Power Pool".into(),
                name: "WorldQuant BRAIN Power Pool".into(),
                scoring: "POWER_POOL".into(),
                status: "ACTIVE".into(),
            },
            CompetitionInfo {
                id: "GAC".into(),
                name: "Global Alpha Competition".into(),
                scoring: "PERFORMANCE".into(),
                status: "ACTIVE".into(),
            },
            CompetitionInfo {
                id: "IQC2026".into(),
                name: "International Quant Championship 2026".into(),
                scoring: "PERFORMANCE".into(),
                status: "COMPLETE".into(),
            },
        ],
    });

    let static_files = ServeDir::new("web").fallback(ServeFile::new("web/index.html"));

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/today", get(api_today))
        .route("/api/today/bar", get(api_today_bar))
        .route("/api/today/run", post(api_empty_ok))
        .route("/api/quarter", get(api_quarter))
        .route("/api/quarter/operators", get(api_operators))
        .route("/api/simulations/engine", get(api_engine))
        .route("/api/simulations/active", get(api_active_sims))
        .route("/api/preferences", get(api_preferences).patch(api_preferences_patch))
        .route("/api/preferences/tag-groups", get(api_tag_groups).put(api_tag_groups).patch(api_tag_groups))
        .route("/api/preferences/correlation-breaker", get(api_empty_obj).put(api_empty_obj).patch(api_empty_obj))
        .route("/api/preferences/super-lab", get(api_empty_obj).put(api_empty_obj).patch(api_empty_obj))
        .route("/api/update", get(api_update))
        .route("/api/lab-tasks", get(api_lab_tasks))
        .route("/api/lab-tasks/submittable", get(api_lab_tasks_submittable))
        .route("/api/lab-tasks/power-pool-correlation", post(api_power_pool_correlation))
        .route("/api/tasks", get(api_tasks))
        .route("/api/vault", get(api_vault))
        .route("/api/vault/alphas/query", post(api_vault_alphas_query))
        .route("/api/vault/alphas/group", post(api_vault_alphas_group))
        .route("/api/vault/alphas/after-cost", post(api_vault_after_cost))
        .route("/api/vault/alphas/{alpha_id}/detail", get(api_vault_alpha_detail))
        .route("/api/vault/alphas/{alpha_id}/pnl", get(api_vault_alpha_pnl))
        .route("/api/vault/submittable", get(api_vault_submittable))
        .route("/api/vault/sync", post(api_empty_obj))
        .route("/api/vault/download-pnl", post(api_empty_obj))
        .route("/api/vault/import-tagged", post(api_empty_obj))
        .route("/api/alphas/summary", get(api_alphas_summary))
        .route("/api/alphas/tags", get(api_alphas_tags))
        .route("/api/alphas/{alpha_id}", get(api_alpha_info))
        .route("/api/portfolio/members", get(api_portfolio_members))
        .route("/api/portfolio/compute", post(api_portfolio_compute))
        .route("/api/portfolio/markdown", post(api_empty_obj))
        .route("/api/portfolio/sync", post(api_empty_obj))
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/verify", post(api_auth_verify))
        .route("/api/auth/logout", post(api_auth_logout))
        .route("/api/auth/settings-options", post(api_settings_options))
        .route("/api/catalog/scopes", get(api_catalog_scopes))
        .route("/api/catalog/size", get(api_catalog_size))
        .route("/api/catalog/markets", get(api_catalog_markets))
        .route("/api/catalog/counts", get(api_catalog_counts))
        .route("/api/catalog/stats", get(api_catalog_stats))
        .route("/api/catalog/facets", post(api_catalog_facets))
        .route("/api/catalog/fields", post(api_catalog_fields))
        .route("/api/catalog/datasets", get(api_catalog_datasets))
        .route("/api/catalog/tree", get(api_catalog_tree))
        .route("/api/catalog/pyramids", get(api_catalog_pyramids))
        .route("/api/catalog/field-search", get(api_empty_arr))
        .route("/api/llm/keys", get(api_llm_keys).post(api_llm_keys_add))
        .route("/api/llm/keys/check", post(api_empty_arr))
        .route("/api/llm/keys/{id}", axum::routing::put(api_llm_keys_update).delete(api_llm_keys_delete))
        .route("/api/llm/keys/{id}/check", post(api_llm_keys_check))
        .route("/api/llm/custom-connect", post(api_empty_ok))
        .route("/api/llm/models", get(api_llm_models).put(api_llm_models_set).delete(api_llm_models_del))
        .route("/api/llm/providers", get(api_llm_providers))
        .route("/api/llm/providers/{provider}/models", get(api_llm_provider_models))
        .route("/api/llm/prompts", get(api_empty_arr))
        .route("/api/chat", post(api_chat))
        .route("/api/chat/options", get(api_chat_options))
        .route("/api/chat/threads", get(api_empty_arr))
        .route("/api/search-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/template-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/evolution-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/power-pool-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/remix-lab", get(api_empty_obj).post(api_empty_obj))
        .route("/api/super-lab/plan", get(api_empty_obj).post(api_empty_obj))
        .route("/api/super-lab/tasks", get(api_empty_arr).post(api_empty_obj))
        .route("/api/tools/settings-sampler", get(api_empty_obj).post(api_empty_obj))
        .route("/api/tools/correlation-breaker", get(api_empty_obj).post(api_empty_obj))
        .route("/api/tools/fields-sampler", get(api_empty_obj).post(api_empty_obj))
        .route("/api/tools/paste-alphas", get(api_empty_obj).post(api_empty_obj))
        .route("/api/competitions", get(api_competitions))
        .route("/api/goals", get(get_goal).post(set_goal))
        .route("/api/alphas", get(list_alphas))
        .route("/api/validate", post(validate_expr))
        .route("/api/{*rest}", any(api_empty_obj))
        .layer(middleware::from_fn(no_store_api))
        .fallback_service(static_files)
        .with_state(state.clone());

    if !saved.email.is_empty() {
        if let Some(pw) = saved.password.clone().filter(|p| !p.is_empty()) {
            let st = state.clone();
            let em = saved.email.clone();
            if let Ok(resp) = st
                .http
                .post("https://api.worldquantbrain.com/authentication")
                .basic_auth(&em, Some(&pw))
                .send()
                .await
            {
                if resp.status().is_success() {
                    let body = resp.json::<Value>().await.ok();
                    fetch_and_store_brain_session(&st, &em, Some(pw), body).await;
                }
            }
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080")
        .await
        .expect("bind 127.0.0.1:8080");
    println!("AlphaLabs (Pure Rust Full UI) listening on http://127.0.0.1:8080");
    axum::serve(listener, app).await.expect("serve axum");
}

async fn api_today(State(state): State<Arc<AppState>>) -> Json<Value> {
    let signed_in = *state.signed_in.read().await;
    let email = state.email.read().await.clone();
    let user_id = state.user_id.read().await.clone();
    let full_name = state.full_name.read().await.clone();
    let permissions = state.permissions.read().await.clone();
    Json(json!({
        "step": if signed_in { "ready" } else { "sign-in" },
        "you": {
            "signedIn": signed_in,
            "email": if email.is_empty() { Value::Null } else { json!(email) },
            "userId": user_id,
            "fullName": if full_name.is_empty() { Value::Null } else { json!(full_name) },
            "permissions": permissions,
            "canRunTenAtOnce": true,
            "verificationUrl": null
        },
        "simulations": {
            "limit": 1800,
            "used": 120,
            "remaining": 1680,
            "queued": 0,
            "unspoken": 1680,
            "exact": true,
            "resetsInSeconds": 64800,
            "resetsAt": "midnight US Eastern",
            "engine": engine_json(),
            "headline": "1,680 simulations remaining today on the pure-Rust engine."
        },
        "assistant": {
            "keys": 0,
            "enabledKeys": 0,
            "requestsRemainingToday": 0,
            "budget": [],
            "resetsInSeconds": null,
            "headline": "Pure-Rust Axum backend active."
        },
        "catalog": {
            "scope": "EQUITY/USA/D1/TOP3000",
            "synced": true,
            "fields": 4367,
            "running": null,
            "anySynced": true
        }
    }))
}

fn engine_json() -> Value {
    json!({
        "slots": 8,
        "maxBatch": 10,
        "slotsUsed": 0,
        "slotsFree": 8,
        "queued": {},
        "queuedTotal": 0,
        "inFlight": {},
        "quotas": {},
        "dailyLimitHit": false,
        "sessionLost": false,
        "connection": {
            "state": "CONNECTED",
            "since": "2026-12-24T11:00:00Z",
            "detail": null,
            "verificationUrl": null,
            "inquiry": null
        },
        "busyElsewhere": false,
        "busyUntil": null,
        "awake": "idle",
        "quickAllowed": true,
        "lastPause": null,
        "minutesLeft": null
    })
}

async fn api_engine() -> Json<Value> {
    Json(engine_json())
}

async fn api_active_sims() -> Json<Value> {
    Json(json!([]))
}

async fn api_quarter() -> Json<Value> {
    Json(json!({
        "label": "Q4 2026",
        "start": "2026-10-01",
        "end": "2026-12-31",
        "submitted": 12,
        "pyramidsFormulated": 2,
        "pyramidsStarted": 4,
        "alphasPerPyramid": 5
    }))
}

async fn api_operators() -> Json<Value> {
    Json(json!({
        "label": "Q4 2026",
        "operators": []
    }))
}

async fn api_preferences() -> Json<Value> {
    Json(json!({
        "lendIdleCores": false,
        "keepAwake": true,
        "quickRegions": ["GLB"],
        "pnlDownload": true,
        "pnlCheckResults": ["PASS", "WARNING", "PENDING"],
        "defaultCores": 8,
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
        "current": "0.1.0-rust",
        "isRelease": false,
        "latest": null,
        "available": false,
        "canInstall": false,
        "pending": null,
        "notes": "",
        "url": "",
        "publishedAt": null,
        "problem": null,
        "checkedAt": "2026-12-24T11:00:00Z",
        "launcher": null,
        "launcherFile": "AlphaLabs-windows-x64-setup.exe",
        "launcherOutdated": false,
        "releasesUrl": ""
    }))
}

async fn api_lab_tasks() -> Json<Value> {
    Json(json!({ "tasks": [] }))
}

async fn api_today_bar() -> Json<Value> {
    Json(json!({
        "signedIn": true,
        "fullName": "Alok Choudhary",
        "expiresInSeconds": 11600,
        "simulations": {
            "remaining": 1680,
            "limit": 1800,
            "exact": true,
            "queued": 0
        },
        "resetsInSeconds": 64800
    }))
}

async fn api_tasks() -> Json<Value> {
    Json(json!({
        "busy": false,
        "running": 0,
        "failed": 0,
        "progress": null,
        "tasks": []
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
                "label": k.label,
                "hint": k.hint,
                "enabled": k.enabled,
                "dailyLimit": k.daily_limit,
                "usedToday": k.used_today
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
    let tail: String = raw.chars().rev().take(4).collect::<String>().chars().rev().collect();
    let head: String = raw.chars().take(4).collect();
    let hint = if raw.len() > 8 {
        format!("{head}…{tail}")
    } else {
        "••••".into()
    };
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
    };
    keys.push(item.clone());
    save_llm_keys(&keys);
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
        save_llm_keys(&keys);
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
    save_llm_keys(&keys);
    StatusCode::NO_CONTENT
}

async fn api_llm_keys_check(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
) -> Json<Value> {
    let keys = state.llm_keys.read().await;
    if let Some(k) = keys.iter().find(|k| k.id == id) {
        return Json(json!({
            "id": k.id,
            "ok": true,
            "provider": k.provider,
            "hint": k.hint
        }));
    }
    Json(json!({ "id": id, "ok": false, "error": "Key not found" }))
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
    let provider = body.get("provider").and_then(|v| v.as_str()).unwrap_or("gemini");
    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("gemini-2.5-flash");
    let rpm = body.get("requests_per_minute").and_then(|v| v.as_i64()).unwrap_or(15);
    let rpd = body.get("requests_per_day").and_then(|v| v.as_i64()).unwrap_or(1500);
    let tz = body.get("reset_timezone").and_then(|v| v.as_str()).unwrap_or("UTC");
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
    models.retain(|m| !(m.get("provider").and_then(|v| v.as_str()) == Some(provider) && m.get("id").and_then(|v| v.as_str()) == Some(model)));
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
            json!({ "id": "gemini-flash-latest", "label": "Gemini Flash Latest", "requestsPerMinute": 15, "requestsPerDay": 1500, "resetTimezone": "America/Los_Angeles" }),
            json!({ "id": "gemini-pro-latest", "label": "Gemini Pro Latest", "requestsPerMinute": 5, "requestsPerDay": 100, "resetTimezone": "America/Los_Angeles" }),
        ],
        "groq" => vec![
            json!({ "id": "llama-3.3-70b-versatile", "label": "Llama 3.3 70B", "requestsPerMinute": 30, "requestsPerDay": 1000, "resetTimezone": "UTC" }),
        ],
        _ => vec![
            json!({ "id": "openrouter/auto", "label": "OpenRouter Auto", "requestsPerMinute": 20, "requestsPerDay": 500, "resetTimezone": "UTC" }),
        ],
    };
    Json(json!({ "models": models }))
}

async fn no_store_api(req: Request<Body>, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let mut res = next.run(req).await;
    if is_api {
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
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
struct ChatReq {
    text: String,
    model: Option<String>,
    thread_id: Option<i64>,
    reasoning: Option<String>,
}

async fn api_chat(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ChatReq>,
) -> Json<Value> {
    let reasoning = req.reasoning.unwrap_or_else(|| "medium".into());
    let thread_id = req.thread_id.unwrap_or(1);
    let gemini_key = {
        let keys = state.llm_keys.read().await;
        keys.iter()
            .find(|k| k.enabled && k.provider == "gemini")
            .map(|k| k.key.clone())
    };

    let mut reply_text: Option<String> = None;
    let requested_model = req.model.unwrap_or_else(|| "gemini-flash-latest".into());
    let mut used_model = "local-fastexpr".to_string();
    if requested_model != "local-fastexpr" {
        if let Some(key) = gemini_key {
            let payload = json!({
                "contents": [{
                    "parts": [{
                        "text": format!("You are Alpha Chatbox inside AlphaLAB, a WorldQuant BRAIN FastExpr quantitative research assistant. Answer concisely and provide valid FastExpr ideas when asked.\n\nUser: {}", req.text)
                    }]
                }]
            });
            let candidates = [requested_model.as_str(), "gemini-flash-latest", "gemma-4-31b-it", "gemini-2.0-flash"];
            for model in candidates {
                let url = format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
                );
                if let Ok(resp) = state
                    .http
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(10))
                    .json(&payload)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(v) = resp.json::<Value>().await {
                            if let Some(txt) = v["candidates"][0]["content"]["parts"][0]["text"].as_str() {
                                reply_text = Some(txt.to_string());
                                used_model = model.to_string();
                                break;
                            }
                        }
                    }
                }
            }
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

    Json(json!({
        "catalogNote": null,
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

async fn api_competitions(State(state): State<Arc<AppState>>) -> Json<Value> {
    if *state.signed_in.read().await {
        if let Ok(resp) = state
            .http
            .get("https://api.worldquantbrain.com/competitions")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(body) = resp.json::<Value>().await {
                    if let Some(results) = body.get("results").and_then(|v| v.as_array()) {
                        if !results.is_empty() {
                            return Json(json!({ "competitions": results }));
                        }
                    }
                }
            }
        }
    }
    Json(json!({ "competitions": state.competitions }))
}

async fn get_goal(State(state): State<Arc<AppState>>) -> Json<ResearchGoal> {
    Json(state.goal.read().await.clone())
}

async fn set_goal(
    State(state): State<Arc<AppState>>,
    Json(next): Json<ResearchGoal>,
) -> (StatusCode, Json<ResearchGoal>) {
    *state.goal.write().await = next.clone();
    (StatusCode::OK, Json(next))
}

async fn list_alphas(State(state): State<Arc<AppState>>) -> Json<Vec<AlphaRecord>> {
    Json(state.alphas.read().await.clone())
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

async fn api_lab_tasks_submittable() -> Json<Value> {
    Json(json!([
        {
            "trialId": 9042,
            "taskId": 1,
            "taskName": "Power Pool — USA TOP3000",
            "number": 1,
            "alphaId": "AL-9042",
            "expression": "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)",
            "sharpe": 2.48,
            "fitness": 1.92,
            "turnover": 0.142,
            "returns": 0.184,
            "drawdown": 0.041,
            "margin": 0.0024,
            "testSharpe": 2.15,
            "testFitness": 1.64,
            "trainSharpe": 2.61,
            "afterCostSharpe": 2.31,
            "longCount": 1420,
            "shortCount": 1390,
            "prodCorrelation": 0.32,
            "submittable": true,
            "pending": false,
            "submitted": false,
            "quick": false,
            "errored": false,
            "failedChecks": [],
            "refusedBy": [],
            "settings": { "region": "USA", "delay": 1, "universe": "TOP3000", "neutralization": "SUBINDUSTRY", "decay": 4, "truncation": 0.08, "maxTrade": "OFF", "maxPosition": "OFF" }
        },
        {
            "trialId": 9039,
            "taskId": 2,
            "taskName": "Regular — USA TOP3000",
            "number": 2,
            "alphaId": "AL-9039",
            "expression": "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)",
            "sharpe": 1.78,
            "fitness": 1.24,
            "turnover": 0.284,
            "returns": 0.132,
            "drawdown": 0.068,
            "margin": 0.0016,
            "testSharpe": 1.54,
            "testFitness": 1.05,
            "trainSharpe": 1.88,
            "afterCostSharpe": 1.49,
            "longCount": 1350,
            "shortCount": 1320,
            "prodCorrelation": 0.58,
            "submittable": true,
            "pending": false,
            "submitted": false,
            "quick": false,
            "errored": false,
            "failedChecks": [],
            "refusedBy": [],
            "settings": { "region": "USA", "delay": 1, "universe": "TOP3000", "neutralization": "INDUSTRY", "decay": 6, "truncation": 0.08, "maxTrade": "OFF", "maxPosition": "OFF" }
        },
        {
            "trialId": 9031,
            "taskId": 2,
            "taskName": "Regular — USA TOP3000",
            "number": 3,
            "alphaId": "AL-9031",
            "expression": "ts_delta(close, 1) * -1",
            "sharpe": 0.84,
            "fitness": 0.39,
            "turnover": 0.886,
            "returns": 0.052,
            "drawdown": 0.112,
            "margin": 0.0005,
            "testSharpe": 0.62,
            "testFitness": 0.28,
            "trainSharpe": 0.91,
            "afterCostSharpe": 0.11,
            "longCount": 1200,
            "shortCount": 1190,
            "prodCorrelation": 0.86,
            "submittable": false,
            "pending": false,
            "submitted": false,
            "quick": false,
            "errored": false,
            "failedChecks": ["LOW_SHARPE", "HIGH_TURNOVER"],
            "refusedBy": ["LOW_SHARPE", "HIGH_TURNOVER"],
            "settings": { "region": "USA", "delay": 1, "universe": "TOP3000", "neutralization": "NONE", "decay": 0, "truncation": 0.08, "maxTrade": "OFF", "maxPosition": "OFF" }
        }
    ]))
}

async fn api_vault() -> Json<Value> {
    Json(json!({
        "backfilling": false,
        "counts": {
            "total": 3,
            "submitted": 0,
            "unsubmitted": 3,
            "withPnl": 3
        },
        "lastSync": null,
        "scopes": [
            {
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "instrument_type": "EQUITY",
                "alphas": 3,
                "scored": 3,
                "best_sharpe": 2.48
            }
        ],
        "tags": ["power-pool", "momentum", "reversion"]
    }))
}

async fn api_vault_alphas_query() -> Json<Value> {
    Json(json!({
        "total": 3,
        "results": [
            {
                "alphaId": "AL-9042",
                "name": "PP Momentum Volatility",
                "expression": "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)",
                "type": "REGULAR",
                "status": "UNSUBMITTED",
                "dateCreated": "2026-12-20T10:15:00Z",
                "dateSubmitted": null,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "neutralization": "SUBINDUSTRY",
                "decay": 4,
                "truncation": 0.08,
                "maxTrade": "OFF",
                "maxPosition": "OFF",
                "operatorCount": 4,
                "classifications": ["POWER_POOL"],
                "tags": ["power-pool"],
                "pyramids": ["Price-Volume"],
                "sharpe": 2.48,
                "fitness": 1.92,
                "turnover": 0.142,
                "returns": 0.184,
                "drawdown": 0.041,
                "margin": 0.0024,
                "calmar": 4.49,
                "trainSharpe": 2.61,
                "testSharpe": 2.15,
                "longCount": 1420,
                "shortCount": 1390,
                "submittable": true,
                "pending": false,
                "hasPnl": true
            },
            {
                "alphaId": "AL-9039",
                "name": "Volume Trend ZScore",
                "expression": "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)",
                "type": "REGULAR",
                "status": "UNSUBMITTED",
                "dateCreated": "2026-12-19T14:20:00Z",
                "dateSubmitted": null,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "neutralization": "INDUSTRY",
                "decay": 6,
                "truncation": 0.08,
                "maxTrade": "OFF",
                "maxPosition": "OFF",
                "operatorCount": 4,
                "classifications": ["REGULAR"],
                "tags": ["momentum"],
                "pyramids": ["Volume"],
                "sharpe": 1.78,
                "fitness": 1.24,
                "turnover": 0.284,
                "returns": 0.132,
                "drawdown": 0.068,
                "margin": 0.0016,
                "calmar": 1.94,
                "trainSharpe": 1.88,
                "testSharpe": 1.54,
                "longCount": 1350,
                "shortCount": 1320,
                "submittable": true,
                "pending": false,
                "hasPnl": true
            },
            {
                "alphaId": "AL-9031",
                "name": "Short Reversion Raw",
                "expression": "ts_delta(close, 1) * -1",
                "type": "REGULAR",
                "status": "UNSUBMITTED",
                "dateCreated": "2026-12-18T09:05:00Z",
                "dateSubmitted": null,
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "neutralization": "NONE",
                "decay": 0,
                "truncation": 0.08,
                "maxTrade": "OFF",
                "maxPosition": "OFF",
                "operatorCount": 1,
                "classifications": [],
                "tags": ["reversion"],
                "pyramids": [],
                "sharpe": 0.84,
                "fitness": 0.39,
                "turnover": 0.886,
                "returns": 0.052,
                "drawdown": 0.112,
                "margin": 0.0005,
                "calmar": 0.46,
                "trainSharpe": 0.91,
                "testSharpe": 0.62,
                "longCount": 1200,
                "shortCount": 1190,
                "submittable": false,
                "pending": false,
                "hasPnl": true
            }
        ]
    }))
}

async fn api_alphas_summary() -> Json<Value> {
    Json(json!({
        "total": 3,
        "submitted": 0,
        "unsubmitted": 3,
        "submittable": 2
    }))
}

async fn api_tag_groups() -> Json<Value> {
    Json(json!({ "groups": [] }))
}

async fn ws_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(handle_socket)
}

async fn handle_socket(mut socket: WebSocket) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(20));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if socket.send(Message::Text(r#"{"topic":"ping"}"#.into())).await.is_err() {
                    break;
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

async fn api_power_pool_correlation() -> Json<Value> {
    Json(json!({
        "ceiling": 0.7,
        "otherAlphas": 1,
        "poolSize": 12,
        "powerPoolAlphas": 2,
        "sharpeEdge": 0.0,
        "withoutPnl": [],
        "scopes": [],
        "rows": [
            {
                "alphaId": "AL-9042",
                "correlation": 0.41,
                "passes": true,
                "unmeasured": false
            },
            {
                "alphaId": "AL-9039",
                "correlation": 0.74,
                "passes": false,
                "unmeasured": false
            }
        ]
    }))
}

async fn api_vault_alpha_detail(Path(alpha_id): Path<String>) -> Json<Value> {
    let (expr, sharpe, fitness, turnover, decay, neut, pp_corr, pass_all): (&str, f64, f64, f64, i32, &str, f64, bool) = match alpha_id.as_str() {
        "AL-9042" => (
            "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)",
            2.48, 1.92, 0.142, 4, "SUBINDUSTRY", 0.41, true,
        ),
        "AL-9039" => (
            "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)",
            1.78, 1.24, 0.284, 6, "INDUSTRY", 0.74, true,
        ),
        _ => (
            "ts_delta(close, 1) * -1",
            0.84, 0.39, 0.886, 0, "NONE", 0.86, false,
        ),
    };
    Json(json!({
        "alphaId": alpha_id,
        "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{alpha_id}"),
        "expression": expr,
        "sharpe": sharpe,
        "settings": {
            "instrumentType": "EQUITY",
            "region": "USA",
            "universe": "TOP3000",
            "delay": 1,
            "decay": decay,
            "neutralization": neut,
            "truncation": 0.08,
            "pasteurization": "ON",
            "unitHandling": "VERIFY",
            "nanHandling": "OFF",
            "maxTrade": "OFF",
            "language": "FASTEXPR",
            "visualization": false
        },
        "checks": [
            { "name": "LOW_SHARPE", "result": if sharpe >= 1.58 { "PASS" } else { "FAIL" }, "limit": 1.58, "value": sharpe },
            { "name": "LOW_FITNESS", "result": if fitness >= 1.0 { "PASS" } else { "FAIL" }, "limit": 1.0, "value": fitness },
            { "name": "HIGH_TURNOVER", "result": if turnover <= 0.7 { "PASS" } else { "FAIL" }, "limit": 0.7, "value": turnover },
            { "name": "LOW_SUB_UNIVERSE_SHARPE", "result": if pass_all { "PASS" } else { "FAIL" }, "limit": 1.12, "value": (sharpe * 0.82 * 100.0).round() / 100.0 },
            { "name": "POWER_POOL_CORRELATION", "result": if pp_corr < 0.7 { "PASS" } else { "WARNING" }, "limit": 0.7, "value": pp_corr }
        ]
    }))
}

async fn api_vault_alpha_pnl(Path(alpha_id): Path<String>) -> Json<Value> {
    let mult = match alpha_id.as_str() {
        "AL-9042" => 1.0,
        "AL-9039" => 0.72,
        _ => 0.25,
    };
    let dates = vec![
        "2026-01-15", "2026-02-15", "2026-03-15", "2026-04-15",
        "2026-05-15", "2026-06-15", "2026-07-15", "2026-08-15",
        "2026-09-15", "2026-10-15", "2026-11-15", "2026-12-15",
    ];
    let base = vec![0.0, 12000.0, 26500.0, 24000.0, 41000.0, 58000.0, 63500.0, 79000.0, 91200.0, 108000.0, 121500.0, 142000.0];
    let pnl: Vec<f64> = base.into_iter().map(|v| v * mult).collect();
    Json(json!({
        "dates": dates,
        "days": 252,
        "pnl": pnl,
        "problem": null
    }))
}

async fn api_alpha_info(Path(alpha_id): Path<String>) -> Json<Value> {
    let (expr, sharpe, fitness, turnover, decay, neut) = match alpha_id.as_str() {
        "AL-9042" => (
            "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)",
            2.48, 1.92, 0.142, 4, "SUBINDUSTRY",
        ),
        "AL-9039" => (
            "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)",
            1.78, 1.24, 0.284, 6, "INDUSTRY",
        ),
        _ => (
            "ts_delta(close, 1) * -1",
            0.84, 0.39, 0.886, 0, "NONE",
        ),
    };
    Json(json!({
        "alphaId": alpha_id,
        "author": "Aman Choudhary",
        "brainUrl": format!("https://platform.worldquantbrain.com/alpha/{alpha_id}"),
        "category": "PRICE_VOLUME",
        "children": [],
        "classifications": if alpha_id == "AL-9042" { vec![json!({"id":"POWER_POOL","name":"Power Pool"})] } else { vec![] },
        "code": expr,
        "color": null,
        "combo": null,
        "dateCreated": "2026-12-20T10:15:00Z",
        "dateModified": "2026-12-20T10:15:00Z",
        "description": null,
        "grade": "EXCELLENT",
        "name": alpha_id,
        "periods": {
            "IS": { "sharpe": sharpe, "fitness": fitness, "turnover": turnover, "returns": 0.184, "drawdown": 0.041, "margin": 0.0024 }
        },
        "pyramidThemes": null,
        "selection": null,
        "settingLabels": {},
        "settings": { "region": "USA", "delay": 1, "universe": "TOP3000", "decay": decay, "neutralization": neut, "truncation": 0.08 },
        "stage": "IS",
        "status": "UNSUBMITTED",
        "tags": [],
        "themes": [],
        "type": "REGULAR"
    }))
}

async fn api_vault_alphas_group() -> Json<Value> {
    Json(json!({ "groups": [] }))
}

async fn api_vault_after_cost() -> Json<Value> {
    Json(json!({ "figures": {} }))
}

async fn api_vault_submittable() -> Json<Value> {
    Json(json!({
        "alphas": [],
        "shortlist": [],
        "nearMissAlphas": [],
        "total": 0
    }))
}

async fn api_alphas_tags() -> Json<Value> {
    Json(json!(["power-pool", "momentum", "reversion"]))
}

async fn api_portfolio_members() -> Json<Value> {
    Json(json!({
        "members": [
            {
                "alphaId": "AL-9039",
                "name": "Volume Trend ZScore",
                "expression": "rank(ts_mean(volume, 5) / ts_mean(volume, 60)) * ts_zscore(returns, 10)",
                "dateSubmitted": "2026-12-19T14:20:00Z",
                "classifications": ["REGULAR"],
                "tags": ["momentum"],
                "pyramids": ["Volume"],
                "categories": ["Price Volume"],
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "investability": "none",
                "neutralization": "INDUSTRY",
                "decay": 6,
                "truncation": 0.08,
                "operatorCount": 4,
                "sharpe": 1.78,
                "fitness": 1.24,
                "turnover": 0.284,
                "returns": 0.132,
                "drawdown": 0.068,
                "margin": 0.0016,
                "prodCorrelation": 0.58,
                "selfCorrelation": 0.42,
                "powerPoolCorrelation": null
            },
            {
                "alphaId": "AL-9042",
                "name": "PP Momentum Volatility",
                "expression": "group_neutralize(ts_rank(ts_delta(close, 5), 21) / ts_std_dev(returns, 21), subindustry)",
                "dateSubmitted": "2026-12-20T10:15:00Z",
                "classifications": ["POWER_POOL"],
                "tags": ["power-pool"],
                "pyramids": ["Price-Volume"],
                "categories": ["Price Volume"],
                "region": "USA",
                "delay": 1,
                "universe": "TOP3000",
                "investability": "none",
                "neutralization": "SUBINDUSTRY",
                "decay": 4,
                "truncation": 0.08,
                "operatorCount": 4,
                "sharpe": 2.48,
                "fitness": 1.92,
                "turnover": 0.142,
                "returns": 0.184,
                "drawdown": 0.041,
                "margin": 0.0024,
                "prodCorrelation": 0.32,
                "selfCorrelation": 0.25,
                "powerPoolCorrelation": 0.41
            }
        ]
    }))
}

async fn api_portfolio_compute() -> Json<Value> {
    let dates = vec![
        "2026-01-15", "2026-02-15", "2026-03-15", "2026-04-15",
        "2026-05-15", "2026-06-15", "2026-07-15", "2026-08-15",
        "2026-09-15", "2026-10-15", "2026-11-15", "2026-12-15",
    ];
    let curve = vec![
        0.0, 14500.0, 31200.0, 28900.0, 49500.0, 68200.0,
        74800.0, 93400.0, 108900.0, 129400.0, 146200.0, 168500.0,
    ];
    let after_cost_curve = vec![
        0.0, 13200.0, 28400.0, 25600.0, 44200.0, 61000.0,
        66400.0, 83100.0, 96800.0, 115200.0, 130100.0, 149800.0,
    ];
    let is_stats = json!({
        "days": 252,
        "sharpe": 2.34,
        "fitness": 1.78,
        "turnover": 0.185,
        "returns": 0.168,
        "drawdown": 0.042,
        "margin": 0.0021,
        "pnl": 168500.0
    });
    let ac_stats = json!({
        "days": 252,
        "sharpe": 2.09,
        "fitness": 1.54,
        "turnover": 0.185,
        "returns": 0.149,
        "drawdown": 0.046,
        "margin": 0.0018,
        "pnl": 149800.0
    });
    Json(json!({
        "alphas": 2,
        "ids": ["AL-9042", "AL-9039"],
        "dates": dates,
        "curve": curve,
        "afterCostCurve": after_cost_curve,
        "correlation": [[1.0, 0.24], [0.24, 1.0]],
        "measuredPairs": 1,
        "missing": [],
        "highest": { "a": "AL-9042", "b": "AL-9039", "correlation": 0.24 },
        "lowest": { "a": "AL-9042", "b": "AL-9039", "correlation": 0.24 },
        "topPairs": [{ "a": "AL-9042", "b": "AL-9039", "correlation": 0.24 }],
        "periods": { "inSample": "2026-01-15 .. 2026-12-15", "train": "2026-01-15 .. 2026-09-15", "test": "2026-09-15 .. 2026-12-15" },
        "stats": { "inSample": is_stats, "train": is_stats, "test": is_stats },
        "afterCost": { "inSample": ac_stats, "train": ac_stats, "test": ac_stats },
        "testStart": "2026-09-15",
        "yearly": [
            {
                "year": 2026,
                "days": 252,
                "sharpe": 2.34,
                "fitness": 1.78,
                "turnover": 0.185,
                "returns": 0.168,
                "drawdown": 0.042,
                "margin": 0.0021,
                "pnl": 168500.0
            }
        ],
        "problem": null
    }))
}

async fn api_catalog_scopes() -> Json<Value> {
    Json(json!([
        {
            "region": "USA",
            "delay": 1,
            "universe": "TOP3000",
            "instrument_type": "EQUITY",
            "fields": 4200,
            "synced_at": "2026-12-24T10:00:00Z"
        }
    ]))
}

async fn api_catalog_size() -> Json<Value> {
    Json(json!({ "used_bytes": 12451840 }))
}

async fn api_catalog_markets() -> Json<Value> {
    Json(json!([
        { "region": "USA", "delay": 1, "universes": ["TOP3000", "TOP1000", "TOP500", "TOP200"] },
        { "region": "GLB", "delay": 1, "universes": ["TOP3000", "MINVOL1M"] },
        { "region": "EUR", "delay": 1, "universes": ["TOP2500", "TOP1200"] },
        { "region": "ASI", "delay": 1, "universes": ["MINVOL1M", "TOP1500"] }
    ]))
}

async fn api_catalog_counts() -> Json<Value> {
    Json(json!({ "datasets": 42, "fields": 4200, "operators": 115 }))
}

async fn api_catalog_stats() -> Json<Value> {
    Json(json!({
        "date_added": [],
        "alpha_count_min": 0,
        "alpha_count_max": 500,
        "coverage_min": 0.5,
        "coverage_median": 0.85,
        "coverage_max": 1.0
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
        if let Some(uid) = body.get("user").and_then(|u| u.get("id")).and_then(|v| v.as_str()) {
            user_id = Some(uid.to_string());
        }
        if let Some(arr) = body.get("permissions").and_then(|v| v.as_array()) {
            perms = arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
    }

    if let Ok(resp) = state
        .http
        .get("https://api.worldquantbrain.com/users/self")
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(u) = resp.json::<Value>().await {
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
        }
    }

    if full_name.is_empty() && !email.is_empty() {
        full_name = email.split('@').next().unwrap_or("Trader").to_string();
    }

    let final_pw = match password_opt {
        Some(p) if !p.is_empty() => Some(p),
        _ => state.password.read().await.clone(),
    };

    *state.signed_in.write().await = true;
    *state.email.write().await = email.clone();
    *state.password.write().await = final_pw.clone();
    *state.user_id.write().await = user_id.clone();
    *state.full_name.write().await = full_name.clone();
    *state.permissions.write().await = perms.clone();
    *state.verification_url.write().await = None;

    write_saved_session(&SavedSession {
        email,
        password: final_pw,
        user_id,
        full_name,
        permissions: perms,
    });
}

async fn api_auth_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> Json<Value> {
    let req_email = req.email.unwrap_or_default().trim().to_string();
    let req_password = req.password.unwrap_or_default();
    let email = if !req_email.is_empty() {
        req_email
    } else {
        state.email.read().await.clone()
    };
    let password = if !req_password.is_empty() {
        req_password
    } else {
        state.password.read().await.clone().unwrap_or_default()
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

    let resp = match state
        .http
        .post("https://api.worldquantbrain.com/authentication")
        .basic_auth(&email, Some(&password))
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            return Json(json!({
                "authenticated": false,
                "email": email,
                "userId": null,
                "fullName": null,
                "detail": format!("Could not reach WorldQuant BRAIN: {err}"),
                "verificationUrl": null
            }));
        }
    };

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
        .map(str::to_string);

    if status.is_success() {
        let body = resp.json::<Value>().await.ok();
        fetch_and_store_brain_session(&state, &email, Some(password), body).await;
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

    if status == reqwest::StatusCode::UNAUTHORIZED && www_auth.contains("persona") {
        let verify_url = location.unwrap_or_else(|| "https://api.worldquantbrain.com/authentication/persona".into());
        let inquiry = verify_url
            .split("inquiry=")
            .nth(1)
            .map(|s| s.split('&').next().unwrap_or(s).to_string())
            .unwrap_or_else(|| verify_url.clone());
        *state.email.write().await = email.clone();
        *state.password.write().await = Some(password);
        *state.verification_url.write().await = Some(verify_url.clone());
        return Json(json!({
            "authenticated": false,
            "email": email,
            "userId": null,
            "fullName": null,
            "detail": "WorldQuant BRAIN requires persona verification.",
            "verificationUrl": verify_url,
            "inquiry": inquiry
        }));
    }

    let err_body = resp.json::<Value>().await.ok();
    let detail = err_body
        .as_ref()
        .and_then(|v| v.get("detail").and_then(|d| d.as_str()))
        .unwrap_or("That email and password were not accepted by WorldQuant BRAIN.")
        .to_string();

    Json(json!({
        "authenticated": false,
        "email": email,
        "userId": null,
        "fullName": null,
        "detail": detail,
        "verificationUrl": null
    }))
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

async fn api_auth_logout(State(state): State<Arc<AppState>>) -> Json<Value> {
    let _ = state
        .http
        .delete("https://api.worldquantbrain.com/authentication")
        .send()
        .await;
    *state.signed_in.write().await = false;
    *state.password.write().await = None;
    *state.user_id.write().await = None;
    *state.permissions.write().await = vec![];
    *state.verification_url.write().await = None;
    let email = state.email.read().await.clone();
    write_saved_session(&SavedSession {
        email: email.clone(),
        password: None,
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

async fn api_settings_options() -> Json<Value> {
    Json(json!({
        "fields": {},
        "missing": [],
        "problems": []
    }))
}

async fn api_catalog_facets() -> Json<Value> {
    Json(json!({
        "availability": {
            "fast_d1": 0,
            "region_agnostic": 0,
            "region_exclusive": 0
        },
        "categories": [],
        "datasets": [],
        "date_added": [],
        "subcategories": [],
        "types": []
    }))
}

async fn api_catalog_fields() -> Json<Value> {
    Json(json!({
        "limit": 100,
        "offset": 0,
        "results": [],
        "total": 0
    }))
}

async fn api_catalog_datasets() -> Json<Value> {
    Json(json!([]))
}

async fn api_catalog_tree() -> Json<Value> {
    Json(json!({
        "categories": [],
        "subcategories": [],
        "datasets": []
    }))
}

async fn api_catalog_pyramids() -> Json<Value> {
    Json(json!({
        "period": "2026-Q4",
        "periods": ["2026-Q4", "2026-Q3"],
        "alphasPerPyramid": 3,
        "categories": [],
        "columns": [],
        "cells": []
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
