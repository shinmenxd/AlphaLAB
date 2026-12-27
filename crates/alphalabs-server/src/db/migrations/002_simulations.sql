-- Simulation engine records: one row per simulation dispatched to BRAIN,
-- plus the result metrics fetched when it completes.
CREATE TABLE IF NOT EXISTS simulations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER,
    platform_id TEXT,
    expression TEXT NOT NULL,
    settings_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    alpha_id TEXT,
    progress REAL,
    message TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    submitted_at TEXT,
    finished_at TEXT,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_simulations_task ON simulations(task_id);
CREATE INDEX IF NOT EXISTS idx_simulations_status ON simulations(status);
CREATE INDEX IF NOT EXISTS idx_simulations_platform ON simulations(platform_id);

CREATE TABLE IF NOT EXISTS simulation_results (
    simulation_id INTEGER PRIMARY KEY REFERENCES simulations(id) ON DELETE CASCADE,
    alpha_id TEXT,
    sharpe REAL,
    fitness REAL,
    turnover REAL,
    returns REAL,
    drawdown REAL,
    margin REAL,
    metrics_json TEXT NOT NULL,
    fetched_at TEXT NOT NULL
);
