PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS alphas (
    alpha_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    expression TEXT NOT NULL,
    alpha_type TEXT NOT NULL DEFAULT 'REGULAR',
    status TEXT NOT NULL DEFAULT 'UNSUBMITTED',
    region TEXT NOT NULL DEFAULT 'USA',
    delay INTEGER NOT NULL DEFAULT 1,
    universe TEXT NOT NULL DEFAULT 'TOP3000',
    neutralization TEXT NOT NULL DEFAULT 'SUBINDUSTRY',
    decay INTEGER NOT NULL DEFAULT 0,
    truncation REAL NOT NULL DEFAULT 0.08,
    sharpe REAL NOT NULL DEFAULT 0.0,
    fitness REAL NOT NULL DEFAULT 0.0,
    turnover REAL NOT NULL DEFAULT 0.0,
    returns REAL NOT NULL DEFAULT 0.0,
    drawdown REAL NOT NULL DEFAULT 0.0,
    margin REAL NOT NULL DEFAULT 0.0,
    submittable INTEGER NOT NULL DEFAULT 0,
    date_created TEXT,
    date_submitted TEXT,
    raw_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_alphas_status ON alphas(status);
CREATE INDEX IF NOT EXISTS idx_alphas_scope ON alphas(region, delay, universe);
CREATE INDEX IF NOT EXISTS idx_alphas_submittable ON alphas(submittable, sharpe DESC);

CREATE TABLE IF NOT EXISTS datasets (
    dataset_id TEXT NOT NULL,
    region TEXT NOT NULL,
    delay INTEGER NOT NULL,
    universe TEXT NOT NULL,
    name TEXT NOT NULL,
    category TEXT,
    subcategory TEXT,
    field_count INTEGER NOT NULL DEFAULT 0,
    coverage REAL,
    raw_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (dataset_id, region, delay, universe)
);

CREATE INDEX IF NOT EXISTS idx_datasets_scope ON datasets(region, delay, universe);

CREATE TABLE IF NOT EXISTS fields (
    field_id TEXT NOT NULL,
    region TEXT NOT NULL,
    delay INTEGER NOT NULL,
    universe TEXT NOT NULL,
    dataset_id TEXT,
    category TEXT,
    subcategory TEXT,
    field_type TEXT,
    coverage REAL,
    raw_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (field_id, region, delay, universe)
);

CREATE INDEX IF NOT EXISTS idx_fields_scope ON fields(region, delay, universe);
CREATE INDEX IF NOT EXISTS idx_fields_dataset ON fields(dataset_id);

CREATE TABLE IF NOT EXISTS operators (
    name TEXT PRIMARY KEY,
    category TEXT,
    definition TEXT,
    description TEXT,
    raw_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_threads (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id TEXT NOT NULL REFERENCES chat_threads(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    text TEXT NOT NULL,
    model TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_chat_messages_thread ON chat_messages(thread_id, id);

CREATE TABLE IF NOT EXISTS goals (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL,
    scope TEXT NOT NULL,
    target_alphas INTEGER NOT NULL,
    target_sharpe REAL NOT NULL,
    submitted INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL,
    status TEXT NOT NULL,
    alphas_synced INTEGER NOT NULL DEFAULT 0,
    datasets_synced INTEGER NOT NULL DEFAULT 0,
    fields_synced INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    started_at INTEGER NOT NULL,
    finished_at INTEGER
);

CREATE TABLE IF NOT EXISTS api_cache (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
