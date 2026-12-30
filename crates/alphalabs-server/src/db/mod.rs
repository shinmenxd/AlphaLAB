use std::{path::Path, str::FromStr};

use anyhow::Context;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

const INIT_SQL: &str = include_str!("migrations/001_init.sql");
const SIMULATIONS_SQL: &str = include_str!("migrations/002_simulations.sql");
const BATCH3_SQL: &str = include_str!("migrations/003_batch3.sql");
const ENGINE_BATCHES_SQL: &str = include_str!("migrations/004_engine_batches.sql");
const LLM_SQL: &str = include_str!("migrations/005_llm.sql");
const CHAT_DRAFTS_SQL: &str = include_str!("migrations/007_chat_drafts.sql");
const CATALOG_SQL: &str = include_str!("migrations/006_catalog.sql");
const SPC_SQL: &str = include_str!("migrations/008_spc.sql");

#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
    /// True when the FTS5 catalog index exists. The bundled SQLite
    /// (sqlx `sqlite` = libsqlite3-sys `bundled`, built with
    /// SQLITE_ENABLE_FTS5) always has it; an unbundled system SQLite
    /// might not, in which case catalog search falls back to LIKE.
    fts_available: bool,
}

impl Database {
    pub async fn connect(db_path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = db_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("create database directory {}", parent.display()))?;
        }

        let url = format!("sqlite://{}", db_path.to_string_lossy());
        let opts = SqliteConnectOptions::from_str(&url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await
            .with_context(|| format!("open sqlite database at {}", db_path.display()))?;

        for (name, sql) in [
            ("001_init.sql", INIT_SQL),
            ("002_simulations.sql", SIMULATIONS_SQL),
            ("003_batch3.sql", BATCH3_SQL),
        ] {
            sqlx::raw_sql(sql)
                .execute(&pool)
                .await
                .with_context(|| format!("run {name} migration"))?;
        }

        // 004 adds columns, and SQLite has no ADD COLUMN IF NOT EXISTS,
        // so it runs only when the batch columns are not there yet.
        let has_parent_id: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM pragma_table_info('simulations') WHERE name = 'parent_id'",
        )
        .fetch_one(&pool)
        .await
        .context("inspect simulations columns")?;
        if has_parent_id.0 == 0 {
            sqlx::raw_sql(ENGINE_BATCHES_SQL)
                .execute(&pool)
                .await
                .context("run 004_engine_batches.sql migration")?;
        }

        for (name, sql) in [
            ("005_llm.sql", LLM_SQL),
            ("006_catalog.sql", CATALOG_SQL),
            ("007_chat_drafts.sql", CHAT_DRAFTS_SQL),
            ("008_spc.sql", SPC_SQL),
        ] {
            sqlx::raw_sql(sql)
                .execute(&pool)
                .await
                .with_context(|| format!("run {name} migration"))?;
        }

        let fts_available = ensure_catalog_schema(&pool).await?;

        Ok(Self {
            pool,
            fts_available,
        })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub fn fts_available(&self) -> bool {
        self.fts_available
    }
}

/// Columns the offline catalog filters/sorts/searches on. They mirror
/// keys already present in each row's `raw_json`, extracted so the
/// Data Explorer can query SQLite instead of scanning every synced
/// field in memory. Added conditionally (SQLite has no
/// `ADD COLUMN IF NOT EXISTS`) and backfilled from `raw_json` once.
const FIELD_COLUMNS: &[(&str, &str)] = &[
    ("description", "TEXT"),
    ("dataset_name", "TEXT"),
    ("category_id", "TEXT"),
    ("subcategory_id", "TEXT"),
    ("date_coverage", "REAL"),
    ("date_created", "TEXT"),
    ("pyramid_multiplier", "REAL"),
    ("themes", "TEXT"),
    ("user_count", "INTEGER"),
    ("alpha_count", "INTEGER"),
];

const DATASET_COLUMNS: &[(&str, &str)] = &[
    ("description", "TEXT"),
    ("category_id", "TEXT"),
    ("subcategory_id", "TEXT"),
    ("alpha_count", "INTEGER"),
    ("user_count", "INTEGER"),
    ("pyramid_multiplier", "REAL"),
];

async fn ensure_catalog_schema(pool: &SqlitePool) -> anyhow::Result<bool> {
    for (table, columns) in [("fields", FIELD_COLUMNS), ("datasets", DATASET_COLUMNS)] {
        let existing: Vec<(String,)> =
            sqlx::query_as(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .fetch_all(pool)
                .await
                .with_context(|| format!("read {table} columns"))?;
        for (name, kind) in columns {
            if !existing.iter().any(|(c,)| c == name) {
                sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {name} {kind}"))
                    .execute(pool)
                    .await
                    .with_context(|| format!("add {table}.{name}"))?;
            }
        }
    }

    // Backfill rows synced before these columns existed. Guarded by
    // `description IS NULL AND alpha_count IS NULL` so steady-state
    // startups touch no rows; a field BRAIN gave neither a
    // description nor an alpha count simply re-checks cheaply.
    // Both the mapped shape persist_fields writes and the raw BRAIN
    // shape are understood.
    let backfills = [
        r#"UPDATE fields SET
            description = COALESCE(description, json_extract(raw_json, '$.description')),
            dataset_name = COALESCE(dataset_name, json_extract(raw_json, '$.dataset_name'),
                                    json_extract(raw_json, '$.dataset.name')),
            category_id = COALESCE(category_id, json_extract(raw_json, '$.category_id'),
                                   json_extract(raw_json, '$.category.id')),
            subcategory_id = COALESCE(subcategory_id, json_extract(raw_json, '$.subcategory_id'),
                                      json_extract(raw_json, '$.subcategory.id')),
            category = COALESCE(category, json_extract(raw_json, '$.category_name'),
                                json_extract(raw_json, '$.category.name')),
            subcategory = COALESCE(subcategory, json_extract(raw_json, '$.subcategory_name'),
                                   json_extract(raw_json, '$.subcategory.name')),
            field_type = COALESCE(field_type, json_extract(raw_json, '$.field_type'),
                                  json_extract(raw_json, '$.type')),
            date_coverage = COALESCE(date_coverage, json_extract(raw_json, '$.date_coverage'),
                                     json_extract(raw_json, '$.dateCoverage')),
            date_created = COALESCE(date_created, json_extract(raw_json, '$.date_created'),
                                    json_extract(raw_json, '$.dateCreated')),
            pyramid_multiplier = COALESCE(pyramid_multiplier,
                                          json_extract(raw_json, '$.pyramid_multiplier'),
                                          json_extract(raw_json, '$.pyramidMultiplier')),
            themes = COALESCE(themes,
                              CASE WHEN typeof(json_extract(raw_json, '$.themes')) = 'text'
                                   THEN json_extract(raw_json, '$.themes') END),
            user_count = COALESCE(user_count, json_extract(raw_json, '$.user_count'),
                                  json_extract(raw_json, '$.userCount')),
            alpha_count = COALESCE(alpha_count, json_extract(raw_json, '$.alpha_count'),
                                   json_extract(raw_json, '$.alphaCount'))
           WHERE description IS NULL AND alpha_count IS NULL"#,
        r#"UPDATE datasets SET
            description = COALESCE(description, json_extract(raw_json, '$.description')),
            category_id = COALESCE(category_id, json_extract(raw_json, '$.category_id'),
                                   json_extract(raw_json, '$.category.id')),
            subcategory_id = COALESCE(subcategory_id, json_extract(raw_json, '$.subcategory_id'),
                                      json_extract(raw_json, '$.subcategory.id')),
            category = COALESCE(category, json_extract(raw_json, '$.category.name')),
            subcategory = COALESCE(subcategory, json_extract(raw_json, '$.subcategory.name')),
            alpha_count = COALESCE(alpha_count, json_extract(raw_json, '$.alpha_count'),
                                   json_extract(raw_json, '$.alphaCount')),
            user_count = COALESCE(user_count, json_extract(raw_json, '$.user_count'),
                                  json_extract(raw_json, '$.userCount')),
            pyramid_multiplier = COALESCE(pyramid_multiplier,
                                          json_extract(raw_json, '$.pyramid_multiplier'),
                                          json_extract(raw_json, '$.pyramidMultiplier'))
           WHERE description IS NULL AND alpha_count IS NULL"#,
    ];
    for sql in backfills {
        // JSON1 ships with the bundled SQLite too; if an unbundled
        // build lacks it the columns stay NULL until the next sync
        // rewrites them, which is degraded but not broken.
        if let Err(e) = sqlx::query(sql).execute(pool).await {
            tracing::warn!(error = %e, "catalog column backfill skipped");
        }
    }

    sqlx::raw_sql(
        "CREATE INDEX IF NOT EXISTS idx_fields_scope_alpha
             ON fields(region, delay, universe, alpha_count DESC);
         CREATE INDEX IF NOT EXISTS idx_fields_scope_type
             ON fields(region, delay, universe, field_type);
         CREATE INDEX IF NOT EXISTS idx_fields_dataset_scope
             ON fields(dataset_id, region, delay, universe);
         CREATE INDEX IF NOT EXISTS idx_datasets_scope_category
             ON datasets(region, delay, universe, category_id);",
    )
    .execute(pool)
    .await
    .context("create catalog indexes")?;

    Ok(ensure_fields_fts(pool).await)
}

/// External-content FTS5 index over the searchable field text, kept
/// in step by triggers so every write path (sync upsert, account
/// switch clear, backfill) stays indexed without extra code.
/// Returns false when this SQLite build has no FTS5.
async fn ensure_fields_fts(pool: &SqlitePool) -> bool {
    let exists: Option<(i64,)> =
        sqlx::query_as("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fields_fts'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

    if exists.is_none() {
        let created = sqlx::query(
            "CREATE VIRTUAL TABLE fields_fts USING fts5(
                field_id, description, dataset_id, category, subcategory, themes,
                content = 'fields', content_rowid = 'rowid',
                tokenize = 'unicode61 remove_diacritics 2'
            )",
        )
        .execute(pool)
        .await;
        if let Err(e) = created {
            tracing::warn!(error = %e, "FTS5 unavailable; catalog search uses LIKE");
            return false;
        }
    }

    let triggers = sqlx::raw_sql(
        "CREATE TRIGGER IF NOT EXISTS fields_fts_ai AFTER INSERT ON fields BEGIN
             INSERT INTO fields_fts(rowid, field_id, description, dataset_id, category, subcategory, themes)
             VALUES (new.rowid, new.field_id, new.description, new.dataset_id, new.category, new.subcategory, new.themes);
         END;
         CREATE TRIGGER IF NOT EXISTS fields_fts_ad AFTER DELETE ON fields BEGIN
             INSERT INTO fields_fts(fields_fts, rowid, field_id, description, dataset_id, category, subcategory, themes)
             VALUES ('delete', old.rowid, old.field_id, old.description, old.dataset_id, old.category, old.subcategory, old.themes);
         END;
         CREATE TRIGGER IF NOT EXISTS fields_fts_au AFTER UPDATE ON fields BEGIN
             INSERT INTO fields_fts(fields_fts, rowid, field_id, description, dataset_id, category, subcategory, themes)
             VALUES ('delete', old.rowid, old.field_id, old.description, old.dataset_id, old.category, old.subcategory, old.themes);
             INSERT INTO fields_fts(rowid, field_id, description, dataset_id, category, subcategory, themes)
             VALUES (new.rowid, new.field_id, new.description, new.dataset_id, new.category, new.subcategory, new.themes);
         END;",
    )
    .execute(pool)
    .await;
    if let Err(e) = triggers {
        tracing::warn!(error = %e, "FTS5 triggers failed; catalog search uses LIKE");
        return false;
    }

    if exists.is_none()
        && let Err(e) = sqlx::query("INSERT INTO fields_fts(fields_fts) VALUES ('rebuild')")
            .execute(pool)
            .await
    {
        tracing::warn!(error = %e, "FTS5 rebuild failed; catalog search uses LIKE");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("alphalab_test_{}_{tag}", std::process::id()))
            .join("test.db")
    }

    #[tokio::test]
    async fn connects_and_runs_migrations() {
        let db_path = temp_db("migrations");
        let db = Database::connect(&db_path).await.expect("connect test db");

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('alphas','datasets','fields','operators','chat_threads','chat_messages','goals','sync_runs')",
        )
        .fetch_one(db.pool())
        .await
        .expect("query tables");

        assert_eq!(count.0, 8);

        let sim_count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('simulations','simulation_results')",
        )
        .fetch_one(db.pool())
        .await
        .expect("query simulation tables");
        assert_eq!(sim_count.0, 2);

        let llm_count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('llm_models','llm_usage','llm_request_events')",
        )
        .fetch_one(db.pool())
        .await
        .expect("query llm tables");
        assert_eq!(llm_count.0, 3);
        let catalog_count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = 'catalog_markets'",
        )
        .fetch_one(db.pool())
        .await
        .expect("query catalog tables");
        assert_eq!(catalog_count.0, 1);
        let _ = tokio::fs::remove_dir_all(db_path.parent().unwrap()).await;
    }

    #[tokio::test]
    async fn bundled_sqlite_has_fts5_and_backfills_old_rows() {
        let db_path = temp_db("fts");
        let db = Database::connect(&db_path).await.expect("connect test db");

        // The sqlx `sqlite` feature is the bundled libsqlite3, built
        // with SQLITE_ENABLE_FTS5; pin that so the search approach
        // is verified, not assumed.
        let options: Vec<(String,)> = sqlx::query_as("PRAGMA compile_options")
            .fetch_all(db.pool())
            .await
            .expect("compile options");
        assert!(
            options.iter().any(|(o,)| o == "ENABLE_FTS5"),
            "bundled SQLite must ship FTS5: {options:?}"
        );
        assert!(db.fts_available());

        // A row as an older build stored it: searchable text only
        // inside raw_json, extracted columns NULL.
        sqlx::query(
            "INSERT INTO fields (field_id, region, delay, universe, dataset_id, category,
                                 subcategory, field_type, coverage, raw_json, updated_at)
             VALUES ('news_sentiment', 'USA', 1, 'TOP3000', 'news12', 'News', 'Sentiment',
                     'VECTOR', 0.5, ?1, 1)",
        )
        .bind(
            r#"{"field_id":"news_sentiment","description":"News sentiment score","dataset_id":"news12","category_id":"news","alpha_count":42,"user_count":7,"themes":"sentiment"}"#,
        )
        .execute(db.pool())
        .await
        .expect("seed old-shape field");
        drop(db);

        // Reconnecting backfills the columns and the FTS index finds
        // the row by description words.
        let db = Database::connect(&db_path)
            .await
            .expect("reconnect test db");
        let row: (Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT description, alpha_count, category_id FROM fields WHERE field_id = 'news_sentiment'",
        )
        .fetch_one(db.pool())
        .await
        .expect("read backfilled field");
        assert_eq!(row.0.as_deref(), Some("News sentiment score"));
        assert_eq!(row.1, Some(42));
        assert_eq!(row.2.as_deref(), Some("news"));

        let hits: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM fields_fts WHERE fields_fts MATCH '\"sentiment\"*'",
        )
        .fetch_one(db.pool())
        .await
        .expect("fts match");
        assert_eq!(hits.0, 1);
        let _ = tokio::fs::remove_dir_all(db_path.parent().unwrap()).await;
    }
}
