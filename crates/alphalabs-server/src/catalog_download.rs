use std::{collections::HashSet, sync::Arc, time::Duration};

use super::{
    AppState, CatalogResult, Json, StatusCode, Value, api_error, collect_theme_string,
    error::AppError, extract_offered_markets_all, item_has_underutilized, json, map_brain_field,
    offered_market_rows, simulation_options,
};

const FIELD_API: &str = "application/json;version=3.0";
const DATASET_API: &str = "application/json;version=2.0";
const PAGE_SIZE: usize = 50;
const BULK_FIELD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Selection {
    pub(super) region: String,
    pub(super) delay: i64,
    pub(super) universe: String,
    pub(super) dataset_id: Option<String>,
}

pub(super) async fn start(
    state: &Arc<AppState>,
    agnostic: bool,
    selection: Option<Selection>,
) -> CatalogResult {
    if !*state.signed_in.read().await {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "Sign in to BRAIN to sync",
        ));
    }
    if let Some(seconds) = state.brain.cooldown_remaining_secs().await {
        return Err(api_error(
            StatusCode::TOO_MANY_REQUESTS,
            format!("BRAIN is rate limiting catalog requests. Try again in {seconds} seconds."),
        ));
    }

    let id = state
        .next_task_id
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let label = match &selection {
        Some(selection) => format!(
            "{} D{} {}",
            selection.region, selection.delay, selection.universe
        ),
        None if agnostic => "All Regions".to_owned(),
        None => "BRAIN Datasets".to_owned(),
    };
    let selected_dataset = selection
        .as_ref()
        .and_then(|selection| selection.dataset_id.as_deref());
    let run = json!({
        "id": id, "status": "RUNNING", "all": true, "label": label, "datasetId": selected_dataset,
        "region": if agnostic { "ALL" } else { "" }, "instrumentType": "EQUITY",
        "delay": 0, "universe": "", "phase": "discovering",
        "startedAt": chrono::Utc::now().to_rfc3339(), "finishedAt": null,
        "fraction": 0, "percent": 0, "elapsedSeconds": 0, "etaSeconds": null,
        "totalMarkets": 0, "doneMarkets": 0, "scopesTotal": 0, "scopesDone": 0,
        "fieldsSynced": 0, "datasetsSynced": 0,
        "currentMarket": null, "currentDataset": null, "marketDatasetsDone": 0,
        "marketDatasetsTotal": 0, "marketFieldsFetched": 0, "markets": [], "error": null
    });
    {
        let mut cancelled = state.sync_cancelled.write().await;
        let mut progress = state.sync_progress.write().await;
        if progress
            .as_ref()
            .is_some_and(|run| run["status"] == "RUNNING")
        {
            return Err(api_error(
                StatusCode::CONFLICT,
                "A catalog sync is already running",
            ));
        }
        *cancelled = false;
        *progress = Some(run.clone());
    }
    state.engine.emit("sync", run.clone());
    let state = state.clone();
    tokio::spawn(async move { download(&state, agnostic, selection, run).await });
    Ok(Json(
        json!({"taskId": format!("catalog-{id}"), "runId": id}),
    ))
}

async fn publish(state: &AppState, run: &Value) {
    *state.sync_progress.write().await = Some(run.clone());
    state.engine.emit("sync", run.clone());
}

async fn download(state: &AppState, agnostic: bool, selection: Option<Selection>, mut run: Value) {
    let dataset_id = selection
        .as_ref()
        .and_then(|selection| selection.dataset_id.as_deref());
    let started = std::time::Instant::now();
    let mut synced = (0, 0);
    let mut failures = Vec::new();
    let mut done = 0;
    match simulation_options(state, false).await {
        Ok(options) => {
            let markets: Vec<_> = extract_offered_markets_all(&options, true)
                .into_iter()
                .filter(|(region, delay, universe)| {
                    (region == "ALL") == agnostic
                        && selection.as_ref().is_none_or(|selection| {
                            selection.region == *region
                                && selection.delay == *delay
                                && selection.universe == *universe
                        })
                })
                .collect();
            let total = markets.len();
            let mut rows = offered_market_rows(&markets);
            let mut resume = false;
            // Continue a partial download from the committed market snapshots.
            // When the catalog is already complete, a full sync refreshes it.
            if selection.is_none()
                && let Ok(cached) = super::catalog::markets(state.db.pool()).await
            {
                let completed: Vec<_> = rows
                    .iter()
                    .map(|row| cached.iter().find(|market| completed_market(market, row)))
                    .collect();
                resume = completed.iter().any(Option::is_none);
                if resume {
                    rows = rows
                        .into_iter()
                        .zip(completed)
                        .map(|(row, cached)| cached.cloned().unwrap_or(row))
                        .collect();
                    done = rows
                        .iter()
                        .filter(|market| market["state"] == "done")
                        .count();
                }
            }
            run["totalMarkets"] = json!(total);
            run["scopesTotal"] = json!(total);
            run["doneMarkets"] = json!(done);
            run["scopesDone"] = json!(done);
            if total > 0 {
                run["fraction"] = json!(done as f64 / total as f64);
                run["percent"] = json!(100 * done / total);
            }
            if total == 0 {
                failures
                    .push("BRAIN does not offer the selected market for this account".to_owned());
            }
            for (index, (region, delay, universe)) in markets.into_iter().enumerate() {
                if resume && rows[index]["state"] == "done" {
                    continue;
                }
                if *state.sync_cancelled.read().await {
                    break;
                }
                let label = format!("{region} D{delay} {universe}");
                rows[index]["state"] = json!("fetching");
                run["currentMarket"] = json!(label);
                run["phase"] = json!("datasets");
                run["currentDataset"] = Value::Null;
                run["marketDatasetsDone"] = json!(0);
                run["marketDatasetsTotal"] = json!(0);
                run["marketFieldsFetched"] = json!(0);
                run["elapsedSeconds"] = json!(started.elapsed().as_secs());
                run["markets"] = json!(rows);
                publish(state, &run).await;

                let mut row = rows[index].clone();
                let outcome = if let Some(id) = dataset_id {
                    refresh_dataset(state, &region, delay, &universe, id)
                        .await
                        .map(|fields| (1, fields))
                } else {
                    download_market(state, &region, delay, &universe, &mut row, &mut run).await
                };
                match outcome {
                    Ok((datasets, fields)) => {
                        synced.0 += datasets;
                        synced.1 += fields;
                        done += 1;
                        if dataset_id.is_some() {
                            row["state"] = json!("fields");
                        }
                    }
                    Err(error) if !*state.sync_cancelled.read().await => {
                        row["state"] = json!("failed");
                        failures.push(format!("{label}: {error}"));
                    }
                    Err(_) => {
                        rows[index]["state"] = json!("waiting");
                        run["markets"] = json!(rows);
                        break;
                    }
                }

                rows[index] = row;
                run["markets"] = json!(rows);
                run["doneMarkets"] = json!(done);
                run["scopesDone"] = json!(done);
                run["fraction"] = json!(done as f64 / total as f64);
                run["percent"] = json!(100 * done / total);
                run["elapsedSeconds"] = json!(started.elapsed().as_secs());
                run["fieldsSynced"] = json!(synced.1);
                run["datasetsSynced"] = json!(synced.0);
                publish(state, &run).await;
                if state.brain.cooldown_remaining_secs().await.is_some() {
                    break;
                }
            }
        }
        Err(error) => failures.push(error.to_string()),
    }

    let cancellation = state.sync_cancelled.read().await;
    let cancelled = *cancellation;
    let status = if cancelled {
        "CANCELLED"
    } else if failures.is_empty() {
        "COMPLETE"
    } else if done == 0 {
        "FAILED"
    } else {
        "PARTIAL"
    };
    let error = if cancelled {
        Some("Some markets may still need syncing.".to_owned())
    } else if failures.is_empty() {
        None
    } else {
        Some(failures.join(" · "))
    };
    run["status"] = json!(status);
    run["error"] = json!(error);
    run["currentMarket"] = Value::Null;
    run["currentDataset"] = Value::Null;
    run["finishedAt"] = json!(chrono::Utc::now().to_rfc3339());
    run["elapsedSeconds"] = json!(started.elapsed().as_secs());

    if done > 0 && !cancelled {
        let markets = state.brain_markets.read().await.clone();
        state
            .sync
            .cache_set_json("catalog_markets", &json!(markets))
            .await;
        *state.brain_datasets.write().await = state.sync.load_cached_datasets().await;
        *state.brain_fields.write().await = state.sync.load_cached_fields().await;
        *state.brain_fields_total.write().await =
            super::catalog::total_stored_fields(state.db.pool()).await as usize;
    }
    state
        .sync
        .record_sync_run(
            if agnostic { "REGION_AGNOSTIC" } else { "ALL" },
            status,
            0,
            synced.0,
            synced.1,
            error.as_deref(),
        )
        .await;
    drop(cancellation);
    publish(state, &run).await;
}

pub(super) fn completed_market(stored: &Value, offered: &Value) -> bool {
    stored["state"] == "done"
        && stored["complete"] == true
        && super::same_catalog_market(stored, offered)
}

fn market_query(region: &str, delay: i64, universe: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse_with_params(
        "https://api.worldquantbrain.com/data-sets",
        [
            ("instrumentType", "EQUITY"),
            ("region", region),
            ("delay", &delay.to_string()),
            ("universe", universe),
        ],
    )?;
    Ok(url.query().unwrap_or_default().to_owned())
}

pub(super) async fn list_datasets(
    state: &AppState,
    region: &str,
    delay: i64,
    universe: &str,
) -> anyhow::Result<Vec<Value>> {
    let query = market_query(region, delay, universe)?;
    let body = state
        .brain
        .versioned_json(
            reqwest::Method::GET,
            &format!("/data-sets?{query}"),
            DATASET_API,
            Duration::from_secs(45),
        )
        .await?;
    catalog_rows(body)
}

fn dataset_selector(id: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse_with_params(
        "https://api.worldquantbrain.com/data-fields",
        [("dataset.id", id)],
    )?;
    Ok(url.query().unwrap_or_default().to_owned())
}

async fn field_page(
    state: &AppState,
    query: &str,
    dataset: &str,
    offset: usize,
) -> anyhow::Result<Value> {
    let path = format!("/data-fields?{query}&{dataset}&limit={PAGE_SIZE}&offset={offset}");
    Ok(state
        .brain
        .versioned_json(
            reqwest::Method::GET,
            &path,
            FIELD_API,
            Duration::from_secs(45),
        )
        .await?)
}

pub(super) async fn sample_dataset_fields(
    state: &AppState,
    region: &str,
    delay: i64,
    universe: &str,
    id: &str,
) -> anyhow::Result<Vec<Value>> {
    let query = market_query(region, delay, universe)?;
    let dataset = dataset_selector(id)?;
    response_rows(field_page(state, &query, &dataset, 0).await?)
}

async fn dataset_fields(
    state: &AppState,
    query: &str,
    id: &str,
    whole_catalog: bool,
) -> anyhow::Result<Vec<Value>> {
    let dataset = dataset_selector(id)?;
    let mut offset = 0;
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    loop {
        if whole_catalog && *state.sync_cancelled.read().await {
            anyhow::bail!("Sync cancelled");
        }
        let body = field_page(state, query, &dataset, offset).await?;
        let count = body["count"].as_u64().map(|count| count as usize);
        let page = response_rows(body)?;
        let got = page.len();
        for field in &page {
            let id = field["id"].as_str().filter(|id| !id.is_empty());
            if !id.is_some_and(|id| seen.insert(id.to_owned())) {
                anyhow::bail!("BRAIN repeated a page or returned a field without an ID");
            }
        }
        offset += got;
        fields.extend(page);
        if count.is_some_and(|count| offset >= count) || (count.is_none() && got < PAGE_SIZE) {
            return Ok(fields);
        }
        if got == 0 {
            anyhow::bail!("BRAIN stopped listing fields for {id} at {offset}");
        }
    }
}

async fn refresh_dataset(
    state: &AppState,
    region: &str,
    delay: i64,
    universe: &str,
    id: &str,
) -> anyhow::Result<usize> {
    let dataset = list_datasets(state, region, delay, universe)
        .await?
        .into_iter()
        .find(|row| row["id"] == id)
        .ok_or_else(|| anyhow::anyhow!("BRAIN did not list this dataset in the selected market"))?;
    import_dataset(state, region, delay, universe, dataset, true).await
}

pub(super) async fn import_dataset(
    state: &AppState,
    region: &str,
    delay: i64,
    universe: &str,
    mut dataset: Value,
    managed_sync: bool,
) -> anyhow::Result<usize> {
    let account = state.email.read().await.clone();
    let id = dataset["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Dataset has no ID"))?;
    let query = market_query(region, delay, universe)?;
    let fields = dataset_fields(state, &query, id, managed_sync).await?;
    let count = fields.len();
    let mut mapped_fields = Vec::with_capacity(fields.len());
    for field in fields {
        let mut mapped = map_brain_field(&field);
        set_scope(&mut mapped, region, delay, universe);
        mapped["dataset_id"] = json!(id);
        enrich_field(&mut mapped, &dataset);
        mapped_fields.push(mapped);
    }
    set_scope(&mut dataset, region, delay, universe);
    let cancellation = state.sync_cancelled.read().await;
    if managed_sync && *cancellation {
        anyhow::bail!("Sync cancelled");
    }
    let current = state.signed_in.read().await;
    if !*current || *state.email.read().await != account {
        anyhow::bail!("BRAIN session ended during catalog lookup");
    }
    state
        .sync
        .import_catalog_dataset(&dataset, &mapped_fields)
        .await?;
    // Lab previews and task creation share the in-memory catalog snapshot.
    let id = &dataset["id"];
    let mut existing = state.brain_fields.write().await;
    let incoming: HashSet<_> = mapped_fields
        .iter()
        .filter_map(|f| f["field_id"].as_str())
        .collect();
    existing.retain(|f| {
        !super::same_catalog_market(f, &dataset)
            || (f["dataset_id"] != *id
                && !f["field_id"]
                    .as_str()
                    .is_some_and(|id| incoming.contains(id)))
    });
    existing.extend(mapped_fields);
    drop(existing);
    let mut datasets = state.brain_datasets.write().await;
    datasets.retain(|d| d["id"] != *id || !super::same_catalog_market(d, &dataset));
    datasets.push(dataset);
    Ok(count)
}

async fn download_market(
    state: &AppState,
    region: &str,
    delay: i64,
    universe: &str,
    market: &mut Value,
    run: &mut Value,
) -> anyhow::Result<(usize, usize)> {
    let query = market_query(region, delay, universe)?;
    run["phase"] = json!("fields");
    if region == "ALL" {
        run["phase"] = json!("datasets");
    }
    publish(state, run).await;
    let (mut datasets, bulk) = tokio::try_join!(
        list_datasets(state, region, delay, universe),
        fetch_bulk_market_fields(state, &query, region),
    )?;
    run["phase"] = json!("fields");
    run["marketDatasetsTotal"] = json!(datasets.len());
    publish(state, run).await;
    let mut fields = match bulk {
        Some(rows)
            if !rows.is_empty()
                && (rows.len() != 10_000 || bulk_fields_cover_datasets(&rows, &datasets)) =>
        {
            rows
        }
        _ => read_market_fields(state, &query, region, &datasets, run).await?,
    };

    if *state.sync_cancelled.read().await {
        anyhow::bail!("Sync cancelled");
    }
    let mut seen = HashSet::new();
    for dataset in &mut datasets {
        let Some(id) = dataset["id"].as_str() else {
            anyhow::bail!("BRAIN returned a dataset without an ID");
        };
        if !seen.insert(id.to_owned()) {
            anyhow::bail!("Duplicate dataset ID from BRAIN: {id}");
        }
        set_scope(dataset, region, delay, universe);
    }
    let datasets_by_id: std::collections::HashMap<_, _> = datasets
        .iter()
        .filter_map(|dataset| Some((dataset["id"].as_str()?, dataset)))
        .collect();

    let mut unique_fields: Vec<Value> = Vec::with_capacity(fields.len());
    let mut by_id = std::collections::HashMap::<String, usize>::new();
    for field in fields.drain(..) {
        let Some(id) = field["id"].as_str() else {
            anyhow::bail!("BRAIN returned a field without an ID");
        };
        if let Some(index) = by_id.get(id).copied() {
            if field_rank(&field) < field_rank(&unique_fields[index]) {
                unique_fields[index] = field;
            }
        } else {
            by_id.insert(id.to_owned(), unique_fields.len());
            unique_fields.push(field);
        }
    }
    let mut fields = unique_fields;
    for field in &mut fields {
        let mut mapped = map_brain_field(field);
        set_scope(&mut mapped, region, delay, universe);
        if let Some(dataset) = mapped["dataset_id"]
            .as_str()
            .and_then(|id| datasets_by_id.get(id))
        {
            enrich_field(&mut mapped, dataset);
        }
        *field = mapped;
    }

    market["brainDatasets"] = json!(datasets.len());
    market["brainFields"] = json!(fields.len());
    market["fields"] = json!(fields.len());
    market["state"] = json!("done");
    let cancellation = state.sync_cancelled.read().await;
    if *cancellation {
        anyhow::bail!("Sync cancelled");
    }
    run["phase"] = json!("saving");
    run["marketDatasetsDone"] = json!(datasets.len());
    run["marketFieldsFetched"] = json!(fields.len());
    publish(state, run).await;
    state
        .sync
        .replace_catalog_market(market, &datasets, &fields)
        .await?;
    let mut markets = state.brain_markets.write().await;
    markets.retain(|old| !super::same_catalog_market(old, market));
    markets.push(market.clone());
    Ok((datasets.len(), fields.len()))
}

fn field_rank(field: &Value) -> u8 {
    match field["type"].as_str() {
        Some("MATRIX") => 0,
        Some("VECTOR") => 1,
        Some("GROUP") => 2,
        _ => 3,
    }
}

/// Fetch market fields while the independent dataset metadata request is in flight.
async fn fetch_bulk_market_fields(
    state: &AppState,
    query: &str,
    region: &str,
) -> anyhow::Result<Option<Vec<Value>>> {
    if region != "ALL" {
        let path = format!("/data-fields?{query}");
        let whole =
            state
                .brain
                .versioned_json(reqwest::Method::GET, &path, FIELD_API, BULK_FIELD_TIMEOUT);
        match whole.await {
            Ok(body) => match catalog_rows(body) {
                Ok(rows) => return Ok(Some(rows)),
                Err(_) => tracing::warn!(
                    region,
                    "BRAIN bulk catalog was incomplete; checking datasets individually"
                ),
            },
            Err(error @ (AppError::Unauthorized(_) | AppError::RateLimited { .. })) => {
                return Err(error.into());
            }
            Err(error) => {
                tracing::warn!(region, %error, "BRAIN bulk catalog failed; checking datasets individually")
            }
        }
    }
    Ok(None)
}

async fn read_market_fields(
    state: &AppState,
    query: &str,
    region: &str,
    datasets: &[Value],
    run: &mut Value,
) -> anyhow::Result<Vec<Value>> {
    let mut fields = Vec::new();
    for (index, dataset) in datasets.iter().enumerate() {
        let id = dataset["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| anyhow::anyhow!("BRAIN returned a dataset without an ID"))?;
        if *state.sync_cancelled.read().await {
            anyhow::bail!("Sync cancelled");
        }
        run["currentDataset"] = json!(id);
        publish(state, run).await;
        let rows = if region == "ALL" {
            dataset_fields(state, query, id, true).await?
        } else {
            recover_dataset_fields(state, query, id, dataset).await?
        };
        fields.extend(rows);
        run["marketDatasetsDone"] = json!(index + 1);
        run["marketFieldsFetched"] = json!(fields.len());
    }
    run["currentDataset"] = Value::Null;
    Ok(fields)
}

async fn recover_dataset_fields(
    state: &AppState,
    query: &str,
    id: &str,
    dataset: &Value,
) -> anyhow::Result<Vec<Value>> {
    let selector = dataset_selector(id)?;
    let path = format!("/data-fields?{query}&{selector}");
    let short_bulk = state.brain.versioned_json(
        reqwest::Method::GET,
        &path,
        FIELD_API,
        Duration::from_secs(25),
    );
    match tokio::time::timeout(Duration::from_secs(28), short_bulk).await {
        Ok(Ok(body)) => {
            if let Ok(rows) = catalog_rows(body)
                && bulk_fields_cover_datasets(&rows, std::slice::from_ref(dataset))
                && rows.iter().all(|row| row["dataset"]["id"] == id)
            {
                return Ok(rows);
            }
        }
        Ok(Err(error @ (AppError::Unauthorized(_) | AppError::RateLimited { .. }))) => {
            return Err(error.into());
        }
        _ => {}
    }
    dataset_fields(state, query, id, true).await
}

fn bulk_fields_cover_datasets(fields: &[Value], datasets: &[Value]) -> bool {
    let mut received = std::collections::HashMap::new();
    for field in fields {
        if let Some(dataset) = field["dataset"]["id"].as_str() {
            *received.entry(dataset).or_insert(0u64) += 1;
        }
    }
    datasets.iter().all(|dataset| {
        dataset["fieldCount"]
            .as_u64()
            .or_else(|| dataset["field_count"].as_u64())
            .is_none_or(|expected| {
                let id = dataset["id"].as_str().unwrap_or_default();
                received.get(id).copied().unwrap_or(0) >= expected
            })
    })
}

fn enrich_field(mapped: &mut Value, dataset: &Value) {
    for (field_key, pointer) in [
        ("dataset_name", "/name"),
        ("category_id", "/category/id"),
        ("category_name", "/category/name"),
        ("subcategory_id", "/subcategory/id"),
        ("subcategory_name", "/subcategory/name"),
    ] {
        if mapped[field_key].is_null() {
            mapped[field_key] = dataset.pointer(pointer).cloned().unwrap_or(Value::Null);
        }
    }
    if mapped["themes"].is_null() {
        mapped["themes"] = json!(collect_theme_string(dataset));
    }
    if item_has_underutilized(dataset) {
        mapped["underutilized"] = json!(true);
    }
}

fn set_scope(row: &mut Value, region: &str, delay: i64, universe: &str) {
    row["region"] = json!(region);
    row["delay"] = json!(delay);
    row["universe"] = json!(universe);
}

fn response_rows(mut body: Value) -> anyhow::Result<Vec<Value>> {
    match &mut body {
        Value::Array(rows) => Ok(std::mem::take(rows)),
        Value::Object(body) => match body.remove("results") {
            Some(Value::Array(rows)) => Ok(rows),
            _ => {
                Err(AppError::Upstream("BRAIN catalog response has no results array".into()).into())
            }
        },
        _ => Err(AppError::Upstream("BRAIN returned an invalid catalog response".into()).into()),
    }
}

fn catalog_rows(body: Value) -> anyhow::Result<Vec<Value>> {
    let count = body["count"].as_u64();
    let rows = response_rows(body)?;
    if let Some(count) = count
        && count != rows.len() as u64
    {
        anyhow::bail!(
            "BRAIN reported {count} catalog rows and returned {}",
            rows.len()
        );
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_skips_only_complete_snapshots_for_the_same_market() {
        let offered = json!({"region": "USA", "delay": 1, "universe": "TOP3000"});
        let mut stored = offered.clone();
        stored["state"] = json!("done");
        stored["complete"] = json!(true);
        assert!(completed_market(&stored, &offered));
        stored["complete"] = json!(false);
        assert!(!completed_market(&stored, &offered));
        stored["complete"] = json!(true);
        stored["delay"] = json!(0);
        assert!(!completed_market(&stored, &offered));
    }

    #[test]
    fn bulk_field_validation_rejects_a_truncated_dataset() {
        let datasets = [json!({"id": "pv1", "fieldCount": 2})];
        let first = json!({"id": "close", "dataset": {"id": "pv1"}});
        let second = json!({"id": "isin", "dataset": {"id": "pv1"}});
        assert!(!bulk_fields_cover_datasets(
            std::slice::from_ref(&first),
            &datasets
        ));
        assert!(bulk_fields_cover_datasets(&[first, second], &datasets));
    }

    #[test]
    fn bulk_catalog_accepts_both_shapes_and_rejects_truncation() {
        assert_eq!(catalog_rows(json!([{"id": "a"}])).unwrap().len(), 1);
        assert_eq!(
            catalog_rows(json!({"count": 1, "results": [{"id": "a"}]}))
                .unwrap()
                .len(),
            1
        );
        assert!(catalog_rows(json!({"count": 2, "results": [{"id": "a"}]})).is_err());
        assert!(catalog_rows(json!({"count": 0, "detail": "unexpected"})).is_err());
    }
}
