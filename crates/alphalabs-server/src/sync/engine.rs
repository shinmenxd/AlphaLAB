use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use crate::{brain::BrainClient, cache::TtlCache, db::Database};

#[derive(Clone)]
pub struct SyncEngine {
    brain: BrainClient,
    db: Database,
    cache: Arc<TtlCache<String, Value>>,
}

impl SyncEngine {
    pub fn new(brain: BrainClient, db: Database) -> Self {
        Self {
            brain,
            db,
            cache: Arc::new(TtlCache::new(Duration::from_secs(120))),
        }
    }

    pub fn cache(&self) -> &TtlCache<String, Value> {
        &self.cache
    }

    pub async fn persist_alphas(&self, alphas: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        for a in alphas {
            let alpha_id = a["alphaId"].as_str().unwrap_or_default();
            if alpha_id.is_empty() {
                continue;
            }
            let raw_json = serde_json::to_string(a).unwrap_or_else(|_| "{}".to_string());
            sqlx::query(
                r#"
                INSERT INTO alphas (
                    alpha_id, name, expression, alpha_type, status, region, delay, universe,
                    neutralization, decay, truncation, sharpe, fitness, turnover, returns,
                    drawdown, margin, submittable, date_created, date_submitted, raw_json, updated_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)
                ON CONFLICT(alpha_id) DO UPDATE SET
                    name=excluded.name, expression=excluded.expression, status=excluded.status,
                    sharpe=excluded.sharpe, fitness=excluded.fitness, turnover=excluded.turnover,
                    returns=excluded.returns, drawdown=excluded.drawdown, margin=excluded.margin,
                    submittable=excluded.submittable, date_submitted=excluded.date_submitted,
                    raw_json=excluded.raw_json, updated_at=excluded.updated_at
                "#,
            )
            .bind(alpha_id)
            .bind(a["name"].as_str().unwrap_or(alpha_id))
            .bind(a["expression"].as_str().unwrap_or(""))
            .bind(a["type"].as_str().unwrap_or("REGULAR"))
            .bind(a["status"].as_str().unwrap_or("UNSUBMITTED"))
            .bind(a["region"].as_str().unwrap_or("USA"))
            .bind(a["delay"].as_i64().unwrap_or(1))
            .bind(a["universe"].as_str().unwrap_or("TOP3000"))
            .bind(a["neutralization"].as_str().unwrap_or("SUBINDUSTRY"))
            .bind(a["decay"].as_i64().unwrap_or(0))
            .bind(a["truncation"].as_f64().unwrap_or(0.08))
            .bind(a["sharpe"].as_f64().unwrap_or(0.0))
            .bind(a["fitness"].as_f64().unwrap_or(0.0))
            .bind(a["turnover"].as_f64().unwrap_or(0.0))
            .bind(a["returns"].as_f64().unwrap_or(0.0))
            .bind(a["drawdown"].as_f64().unwrap_or(0.0))
            .bind(a["margin"].as_f64().unwrap_or(0.0))
            .bind(if a["submittable"].as_bool() == Some(true) { 1_i64 } else { 0_i64 })
            .bind(a["dateCreated"].as_str())
            .bind(a["dateSubmitted"].as_str())
            .bind(raw_json)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.cache.invalidate(&"vault_summary".to_string()).await;
        Ok(())
    }

    pub async fn load_cached_alphas(&self) -> Vec<Value> {
        let rows: Result<Vec<(String,)>, _> =
            sqlx::query_as("SELECT raw_json FROM alphas ORDER BY updated_at DESC")
                .fetch_all(self.db.pool())
                .await;
        match rows {
            Ok(list) => list
                .into_iter()
                .filter_map(|(raw,)| serde_json::from_str::<Value>(&raw).ok())
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "failed to load cached alphas from sqlite");
                vec![]
            }
        }
    }

    pub async fn record_sync_run(
        &self,
        scope: &str,
        status: &str,
        alphas_synced: usize,
        datasets_synced: usize,
        fields_synced: usize,
        error: Option<&str>,
    ) {
        let now = unix_now();
        let _ = sqlx::query(
            "INSERT INTO sync_runs (scope, status, alphas_synced, datasets_synced, fields_synced, error, started_at, finished_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        )
        .bind(scope)
        .bind(status)
        .bind(alphas_synced as i64)
        .bind(datasets_synced as i64)
        .bind(fields_synced as i64)
        .bind(error)
        .bind(now)
        .bind(now)
        .execute(self.db.pool())
        .await;
    }

    pub async fn clear_local_data(&self) {
        let _ = sqlx::query("DELETE FROM alphas")
            .execute(self.db.pool())
            .await;
        let _ = sqlx::query("DELETE FROM datasets")
            .execute(self.db.pool())
            .await;
        let _ = sqlx::query("DELETE FROM fields")
            .execute(self.db.pool())
            .await;
        let _ = sqlx::query("DELETE FROM operators")
            .execute(self.db.pool())
            .await;
        self.cache.clear().await;
    }

    pub async fn persist_datasets(&self, datasets: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        for d in datasets {
            let id = d["id"].as_str().unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let raw = serde_json::to_string(d).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                r#"
                INSERT INTO datasets (
                    dataset_id, region, delay, universe, name, category, subcategory,
                    field_count, coverage, raw_json, updated_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                ON CONFLICT(dataset_id, region, delay, universe) DO UPDATE SET
                    name=excluded.name, category=excluded.category, subcategory=excluded.subcategory,
                    field_count=excluded.field_count, coverage=excluded.coverage,
                    raw_json=excluded.raw_json, updated_at=excluded.updated_at
                "#,
            )
            .bind(id)
            .bind(d["region"].as_str().unwrap_or("USA"))
            .bind(d["delay"].as_i64().unwrap_or(1))
            .bind(d["universe"].as_str().unwrap_or("TOP3000"))
            .bind(d["name"].as_str().unwrap_or(id))
            .bind(d["category"]["name"].as_str())
            .bind(d["subcategory"]["name"].as_str())
            .bind(d["fieldCount"].as_i64().unwrap_or(0))
            .bind(d["coverage"].as_f64())
            .bind(raw)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn load_cached_datasets(&self) -> Vec<Value> {
        let rows: Result<Vec<(String,)>, _> =
            sqlx::query_as("SELECT raw_json FROM datasets ORDER BY updated_at DESC")
                .fetch_all(self.db.pool())
                .await;
        rows.unwrap_or_default()
            .into_iter()
            .filter_map(|(r,)| serde_json::from_str::<Value>(&r).ok())
            .collect()
    }

    pub async fn persist_fields(&self, fields: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        for f in fields {
            let id = f["field_id"].as_str().unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let raw = serde_json::to_string(f).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                r#"
                INSERT INTO fields (
                    field_id, region, delay, universe, dataset_id, category, subcategory,
                    field_type, coverage, raw_json, updated_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                ON CONFLICT(field_id, region, delay, universe) DO UPDATE SET
                    dataset_id=excluded.dataset_id, category=excluded.category,
                    subcategory=excluded.subcategory, field_type=excluded.field_type,
                    coverage=excluded.coverage, raw_json=excluded.raw_json, updated_at=excluded.updated_at
                "#,
            )
            .bind(id)
            .bind(f["region"].as_str().unwrap_or("USA"))
            .bind(f["delay"].as_i64().unwrap_or(1))
            .bind(f["universe"].as_str().unwrap_or("TOP3000"))
            .bind(f["dataset_id"].as_str())
            .bind(f["category_name"].as_str())
            .bind(f["subcategory_name"].as_str())
            .bind(f["field_type"].as_str())
            .bind(f["coverage"].as_f64())
            .bind(raw)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn load_cached_fields(&self) -> Vec<Value> {
        let rows: Result<Vec<(String,)>, _> =
            sqlx::query_as("SELECT raw_json FROM fields ORDER BY updated_at DESC LIMIT 100000")
                .fetch_all(self.db.pool())
                .await;
        rows.unwrap_or_default()
            .into_iter()
            .filter_map(|(r,)| serde_json::from_str::<Value>(&r).ok())
            .collect()
    }

    pub async fn persist_operators(&self, ops: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        for o in ops {
            let name = o["name"].as_str().unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let raw = serde_json::to_string(o).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                r#"
                INSERT INTO operators (name, category, definition, description, raw_json, updated_at)
                VALUES (?1,?2,?3,?4,?5,?6)
                ON CONFLICT(name) DO UPDATE SET
                    category=excluded.category, definition=excluded.definition,
                    description=excluded.description, raw_json=excluded.raw_json, updated_at=excluded.updated_at
                "#,
            )
            .bind(name)
            .bind(o["category"].as_str())
            .bind(o["definition"].as_str())
            .bind(o["description"].as_str())
            .bind(raw)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn load_cached_operators(&self) -> Vec<Value> {
        let rows: Result<Vec<(String,)>, _> =
            sqlx::query_as("SELECT raw_json FROM operators ORDER BY name ASC")
                .fetch_all(self.db.pool())
                .await;
        rows.unwrap_or_default()
            .into_iter()
            .filter_map(|(r,)| serde_json::from_str::<Value>(&r).ok())
            .collect()
    }

    pub fn brain(&self) -> &BrainClient {
        &self.brain
    }

    /// Per-key-family freshness: catalog hydration never expires (it is
    /// the offline copy), measured series last a week, account figures
    /// an hour, update checks six hours. Expired rows read as absent so
    /// callers refetch instead of showing stale numbers as current.
    pub fn cache_ttl_secs(key: &str) -> Option<i64> {
        if key.starts_with("catalog_") {
            None
        } else if key.starts_with("pnl:")
            || key.starts_with("recordset:")
            || key.starts_with("correlation:")
            || key.starts_with("performance:")
        {
            Some(7 * 24 * 3600)
        } else if key == "update_status" || key.starts_with("competitions") {
            Some(6 * 3600)
        } else {
            Some(3600)
        }
    }

    pub async fn cache_get_json(&self, key: &str) -> Option<Value> {
        self.cache_get_json_ttl(key, Self::cache_ttl_secs(key))
            .await
    }

    pub async fn cache_get_json_ttl(&self, key: &str, ttl_secs: Option<i64>) -> Option<Value> {
        let row: Result<Option<(String, i64)>, _> =
            sqlx::query_as("SELECT value, updated_at FROM api_cache WHERE key = ?1")
                .bind(key)
                .fetch_optional(self.db.pool())
                .await;
        match row {
            Ok(Some((raw, updated_at))) => {
                if let Some(ttl) = ttl_secs
                    && unix_now() - updated_at > ttl
                {
                    return None;
                }
                serde_json::from_str::<Value>(&raw).ok()
            }
            _ => None,
        }
    }

    pub async fn cache_set_json(&self, key: &str, value: &Value) {
        let now = unix_now();
        let Ok(raw) = serde_json::to_string(value) else {
            return;
        };
        let _ = sqlx::query(
            r#"
            INSERT INTO api_cache (key, value, updated_at) VALUES (?1, ?2, ?3)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at
            "#,
        )
        .bind(key)
        .bind(raw)
        .bind(now)
        .execute(self.db.pool())
        .await;
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
