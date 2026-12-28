-- Multi-provider LLM: models the user set up (with the per-minute and
-- per-day limits they gave each one, and the time zone its day resets
-- in), plus the request counts those budgets are enforced from.
-- API keys are NOT here: they stay in the encrypted secret store.
CREATE TABLE IF NOT EXISTS llm_models (
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    requests_per_minute INTEGER NOT NULL,
    requests_per_day INTEGER NOT NULL,
    reset_timezone TEXT NOT NULL DEFAULT 'UTC',
    max_prompt_tokens INTEGER,
    PRIMARY KEY (provider, model)
);

-- One row per key+model+quota-day. The day is the model's own day
-- (midnight in its reset time zone), stored as YYYY-MM-DD.
CREATE TABLE IF NOT EXISTS llm_usage (
    key_id INTEGER NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    day TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0,
    tokens INTEGER NOT NULL DEFAULT 0,
    last_request_at INTEGER,
    PRIMARY KEY (key_id, provider, model, day)
);

-- Dispatch timestamps for the rolling requests-per-minute window.
-- Pruned to the last two days whenever a request is recorded.
CREATE TABLE IF NOT EXISTS llm_request_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id INTEGER NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    at_epoch INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_llm_request_events_window
    ON llm_request_events(key_id, provider, model, at_epoch);
