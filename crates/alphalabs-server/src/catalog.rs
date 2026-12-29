//! Offline-first catalog queries over the synced SQLite copy.
//!
//! The Data Explorer never talks to BRAIN: sync (explicit, in the
//! Sync screen) fills `datasets`/`fields`, and everything here reads
//! that local copy with indexed SQL — FTS5 for smart search when the
//! SQLite build has it (the bundled one does), escaped LIKE
//! otherwise. Nothing is invented: a market that was never synced
//! reads as empty, and BRAIN totals are only reported when a sync
//! actually recorded them in `catalog_markets`.

use serde_json::{Value, json};
use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool};

/// Region BRAIN uses for the region-agnostic market.
const REGION_AGNOSTIC: &str = "ALL";
const FAST_D1_SUFFIX: &str = "_fast_d1";

#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub region: Option<String>,
    pub delay: Option<i64>,
    pub universe: Option<String>,
}

impl Scope {
    pub fn new(region: Option<String>, delay: Option<i64>, universe: Option<String>) -> Self {
        Self {
            region: region.filter(|s| !s.trim().is_empty()),
            delay,
            universe: universe.filter(|s| !s.trim().is_empty()),
        }
    }
}

/// Everything the Data Explorer can narrow on, parsed from the
/// request body the frontend already sends.
#[derive(Debug, Clone, Default)]
pub struct FieldFilter {
    pub search: Option<String>,
    /// "smart" (whole words, ranked) or "text" (exact substring).
    pub search_mode: String,
    pub dataset_ids: Vec<String>,
    pub category_ids: Vec<String>,
    pub subcategory_ids: Vec<String>,
    pub field_ids: Vec<String>,
    pub field_types: Vec<String>,
    /// Theme/tag substrings; every one must match.
    pub themes: Vec<String>,
    pub coverage_min: Option<f64>,
    pub coverage_max: Option<f64>,
    pub date_coverage_min: Option<f64>,
    pub date_coverage_max: Option<f64>,
    pub alpha_count_min: Option<i64>,
    pub alpha_count_max: Option<i64>,
    pub user_count_min: Option<i64>,
    pub user_count_max: Option<i64>,
    pub pyramid_multiplier_min: Option<f64>,
    pub pyramid_multiplier_max: Option<f64>,
    pub date_created_from: Option<String>,
    pub date_created_to: Option<String>,
    pub region_agnostic: bool,
    pub region_exclusive: bool,
    pub underutilized: bool,
    pub fast_d1: bool,
    pub sort_by: String,
    pub sort_desc: bool,
    pub limit: i64,
    pub offset: i64,
}

fn string_list(body: &Value, keys: &[&str]) -> Vec<String> {
    for key in keys {
        match &body[key] {
            Value::Array(arr) => {
                let list: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .take(500)
                    .collect();
                if !list.is_empty() {
                    return list;
                }
            }
            Value::String(s) if !s.trim().is_empty() => {
                return s
                    .split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .take(500)
                    .collect();
            }
            _ => {}
        }
    }
    Vec::new()
}

impl FieldFilter {
    pub fn from_value(body: &Value) -> Self {
        let f64_of = |key: &str| body[key].as_f64();
        let i64_of = |key: &str| {
            body[key]
                .as_i64()
                .or_else(|| body[key].as_f64().map(|v| v as i64))
        };
        let string_of = |key: &str| {
            body[key]
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        Self {
            search: string_of("search"),
            search_mode: string_of("search_mode").unwrap_or_else(|| "smart".into()),
            dataset_ids: string_list(body, &["dataset_ids", "dataset_id"]),
            category_ids: string_list(body, &["category_ids", "category_id"]),
            subcategory_ids: string_list(body, &["subcategory_ids", "subcategory_id"]),
            field_ids: string_list(body, &["field_ids", "field_id"]),
            field_types: string_list(body, &["field_types", "field_type", "type"]),
            themes: string_list(body, &["themes", "theme", "tags", "tag"]),
            coverage_min: f64_of("coverage_min"),
            coverage_max: f64_of("coverage_max"),
            date_coverage_min: f64_of("date_coverage_min"),
            date_coverage_max: f64_of("date_coverage_max"),
            alpha_count_min: i64_of("alpha_count_min"),
            alpha_count_max: i64_of("alpha_count_max"),
            user_count_min: i64_of("user_count_min"),
            user_count_max: i64_of("user_count_max"),
            pyramid_multiplier_min: f64_of("pyramid_multiplier_min"),
            pyramid_multiplier_max: f64_of("pyramid_multiplier_max"),
            date_created_from: string_of("date_created_from"),
            date_created_to: string_of("date_created_to"),
            region_agnostic: body["region_agnostic"].as_bool().unwrap_or(false),
            region_exclusive: body["region_exclusive"].as_bool().unwrap_or(false),
            underutilized: body["underutilized"].as_bool().unwrap_or(false),
            fast_d1: body["fast_d1"].as_bool().unwrap_or(false),
            sort_by: string_of("sort_by").unwrap_or_else(|| "alpha_count".into()),
            sort_desc: body["sort_desc"].as_bool().unwrap_or(true),
            limit: i64_of("limit").unwrap_or(100).clamp(1, 500),
            offset: i64_of("offset").unwrap_or(0).max(0),
        }
    }

    fn smart(&self) -> bool {
        self.search_mode != "text" && self.search_mode != "exact"
    }
}

/// Search words: alphanumeric runs, lowercased, deduplicated. Field
/// ids split on `_`, so "news sentiment" and "news_sentiment" ask
/// the same question.
pub fn search_tokens(search: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for token in search
        .split(|c: char| !c.is_alphanumeric())
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
    {
        if !tokens.contains(&token) {
            tokens.push(token);
        }
        if tokens.len() >= 8 {
            break;
        }
    }
    tokens
}

/// A LIKE pattern matching `text` anywhere, with `%`, `_` and `\`
/// escaped so they mean themselves (field ids are full of `_`).
pub fn like_contains(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

#[derive(Debug, Clone, PartialEq)]
enum SearchClause {
    None,
    /// Exact substring over field id / description.
    Exact(String),
    /// FTS5 MATCH expression (prefix terms, AND or OR joined).
    Fts(String),
    /// LIKE fallback for smart search without FTS5.
    LikeTokens {
        tokens: Vec<String>,
        conjunctive: bool,
    },
}

impl SearchClause {
    fn uses_fts(&self) -> bool {
        matches!(self, SearchClause::Fts(_))
    }
}

/// Decide how the search runs for this scope. Smart search first
/// asks for every word; when no synced field in the market answers
/// all of them it widens to any word, so a slightly-too-specific
/// query still finds its neighbours instead of a bare empty table.
/// Resolved once per request so the page and its facets agree.
async fn resolve_search(
    pool: &SqlitePool,
    fts_available: bool,
    scope: &Scope,
    filter: &FieldFilter,
) -> Result<SearchClause, sqlx::Error> {
    let Some(search) = filter.search.as_deref() else {
        return Ok(SearchClause::None);
    };
    if !filter.smart() {
        return Ok(SearchClause::Exact(like_contains(&search.to_lowercase())));
    }
    let tokens = search_tokens(search);
    if tokens.is_empty() {
        return Ok(SearchClause::Exact(like_contains(&search.to_lowercase())));
    }
    if tokens.len() == 1 {
        return Ok(smart_clause(fts_available, &tokens, true));
    }
    let conjunctive = smart_clause(fts_available, &tokens, true);
    let mut qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*)");
    qb.push(from_fields(&conjunctive));
    push_scope(&mut qb, scope, "f");
    push_search(&mut qb, &conjunctive);
    let count: i64 = qb.build_query_scalar().fetch_one(pool).await?;
    if count > 0 {
        Ok(conjunctive)
    } else {
        Ok(smart_clause(fts_available, &tokens, false))
    }
}

fn smart_clause(fts_available: bool, tokens: &[String], conjunctive: bool) -> SearchClause {
    if fts_available {
        // Tokens are alphanumeric by construction, so quoting them
        // as prefix terms cannot break out of the MATCH expression.
        let joiner = if conjunctive { " AND " } else { " OR " };
        let expr = tokens
            .iter()
            .map(|t| format!("\"{t}\"*"))
            .collect::<Vec<_>>()
            .join(joiner);
        SearchClause::Fts(expr)
    } else {
        SearchClause::LikeTokens {
            tokens: tokens.to_vec(),
            conjunctive,
        }
    }
}

fn push_scope(qb: &mut QueryBuilder<'_, Sqlite>, scope: &Scope, alias: &str) {
    if let Some(region) = &scope.region {
        qb.push(format!(" AND {alias}.region = "))
            .push_bind(region.clone());
    }
    if let Some(delay) = scope.delay {
        qb.push(format!(" AND {alias}.delay = ")).push_bind(delay);
    }
    if let Some(universe) = &scope.universe {
        qb.push(format!(" AND {alias}.universe = "))
            .push_bind(universe.clone());
    }
}

fn push_search(qb: &mut QueryBuilder<'_, Sqlite>, search: &SearchClause) {
    match search {
        SearchClause::None => {}
        SearchClause::Exact(pattern) => {
            qb.push(" AND (lower(f.field_id) LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR lower(COALESCE(f.description, '')) LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\')");
        }
        SearchClause::Fts(expr) => {
            qb.push(" AND fields_fts MATCH ").push_bind(expr.clone());
        }
        SearchClause::LikeTokens {
            tokens,
            conjunctive,
        } => {
            let joiner = if *conjunctive { " AND " } else { " OR " };
            qb.push(" AND (");
            for (i, token) in tokens.iter().enumerate() {
                if i > 0 {
                    qb.push(joiner);
                }
                let pattern = like_contains(token);
                qb.push("(lower(f.field_id) LIKE ")
                    .push_bind(pattern.clone())
                    .push(" ESCAPE '\\' OR lower(COALESCE(f.description, '')) LIKE ")
                    .push_bind(pattern.clone())
                    .push(" ESCAPE '\\' OR lower(COALESCE(f.themes, '')) LIKE ")
                    .push_bind(pattern)
                    .push(" ESCAPE '\\')");
            }
            qb.push(")");
        }
    }
}

/// Which filter group a facet count leaves out, so a control's own
/// choices keep their counts while everything else narrows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exclude {
    None,
    Dataset,
    Category,
    Type,
    DateAdded,
    FastD1,
    Underutilized,
    RegionAgnostic,
    RegionExclusive,
}

fn push_in(qb: &mut QueryBuilder<'_, Sqlite>, column: &str, values: &[String]) {
    qb.push(format!(" AND {column} IN ("));
    let mut separated = qb.separated(", ");
    for value in values {
        separated.push_bind(value.clone());
    }
    qb.push(")");
}

fn push_filter(
    qb: &mut QueryBuilder<'_, Sqlite>,
    scope: &Scope,
    filter: &FieldFilter,
    search: &SearchClause,
    exclude: Exclude,
) {
    push_scope(qb, scope, "f");
    push_search(qb, search);
    if exclude != Exclude::Dataset && !filter.dataset_ids.is_empty() {
        push_in(qb, "f.dataset_id", &filter.dataset_ids);
    }
    if exclude != Exclude::Category && !filter.category_ids.is_empty() {
        qb.push(" AND (");
        qb.push("COALESCE(f.category_id, f.category) IN (");
        let mut separated = qb.separated(", ");
        for value in &filter.category_ids {
            separated.push_bind(value.clone());
        }
        qb.push(") OR f.category IN (");
        let mut separated = qb.separated(", ");
        for value in &filter.category_ids {
            separated.push_bind(value.clone());
        }
        qb.push("))");
    }
    if !filter.subcategory_ids.is_empty() {
        qb.push(" AND (COALESCE(f.subcategory_id, f.subcategory) IN (");
        let mut separated = qb.separated(", ");
        for value in &filter.subcategory_ids {
            separated.push_bind(value.clone());
        }
        qb.push(") OR f.subcategory IN (");
        let mut separated = qb.separated(", ");
        for value in &filter.subcategory_ids {
            separated.push_bind(value.clone());
        }
        qb.push("))");
    }
    if !filter.field_ids.is_empty() {
        push_in(qb, "f.field_id", &filter.field_ids);
    }
    if exclude != Exclude::Type && !filter.field_types.is_empty() {
        push_in(qb, "f.field_type", &filter.field_types);
    }
    for theme in &filter.themes {
        qb.push(" AND lower(COALESCE(f.themes, '')) LIKE ")
            .push_bind(like_contains(&theme.to_lowercase()))
            .push(" ESCAPE '\\'");
    }
    let ranges: [(&str, Option<f64>, &str); 6] = [
        ("f.coverage", filter.coverage_min, ">="),
        ("f.coverage", filter.coverage_max, "<="),
        ("f.date_coverage", filter.date_coverage_min, ">="),
        ("f.date_coverage", filter.date_coverage_max, "<="),
        ("f.pyramid_multiplier", filter.pyramid_multiplier_min, ">="),
        ("f.pyramid_multiplier", filter.pyramid_multiplier_max, "<="),
    ];
    for (column, bound, op) in ranges {
        if let Some(bound) = bound {
            qb.push(format!(" AND {column} {op} ")).push_bind(bound);
        }
    }
    let int_ranges: [(&str, Option<i64>, &str); 4] = [
        ("f.alpha_count", filter.alpha_count_min, ">="),
        ("f.alpha_count", filter.alpha_count_max, "<="),
        ("f.user_count", filter.user_count_min, ">="),
        ("f.user_count", filter.user_count_max, "<="),
    ];
    for (column, bound, op) in int_ranges {
        if let Some(bound) = bound {
            qb.push(format!(" AND {column} {op} ")).push_bind(bound);
        }
    }
    if exclude != Exclude::DateAdded {
        if let Some(from) = &filter.date_created_from {
            qb.push(" AND substr(f.date_created, 1, 7) >= substr(")
                .push_bind(from.clone())
                .push(", 1, 7)");
        }
        if let Some(to) = &filter.date_created_to {
            qb.push(" AND substr(f.date_created, 1, 7) <= substr(")
                .push_bind(to.clone())
                .push(", 1, 7)");
        }
    }
    if filter.fast_d1 && exclude != Exclude::FastD1 {
        qb.push(" AND f.field_id LIKE ")
            .push_bind(format!(
                "%{}",
                like_contains(FAST_D1_SUFFIX).trim_matches('%')
            ))
            .push(" ESCAPE '\\'");
    }
    if filter.underutilized && exclude != Exclude::Underutilized {
        qb.push(
            " AND (LOWER(COALESCE(f.themes, '')) LIKE '%underutilized%'
              OR COALESCE(json_extract(f.raw_json, '$.underutilized'), 0) = 1)",
        );
    }
    if filter.region_agnostic
        && exclude != Exclude::RegionAgnostic
        && scope.region.as_deref() != Some(REGION_AGNOSTIC)
    {
        // Also present in the All Regions market (same delay/universe
        // when the scope pins them).
        qb.push(
            " AND EXISTS (SELECT 1 FROM fields a WHERE a.field_id = f.field_id
                          AND a.region = ",
        )
        .push_bind(REGION_AGNOSTIC)
        .push(" AND a.delay = f.delay AND a.universe = f.universe)");
    }
    if filter.region_exclusive
        && exclude != Exclude::RegionExclusive
        && let Some(region) = &scope.region
    {
        qb.push(
            " AND NOT EXISTS (SELECT 1 FROM fields o WHERE o.field_id = f.field_id
                              AND o.region <> ",
        )
        .push_bind(region.clone())
        .push(")");
    }
}

fn from_fields(search: &SearchClause) -> &'static str {
    if search.uses_fts() {
        // CROSS JOIN pins the join order: the FTS index must drive.
        // Left to choose, the planner can drive from a fields scope
        // index and probe the FTS table per row, which turns a
        // 30k-field count from ~20ms into ~90s.
        " FROM fields_fts CROSS JOIN fields f ON fields_fts.rowid = f.rowid WHERE 1 = 1"
    } else {
        " FROM fields f WHERE 1 = 1"
    }
}

const FIELD_COLUMNS: &str = "f.field_id, f.description, f.dataset_id, f.dataset_name,
    f.category_id, f.category AS category_name, f.subcategory_id,
    f.subcategory AS subcategory_name, f.field_type, f.coverage, f.date_coverage,
    f.date_created, f.pyramid_multiplier, f.themes, f.user_count, f.alpha_count,
    f.region, f.delay, f.universe, f.updated_at";

fn field_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "field_id": row.get::<String, _>("field_id"),
        "description": row.get::<Option<String>, _>("description"),
        "dataset_id": row.get::<Option<String>, _>("dataset_id"),
        "dataset_name": row.get::<Option<String>, _>("dataset_name"),
        "category_id": row.get::<Option<String>, _>("category_id"),
        "category_name": row.get::<Option<String>, _>("category_name"),
        "subcategory_id": row.get::<Option<String>, _>("subcategory_id"),
        "subcategory_name": row.get::<Option<String>, _>("subcategory_name"),
        "field_type": row.get::<Option<String>, _>("field_type"),
        "coverage": row.get::<Option<f64>, _>("coverage"),
        "date_coverage": row.get::<Option<f64>, _>("date_coverage"),
        "date_created": row.get::<Option<String>, _>("date_created"),
        "pyramid_multiplier": row.get::<Option<f64>, _>("pyramid_multiplier"),
        "themes": row.get::<Option<String>, _>("themes"),
        "user_count": row.get::<Option<i64>, _>("user_count"),
        "alpha_count": row.get::<Option<i64>, _>("alpha_count"),
        "region": row.get::<String, _>("region"),
        "delay": row.get::<i64, _>("delay"),
        "universe": row.get::<String, _>("universe"),
        "instrument_type": "EQUITY",
        "synced_at": iso_from_epoch(row.get::<i64, _>("updated_at")),
    })
}

fn sort_column(sort_by: &str) -> Option<&'static str> {
    Some(match sort_by {
        "field_id" => "f.field_id",
        "dataset_id" => "f.dataset_id",
        "category_id" => "COALESCE(f.category_id, f.category)",
        "coverage" => "f.coverage",
        "date_coverage" => "f.date_coverage",
        "user_count" => "f.user_count",
        "alpha_count" => "f.alpha_count",
        "pyramid_multiplier" => "f.pyramid_multiplier",
        "field_type" => "f.field_type",
        "date_created" => "f.date_created",
        _ => return None,
    })
}

/// One filtered, sorted, paginated page of fields plus the total
/// behind it, both narrowed the same way, from the local copy only.
pub async fn fields_page(
    pool: &SqlitePool,
    fts_available: bool,
    scope: &Scope,
    filter: &FieldFilter,
) -> Result<Value, sqlx::Error> {
    let search = resolve_search(pool, fts_available, scope, filter).await?;

    let mut count_qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*)");
    count_qb.push(from_fields(&search));
    push_filter(&mut count_qb, scope, filter, &search, Exclude::None);
    let total: i64 = count_qb.build_query_scalar().fetch_one(pool).await?;

    let mut qb = QueryBuilder::<Sqlite>::new(format!("SELECT {FIELD_COLUMNS}"));
    qb.push(from_fields(&search));
    push_filter(&mut qb, scope, filter, &search, Exclude::None);
    let relevance = filter.sort_by == "relevance" && search.uses_fts();
    if relevance {
        // bm25: lower is a better match; field id and description
        // outweigh taxonomy, themes sit in between.
        qb.push(if filter.sort_desc {
            " ORDER BY bm25(fields_fts, 10.0, 5.0, 2.0, 1.0, 1.0, 3.0) ASC"
        } else {
            " ORDER BY bm25(fields_fts, 10.0, 5.0, 2.0, 1.0, 1.0, 3.0) DESC"
        });
    } else if let Some(column) = sort_column(&filter.sort_by) {
        qb.push(format!(
            " ORDER BY {column} {} NULLS LAST",
            if filter.sort_desc { "DESC" } else { "ASC" }
        ));
    } else {
        qb.push(" ORDER BY f.alpha_count DESC NULLS LAST");
    }
    qb.push(", f.field_id ASC, f.region ASC, f.delay ASC, f.universe ASC LIMIT ")
        .push_bind(filter.limit)
        .push(" OFFSET ")
        .push_bind(filter.offset);
    let rows = qb.build().fetch_all(pool).await?;
    let results: Vec<Value> = rows.iter().map(field_row).collect();

    Ok(json!({
        "limit": filter.limit,
        "offset": filter.offset,
        "total": total,
        "results": results,
        "source": "local",
        "search_index": if fts_available { "fts5" } else { "like" },
    }))
}

// Internal facet helper; callers pass the grouping positionally.
#[allow(clippy::too_many_arguments)]
async fn facet_group(
    pool: &SqlitePool,
    scope: &Scope,
    filter: &FieldFilter,
    search: &SearchClause,
    exclude: Exclude,
    select: &str,
    group_by: &str,
    order_by: &str,
) -> Result<Vec<sqlx::sqlite::SqliteRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(format!("SELECT {select}"));
    qb.push(from_fields(search));
    push_filter(&mut qb, scope, filter, search, exclude);
    qb.push(format!(" GROUP BY {group_by} ORDER BY {order_by}"));
    qb.build().fetch_all(pool).await
}

async fn availability_count(
    pool: &SqlitePool,
    scope: &Scope,
    filter: &FieldFilter,
    search: &SearchClause,
    toggle: Exclude,
) -> Result<i64, sqlx::Error> {
    // Count as if this toggle were on, whatever its current state,
    // with every other filter left as the user set it.
    let mut narrowed = filter.clone();
    match toggle {
        Exclude::FastD1 => narrowed.fast_d1 = true,
        Exclude::Underutilized => narrowed.underutilized = true,
        Exclude::RegionAgnostic => narrowed.region_agnostic = true,
        Exclude::RegionExclusive => narrowed.region_exclusive = true,
        _ => {}
    }
    let mut qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*)");
    qb.push(from_fields(search));
    push_filter(&mut qb, scope, &narrowed, search, Exclude::None);
    qb.build_query_scalar().fetch_one(pool).await
}

/// Filter choices with counts under the other active filters.
pub async fn facets(
    pool: &SqlitePool,
    fts_available: bool,
    scope: &Scope,
    filter: &FieldFilter,
) -> Result<Value, sqlx::Error> {
    let search = resolve_search(pool, fts_available, scope, filter).await?;

    let categories = facet_group(
        pool,
        scope,
        filter,
        &search,
        Exclude::Category,
        "COALESCE(f.category_id, f.category) AS id, MAX(f.category) AS name, COUNT(*) AS n",
        "id",
        "n DESC, id ASC",
    )
    .await?;
    let subcategories = facet_group(
        pool,
        scope,
        filter,
        &search,
        Exclude::Category,
        "COALESCE(f.subcategory_id, f.subcategory) AS id, MAX(f.subcategory) AS name,
         MAX(COALESCE(f.category_id, f.category)) AS category_id, COUNT(*) AS n",
        "id",
        "n DESC, id ASC",
    )
    .await?;
    let datasets = facet_group(
        pool,
        scope,
        filter,
        &search,
        Exclude::Dataset,
        "f.dataset_id AS id, MAX(COALESCE(f.category_id, f.category)) AS category_id,
         MAX(COALESCE(f.subcategory_id, f.subcategory)) AS subcategory_id, COUNT(*) AS n",
        "f.dataset_id",
        "n DESC, id ASC",
    )
    .await?;
    let types = facet_group(
        pool,
        scope,
        filter,
        &search,
        Exclude::Type,
        "f.field_type AS id, COUNT(*) AS n",
        "f.field_type",
        "n DESC, id ASC",
    )
    .await?;
    let months = facet_group(
        pool,
        scope,
        filter,
        &search,
        Exclude::DateAdded,
        "substr(f.date_created, 1, 7) || '-01' AS id, COUNT(*) AS n",
        "id",
        "id ASC",
    )
    .await?;

    let group_json = |rows: Vec<sqlx::sqlite::SqliteRow>, extra: &[&str]| -> Vec<Value> {
        rows.iter()
            .filter_map(|row| {
                let id = row.get::<Option<String>, _>("id")?;
                let mut value = json!({ "id": id, "n": row.get::<i64, _>("n") });
                for key in extra {
                    value[key] = json!(row.get::<Option<String>, _>(*key));
                }
                Some(value)
            })
            .collect()
    };

    Ok(json!({
        "availability": {
            "fast_d1": availability_count(pool, scope, filter, &search, Exclude::FastD1).await?,
            "underutilized": availability_count(pool, scope, filter, &search, Exclude::Underutilized).await?,
            "region_agnostic": availability_count(pool, scope, filter, &search, Exclude::RegionAgnostic).await?,
            "region_exclusive": availability_count(pool, scope, filter, &search, Exclude::RegionExclusive).await?,
        },
        "categories": group_json(categories, &["name"]),
        "subcategories": group_json(subcategories, &["name", "category_id"]),
        "datasets": group_json(datasets, &["category_id", "subcategory_id"]),
        "types": group_json(types, &[]),
        "date_added": months.iter().filter_map(|row| {
            row.get::<Option<String>, _>("id")
                .map(|month| json!({ "month": month, "fields": row.get::<i64, _>("n") }))
        }).collect::<Vec<_>>(),
    }))
}

/// Headline numbers for one market, from stored rows only.
pub async fn counts(pool: &SqlitePool, scope: &Scope) -> Result<Value, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT COUNT(*) AS fields,
                COUNT(DISTINCT f.dataset_id) AS field_datasets,
                COUNT(DISTINCT COALESCE(f.category_id, f.category)) AS categories,
                COUNT(DISTINCT COALESCE(f.subcategory_id, f.subcategory)) AS subcategories
         FROM fields f WHERE 1 = 1",
    );
    push_scope(&mut qb, scope, "f");
    let row = qb.build().fetch_one(pool).await?;

    let mut ds_qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM datasets d WHERE 1 = 1");
    push_scope(&mut ds_qb, scope, "d");
    let stored_datasets: i64 = ds_qb.build_query_scalar().fetch_one(pool).await?;
    let operators: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM operators")
        .fetch_one(pool)
        .await
        .unwrap_or(0);

    let fields = row.get::<i64, _>("fields");
    Ok(json!({
        "fields": fields,
        // Datasets synced as datasets; if only fields arrived, the
        // distinct datasets behind them is the honest count.
        "datasets": if stored_datasets > 0 { stored_datasets } else { row.get::<i64, _>("field_datasets") },
        "categories": row.get::<i64, _>("categories"),
        "subcategories": row.get::<i64, _>("subcategories"),
        "operators": operators,
        "synced": fields > 0 || stored_datasets > 0,
    }))
}

/// Range bounds for the filter controls, in this market only.
/// Empty market: every bound null, no invented ranges.
pub async fn stats(pool: &SqlitePool, scope: &Scope) -> Result<Value, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT MIN(f.alpha_count) AS alpha_count_min, MAX(f.alpha_count) AS alpha_count_max,
                MIN(f.user_count) AS user_count_min, MAX(f.user_count) AS user_count_max,
                MIN(f.coverage) AS coverage_min, MAX(f.coverage) AS coverage_max,
                MIN(f.date_coverage) AS date_coverage_min,
                MAX(f.date_coverage) AS date_coverage_max,
                MIN(f.pyramid_multiplier) AS pyramid_multiplier_min,
                MAX(f.pyramid_multiplier) AS pyramid_multiplier_max,
                COUNT(f.coverage) AS coverage_n
         FROM fields f WHERE 1 = 1",
    );
    push_scope(&mut qb, scope, "f");
    let row = qb.build().fetch_one(pool).await?;

    // Median coverage without loading the column into memory.
    let coverage_n = row.get::<i64, _>("coverage_n");
    let coverage_median = if coverage_n > 0 {
        let mut med_qb = QueryBuilder::<Sqlite>::new(
            "SELECT f.coverage FROM fields f WHERE f.coverage IS NOT NULL",
        );
        push_scope(&mut med_qb, scope, "f");
        med_qb
            .push(" ORDER BY f.coverage ASC LIMIT 1 OFFSET ")
            .push_bind(coverage_n / 2);
        med_qb
            .build_query_scalar::<Option<f64>>()
            .fetch_optional(pool)
            .await?
            .flatten()
    } else {
        None
    };

    let mut months_qb = QueryBuilder::<Sqlite>::new(
        "SELECT substr(f.date_created, 1, 7) || '-01' AS month, COUNT(*) AS n
         FROM fields f WHERE f.date_created IS NOT NULL",
    );
    push_scope(&mut months_qb, scope, "f");
    months_qb.push(" GROUP BY month ORDER BY month ASC");
    let months = months_qb.build().fetch_all(pool).await?;

    Ok(json!({
        "alpha_count_min": row.get::<Option<i64>, _>("alpha_count_min"),
        "alpha_count_max": row.get::<Option<i64>, _>("alpha_count_max"),
        "user_count_min": row.get::<Option<i64>, _>("user_count_min"),
        "user_count_max": row.get::<Option<i64>, _>("user_count_max"),
        "coverage_min": row.get::<Option<f64>, _>("coverage_min"),
        "coverage_median": coverage_median,
        "coverage_max": row.get::<Option<f64>, _>("coverage_max"),
        "date_coverage_min": row.get::<Option<f64>, _>("date_coverage_min"),
        "date_coverage_max": row.get::<Option<f64>, _>("date_coverage_max"),
        "pyramid_multiplier_min": row.get::<Option<f64>, _>("pyramid_multiplier_min"),
        "pyramid_multiplier_max": row.get::<Option<f64>, _>("pyramid_multiplier_max"),
        "date_added": months.iter().filter_map(|r| {
            r.get::<Option<String>, _>("month")
                .map(|month| json!({ "month": month, "fields": r.get::<i64, _>("n") }))
        }).collect::<Vec<_>>(),
    }))
}

const DATASET_COLUMNS: &str = "d.dataset_id, d.name, d.description, d.category_id,
    d.category AS category_name, d.subcategory_id, d.subcategory AS subcategory_name,
    d.field_count, d.coverage, d.alpha_count, d.user_count, d.pyramid_multiplier,
    d.region, d.delay, d.universe, d.updated_at,
    (SELECT COUNT(*) FROM fields f WHERE f.dataset_id = d.dataset_id
       AND f.region = d.region AND f.delay = d.delay AND f.universe = d.universe)
       AS fields_stored";

fn dataset_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "dataset_id": row.get::<String, _>("dataset_id"),
        "name": row.get::<Option<String>, _>("name"),
        "description": row.get::<Option<String>, _>("description"),
        "category_id": row.get::<Option<String>, _>("category_id"),
        "category_name": row.get::<Option<String>, _>("category_name"),
        "category": row.get::<Option<String>, _>("category_name"),
        "subcategory_id": row.get::<Option<String>, _>("subcategory_id"),
        "subcategory_name": row.get::<Option<String>, _>("subcategory_name"),
        "subcategory": row.get::<Option<String>, _>("subcategory_name"),
        "field_count": row.get::<Option<i64>, _>("field_count"),
        "fields_stored": row.get::<i64, _>("fields_stored"),
        "coverage": row.get::<Option<f64>, _>("coverage"),
        "alpha_count": row.get::<Option<i64>, _>("alpha_count"),
        "user_count": row.get::<Option<i64>, _>("user_count"),
        "pyramid_multiplier": row.get::<Option<f64>, _>("pyramid_multiplier"),
        "value_score": Value::Null,
        "region": row.get::<String, _>("region"),
        "delay": row.get::<i64, _>("delay"),
        "universe": row.get::<String, _>("universe"),
        "instrument_type": "EQUITY",
        "synced_at": iso_from_epoch(row.get::<i64, _>("updated_at")),
    })
}

/// Datasets in a market from the local copy, optionally narrowed by
/// text (id/name/description) or category, sorted and paginated
/// when the caller asks. Defaults return the whole market, as the
/// dataset picker expects.
pub async fn datasets(
    pool: &SqlitePool,
    scope: &Scope,
    search: Option<&str>,
    category: Option<&str>,
    sort_by: Option<&str>,
    limit: Option<i64>,
    offset: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {DATASET_COLUMNS} FROM datasets d WHERE 1 = 1"
    ));
    push_scope(&mut qb, scope, "d");
    if let Some(search) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = like_contains(&search.to_lowercase());
        qb.push(" AND (lower(d.dataset_id) LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR lower(COALESCE(d.name, '')) LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR lower(COALESCE(d.description, '')) LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\')");
    }
    if let Some(category) = category.map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND (COALESCE(d.category_id, d.category) = ")
            .push_bind(category.to_string())
            .push(" OR d.category = ")
            .push_bind(category.to_string())
            .push(")");
    }
    let order = match sort_by {
        Some("name") => "d.name ASC NULLS LAST",
        Some("field_count") => "d.field_count DESC NULLS LAST",
        Some("coverage") => "d.coverage DESC NULLS LAST",
        Some("alpha_count") => "d.alpha_count DESC NULLS LAST",
        _ => "d.dataset_id ASC",
    };
    qb.push(format!(
        " ORDER BY {order}, d.region ASC, d.delay ASC, d.universe ASC"
    ));
    if let Some(limit) = limit {
        qb.push(" LIMIT ")
            .push_bind(limit.clamp(1, 2000))
            .push(" OFFSET ")
            .push_bind(offset.max(0));
    }
    let rows = qb.build().fetch_all(pool).await?;
    Ok(rows.iter().map(dataset_row).collect())
}

/// One dataset from the local copy, with how many of its fields are
/// actually stored. `None` means not synced for that market.
pub async fn dataset_detail(
    pool: &SqlitePool,
    scope: &Scope,
    dataset_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {DATASET_COLUMNS} FROM datasets d WHERE d.dataset_id = "
    ));
    qb.push_bind(dataset_id.to_string());
    push_scope(&mut qb, scope, "d");
    qb.push(" ORDER BY d.region ASC, d.delay ASC, d.universe ASC LIMIT 1");
    let row = qb.build().fetch_optional(pool).await?;
    Ok(row.as_ref().map(dataset_row))
}

/// One field in one market, from the local copy.
pub async fn field_detail(
    pool: &SqlitePool,
    scope: &Scope,
    field_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let mut qb = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {FIELD_COLUMNS}, f.raw_json FROM fields f WHERE f.field_id = "
    ));
    qb.push_bind(field_id.to_string());
    push_scope(&mut qb, scope, "f");
    qb.push(" ORDER BY f.region ASC, f.delay ASC, f.universe ASC LIMIT 1");
    let row = qb.build().fetch_optional(pool).await?;
    Ok(row.as_ref().map(|row| {
        let mut detail = field_row(row);
        if let Ok(raw) = serde_json::from_str::<Value>(row.get::<&str, _>("raw_json")) {
            detail["region_coverage"] = raw["region_coverage"]
                .as_i64()
                .or_else(|| raw["regionCoverage"].as_i64())
                .into();
        }
        detail
    }))
}

/// Every synced market holding this field.
pub async fn field_availability(
    pool: &SqlitePool,
    field_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT region, delay, universe, field_type, coverage, alpha_count, updated_at
         FROM fields WHERE field_id = ?1 ORDER BY region ASC, delay ASC, universe ASC",
    )
    .bind(field_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "region": row.get::<String, _>("region"),
                "delay": row.get::<i64, _>("delay"),
                "universe": row.get::<String, _>("universe"),
                "instrument_type": "EQUITY",
                "field_type": row.get::<Option<String>, _>("field_type"),
                "coverage": row.get::<Option<f64>, _>("coverage"),
                "alpha_count": row.get::<Option<i64>, _>("alpha_count"),
                "synced_at": iso_from_epoch(row.get::<i64, _>("updated_at")),
            })
        })
        .collect())
}

/// Distinct fields matching text in any synced market, most-used
/// first — the editor/pool autocomplete. Smart (FTS5/LIKE tokens)
/// so partial words find their field.
pub async fn field_search(
    pool: &SqlitePool,
    fts_available: bool,
    search: &str,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let filter = FieldFilter {
        search: Some(search.trim().to_string()).filter(|s| !s.is_empty()),
        ..FieldFilter::default()
    };
    let scope = Scope::default();
    let clause = resolve_search(pool, fts_available, &scope, &filter).await?;
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT f.field_id AS id, MAX(f.description) AS description,
                MAX(f.alpha_count) AS alpha_count, MAX(f.dataset_id) AS dataset_id,
                MAX(f.field_type) AS field_type",
    );
    qb.push(from_fields(&clause));
    push_filter(&mut qb, &scope, &filter, &clause, Exclude::None);
    qb.push(" GROUP BY f.field_id ORDER BY alpha_count DESC NULLS LAST, id ASC LIMIT ")
        .push_bind(limit.clamp(1, 200));
    let rows = qb.build().fetch_all(pool).await?;
    Ok(rows
        .iter()
        .map(|row| {
            let alpha_count = row.get::<Option<i64>, _>("alpha_count");
            json!({
                "id": row.get::<String, _>("id"),
                "field_id": row.get::<String, _>("id"),
                "description": row.get::<Option<String>, _>("description"),
                "alphaCount": alpha_count,
                "alpha_count": alpha_count,
                "dataset_id": row.get::<Option<String>, _>("dataset_id"),
                "field_type": row.get::<Option<String>, _>("field_type"),
            })
        })
        .collect())
}

/// Paste-ready outline of the picked fields/datasets in one market,
/// naming the picks the local copy does not hold.
pub async fn fields_outline(
    pool: &SqlitePool,
    scope: &Scope,
    field_ids: &[String],
    dataset_ids: &[String],
) -> Result<Value, sqlx::Error> {
    if field_ids.is_empty() && dataset_ids.is_empty() {
        return Ok(json!({ "fields": 0, "missing": [], "text": "" }));
    }
    let mut qb =
        QueryBuilder::<Sqlite>::new(format!("SELECT {FIELD_COLUMNS} FROM fields f WHERE ("));
    let mut first = true;
    if !field_ids.is_empty() {
        qb.push("f.field_id IN (");
        let mut separated = qb.separated(", ");
        for id in field_ids.iter().take(500) {
            separated.push_bind(id.clone());
        }
        qb.push(")");
        first = false;
    }
    if !dataset_ids.is_empty() {
        if !first {
            qb.push(" OR ");
        }
        qb.push("f.dataset_id IN (");
        let mut separated = qb.separated(", ");
        for id in dataset_ids.iter().take(500) {
            separated.push_bind(id.clone());
        }
        qb.push(")");
    }
    qb.push(")");
    push_scope(&mut qb, scope, "f");
    qb.push(" ORDER BY COALESCE(f.category, ''), COALESCE(f.subcategory, ''), COALESCE(f.dataset_id, ''), f.field_id");
    let rows = qb.build().fetch_all(pool).await?;

    let mut lines: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in &rows {
        let id = row.get::<String, _>("field_id");
        if !seen.insert(id.clone()) {
            continue;
        }
        lines.push(format!(
            "- {id} ({}, {}, coverage {}): {}",
            row.get::<Option<String>, _>("field_type")
                .unwrap_or_default(),
            row.get::<Option<String>, _>("dataset_id")
                .unwrap_or_default(),
            row.get::<Option<f64>, _>("coverage")
                .map(|c| format!("{c:.2}"))
                .unwrap_or_else(|| "-".into()),
            row.get::<Option<String>, _>("description")
                .unwrap_or_default(),
        ));
    }
    let missing: Vec<String> = field_ids
        .iter()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect();
    Ok(json!({
        "fields": lines.len(),
        "missing": missing,
        "text": lines.join("\n"),
    }))
}

/// Markets with stored fields, with real stored counts and the last
/// time a row in each market was written.
pub async fn scopes(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT region, delay, universe, COUNT(*) AS fields,
                COUNT(DISTINCT dataset_id) AS datasets, MAX(updated_at) AS synced_at
         FROM fields GROUP BY region, delay, universe
         ORDER BY region ASC, delay ASC, universe ASC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "region": row.get::<String, _>("region"),
                "delay": row.get::<i64, _>("delay"),
                "universe": row.get::<String, _>("universe"),
                "instrument_type": "EQUITY",
                "fields": row.get::<i64, _>("fields"),
                "datasets": row.get::<i64, _>("datasets"),
                "synced_at": iso_from_epoch(row.get::<i64, _>("synced_at")),
            })
        })
        .collect())
}

struct MarketRow {
    region: String,
    delay: i64,
    universe: String,
    datasets_stored: i64,
    fields_stored: i64,
    brain_datasets: Option<i64>,
    brain_fields: Option<i64>,
    state: Option<String>,
    last_synced_at: Option<i64>,
}

async fn market_rows(pool: &SqlitePool) -> Result<Vec<MarketRow>, sqlx::Error> {
    // Stored counts come from the catalog tables themselves; BRAIN
    // totals and sync state from catalog_markets. A market known to
    // only one side still reports, with the other side unknown.
    let rows = sqlx::query(
        "SELECT m.region, m.delay, m.universe, m.brain_datasets, m.brain_fields,
                m.state, m.synced_at,
                (SELECT COUNT(*) FROM datasets d WHERE d.region = m.region
                   AND d.delay = m.delay AND d.universe = m.universe) AS datasets_stored,
                (SELECT COUNT(*) FROM fields f WHERE f.region = m.region
                   AND f.delay = m.delay AND f.universe = m.universe) AS fields_stored,
                (SELECT MAX(updated_at) FROM fields f WHERE f.region = m.region
                   AND f.delay = m.delay AND f.universe = m.universe) AS fields_updated
         FROM catalog_markets m
         UNION
         SELECT f.region, f.delay, f.universe, NULL, NULL, NULL, NULL,
                (SELECT COUNT(*) FROM datasets d WHERE d.region = f.region
                   AND d.delay = f.delay AND d.universe = f.universe),
                COUNT(*), MAX(f.updated_at)
         FROM fields f
         WHERE NOT EXISTS (SELECT 1 FROM catalog_markets m WHERE m.region = f.region
                             AND m.delay = f.delay AND m.universe = f.universe)
         GROUP BY f.region, f.delay, f.universe
         ORDER BY 1 ASC, 2 ASC, 3 ASC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| MarketRow {
            region: row.get("region"),
            delay: row.get("delay"),
            universe: row.get("universe"),
            datasets_stored: row.get("datasets_stored"),
            fields_stored: row.get("fields_stored"),
            brain_datasets: row.get("brain_datasets"),
            brain_fields: row.get("brain_fields"),
            state: row.get("state"),
            last_synced_at: row
                .get::<Option<i64>, _>("synced_at")
                .max(row.get::<Option<i64>, _>("fields_updated")),
        })
        .collect())
}

fn completeness(stored: i64, brain_total: Option<i64>) -> Option<f64> {
    match brain_total {
        Some(total) if total > 0 => Some((stored as f64 / total as f64).min(1.0)),
        _ => None,
    }
}

fn market_json(market: &MarketRow) -> Value {
    let fields_complete = completeness(market.fields_stored, market.brain_fields);
    let datasets_complete = completeness(market.datasets_stored, market.brain_datasets);
    // Complete only when every BRAIN total we know is fully stored;
    // unknown totals stay unknown rather than reading as done.
    let complete = match (market.brain_fields, market.brain_datasets) {
        (None, None) => None,
        _ => Some(
            market
                .brain_fields
                .is_none_or(|t| market.fields_stored >= t)
                && market
                    .brain_datasets
                    .is_none_or(|t| market.datasets_stored >= t),
        ),
    };
    json!({
        "region": market.region,
        "delay": market.delay,
        "universe": market.universe,
        "instrument_type": "EQUITY",
        "instrumentType": "EQUITY",
        "state": market.state.clone().unwrap_or_else(|| {
            if market.fields_stored > 0 { "done".into() } else { "waiting".into() }
        }),
        "datasetsStored": market.datasets_stored,
        "fieldsStored": market.fields_stored,
        "brainDatasets": market.brain_datasets,
        "brainFields": market.brain_fields,
        // Older sync-matrix shape: BRAIN total when known, else stored.
        "datasets": market.brain_datasets.unwrap_or(market.datasets_stored),
        "fields": market.brain_fields.unwrap_or(market.fields_stored),
        "datasetsCompleteness": datasets_complete,
        "fieldsCompleteness": fields_complete,
        "complete": complete,
        "lastSyncedAt": market.last_synced_at.map(iso_from_epoch),
        "synced_at": market.last_synced_at.map(iso_from_epoch),
    })
}

/// Markets the sync screen draws: every market a sync recorded or
/// the local copy holds rows for.
pub async fn markets(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    Ok(market_rows(pool).await?.iter().map(market_json).collect())
}

/// Sync completeness/status: per-market stored vs BRAIN-reported
/// totals (null where BRAIN never reported), last sync, and the
/// last recorded sync run. This is the honest answer to "how much
/// of the catalog do I actually have offline?".
pub async fn sync_status(pool: &SqlitePool, fts_available: bool) -> Result<Value, sqlx::Error> {
    let markets = market_rows(pool).await?;
    let datasets_stored: i64 = markets.iter().map(|m| m.datasets_stored).sum();
    let fields_stored: i64 = markets.iter().map(|m| m.fields_stored).sum();
    // A grand total is only known when every market's total is;
    // summing the known ones would understate BRAIN's catalog.
    let known_total = |pick: fn(&MarketRow) -> Option<i64>| -> Option<i64> {
        if markets.is_empty() {
            return None;
        }
        markets
            .iter()
            .map(pick)
            .collect::<Option<Vec<_>>>()
            .map(|totals| totals.iter().sum())
    };
    let brain_datasets = known_total(|m| m.brain_datasets);
    let brain_fields = known_total(|m| m.brain_fields);
    let last_synced_at = markets.iter().filter_map(|m| m.last_synced_at).max();

    let last_run = sqlx::query(
        "SELECT id, scope, status, alphas_synced, datasets_synced, fields_synced,
                error, started_at, finished_at
         FROM sync_runs ORDER BY started_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    .map(|row| {
        json!({
            "id": row.get::<i64, _>("id"),
            "scope": row.get::<String, _>("scope"),
            "status": row.get::<String, _>("status"),
            "alphasSynced": row.get::<i64, _>("alphas_synced"),
            "datasetsSynced": row.get::<i64, _>("datasets_synced"),
            "fieldsSynced": row.get::<i64, _>("fields_synced"),
            "error": row.get::<Option<String>, _>("error"),
            "startedAt": iso_from_epoch(row.get::<i64, _>("started_at")),
            "finishedAt": row.get::<Option<i64>, _>("finished_at").map(iso_from_epoch),
        })
    });

    Ok(json!({
        "synced": fields_stored > 0 || datasets_stored > 0,
        "searchIndex": if fts_available { "fts5" } else { "like" },
        "markets": markets.iter().map(market_json).collect::<Vec<_>>(),
        "totals": {
            "datasetsStored": datasets_stored,
            "fieldsStored": fields_stored,
            "brainDatasets": brain_datasets,
            "brainFields": brain_fields,
            "datasetsCompleteness": completeness(datasets_stored, brain_datasets),
            "fieldsCompleteness": completeness(fields_stored, brain_fields),
        },
        "lastSyncedAt": last_synced_at.map(iso_from_epoch),
        "lastSyncRun": last_run,
    }))
}

/// Total stored fields across markets (dashboard headline).
pub async fn total_stored_fields(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM fields")
        .fetch_one(pool)
        .await
        .unwrap_or(0)
}

/// Epoch seconds to ISO-8601 UTC, without pulling in a date crate.
pub fn iso_from_epoch(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod / 60) % 60,
        tod % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::Database, sync::SyncEngine};
    use std::sync::atomic::{AtomicU64, Ordering};

    async fn fixture() -> (Database, SyncEngine) {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!(
                "alphalab_catalog_test_{}_{seq}",
                std::process::id()
            ))
            .join("test.db");
        let db = Database::connect(&path).await.expect("fixture db");
        let sync = SyncEngine::new(db.clone());
        (db, sync)
    }

    fn field(
        id: &str,
        dataset: &str,
        category: &str,
        ty: &str,
        description: &str,
        alpha_count: i64,
    ) -> Value {
        json!({
            "field_id": id,
            "description": description,
            "dataset_id": dataset,
            "dataset_name": dataset,
            "category_id": category.to_lowercase().replace(' ', "_"),
            "category_name": category,
            "subcategory_id": "general",
            "subcategory_name": "General",
            "field_type": ty,
            "coverage": 0.9,
            "date_coverage": 0.8,
            "date_created": "2024-03-15",
            "pyramid_multiplier": 1.2,
            "themes": "quality, momentum",
            "user_count": 10,
            "alpha_count": alpha_count,
            "region": "USA",
            "delay": 1,
            "universe": "TOP3000",
        })
    }

    async fn seed(sync: &SyncEngine) {
        let mut fields = vec![
            field(
                "close",
                "pv1",
                "Price Volume",
                "MATRIX",
                "Closing price",
                900,
            ),
            field(
                "open",
                "pv1",
                "Price Volume",
                "MATRIX",
                "Opening price",
                800,
            ),
            field(
                "close_fast_d1",
                "pv1",
                "Price Volume",
                "MATRIX",
                "Fast close",
                50,
            ),
            field(
                "assets",
                "fundamental6",
                "Fundamental",
                "MATRIX",
                "Total assets",
                300,
            ),
            field(
                "news_sentiment",
                "news12",
                "News",
                "VECTOR",
                "News sentiment score",
                120,
            ),
            field(
                "headline_volume",
                "news12",
                "News",
                "VECTOR",
                "Volume of headlines",
                30,
            ),
        ];
        // Same field in the region-agnostic market and in EUR.
        let mut agnostic = field(
            "close",
            "pv1",
            "Price Volume",
            "MATRIX",
            "Closing price",
            900,
        );
        agnostic["region"] = json!("ALL");
        fields.push(agnostic);
        let mut eur = field(
            "assets",
            "fundamental6",
            "Fundamental",
            "MATRIX",
            "Total assets",
            300,
        );
        eur["region"] = json!("EUR");
        eur["universe"] = json!("TOP2500");
        fields.push(eur);
        sync.persist_fields(&fields).await.expect("seed fields");

        let datasets = vec![
            json!({"id": "pv1", "name": "Price Volume", "description": "Prices",
                   "category": {"id": "price_volume", "name": "Price Volume"},
                   "subcategory": {"id": "general", "name": "General"},
                   "fieldCount": 3, "coverage": 1.0, "alphaCount": 1000, "userCount": 50,
                   "region": "USA", "delay": 1, "universe": "TOP3000"}),
            json!({"id": "news12", "name": "News", "description": "News data",
                   "category": {"id": "news", "name": "News"},
                   "subcategory": {"id": "general", "name": "General"},
                   "fieldCount": 2, "coverage": 0.5, "alphaCount": 150, "userCount": 20,
                   "region": "USA", "delay": 1, "universe": "TOP3000"}),
        ];
        sync.persist_datasets(&datasets)
            .await
            .expect("seed datasets");
    }

    fn usa() -> Scope {
        Scope::new(Some("USA".into()), Some(1), Some("TOP3000".into()))
    }

    fn filter(body: Value) -> FieldFilter {
        FieldFilter::from_value(&body)
    }

    #[test]
    fn fts_queries_drive_from_the_index() {
        // Regression: a plain JOIN let the planner probe FTS per
        // scoped row (96s for a 30k-field count vs 24ms FTS-first).
        let clause = smart_clause(true, &["earnings".to_string()], true);
        assert!(from_fields(&clause).contains("fields_fts CROSS JOIN fields"));
    }

    #[test]
    fn tokens_and_like_escaping() {
        assert_eq!(
            search_tokens("News_sentiment  score!"),
            vec!["news", "sentiment", "score"]
        );
        assert_eq!(like_contains("a_b%c\\d"), "%a\\_b\\%c\\\\d%");
        assert_eq!(iso_from_epoch(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_epoch(1_767_225_600), "2026-01-01T00:00:00Z");
    }

    #[tokio::test]
    async fn smart_search_ranks_and_widens() {
        let (db, sync) = fixture().await;
        seed(&sync).await;
        assert!(db.fts_available(), "bundled SQLite ships FTS5");

        // Whole words across id + description, best match first.
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"search": "news sentiment", "sort_by": "relevance"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["results"][0]["field_id"], "news_sentiment");
        assert_eq!(page["search_index"], "fts5");

        // No field answers both words: widen to either word.
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"search": "sentiment nonexistentword", "sort_by": "relevance"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["results"][0]["field_id"], "news_sentiment");

        // LIKE fallback answers the same smart query.
        let page = fields_page(
            db.pool(),
            false,
            &usa(),
            &filter(json!({"search": "news sentiment"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["search_index"], "like");
    }

    #[tokio::test]
    async fn exact_search_treats_wildcards_literally() {
        let (db, sync) = fixture().await;
        seed(&sync).await;
        // `_` must not act as a wildcard: "close_fast" matches the
        // fast field only, and "%" matches nothing.
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"search": "close_fast", "search_mode": "text"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["results"][0]["field_id"], "close_fast_d1");
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"search": "%", "search_mode": "text"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 0);
    }

    #[tokio::test]
    async fn filters_sort_and_paginate_locally() {
        let (db, sync) = fixture().await;
        seed(&sync).await;

        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"field_types": ["VECTOR"], "sort_by": "alpha_count"})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["results"][0]["field_id"], "news_sentiment");

        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"dataset_ids": ["pv1"], "alpha_count_min": 100,
                           "sort_by": "field_id", "sort_desc": false,
                           "limit": 1, "offset": 1})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["results"].as_array().unwrap().len(), 1);
        assert_eq!(page["results"][0]["field_id"], "open");

        // Category by id, theme/tag substring, availability toggles.
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"category_ids": ["news"], "themes": ["momentum"]})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 2);
        let page = fields_page(db.pool(), true, &usa(), &filter(json!({"fast_d1": true})))
            .await
            .unwrap();
        assert_eq!(page["total"], 1);
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"region_agnostic": true})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["results"][0]["field_id"], "close");
        // close also exists in ALL and assets in EUR; the other
        // four are USA-only in the downloaded markets.
        let page = fields_page(
            db.pool(),
            true,
            &usa(),
            &filter(json!({"region_exclusive": true})),
        )
        .await
        .unwrap();
        assert_eq!(page["total"], 4);
    }

    #[tokio::test]
    async fn facets_counts_and_stats_come_from_stored_rows() {
        let (db, sync) = fixture().await;
        seed(&sync).await;

        let facets = facets(db.pool(), true, &usa(), &filter(json!({})))
            .await
            .unwrap();
        let types = facets["types"].as_array().unwrap();
        assert!(types.iter().any(|t| t["id"] == "MATRIX" && t["n"] == 4));
        assert!(types.iter().any(|t| t["id"] == "VECTOR" && t["n"] == 2));
        assert_eq!(facets["availability"]["fast_d1"], 1);
        assert_eq!(facets["availability"]["region_agnostic"], 1);
        assert_eq!(facets["availability"]["region_exclusive"], 4);
        assert_eq!(facets["date_added"][0]["month"], "2024-03-01");
        assert_eq!(facets["date_added"][0]["fields"], 6);

        let usa_counts = counts(db.pool(), &usa()).await.unwrap();
        assert_eq!(usa_counts["fields"], 6);
        assert_eq!(usa_counts["datasets"], 2);
        assert_eq!(usa_counts["categories"], 3);
        assert_eq!(usa_counts["synced"], true);

        let usa_stats = stats(db.pool(), &usa()).await.unwrap();
        assert_eq!(usa_stats["alpha_count_max"], 900);
        assert_eq!(usa_stats["coverage_median"], 0.9);
        assert_eq!(usa_stats["date_added"][0]["fields"], 6);

        // A market never synced reads honestly empty.
        let nowhere = Scope::new(Some("IND".into()), Some(1), Some("TOP500".into()));
        let empty_counts = counts(db.pool(), &nowhere).await.unwrap();
        assert_eq!(empty_counts["fields"], 0);
        assert_eq!(empty_counts["synced"], false);
        let empty_stats = stats(db.pool(), &nowhere).await.unwrap();
        assert!(empty_stats["alpha_count_max"].is_null());
    }

    #[tokio::test]
    async fn detail_availability_and_dataset_detail() {
        let (db, sync) = fixture().await;
        seed(&sync).await;

        let detail = field_detail(db.pool(), &usa(), "close")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail["dataset_id"], "pv1");
        assert!(
            detail["synced_at"]
                .as_str()
                .is_some_and(|s| s.ends_with('Z'))
        );
        assert!(
            field_detail(db.pool(), &usa(), "nope")
                .await
                .unwrap()
                .is_none()
        );

        let availability = field_availability(db.pool(), "close").await.unwrap();
        assert_eq!(availability.len(), 2);

        let dataset = dataset_detail(db.pool(), &usa(), "pv1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dataset["field_count"], 3);
        assert_eq!(dataset["fields_stored"], 3);
        assert!(
            dataset_detail(db.pool(), &usa(), "nope")
                .await
                .unwrap()
                .is_none()
        );

        let found = field_search(db.pool(), true, "sentim", 40).await.unwrap();
        assert_eq!(found[0]["id"], "news_sentiment");
        assert_eq!(found[0]["alphaCount"], 120);

        let outline = fields_outline(db.pool(), &usa(), &["close".into(), "nope".into()], &[])
            .await
            .unwrap();
        assert_eq!(outline["fields"], 1);
        assert_eq!(outline["missing"][0], "nope");
    }

    #[tokio::test]
    async fn sync_status_reports_completeness_only_when_known() {
        let (db, sync) = fixture().await;

        // Nothing synced: no markets, no totals, nothing invented.
        let status = sync_status(db.pool(), true).await.unwrap();
        assert_eq!(status["synced"], false);
        assert_eq!(status["markets"].as_array().unwrap().len(), 0);
        assert!(status["totals"]["brainFields"].is_null());
        assert!(status["lastSyncRun"].is_null());

        seed(&sync).await;
        // Stored rows but BRAIN totals never recorded: completeness
        // stays unknown.
        let status = sync_status(db.pool(), true).await.unwrap();
        let usa_market = status["markets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["region"] == "USA")
            .unwrap()
            .clone();
        assert_eq!(usa_market["fieldsStored"], 6);
        assert!(usa_market["brainFields"].is_null());
        assert!(usa_market["fieldsCompleteness"].is_null());
        assert!(usa_market["complete"].is_null());
        assert!(status["totals"]["brainFields"].is_null());

        // A sync that recorded BRAIN's totals: completeness is real.
        sync.persist_catalog_markets(&[json!({
            "region": "USA", "delay": 1, "universe": "TOP3000",
            "instrument_type": "EQUITY", "state": "done",
            "brainDatasets": 4, "brainFields": 12,
        })])
        .await
        .unwrap();
        sync.record_sync_run("ALL", "PARTIAL", 0, 2, 6, None).await;
        let status = sync_status(db.pool(), true).await.unwrap();
        let usa_market = status["markets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["region"] == "USA")
            .unwrap()
            .clone();
        assert_eq!(usa_market["brainFields"], 12);
        assert_eq!(usa_market["fieldsCompleteness"], 0.5);
        assert_eq!(usa_market["complete"], false);
        assert_eq!(status["lastSyncRun"]["status"], "PARTIAL");
        // ALL/EUR totals are still unknown, so no grand total.
        assert!(status["totals"]["brainFields"].is_null());
        assert_eq!(status["searchIndex"], "fts5");
    }
}
