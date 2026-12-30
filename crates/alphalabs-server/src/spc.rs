use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    AppState, CatalogResult, Json, StatusCode, Value, api_error, json, llm_complete_with_limit,
};
use axum::extract::State;
use serde::Deserialize;

const MAX_PROMPT: usize = 10_000;
const REGIONS: [&str; 3] = ["Americas", "EMEA", "APAC"];
const SECTORS: [&str; 11] = [
    "Information Technology",
    "Health Care",
    "Financials",
    "Consumer Discretionary",
    "Communication Services",
    "Industrials",
    "Consumer Staples",
    "Energy",
    "Materials",
    "Utilities",
    "Real Estate",
];
const OUTPUT_SPEC: &str = "Return only a JSON array. Each object has company_name, ticker, isin, mic, confidence_score (-1 to 1), investment_horizon (integer 1 through 59), and return_prediction (positive decimal magnitude). Confidence sign gives direction. Verify identifiers against permitted public sources. Exclude unverified securities. Global equities only.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelRequest {
    model: String,
    topic: Option<String>,
    prompt: Option<String>,
    public_research_only: bool,
    output_tokens: Option<u32>,
}

pub(super) async fn model_run(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ModelRequest>,
) -> CatalogResult {
    if req.model.trim().is_empty() || !req.public_research_only {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Select a model and confirm that inputs contain only permitted public research.",
        ));
    }
    if !state
        .llm_models
        .read()
        .await
        .iter()
        .any(|model| format!("{}/{}", model.provider, model.id) == req.model)
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Select a configured model version.",
        ));
    }
    let prompt = if let Some(prompt) = req.prompt {
        if prompt.trim().is_empty() || prompt.chars().count() > MAX_PROMPT {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "Enter a prompt within the 10,000-character research limit.",
            ));
        }
        format!(
            "Run this stand-alone public-market research prompt. Use only permitted public sources and only information available at the research timestamp. If you cannot verify an instrument, omit it. {OUTPUT_SPEC}\n\n{prompt}"
        )
    } else {
        let topic = req.topic.as_deref().unwrap_or("");
        if !matches!(
            topic,
            "Earnings revisions"
                | "Fundamental quality"
                | "Valuation"
                | "Momentum"
                | "Mean reversion"
                | "News sentiment"
                | "Corporate events"
                | "Sector rotation"
                | "Macro regimes"
                | "Volatility"
                | "Supply chains"
                | "Regulatory developments"
        ) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "Select a supported research topic.",
            ));
        }
        format!(
            "Write an original stand-alone SPC research prompt for {topic}. Return the prompt text only. Include an explicit research role, economic rationale, equity universe and sectors, two or three measurable factors, long and short criteria, conviction, forecast horizon and return methods, and concentration controls. Specify a suitable model capability and an update frequency. Require permitted public sources and strict as-of dates. Do not invent facts, output actual predictions or assume search is available. Instruct the eventual model: {OUTPUT_SPEC}"
        )
    };
    let limit = req.output_tokens.unwrap_or(4096);
    if !(256..=8192).contains(&limit) || prompt.len() + limit as usize > 32_000 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Use a 256–8,192 output-token limit within the 32,000-token research budget.",
        ));
    }
    let start = std::time::Instant::now();
    let reply = llm_complete_with_limit(&state, &prompt, Some(req.model.trim()), None, Some(limit))
        .await
        .map_err(|error| api_error(StatusCode::BAD_GATEWAY, error))?;
    Ok(Json(json!({
        "text": reply.text, "model": reply.model_ref, "tokens": reply.tokens,
        "durationMs": start.elapsed().as_millis(), "at": chrono::Utc::now().to_rfc3339(),
    })))
}

#[derive(Clone, Deserialize)]
struct Prediction {
    company_name: String,
    ticker: String,
    isin: String,
    mic: String,
    confidence_score: f64,
    investment_horizon: u8,
    return_prediction: f64,
}

#[derive(Deserialize)]
struct Reference {
    isin: String,
    mic: String,
    ticker: String,
    equity: bool,
    region: String,
    sector: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Review {
    name: String,
    prompt: String,
    model: String,
    frequency: String,
    weight: f64,
    sample: String,
    reference: String,
    reference_source: String,
    sample_run: Option<SampleRun>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SampleRun {
    model: String,
    at: String,
    tokens: i64,
    duration_ms: u64,
}

fn valid_isin(isin: &str) -> bool {
    let bytes = isin.as_bytes();
    if bytes.len() != 12
        || !bytes[..2].iter().all(u8::is_ascii_uppercase)
        || !bytes[11].is_ascii_digit()
        || !bytes
            .iter()
            .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
    {
        return false;
    }
    let mut total = 0;
    let mut double = false;
    for c in bytes.iter().rev() {
        let value = if c.is_ascii_digit() {
            c - b'0'
        } else {
            c - b'A' + 10
        };
        for digit in [Some(value % 10), (value >= 10).then_some(value / 10)]
            .into_iter()
            .flatten()
        {
            let digit = if double { digit * 2 } else { digit };
            total += digit / 10 + digit % 10;
            double = !double;
        }
    }
    total % 10 == 0
}

fn review(req: &Review) -> Value {
    let mut errors = Vec::new();
    if req.name.trim().is_empty() || req.model.trim().is_empty() || req.prompt.trim().is_empty() {
        errors.push("Provide a name, exact model version, and prompt text.".to_owned());
    }
    if req.prompt.chars().count() > MAX_PROMPT {
        errors.push("Prompt exceeds the 10,000-character research limit.".to_owned());
    }
    if !matches!(
        req.frequency.as_str(),
        "Daily" | "Weekly" | "Monthly" | "Quarterly"
    ) || !(0.0..=1.0).contains(&req.weight)
        || (req.weight * 100.0 - (req.weight * 100.0).round()).abs() > 1e-8
    {
        errors.push(
            "Use an allowed frequency and a weight from 0 to 1 with at most two decimal places."
                .to_owned(),
        );
    }
    if req.reference_source.trim().is_empty() {
        errors.push("Record the permitted equity reference source and its as-of date.".to_owned());
    }
    let reference = serde_json::from_str::<Vec<Reference>>(&req.reference).unwrap_or_else(|_| {
        errors.push("Reference data must be a JSON array of equity records.".to_owned());
        Vec::new()
    });
    let predictions = serde_json::from_str::<Vec<Prediction>>(&req.sample).unwrap_or_else(|_| {
        errors.push(
            "Sample must be a plain JSON array with all seven fields and correct types.".to_owned(),
        );
        Vec::new()
    });
    if predictions.is_empty() {
        errors.push("The sample contains no predictions.".to_owned());
    }
    let mut index = BTreeMap::new();
    for entry in &reference {
        let key = (entry.isin.as_str(), entry.mic.as_str());
        index
            .entry(key)
            .and_modify(|stored| *stored = None)
            .or_insert(Some(entry));
    }
    let mut seen = BTreeSet::new();
    let mut segments = BTreeMap::<&str, usize>::new();
    let mut verified = 0;
    for (i, row) in predictions.iter().enumerate() {
        let key = (row.isin.as_str(), row.mic.as_str());
        if row.company_name.trim().is_empty()
            || row.ticker.trim().is_empty()
            || !valid_isin(&row.isin)
            || row.mic.len() != 4
            || !row
                .mic
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            || !(-1.0..=1.0).contains(&row.confidence_score)
            || !(1..60).contains(&row.investment_horizon)
            || !row.return_prediction.is_finite()
            || row.return_prediction <= 0.0
            || !seen.insert(key)
        {
            errors.push(format!(
                "Row {} has an invalid or duplicate prediction.",
                i + 1
            ));
            continue;
        }
        let Some(Some(entry)) = index.get(&key) else {
            errors.push(format!(
                "Row {} has no unique ISIN/MIC match in the imported reference.",
                i + 1
            ));
            continue;
        };
        if !entry.equity || !entry.ticker.eq_ignore_ascii_case(&row.ticker) {
            errors.push(format!(
                "Row {} does not match a listed equity and ticker in the reference.",
                i + 1
            ));
            continue;
        }
        if row.confidence_score != 0.0 {
            verified += 1;
            for (segment, allowed) in [
                (entry.region.as_str(), REGIONS.as_slice()),
                (entry.sector.as_str(), SECTORS.as_slice()),
            ] {
                if let Some(canonical) = allowed
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(segment.trim()))
                {
                    *segments.entry(*canonical).or_default() += 1;
                }
            }
        }
    }
    let coverage: Vec<_> = segments
        .into_iter()
        .filter(|(_, count)| count * 10 >= verified)
        .map(|(segment, _)| segment)
        .collect();
    json!({"valid": errors.is_empty(), "errors": errors, "rows": predictions.len(), "verifiedActive": verified, "segments": coverage, "officialEligibility": null})
}

pub(super) async fn validate(Json(req): Json<Review>) -> Json<Value> {
    Json(review(&req))
}

pub(super) async fn save(
    State(state): State<Arc<AppState>>,
    Json(req): Json<Review>,
) -> CatalogResult {
    let result = review(&req);
    if result["valid"] != true {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Resolve validation errors before saving a submission package.",
        ));
    }
    let package = json!({
        "name": req.name.trim(), "prompt": req.prompt, "model": req.model, "frequency": req.frequency,
        "proposedWeight": req.weight, "sampleJson": req.sample, "referenceSource": req.reference_source,
        "sampleRun": req.sample_run,
        "validation": result, "status": "Awaiting Review", "createdAt": chrono::Utc::now().to_rfc3339(),
    });
    let inserted = sqlx::query("INSERT INTO spc_drafts(name, package_json) VALUES (?, ?)")
        .bind(req.name.trim())
        .bind(package.to_string())
        .execute(state.db.pool())
        .await
        .map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save the local SPC package.",
            )
        })?;
    Ok(Json(
        json!({"id": inserted.last_insert_rowid(), "package": package}),
    ))
}

pub(super) async fn library(State(state): State<Arc<AppState>>) -> CatalogResult {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, package_json FROM spc_drafts ORDER BY id DESC")
            .fetch_all(state.db.pool())
            .await
            .map_err(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not read the local SPC library.",
                )
            })?;
    let packages: Vec<_> = rows
        .into_iter()
        .filter_map(|(id, raw)| {
            let package: Value = serde_json::from_str(&raw).ok()?;
            Some(json!({"id": id, "package": package}))
        })
        .collect();
    Ok(Json(json!(packages)))
}

#[derive(Deserialize)]
pub(super) struct ReturnsRequest {
    series: Vec<ReturnSeries>,
    #[serde(rename = "trainingEnd")]
    training_end: Option<String>,
}

#[derive(Deserialize)]
struct ReturnSeries {
    name: String,
    observations: Vec<(String, f64)>,
}

pub(super) async fn analyze_returns(Json(req): Json<ReturnsRequest>) -> CatalogResult {
    if req.series.is_empty() || req.series.len() > 50 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Import between 1 and 50 named daily return series.",
        ));
    }
    let mut names = BTreeSet::new();
    let mut series = Vec::new();
    for item in &req.series {
        if item.name.trim().is_empty() || !names.insert(item.name.trim()) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "Each return series needs a distinct name.",
            ));
        }
        let mut dated = BTreeMap::new();
        for (date, value) in &item.observations {
            let Ok(day) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "Use YYYY-MM-DD trading dates.",
                ));
            };
            if !value.is_finite() || *value <= -1.0 || dated.insert(day, *value).is_some() {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "Return observations must be decimals above -1 with unique dates per series.",
                ));
            }
        }
        series.push(dated);
    }
    let dates: Vec<_> = series[0]
        .keys()
        .filter(|day| series.iter().all(|s| s.contains_key(day)))
        .copied()
        .collect();
    if dates.len() < 10 {
        return Err(api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "At least 10 shared observation dates are needed.",
        ));
    }
    let aligned: Vec<Vec<_>> = series
        .iter()
        .map(|s| dates.iter().map(|day| s[day]).collect())
        .collect();
    let equal: Vec<_> = (0..dates.len())
        .map(|i| aligned.iter().map(|s| s[i]).sum::<f64>() / aligned.len() as f64)
        .collect();
    let metrics = |values: &[f64], evaluation_dates: &[chrono::NaiveDate]| {
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let deviation = (values.iter().map(|r| (r - mean).powi(2)).sum::<f64>()
            / (values.len() - 1) as f64)
            .sqrt();
        let downside =
            (values.iter().map(|r| r.min(0.0).powi(2)).sum::<f64>() / values.len() as f64).sqrt();
        let mut equity = 1.0_f64;
        let mut peak = 1.0_f64;
        let mut drawdown = 0.0_f64;
        let mut monthly = BTreeMap::<String, f64>::new();
        for (day, value) in evaluation_dates.iter().zip(values) {
            equity *= 1.0 + value;
            peak = peak.max(equity);
            drawdown = drawdown.max(1.0 - equity / peak);
            *monthly
                .entry(day.format("%Y-%m").to_string())
                .or_insert(1.0) *= 1.0 + value;
        }
        monthly.values_mut().for_each(|value| *value -= 1.0);
        json!({
            "totalReturn": equity - 1.0, "maxDrawdown": drawdown,
            "sharpe": (values.len() >= 30 && deviation > 0.0).then(|| mean / deviation * 252.0_f64.sqrt()),
            "sortino": (values.len() >= 30 && downside > 0.0).then(|| mean / downside * 252.0_f64.sqrt()),
            "hitRate": values.iter().filter(|r| **r > 0.0).count() as f64 / values.len() as f64,
            "monthlyReturns": monthly,
        })
    };
    let correlation: Vec<Vec<Option<f64>>> = aligned
        .iter()
        .map(|left| {
            aligned
                .iter()
                .map(|right| {
                    let mx = left.iter().sum::<f64>() / left.len() as f64;
                    let my = right.iter().sum::<f64>() / right.len() as f64;
                    let (mut cov, mut vx, mut vy) = (0.0, 0.0, 0.0);
                    for (x, y) in left.iter().zip(right) {
                        cov += (x - mx) * (y - my);
                        vx += (x - mx).powi(2);
                        vy += (y - my).powi(2);
                    }
                    (vx > 0.0 && vy > 0.0).then(|| (cov / (vx * vy).sqrt()).clamp(-1.0, 1.0))
                })
                .collect()
        })
        .collect();
    let holdout = if let Some(training_end) = req.training_end {
        let training_end =
            chrono::NaiveDate::parse_from_str(&training_end, "%Y-%m-%d").map_err(|_| {
                api_error(
                    StatusCode::BAD_REQUEST,
                    "Use YYYY-MM-DD for the training cutoff.",
                )
            })?;
        let split = dates.partition_point(|day| *day <= training_end);
        if split < 30 || dates.len() - split < 10 {
            return Err(api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The split needs 30 shared training observations and 10 later holdout observations.",
            ));
        }
        let inverse: Vec<_> = aligned
            .iter()
            .map(|values| {
                let train = &values[..split];
                let mean = train.iter().sum::<f64>() / split as f64;
                let variance = train
                    .iter()
                    .map(|value| (value - mean).powi(2))
                    .sum::<f64>()
                    / (split - 1) as f64;
                (variance > 1e-16).then(|| variance.sqrt().recip())
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                api_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Inverse volatility needs nonconstant training returns for every series.",
                )
            })?;
        let total = inverse.iter().sum::<f64>();
        let weights: Vec<_> = inverse.iter().map(|weight| weight / total).collect();
        let holdout_returns: Vec<_> = (split..dates.len())
            .map(|i| {
                aligned
                    .iter()
                    .zip(&weights)
                    .map(|(values, weight)| values[i] * weight)
                    .sum::<f64>()
            })
            .collect();
        Some(json!({
            "trainingEnd": dates[split - 1].to_string(), "holdoutStart": dates[split].to_string(),
            "holdoutDays": dates.len() - split,
            "weights": req.series.iter().zip(&weights).map(|(item, weight)| json!({"name": item.name, "weight": weight})).collect::<Vec<_>>(),
            "inverseVolatility": metrics(&holdout_returns, &dates[split..]),
            "equalWeight": metrics(&equal[split..], &dates[split..]),
        }))
    } else {
        None
    };
    Ok(Json(json!({
        "start": dates.first().map(ToString::to_string), "end": dates.last().map(ToString::to_string), "days": dates.len(),
        "candidates": req.series.iter().zip(&aligned).map(|(item, values)| json!({"name": item.name, "metrics": metrics(values, &dates)})).collect::<Vec<_>>(),
        "equalWeight": metrics(&equal, &dates), "correlation": correlation, "holdout": holdout,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isin_check_digit_requires_correct_structure() {
        assert!(valid_isin("US0378331005"));
        assert!(!valid_isin("US0378331006"));
        assert!(!valid_isin("123456789012"));
    }

    #[tokio::test]
    async fn inverse_volatility_weights_use_training_dates_only() {
        let first = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let series = [1.0, 2.0]
            .into_iter()
            .map(|scale| ReturnSeries {
                name: format!("Candidate {scale}"),
                observations: (0..42)
                    .map(|i| {
                        let day = first + chrono::Days::new(i);
                        let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                        let amplitude = if i < 30 { scale * 0.01 } else { 0.1 / scale };
                        (day.to_string(), sign * amplitude)
                    })
                    .collect(),
            })
            .collect();
        let Json(result) = analyze_returns(Json(ReturnsRequest {
            series,
            training_end: Some((first + chrono::Days::new(29)).to_string()),
        }))
        .await
        .unwrap();
        let weight = result["holdout"]["weights"][0]["weight"].as_f64().unwrap();
        assert!((weight - 2.0 / 3.0).abs() < 1e-10);
        assert_eq!(result["holdout"]["holdoutDays"], 12);
    }

    #[test]
    fn validation_rejects_duplicate_and_unreferenced_equities() {
        let row = json!({"company_name":"Sample equity","ticker":"AAPL","isin":"US0378331005","mic":"XNAS","confidence_score":0.5,"investment_horizon":20,"return_prediction":0.03});
        let mut req = Review { name: "Test".into(), prompt: "Research public equities".into(), model: "test/v1".into(), frequency: "Weekly".into(), weight: 0.5,
            reference_source: "Test fixture".into(),
            sample_run: None,
            sample: json!([row.clone()]).to_string(),
            reference: json!([{"ticker":"AAPL","isin":"US0378331005","mic":"XNAS","equity":true,"region":"Americas","sector":"Information Technology"}]).to_string(),
        };
        assert_eq!(review(&req)["valid"], true);
        req.sample = json!([row.clone(), row]).to_string();
        assert_eq!(review(&req)["valid"], false);
        req.reference = "[]".into();
        assert_eq!(review(&req)["verifiedActive"], 0);
        req.sample = "```json [] ```".into();
        assert_eq!(review(&req)["valid"], false);
    }
}
