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

#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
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

        sqlx::raw_sql(INIT_SQL)
            .execute(&pool)
            .await
            .context("run 001_init.sql migration")?;

        sqlx::raw_sql(SIMULATIONS_SQL)
            .execute(&pool)
            .await
            .context("run 002_simulations.sql migration")?;

        sqlx::raw_sql(BATCH3_SQL)
            .execute(&pool)
            .await
            .context("run 003_batch3.sql migration")?;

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
        sqlx::raw_sql(LLM_SQL)
            .execute(&pool)
            .await
            .context("run 005_llm.sql migration")?;

        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connects_and_runs_migrations() {
        let dir = std::env::temp_dir().join(format!("alphalab_test_{}", std::process::id()));
        let db_path = dir.join("test.db");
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
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
