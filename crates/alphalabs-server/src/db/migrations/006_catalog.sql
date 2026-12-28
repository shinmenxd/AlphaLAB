-- Offline catalog depth: what BRAIN reported for each market at the
-- last sync, so completeness can be reported honestly (stored rows
-- vs BRAIN totals). brain_* stay NULL when BRAIN never reported a
-- total for that market; nothing here is estimated.
CREATE TABLE IF NOT EXISTS catalog_markets (
    region TEXT NOT NULL,
    delay INTEGER NOT NULL,
    universe TEXT NOT NULL,
    instrument_type TEXT NOT NULL DEFAULT 'EQUITY',
    brain_datasets INTEGER,
    brain_fields INTEGER,
    state TEXT NOT NULL DEFAULT 'done',
    synced_at INTEGER,
    PRIMARY KEY (region, delay, universe, instrument_type)
);

CREATE INDEX IF NOT EXISTS idx_sync_runs_started ON sync_runs(started_at DESC);
