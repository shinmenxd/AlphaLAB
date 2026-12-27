-- Batch 3: persisted preferences (main + kept per-screen state) and
-- chat thread scope metadata. Chat threads/messages themselves live in
-- the 001 tables; this adds the market scope each thread was opened in.
CREATE TABLE IF NOT EXISTS app_preferences (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_thread_meta (
    thread_id TEXT PRIMARY KEY,
    scope_json TEXT NOT NULL
);
