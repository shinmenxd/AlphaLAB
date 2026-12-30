use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

use crate::{cache::TtlCache, db::Database};

#[derive(Clone)]
pub struct SyncEngine {
    db: Database,
    cache: Arc<TtlCache<String, Value>>,
}

impl SyncEngine {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            cache: Arc::new(TtlCache::new(Duration::from_secs(120))),
        }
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
        let _ = sqlx::query("DELETE FROM catalog_markets")
            .execute(self.db.pool())
            .await;
        self.cache.clear().await;
    }

    pub async fn import_catalog_dataset(
        &self,
        dataset: &Value,
        fields: &[Value],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.pool().begin().await?;
        let now = unix_now();
        Self::write_datasets(&mut tx, std::slice::from_ref(dataset), now).await?;
        Self::write_fields(&mut tx, fields, now).await?;
        let field_ids: Vec<_> = fields
            .iter()
            .filter_map(|row| row["field_id"].as_str())
            .collect();
        sqlx::query(
            "DELETE FROM fields WHERE region=? AND delay=? AND universe=? AND dataset_id=?
             AND field_id NOT IN (SELECT value FROM json_each(?))",
        )
        .bind(dataset["region"].as_str())
        .bind(dataset["delay"].as_i64())
        .bind(dataset["universe"].as_str())
        .bind(dataset["id"].as_str())
        .bind(json!(field_ids).to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }

    pub async fn replace_catalog_market(
        &self,
        market: &Value,
        datasets: &[Value],
        fields: &[Value],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.pool().begin().await?;
        let now = unix_now();
        Self::write_datasets(&mut tx, datasets, now).await?;
        Self::write_fields(&mut tx, fields, now).await?;

        let region = market["region"].as_str();
        let delay = market["delay"].as_i64();
        let universe = market["universe"].as_str();
        let dataset_ids: Vec<_> = datasets
            .iter()
            .filter_map(|row| row["id"].as_str())
            .collect();
        let field_ids: Vec<_> = fields
            .iter()
            .filter_map(|row| row["field_id"].as_str())
            .collect();
        for (query, ids) in [
            (
                "DELETE FROM datasets WHERE region=? AND delay=? AND universe=?                  AND dataset_id NOT IN (SELECT value FROM json_each(?))",
                dataset_ids,
            ),
            (
                "DELETE FROM fields WHERE region=? AND delay=? AND universe=?                  AND field_id NOT IN (SELECT value FROM json_each(?))",
                field_ids,
            ),
        ] {
            sqlx::query(query)
                .bind(region)
                .bind(delay)
                .bind(universe)
                .bind(json!(ids).to_string())
                .execute(&mut *tx)
                .await?;
        }

        Self::write_markets(&mut tx, std::slice::from_ref(market), now).await?;
        tx.commit().await
    }

    #[cfg(test)]
    pub async fn persist_datasets(&self, datasets: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        Self::write_datasets(&mut tx, datasets, now).await?;
        tx.commit().await
    }

    async fn write_datasets(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        datasets: &[Value],
        now: i64,
    ) -> Result<(), sqlx::Error> {
        for d in datasets {
            let id = d["id"]
                .as_str()
                .or_else(|| d["dataset_id"].as_str())
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let raw = serde_json::to_string(d).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                r#"
                INSERT INTO datasets (
                    dataset_id, region, delay, universe, name, category, subcategory,
                    field_count, coverage, raw_json, updated_at,
                    description, category_id, subcategory_id, alpha_count, user_count,
                    pyramid_multiplier
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
                ON CONFLICT(dataset_id, region, delay, universe) DO UPDATE SET
                    name=excluded.name, category=excluded.category, subcategory=excluded.subcategory,
                    field_count=excluded.field_count, coverage=excluded.coverage,
                    raw_json=excluded.raw_json, updated_at=excluded.updated_at,
                    description=excluded.description, category_id=excluded.category_id,
                    subcategory_id=excluded.subcategory_id, alpha_count=excluded.alpha_count,
                    user_count=excluded.user_count, pyramid_multiplier=excluded.pyramid_multiplier
                "#,
            )
            .bind(id)
            .bind(d["region"].as_str().unwrap_or("USA"))
            .bind(d["delay"].as_i64().unwrap_or(1))
            .bind(d["universe"].as_str().unwrap_or("TOP3000"))
            .bind(d["name"].as_str().unwrap_or(id))
            .bind(d["category"]["name"].as_str().or_else(|| d["category_name"].as_str()))
            .bind(d["subcategory"]["name"].as_str().or_else(|| d["subcategory_name"].as_str()))
            .bind(d["fieldCount"].as_i64().or_else(|| d["field_count"].as_i64()).unwrap_or(0))
            .bind(d["coverage"].as_f64())
            .bind(raw)
            .bind(now)
            .bind(d["description"].as_str())
            .bind(d["category"]["id"].as_str().or_else(|| d["category_id"].as_str()))
            .bind(d["subcategory"]["id"].as_str().or_else(|| d["subcategory_id"].as_str()))
            .bind(d["alphaCount"].as_i64().or_else(|| d["alpha_count"].as_i64()))
            .bind(d["userCount"].as_i64().or_else(|| d["user_count"].as_i64()))
            .bind(d["pyramidMultiplier"].as_f64().or_else(|| d["pyramid_multiplier"].as_f64()))
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    /// Record what BRAIN reported for each market in the last sync
    /// (dataset/field totals), so completeness is stored-vs-BRAIN
    /// rather than guessed. Totals BRAIN never reported stay NULL.
    #[cfg(test)]
    pub async fn persist_catalog_markets(&self, markets: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        Self::write_markets(&mut tx, markets, now).await?;
        tx.commit().await
    }

    async fn write_markets(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        markets: &[Value],
        now: i64,
    ) -> Result<(), sqlx::Error> {
        for m in markets {
            let (Some(region), Some(universe)) = (m["region"].as_str(), m["universe"].as_str())
            else {
                continue;
            };
            sqlx::query(
                r#"
                INSERT INTO catalog_markets (
                    region, delay, universe, instrument_type,
                    brain_datasets, brain_fields, state, synced_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(region, delay, universe, instrument_type) DO UPDATE SET
                    brain_datasets=COALESCE(excluded.brain_datasets, catalog_markets.brain_datasets),
                    brain_fields=COALESCE(excluded.brain_fields, catalog_markets.brain_fields),
                    state=excluded.state, synced_at=excluded.synced_at
                "#,
            )
            .bind(region)
            .bind(m["delay"].as_i64().unwrap_or(1))
            .bind(universe)
            .bind(m["instrument_type"].as_str().unwrap_or("EQUITY"))
            .bind(m["brainDatasets"].as_i64().or_else(|| m["brain_datasets"].as_i64()))
            .bind(m["brainFields"].as_i64().or_else(|| m["brain_fields"].as_i64()))
            .bind(m["state"].as_str().unwrap_or("done"))
            .bind(now)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    /// Seed offered markets discovered from BRAIN OPTIONS /simulations so
    /// Sync displays every offered box as Not Synced immediately on login
    /// without overwriting markets that are already synced.
    pub async fn seed_catalog_markets(&self, markets: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        for m in markets {
            let (Some(region), Some(universe)) = (m["region"].as_str(), m["universe"].as_str())
            else {
                continue;
            };
            sqlx::query(
                r#"
                INSERT INTO catalog_markets (
                    region, delay, universe, instrument_type,
                    brain_datasets, brain_fields, state, synced_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(region, delay, universe, instrument_type) DO NOTHING
                "#,
            )
            .bind(region)
            .bind(m["delay"].as_i64().unwrap_or(1))
            .bind(universe)
            .bind(m["instrument_type"].as_str().unwrap_or("EQUITY"))
            .bind(
                m["brainDatasets"]
                    .as_i64()
                    .or_else(|| m["brain_datasets"].as_i64()),
            )
            .bind(
                m["brainFields"]
                    .as_i64()
                    .or_else(|| m["brain_fields"].as_i64()),
            )
            .bind(m["state"].as_str().unwrap_or("waiting"))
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

    #[cfg(test)]
    pub async fn persist_fields(&self, fields: &[Value]) -> Result<(), sqlx::Error> {
        let now = unix_now();
        let mut tx = self.db.pool().begin().await?;
        Self::write_fields(&mut tx, fields, now).await?;
        tx.commit().await
    }

    async fn write_fields(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        fields: &[Value],
        now: i64,
    ) -> Result<(), sqlx::Error> {
        let rows: Vec<_> = fields
            .iter()
            .filter_map(|field| {
                field["field_id"]
                    .as_str()
                    .or_else(|| field["id"].as_str())
                    .filter(|id| !id.is_empty())
                    .map(|id| (field, id))
            })
            .collect();
        // Write multiple fields per SQLite round trip while staying below its bind limit.
        for batch in rows.chunks(128) {
            let mut query = sqlx::QueryBuilder::new(
                r#"INSERT INTO fields (
                    field_id, region, delay, universe, dataset_id, category, subcategory,
                    field_type, coverage, raw_json, updated_at,
                    description, dataset_name, category_id, subcategory_id, date_coverage,
                    date_created, pyramid_multiplier, themes, user_count, alpha_count
                ) "#,
            );
            query.push_values(batch, |mut row, &(f, id)| {
                let raw = serde_json::to_string(f).unwrap_or_else(|_| "{}".into());
                // Themes arrive as a joined string from map_brain_field;
                // a raw BRAIN array is flattened the same way.
                let themes = f["themes"].as_str().map(str::to_string).or_else(|| {
                    f["themes"].as_array().map(|arr| {
                        arr.iter()
                            .filter_map(|t| t["name"].as_str().or_else(|| t.as_str()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                });
                row.push_bind(id)
                    .push_bind(f["region"].as_str().unwrap_or("USA"))
                    .push_bind(f["delay"].as_i64().unwrap_or(1))
                    .push_bind(f["universe"].as_str().unwrap_or("TOP3000"))
                    .push_bind(
                        f["dataset_id"]
                            .as_str()
                            .or_else(|| f["dataset"]["id"].as_str()),
                    )
                    .push_bind(
                        f["category_name"]
                            .as_str()
                            .or_else(|| f["category"]["name"].as_str()),
                    )
                    .push_bind(
                        f["subcategory_name"]
                            .as_str()
                            .or_else(|| f["subcategory"]["name"].as_str()),
                    )
                    .push_bind(f["field_type"].as_str().or_else(|| f["type"].as_str()))
                    .push_bind(f["coverage"].as_f64())
                    .push_bind(raw)
                    .push_bind(now)
                    .push_bind(f["description"].as_str())
                    .push_bind(
                        f["dataset_name"]
                            .as_str()
                            .or_else(|| f["dataset"]["name"].as_str()),
                    )
                    .push_bind(
                        f["category_id"]
                            .as_str()
                            .or_else(|| f["category"]["id"].as_str()),
                    )
                    .push_bind(
                        f["subcategory_id"]
                            .as_str()
                            .or_else(|| f["subcategory"]["id"].as_str()),
                    )
                    .push_bind(
                        f["date_coverage"]
                            .as_f64()
                            .or_else(|| f["dateCoverage"].as_f64()),
                    )
                    .push_bind(
                        f["date_created"]
                            .as_str()
                            .or_else(|| f["dateCreated"].as_str()),
                    )
                    .push_bind(
                        f["pyramid_multiplier"]
                            .as_f64()
                            .or_else(|| f["pyramidMultiplier"].as_f64()),
                    )
                    .push_bind(themes)
                    .push_bind(f["user_count"].as_i64().or_else(|| f["userCount"].as_i64()))
                    .push_bind(
                        f["alpha_count"]
                            .as_i64()
                            .or_else(|| f["alphaCount"].as_i64()),
                    );
            });
            query.push(
                r#" ON CONFLICT(field_id, region, delay, universe) DO UPDATE SET
                    dataset_id=excluded.dataset_id, category=excluded.category,
                    subcategory=excluded.subcategory, field_type=excluded.field_type,
                    coverage=excluded.coverage, raw_json=excluded.raw_json,
                    updated_at=excluded.updated_at, description=excluded.description,
                    dataset_name=excluded.dataset_name, category_id=excluded.category_id,
                    subcategory_id=excluded.subcategory_id, date_coverage=excluded.date_coverage,
                    date_created=excluded.date_created,
                    pyramid_multiplier=excluded.pyramid_multiplier, themes=excluded.themes,
                    user_count=excluded.user_count, alpha_count=excluded.alpha_count "#,
            );
            query.build().execute(&mut **tx).await?;
        }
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
        } else if key == "update_status" {
            Some(6 * 3600)
        } else if key.starts_with("competitions") {
            Some(300)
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
