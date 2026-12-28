//! Multi-provider LLM registry and per-model request budgets.
//!
//! Providers are presets: a base URL, a starter model list and how the
//! provider is spoken to (Gemini's native API, or the OpenAI-compatible
//! chat-completions shape almost everyone else offers, including a local
//! Ollama). The base URL and the model list are only starting points —
//! the user can point a key at a different base URL and set up any model
//! ID the provider accepts.
//!
//! Budgets are per key *and* per model: each configured model carries a
//! requests-per-minute and requests-per-day limit plus the time zone in
//! which its day resets. Daily counts and request timestamps persist in
//! SQLite (`llm_usage`, `llm_request_events`), so the budget survives a
//! restart. A request is counted when it is dispatched, because the
//! provider counts it too, whether or not it answers.
//!
//! API keys themselves never live here: they stay in the encrypted
//! secret store (see `secrets.rs`) and are only handed to the HTTP call
//! in `lib.rs`.

use chrono::{DateTime, NaiveDate, TimeZone};
use serde_json::{Value, json};
use sqlx::SqlitePool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    /// Google's `generateContent` API.
    GeminiNative,
    /// `POST {base}/chat/completions` with a bearer key (or none, locally).
    OpenAiCompat,
    /// Anthropic's `/v1/messages` API (`x-api-key` + `anthropic-version`).
    Anthropic,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub kind: ProviderKind,
    /// Billed per use, so the UI asks for a daily cap when a key is added.
    pub paid: bool,
    pub requires_key: bool,
    pub key_hint: &'static str,
    pub limits_url: &'static str,
    pub onboarding_url: &'static str,
    pub tier_note: &'static str,
    /// Starter model IDs. Editable in practice: any ID can be set up.
    pub models: &'static [&'static str],
    /// Local guardrails prefilled when a model is set up. These are
    /// AlphaLAB's own stopping points, not a claim about the account's
    /// real limits — the user copies those from the provider.
    pub default_rpm: i64,
    pub default_rpd: i64,
    pub default_tpd: Option<i64>,
    pub reset_timezone: &'static str,
}

pub const PROVIDERS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "gemini",
        label: "Google AI Studio",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        kind: ProviderKind::GeminiNative,
        paid: false,
        requires_key: true,
        key_hint: "AIza...",
        limits_url: "https://ai.google.dev/gemini-api/docs/rate-limits",
        onboarding_url: "https://aistudio.google.com/apikey",
        tier_note: "Free tier available; no card needed.",
        models: &[
            "gemini-2.5-flash",
            "gemini-2.5-flash-lite",
            "gemini-3-flash-preview",
            "gemini-2.5-pro",
        ],
        default_rpm: 15,
        default_rpd: 1500,
        default_tpd: Some(1_000_000),
        reset_timezone: "America/Los_Angeles",
    },
    ProviderPreset {
        id: "groq",
        label: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "gsk_...",
        limits_url: "https://console.groq.com/docs/rate-limits",
        onboarding_url: "https://console.groq.com/keys",
        tier_note: "Free tier available; no card needed.",
        models: &[
            "llama-3.3-70b-versatile",
            "llama-3.1-8b-instant",
            "openai/gpt-oss-120b",
        ],
        default_rpm: 30,
        default_rpd: 14400,
        default_tpd: Some(500_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "cerebras",
        label: "Cerebras",
        base_url: "https://api.cerebras.ai/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "csk-...",
        limits_url: "https://inference-docs.cerebras.ai/support/rate-limits",
        onboarding_url: "https://cloud.cerebras.ai/",
        tier_note: "Free tier available; fast inference.",
        models: &["llama-3.3-70b", "qwen-3-32b", "llama3.1-8b"],
        default_rpm: 30,
        default_rpd: 14400,
        default_tpd: Some(1_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "sk-or-...",
        limits_url: "https://openrouter.ai/docs/api-reference/limits",
        onboarding_url: "https://openrouter.ai/keys",
        tier_note: "Free models are available; other models are billed to your OpenRouter balance.",
        models: &[
            "openrouter/free",
            "meta-llama/llama-3.3-70b-instruct:free",
            "deepseek/deepseek-chat-v3-0324:free",
        ],
        default_rpm: 20,
        default_rpd: 200,
        default_tpd: Some(500_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "nvidia",
        label: "NVIDIA NIM",
        base_url: "https://integrate.api.nvidia.com/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "nvapi-...",
        limits_url: "https://build.nvidia.com/",
        onboarding_url: "https://build.nvidia.com/settings/api-keys",
        tier_note: "Free developer credits available.",
        models: &[
            "meta/llama-3.3-70b-instruct",
            "qwen/qwen2.5-coder-32b-instruct",
            "deepseek-ai/deepseek-r1",
        ],
        default_rpm: 40,
        default_rpd: 1000,
        default_tpd: Some(1_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "mistral",
        label: "Mistral",
        base_url: "https://api.mistral.ai/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "...",
        limits_url: "https://docs.mistral.ai/deployment/laplateforme/tier/",
        onboarding_url: "https://console.mistral.ai/api-keys/",
        tier_note: "Free Experiment tier available.",
        models: &[
            "mistral-small-latest",
            "codestral-latest",
            "mistral-large-latest",
        ],
        default_rpm: 30,
        default_rpd: 1000,
        default_tpd: Some(1_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "huggingface",
        label: "Hugging Face",
        base_url: "https://router.huggingface.co/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: true,
        key_hint: "hf_...",
        limits_url: "https://huggingface.co/docs/inference-providers/pricing",
        onboarding_url: "https://huggingface.co/settings/tokens",
        tier_note: "Free monthly inference credits available.",
        models: &[
            "Qwen/Qwen2.5-Coder-32B-Instruct",
            "meta-llama/Llama-3.3-70B-Instruct",
        ],
        default_rpm: 30,
        default_rpd: 1000,
        default_tpd: Some(500_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama · on this computer",
        base_url: "http://127.0.0.1:11434/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: false,
        key_hint: "No key needed",
        limits_url: "https://github.com/ollama/ollama/blob/main/docs/faq.md",
        onboarding_url: "https://ollama.com/download",
        tier_note: "Runs on your own computer: no account, no key, and nothing leaves it. \
                    Install Ollama, pull a model, and connect.",
        models: &["llama3.1", "qwen2.5-coder:14b", "mistral", "gemma3"],
        // A local model has no provider limit; these are generous local
        // guardrails the user can lower or raise per model.
        default_rpm: 600,
        default_rpd: 100_000,
        default_tpd: None,
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: true,
        requires_key: true,
        key_hint: "sk-...",
        limits_url: "https://platform.openai.com/settings/organization/limits",
        onboarding_url: "https://platform.openai.com/api-keys",
        tier_note: "Billed per use to your OpenAI account. AlphaLAB stops at the daily cap \
                    you set for the key.",
        models: &["gpt-4o-mini", "gpt-4.1-mini", "gpt-4o"],
        default_rpm: 60,
        default_rpd: 1000,
        default_tpd: Some(2_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "anthropic",
        label: "Anthropic Claude",
        base_url: "https://api.anthropic.com/v1",
        kind: ProviderKind::Anthropic,
        paid: true,
        requires_key: true,
        key_hint: "sk-ant-...",
        limits_url: "https://docs.anthropic.com/en/api/rate-limits",
        onboarding_url: "https://console.anthropic.com/settings/keys",
        tier_note: "Billed per use to your Anthropic account. AlphaLAB stops at the daily cap \
                    you set for the key.",
        models: &["claude-sonnet-4-20250514", "claude-3-5-haiku-latest"],
        default_rpm: 50,
        default_rpd: 1000,
        default_tpd: Some(2_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "together",
        label: "Together AI",
        base_url: "https://api.together.xyz/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: true,
        requires_key: true,
        key_hint: "...",
        limits_url: "https://docs.together.ai/docs/rate-limits",
        onboarding_url: "https://api.together.xyz/settings/api-keys",
        tier_note: "Billed per use to your Together account. AlphaLAB stops at the daily \
                    cap you set for the key.",
        models: &[
            "meta-llama/Llama-3.3-70B-Instruct-Turbo",
            "deepseek-ai/DeepSeek-V3",
            "Qwen/Qwen2.5-Coder-32B-Instruct",
        ],
        default_rpm: 60,
        default_rpd: 1000,
        default_tpd: Some(2_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        kind: ProviderKind::OpenAiCompat,
        paid: true,
        requires_key: true,
        key_hint: "sk-...",
        limits_url: "https://api-docs.deepseek.com/quick_start/rate_limit",
        onboarding_url: "https://platform.deepseek.com/api_keys",
        tier_note: "Billed per use to your DeepSeek account. AlphaLAB stops at the daily \
                    cap you set for the key.",
        models: &["deepseek-chat", "deepseek-reasoner"],
        default_rpm: 60,
        default_rpd: 1000,
        default_tpd: Some(2_000_000),
        reset_timezone: "UTC",
    },
    ProviderPreset {
        id: "custom",
        label: "Third-Party Provider",
        base_url: "",
        kind: ProviderKind::OpenAiCompat,
        paid: false,
        requires_key: false,
        key_hint: "Optional for local endpoints",
        limits_url: "",
        onboarding_url: "",
        tier_note: "Any OpenAI-compatible endpoint: LM Studio, a self-hosted server, or \
                    a third-party provider's compatible API. Set its base URL and API key to fetch models.",
        models: &[],
        default_rpm: 60,
        default_rpd: 10_000,
        default_tpd: None,
        reset_timezone: "UTC",
    },
];

pub fn preset(provider_id: &str) -> Option<&'static ProviderPreset> {
    PROVIDERS.iter().find(|p| p.id == provider_id)
}

pub fn provider_label(provider_id: &str) -> String {
    preset(provider_id)
        .map(|p| p.label.to_string())
        .unwrap_or_else(|| provider_id.to_string())
}

/// Why a stored key/model can never run, if so (unknown provider id from
/// an older version). Kept visible so the user can remove it.
pub fn retired_note(provider_id: &str) -> Option<String> {
    preset(provider_id).is_none().then(|| {
        format!("{provider_id} is not a provider AlphaLAB knows any more, so this is never used.")
    })
}

pub fn provider_json(p: &ProviderPreset) -> Value {
    json!({
        "id": p.id,
        "label": p.label,
        "keyHint": p.key_hint,
        "limitsUrl": p.limits_url,
        "onboardingUrl": p.onboarding_url,
        "paid": p.paid,
        "tierNote": p.tier_note,
        "baseUrl": p.base_url,
        "models": p.models,
        "requiresKey": p.requires_key,
        "kind": match p.kind {
            ProviderKind::GeminiNative => "gemini",
            ProviderKind::OpenAiCompat => "openai-compatible",
            ProviderKind::Anthropic => "anthropic",
        },
        "defaultRpm": p.default_rpm,
        "defaultRpd": p.default_rpd,
        "defaultTokensPerDay": p.default_tpd,
        "resetTimezone": p.reset_timezone,
    })
}

/// One model the user set up, with the limits they gave it. Limits apply
/// to each key in full: a second key doubles the day's allowance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConfig {
    pub provider: String,
    pub id: String,
    pub rpm: i64,
    pub rpd: i64,
    pub reset_timezone: String,
    pub max_prompt_tokens: Option<i64>,
}

impl ModelConfig {
    /// `provider/model` — the model half may itself contain slashes
    /// (OpenRouter, Together), so refs split on the first slash only.
    pub fn reference(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "provider": self.provider,
            "ref": self.reference(),
            "rpm": self.rpm,
            "rpd": self.rpd,
            "requestsPerMinute": self.rpm,
            "requestsPerDay": self.rpd,
            "resetTimezone": self.reset_timezone,
            "maxPromptTokens": self.max_prompt_tokens,
            "retired": retired_note(&self.provider),
        })
    }

    /// Guardrail config for a model that was named but never set up
    /// (a legacy custom connection, the old Gemini default).
    pub fn synthesized(provider: &str, id: &str) -> Self {
        let p = preset(provider);
        Self {
            provider: provider.to_string(),
            id: id.to_string(),
            rpm: p.map(|p| p.default_rpm).unwrap_or(60),
            rpd: p.map(|p| p.default_rpd).unwrap_or(1000),
            reset_timezone: p
                .map(|p| p.reset_timezone.to_string())
                .unwrap_or_else(|| "UTC".into()),
            max_prompt_tokens: None,
        }
    }
}

/// The non-secret facts about a stored key that selection needs.
#[derive(Debug, Clone)]
pub struct KeyInfo {
    pub id: usize,
    pub provider: String,
    pub enabled: bool,
    pub daily_limit: Option<i64>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub has_key: bool,
}

impl KeyInfo {
    /// Could this key answer at all, ignoring budget?
    pub fn usable(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(p) = preset(&self.provider) else {
            return false;
        };
        if p.requires_key && !self.has_key {
            return false;
        }
        // A custom connection is only real once it has an endpoint.
        if self.provider == "custom" && self.base_url.as_deref().is_none_or(|u| u.trim().is_empty())
        {
            return false;
        }
        true
    }

    pub fn resolved_base_url(&self) -> String {
        if let Some(url) = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            return url.trim_end_matches('/').to_string();
        }
        preset(&self.provider)
            .map(|p| p.base_url.trim_end_matches('/').to_string())
            .unwrap_or_default()
    }
}

/// One concrete way to answer: this key, this model, this endpoint.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub key_id: usize,
    pub provider: String,
    pub model: ModelConfig,
    pub base_url: String,
    pub kind: ProviderKind,
    pub daily_limit: Option<i64>,
}

impl Candidate {
    pub fn reference(&self) -> String {
        self.model.reference()
    }
}

/// Split a model hint into (provider, model). Hints arrive as a ref
/// (`groq/llama-3.3-70b-versatile`, `openrouter/meta-llama/...:free`),
/// a bare model ID, or nothing (automatic).
pub fn parse_hint(hint: Option<&str>, models: &[ModelConfig]) -> Option<(String, String)> {
    let hint = hint.map(str::trim).filter(|h| !h.is_empty())?;
    if let Some((provider, model)) = hint.split_once('/')
        && !model.is_empty()
        && (preset(provider).is_some() || models.iter().any(|m| m.provider == provider))
    {
        return Some((provider.to_string(), model.to_string()));
    }
    if let Some(m) = models.iter().find(|m| m.id == hint) {
        return Some((m.provider.clone(), m.id.clone()));
    }
    // A bare Gemini model ID still means Gemini, as it always has.
    if hint.contains("gemini") {
        return Some(("gemini".to_string(), hint.to_string()));
    }
    None
}

/// Ordered ways to answer a request. An explicit model choice restricts
/// the list to that provider/model (every enabled key for it, so a
/// second key is a fallback); automatic walks the set-up models in
/// order, then the legacy connections (custom endpoint, Gemini key)
/// that predate model setup.
pub fn candidates(keys: &[KeyInfo], models: &[ModelConfig], hint: Option<&str>) -> Vec<Candidate> {
    let usable: Vec<&KeyInfo> = keys.iter().filter(|k| k.usable()).collect();
    let mut out: Vec<Candidate> = Vec::new();
    let push = |key: &KeyInfo, model: ModelConfig, out: &mut Vec<Candidate>| {
        if out
            .iter()
            .any(|c: &Candidate| c.key_id == key.id && c.model == model)
        {
            return;
        }
        let kind = preset(&key.provider)
            .map(|p| p.kind)
            .unwrap_or(ProviderKind::OpenAiCompat);
        out.push(Candidate {
            key_id: key.id,
            provider: key.provider.clone(),
            model,
            base_url: key.resolved_base_url(),
            kind,
            daily_limit: key.daily_limit,
        });
    };

    if let Some((provider, model_id)) = parse_hint(hint, models) {
        let config = models
            .iter()
            .find(|m| m.provider == provider && m.id == model_id)
            .cloned()
            .unwrap_or_else(|| ModelConfig::synthesized(&provider, &model_id));
        for key in usable.iter().filter(|k| k.provider == provider) {
            push(key, config.clone(), &mut out);
        }
        return out;
    }

    for model in models {
        if retired_note(&model.provider).is_some() {
            continue;
        }
        for key in usable.iter().filter(|k| k.provider == model.provider) {
            push(key, model.clone(), &mut out);
        }
    }
    // Legacy connections with a model named on the key itself.
    for key in &usable {
        if let Some(model_id) = key
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            let config = models
                .iter()
                .find(|m| m.provider == key.provider && m.id == model_id)
                .cloned()
                .unwrap_or_else(|| ModelConfig::synthesized(&key.provider, model_id));
            push(key, config, &mut out);
        }
    }
    // A Gemini key with no model set up keeps the old default.
    for key in usable.iter().filter(|k| k.provider == "gemini") {
        push(
            key,
            ModelConfig::synthesized("gemini", "gemini-3-flash-preview"),
            &mut out,
        );
    }
    out
}

pub fn has_access(keys: &[KeyInfo], models: &[ModelConfig]) -> bool {
    !candidates(keys, models, None).is_empty()
}

/// Honest explanation when nothing can answer.
pub fn no_access_message(keys: &[KeyInfo], hint: Option<&str>) -> String {
    if let Some(hint) = hint.map(str::trim).filter(|h| !h.is_empty())
        && let Some((provider, _)) = parse_hint(Some(hint), &[])
    {
        return format!(
            "No enabled {} connection is configured for {hint}. Add one in AI settings \
             first — nothing was generated.",
            provider_label(&provider)
        );
    }
    if keys.iter().any(|k| k.usable()) {
        return "The configured AI connection has no model set up yet. Set one up in AI \
                settings — nothing was generated."
            .into();
    }
    "No AI provider is connected. Add a Gemini, Groq, OpenRouter, OpenAI, Together or \
     DeepSeek key, connect a local Ollama, or set a custom endpoint in AI settings \
     first — nothing was generated."
        .into()
}

// ---------------------------------------------------------------------------
// Time zones and budget arithmetic (pure, fixture-tested)
// ---------------------------------------------------------------------------

pub fn valid_timezone(name: &str) -> bool {
    name.parse::<chrono_tz::Tz>().is_ok()
}

fn timezone(name: &str) -> chrono_tz::Tz {
    name.parse().unwrap_or(chrono_tz::UTC)
}

/// The quota day (`YYYY-MM-DD`) an instant falls in, in the model's
/// reset time zone.
pub fn quota_day(reset_timezone: &str, epoch_secs: i64) -> String {
    let tz = timezone(reset_timezone);
    DateTime::from_timestamp(epoch_secs, 0)
        .map(|dt| dt.with_timezone(&tz).format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".into())
}

/// Seconds until the model's day turns over (midnight in its time zone).
pub fn seconds_until_reset(reset_timezone: &str, epoch_secs: i64) -> i64 {
    let tz = timezone(reset_timezone);
    let Some(now) = DateTime::from_timestamp(epoch_secs, 0).map(|dt| dt.with_timezone(&tz)) else {
        return 86_400;
    };
    let tomorrow: NaiveDate = now.date_naive() + chrono::Duration::days(1);
    let midnight = tomorrow.and_hms_opt(0, 0, 0).expect("midnight exists");
    let reset = tz
        .from_local_datetime(&midnight)
        .earliest()
        .map(|dt| dt.timestamp())
        .unwrap_or(epoch_secs + 86_400);
    (reset - epoch_secs).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Headroom {
    pub allowed_today: i64,
    pub remaining_today: i64,
    pub remaining_minute: i64,
    /// Set when the budget stops the request: how long to wait, and why.
    pub retry_after_secs: Option<i64>,
    pub exhausted: Option<&'static str>,
}

impl Headroom {
    pub fn available(&self) -> bool {
        self.retry_after_secs.is_none()
    }
}

/// Budget for one key+model. `daily_limit` is the key's own cap (paid
/// keys); whichever of cap and model RPD is lower wins. The minute
/// window is rolling: `minute_retry_after` is when the oldest request
/// in the last 60 seconds leaves the window.
pub fn evaluate(
    model: &ModelConfig,
    daily_limit: Option<i64>,
    used_today: i64,
    used_minute: i64,
    minute_retry_after: i64,
    reset_in_secs: i64,
) -> Headroom {
    let allowed_today = daily_limit
        .map_or(model.rpd, |cap| cap.min(model.rpd))
        .max(0);
    let remaining_today = (allowed_today - used_today).max(0);
    let remaining_minute = (model.rpm - used_minute).max(0);
    let (retry_after_secs, exhausted) = if remaining_today == 0 {
        (Some(reset_in_secs.max(1)), Some("day"))
    } else if remaining_minute == 0 {
        (Some(minute_retry_after.clamp(1, 60)), Some("minute"))
    } else {
        (None, None)
    };
    Headroom {
        allowed_today,
        remaining_today,
        remaining_minute,
        retry_after_secs,
        exhausted,
    }
}

// ---------------------------------------------------------------------------
// Response parsing (fixture-tested; no live calls in tests)
// ---------------------------------------------------------------------------

pub fn parse_openai_compat(value: &Value) -> Option<(String, i64)> {
    let content = &value["choices"][0]["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        // Some providers return content as an array of parts.
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => return None,
    };
    if text.trim().is_empty() {
        return None;
    }
    let tokens = value["usage"]["total_tokens"].as_i64().unwrap_or(0);
    Some((text, tokens))
}

pub fn parse_gemini(value: &Value) -> Option<(String, i64)> {
    let parts = value["candidates"][0]["content"]["parts"].as_array()?;
    let text: String = parts
        .iter()
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    if text.trim().is_empty() {
        return None;
    }
    let tokens = value["usageMetadata"]["totalTokenCount"]
        .as_i64()
        .unwrap_or(0);
    Some((text, tokens))
}

pub fn parse_anthropic(value: &Value) -> Option<(String, i64)> {
    let text = value["content"]
        .as_array()?
        .iter()
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    if text.trim().is_empty() {
        return None;
    }
    let in_tok = value["usage"]["input_tokens"].as_i64().unwrap_or(0);
    let out_tok = value["usage"]["output_tokens"].as_i64().unwrap_or(0);
    Some((text, in_tok + out_tok))
}

/// Model IDs from an OpenAI-compatible `GET /models` reply.
pub fn parse_model_list(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = value["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    ids
}

// ---------------------------------------------------------------------------
// Persistence: configured models, daily usage, minute window
// ---------------------------------------------------------------------------

pub async fn load_models(pool: &SqlitePool) -> Vec<ModelConfig> {
    let rows: Vec<(String, String, i64, i64, String, Option<i64>)> = sqlx::query_as(
        "SELECT provider, model, requests_per_minute, requests_per_day, \
                reset_timezone, max_prompt_tokens \
         FROM llm_models ORDER BY provider, model",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(
            |(provider, id, rpm, rpd, reset_timezone, max_prompt_tokens)| ModelConfig {
                provider,
                id,
                rpm,
                rpd,
                reset_timezone,
                max_prompt_tokens,
            },
        )
        .collect()
}

pub async fn upsert_model(pool: &SqlitePool, model: &ModelConfig) {
    let _ = sqlx::query(
        "INSERT INTO llm_models (provider, model, requests_per_minute, \
                requests_per_day, reset_timezone, max_prompt_tokens) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(provider, model) DO UPDATE SET \
            requests_per_minute = excluded.requests_per_minute, \
            requests_per_day = excluded.requests_per_day, \
            reset_timezone = excluded.reset_timezone, \
            max_prompt_tokens = excluded.max_prompt_tokens",
    )
    .bind(&model.provider)
    .bind(&model.id)
    .bind(model.rpm)
    .bind(model.rpd)
    .bind(&model.reset_timezone)
    .bind(model.max_prompt_tokens)
    .execute(pool)
    .await;
}

pub async fn delete_model(pool: &SqlitePool, provider: &str, model: &str) {
    let _ = sqlx::query("DELETE FROM llm_models WHERE provider = ?1 AND model = ?2")
        .bind(provider)
        .bind(model)
        .execute(pool)
        .await;
}

pub async fn delete_all_models(pool: &SqlitePool) {
    let _ = sqlx::query("DELETE FROM llm_models").execute(pool).await;
}

/// Count one dispatched request against the day and the minute window.
pub async fn record_request(
    pool: &SqlitePool,
    key_id: usize,
    model: &ModelConfig,
    epoch_secs: i64,
) {
    let day = quota_day(&model.reset_timezone, epoch_secs);
    let _ = sqlx::query(
        "INSERT INTO llm_usage (key_id, provider, model, day, requests, tokens, last_request_at) \
         VALUES (?1, ?2, ?3, ?4, 1, 0, ?5) \
         ON CONFLICT(key_id, provider, model, day) DO UPDATE SET \
            requests = requests + 1, last_request_at = excluded.last_request_at",
    )
    .bind(key_id as i64)
    .bind(&model.provider)
    .bind(&model.id)
    .bind(&day)
    .bind(epoch_secs)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "INSERT INTO llm_request_events (key_id, provider, model, at_epoch) VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(key_id as i64)
    .bind(&model.provider)
    .bind(&model.id)
    .bind(epoch_secs)
    .execute(pool)
    .await;
    // Events only serve the rolling minute; keep two days for headroom.
    let _ = sqlx::query("DELETE FROM llm_request_events WHERE at_epoch < ?1")
        .bind(epoch_secs - 2 * 86_400)
        .execute(pool)
        .await;
}

/// Add the tokens a reply reported (0 when the provider reports none).
pub async fn record_tokens(
    pool: &SqlitePool,
    key_id: usize,
    model: &ModelConfig,
    epoch_secs: i64,
    tokens: i64,
) {
    if tokens <= 0 {
        return;
    }
    let day = quota_day(&model.reset_timezone, epoch_secs);
    let _ = sqlx::query(
        "UPDATE llm_usage SET tokens = tokens + ?5 \
         WHERE key_id = ?1 AND provider = ?2 AND model = ?3 AND day = ?4",
    )
    .bind(key_id as i64)
    .bind(&model.provider)
    .bind(&model.id)
    .bind(&day)
    .bind(tokens)
    .execute(pool)
    .await;
}

pub struct Usage {
    pub used_today: i64,
    pub tokens_today: i64,
    pub used_minute: i64,
    pub minute_retry_after: i64,
}

pub async fn usage(
    pool: &SqlitePool,
    key_id: usize,
    model: &ModelConfig,
    epoch_secs: i64,
) -> Usage {
    let day = quota_day(&model.reset_timezone, epoch_secs);
    let daily: Option<(i64, i64)> = sqlx::query_as(
        "SELECT requests, tokens FROM llm_usage \
         WHERE key_id = ?1 AND provider = ?2 AND model = ?3 AND day = ?4",
    )
    .bind(key_id as i64)
    .bind(&model.provider)
    .bind(&model.id)
    .bind(&day)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let minute: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT COUNT(*), MIN(at_epoch) FROM llm_request_events \
         WHERE key_id = ?1 AND provider = ?2 AND model = ?3 AND at_epoch > ?4",
    )
    .bind(key_id as i64)
    .bind(&model.provider)
    .bind(&model.id)
    .bind(epoch_secs - 60)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (used_minute, oldest) = minute.unwrap_or((0, None));
    Usage {
        used_today: daily.map(|d| d.0).unwrap_or(0),
        tokens_today: daily.map(|d| d.1).unwrap_or(0),
        used_minute,
        minute_retry_after: oldest
            .map(|at| (at + 60 - epoch_secs).clamp(1, 60))
            .unwrap_or(60),
    }
}

pub async fn headroom(
    pool: &SqlitePool,
    key_id: usize,
    daily_limit: Option<i64>,
    model: &ModelConfig,
    epoch_secs: i64,
) -> (Headroom, Usage) {
    let usage = usage(pool, key_id, model, epoch_secs).await;
    let headroom = evaluate(
        model,
        daily_limit,
        usage.used_today,
        usage.used_minute,
        usage.minute_retry_after,
        seconds_until_reset(&model.reset_timezone, epoch_secs),
    );
    (headroom, usage)
}

/// Budget rows for the API/UI: one per set-up model that has at least
/// one usable key, summed across those keys.
pub async fn budget_rows(
    pool: &SqlitePool,
    keys: &[KeyInfo],
    models: &[ModelConfig],
    epoch_secs: i64,
) -> Vec<Value> {
    let mut rows = Vec::new();
    for model in models {
        let model_keys: Vec<&KeyInfo> = keys
            .iter()
            .filter(|k| k.usable() && k.provider == model.provider)
            .collect();
        if model_keys.is_empty() {
            continue;
        }
        let mut allowed = 0i64;
        let mut remaining = 0i64;
        let mut remaining_minute = 0i64;
        let mut used = 0i64;
        for key in &model_keys {
            let (h, u) = headroom(pool, key.id, key.daily_limit, model, epoch_secs).await;
            allowed += h.allowed_today;
            remaining += h.remaining_today;
            remaining_minute += h.remaining_minute;
            used += u.used_today;
        }
        rows.push(json!({
            "ref": model.reference(),
            "provider": model.provider,
            "model": model.id,
            "allowedToday": allowed,
            "remainingToday": remaining,
            "usedToday": used,
            "remainingMinute": remaining_minute,
            "rpm": model.rpm,
            "rpd": model.rpd,
            "resetInSeconds": seconds_until_reset(&model.reset_timezone, epoch_secs),
            "resetTimezone": model.reset_timezone,
        }));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: usize, provider: &str) -> KeyInfo {
        KeyInfo {
            id,
            provider: provider.into(),
            enabled: true,
            daily_limit: None,
            base_url: None,
            model: None,
            has_key: true,
        }
    }

    #[test]
    fn registry_covers_major_providers_and_keyless_ollama() {
        for id in [
            "gemini",
            "openai",
            "openrouter",
            "groq",
            "together",
            "deepseek",
            "ollama",
            "custom",
        ] {
            let p = preset(id).unwrap_or_else(|| panic!("{id} missing"));
            assert!(!p.label.is_empty());
            if id != "custom" {
                assert!(p.base_url.starts_with("http"), "{id} base url");
                assert!(!p.models.is_empty(), "{id} starter models");
            }
        }
        let ollama = preset("ollama").unwrap();
        assert!(!ollama.requires_key);
        assert_eq!(ollama.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(preset("gemini").unwrap().kind, ProviderKind::GeminiNative);
        assert!(preset("openai").unwrap().paid);
        assert!(preset("nope").is_none());
        assert!(retired_note("nope").is_some());
        assert!(retired_note("groq").is_none());
    }

    #[test]
    fn hint_parsing_handles_refs_with_slashes_and_bare_ids() {
        let models = vec![ModelConfig::synthesized("groq", "llama-3.3-70b-versatile")];
        assert_eq!(
            parse_hint(Some("groq/llama-3.3-70b-versatile"), &models),
            Some(("groq".into(), "llama-3.3-70b-versatile".into()))
        );
        // OpenRouter model IDs contain slashes of their own.
        assert_eq!(
            parse_hint(
                Some("openrouter/meta-llama/llama-3.3-70b-instruct:free"),
                &[]
            ),
            Some((
                "openrouter".into(),
                "meta-llama/llama-3.3-70b-instruct:free".into()
            ))
        );
        assert_eq!(
            parse_hint(Some("llama-3.3-70b-versatile"), &models),
            Some(("groq".into(), "llama-3.3-70b-versatile".into()))
        );
        assert_eq!(
            parse_hint(Some("gemini-3-flash-preview"), &[]),
            Some(("gemini".into(), "gemini-3-flash-preview".into()))
        );
        assert_eq!(parse_hint(None, &models), None);
        assert_eq!(parse_hint(Some("  "), &models), None);
        assert_eq!(parse_hint(Some("unknown-thing"), &models), None);
    }

    #[test]
    fn explicit_choice_restricts_to_that_provider_and_model() {
        let keys = vec![key(1, "groq"), key(2, "groq"), key(3, "gemini")];
        let models = vec![
            ModelConfig::synthesized("groq", "llama-3.3-70b-versatile"),
            ModelConfig::synthesized("gemini", "gemini-3-flash-preview"),
        ];
        let picked = candidates(&keys, &models, Some("groq/llama-3.3-70b-versatile"));
        assert_eq!(picked.len(), 2, "both Groq keys, no Gemini");
        assert!(picked.iter().all(|c| c.provider == "groq"));
        assert_eq!(picked[0].base_url, "https://api.groq.com/openai/v1");
    }

    #[test]
    fn automatic_walks_models_then_legacy_connections() {
        let mut custom = key(9, "custom");
        custom.has_key = false;
        custom.base_url = Some("http://127.0.0.1:1234/v1/".into());
        custom.model = Some("local-model".into());
        let keys = vec![key(1, "gemini"), custom];
        // No models set up: legacy custom first (key order), Gemini default after.
        let picked = candidates(&keys, &[], None);
        let refs: Vec<String> = picked.iter().map(|c| c.reference()).collect();
        assert_eq!(
            refs,
            vec![
                "custom/local-model".to_string(),
                "gemini/gemini-3-flash-preview".to_string()
            ]
        );
        assert_eq!(picked[0].base_url, "http://127.0.0.1:1234/v1");
        assert!(has_access(&keys, &[]));
    }

    #[test]
    fn unusable_keys_never_become_candidates() {
        let mut no_key = key(1, "openai");
        no_key.has_key = false;
        let mut disabled = key(2, "groq");
        disabled.enabled = false;
        let mut ollama = key(3, "ollama");
        ollama.has_key = false;
        ollama.model = Some("llama3.1".into());
        let keys = vec![no_key, disabled, ollama];
        let picked = candidates(&keys, &[], None);
        assert_eq!(picked.len(), 1, "keyless Ollama still answers");
        assert_eq!(picked[0].provider, "ollama");
        assert!(!has_access(&keys[..2], &[]));
        assert!(no_access_message(&keys[..2], None).contains("Ollama"));
    }

    #[test]
    fn base_url_override_wins_over_preset() {
        let mut k = key(1, "openai");
        k.base_url = Some("https://proxy.example.test/v1/".into());
        assert_eq!(k.resolved_base_url(), "https://proxy.example.test/v1");
        k.base_url = Some("  ".into());
        assert_eq!(k.resolved_base_url(), "https://api.openai.com/v1");
    }

    #[test]
    fn quota_day_and_reset_follow_the_model_timezone() {
        // 2026-01-01T02:00:00Z: still New Year's Eve in Los Angeles,
        // already morning in Kolkata.
        let epoch = 1_767_232_800;
        assert_eq!(quota_day("UTC", epoch), "2026-01-01");
        assert_eq!(quota_day("America/Los_Angeles", epoch), "2025-12-31");
        assert_eq!(quota_day("Asia/Kolkata", epoch), "2026-01-01");
        // Kolkata is UTC+5:30, so at 02:00Z the next midnight is 16.5h away.
        assert_eq!(seconds_until_reset("Asia/Kolkata", epoch), 16 * 3600 + 1800);
        assert_eq!(seconds_until_reset("UTC", epoch), 22 * 3600);
        assert!(valid_timezone("America/Los_Angeles"));
        assert!(!valid_timezone("Mars/Olympus"));
        // An unknown zone falls back to UTC rather than crashing.
        assert_eq!(quota_day("Mars/Olympus", epoch), "2026-01-01");
    }

    #[test]
    fn budget_evaluation_day_minute_and_key_cap() {
        let model = ModelConfig {
            provider: "groq".into(),
            id: "llama-3.3-70b-versatile".into(),
            rpm: 30,
            rpd: 1000,
            reset_timezone: "UTC".into(),
            max_prompt_tokens: None,
        };
        let fresh = evaluate(&model, None, 0, 0, 60, 3600);
        assert!(fresh.available());
        assert_eq!(fresh.remaining_today, 1000);
        assert_eq!(fresh.remaining_minute, 30);

        let day_done = evaluate(&model, None, 1000, 0, 60, 3600);
        assert_eq!(day_done.exhausted, Some("day"));
        assert_eq!(day_done.retry_after_secs, Some(3600));

        let minute_done = evaluate(&model, None, 10, 30, 17, 3600);
        assert_eq!(minute_done.exhausted, Some("minute"));
        assert_eq!(minute_done.retry_after_secs, Some(17));
        assert_eq!(minute_done.remaining_today, 990);

        // A paid key's own cap wins where it is lower than the model RPD.
        let capped = evaluate(&model, Some(250), 250, 0, 60, 3600);
        assert_eq!(capped.allowed_today, 250);
        assert_eq!(capped.exhausted, Some("day"));
    }

    #[test]
    fn response_fixtures_parse_for_both_shapes() {
        let compat = json!({
            "choices": [{ "message": { "content": "rank(close)" } }],
            "usage": { "total_tokens": 42 }
        });
        assert_eq!(
            parse_openai_compat(&compat),
            Some(("rank(close)".into(), 42))
        );
        let parts = json!({
            "choices": [{ "message": { "content": [
                { "type": "text", "text": "rank(" },
                { "type": "text", "text": "volume)" }
            ] } }]
        });
        assert_eq!(parse_openai_compat(&parts).unwrap().0, "rank(volume)");
        assert!(parse_openai_compat(&json!({ "choices": [] })).is_none());

        let gemini = json!({
            "candidates": [{ "content": { "parts": [{ "text": "a" }, { "text": "b" }] } }],
            "usageMetadata": { "totalTokenCount": 7 }
        });
        assert_eq!(parse_gemini(&gemini), Some(("ab".into(), 7)));
        assert!(parse_gemini(&json!({})).is_none());

        let list =
            json!({ "data": [{ "id": "b-model" }, { "id": "a-model" }, { "id": "b-model" }] });
        assert_eq!(parse_model_list(&list), vec!["a-model", "b-model"]);
    }
}
