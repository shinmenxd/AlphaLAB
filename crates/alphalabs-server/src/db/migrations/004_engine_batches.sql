-- Multi-simulation batches: a batch parent row plus one child row per
-- simulation BRAIN was asked to run, so a restart can resume polling the
-- parent (or its already-listed children) instead of losing the batch.
-- payload_json keeps the exact request per child, which is how returned
-- children are matched back to the runs that asked for them.
ALTER TABLE simulations ADD COLUMN parent_id INTEGER REFERENCES simulations(id) ON DELETE CASCADE;
ALTER TABLE simulations ADD COLUMN run_index INTEGER;
ALTER TABLE simulations ADD COLUMN sim_type TEXT NOT NULL DEFAULT 'REGULAR';
ALTER TABLE simulations ADD COLUMN is_batch INTEGER NOT NULL DEFAULT 0;
ALTER TABLE simulations ADD COLUMN child_ids_json TEXT;
ALTER TABLE simulations ADD COLUMN payload_json TEXT;

CREATE INDEX IF NOT EXISTS idx_simulations_parent ON simulations(parent_id);
