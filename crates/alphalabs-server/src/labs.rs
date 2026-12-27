//! Lab generation: turn a lab request plus the locally synced catalog
//! (fields / operators / alphas from SQLite) into a concrete set of
//! simulation runs — expression + settings — that the simulation engine
//! then executes one by one.
//!
//! Everything here is offline and deterministic for a given request:
//! the same body over the same catalog generates the same runs (a
//! `seed` in the body overrides the request-derived seed). Nothing is
//! fabricated: when the catalog has no fields for a market, or a parent
//! alpha is unknown, generation returns a clear error instead of
//! inventing expressions. LLM-backed labs live in `lib.rs`; the local
//! deterministic variations here are labelled as such by their callers.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Small deterministic RNG (xorshift64*) — no external crate, stable output.
// ---------------------------------------------------------------------------

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }
    pub fn chance(&mut self, p: f64) -> bool {
        (self.next_u64() % 10_000) as f64 / 10_000.0 < p
    }
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            Some(&items[self.below(items.len())])
        }
    }
}

/// Seed for a request: explicit `seed` wins, otherwise a stable hash of
/// the body (minus sizing fields) so previews match the task they create.
pub fn request_seed(body: &Value) -> u64 {
    if let Some(seed) = body["seed"].as_u64() {
        return seed.max(1);
    }
    let mut canonical = body.clone();
    if let Some(obj) = canonical.as_object_mut() {
        for key in ["simulations", "cores", "budget"] {
            obj.remove(key);
        }
    }
    let text = canonical.to_string();
    // FNV-1a
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.max(1)
}

// ---------------------------------------------------------------------------
// Catalog field accessors (mapped rows and raw BRAIN rows both occur).
// ---------------------------------------------------------------------------

pub fn field_id(field: &Value) -> Option<&str> {
    field["field_id"]
        .as_str()
        .or_else(|| field["id"].as_str())
        .or_else(|| field["fieldId"].as_str())
}

pub fn field_type(field: &Value) -> &str {
    field["field_type"]
        .as_str()
        .or_else(|| field["type"].as_str())
        .unwrap_or("MATRIX")
}

pub fn field_dataset(field: &Value) -> Option<&str> {
    field["dataset_id"]
        .as_str()
        .or_else(|| field["dataset"]["id"].as_str())
        .or_else(|| field["datasetId"].as_str())
}

pub fn field_category(field: &Value) -> Option<&str> {
    field["category_name"]
        .as_str()
        .or_else(|| field["category"]["name"].as_str())
        .or_else(|| field["category_id"].as_str())
        .or_else(|| field["category"]["id"].as_str())
}

pub fn field_coverage(field: &Value) -> Option<f64> {
    field["coverage"].as_f64()
}

/// Fields for one market, optionally restricted to datasets / a search
/// string from the request's field filter. A field with no stored scope
/// is treated as in-scope (older cached rows).
pub fn scoped_fields<'a>(
    fields: &'a [Value],
    region: &str,
    delay: i64,
    dataset_ids: &[String],
    search: Option<&str>,
) -> Vec<&'a Value> {
    let needle = search
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let mut seen = HashSet::new();
    fields
        .iter()
        .filter(|f| {
            let Some(id) = field_id(f) else { return false };
            if !seen.insert(id.to_string()) {
                return false;
            }
            let region_ok = f["region"].as_str().is_none_or(|r| r == region);
            let delay_ok = f["delay"].as_i64().is_none_or(|d| d == delay);
            let dataset_ok = dataset_ids.is_empty()
                || field_dataset(f).is_some_and(|d| dataset_ids.iter().any(|x| x == d));
            let search_ok = needle.as_ref().is_none_or(|n| {
                id.to_lowercase().contains(n)
                    || f["description"]
                        .as_str()
                        .is_some_and(|d| d.to_lowercase().contains(n))
            });
            region_ok && delay_ok && dataset_ok && search_ok
        })
        .collect()
}

fn string_list(body: &Value, key: &str) -> Vec<String> {
    body[key]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn i64_list(body: &Value, key: &str) -> Vec<i64> {
    body[key]
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Expression helpers
// ---------------------------------------------------------------------------

const GROUP_NAMES: [&str; 6] = [
    "sector",
    "industry",
    "subindustry",
    "market",
    "country",
    "exchange",
];

const BUILTIN_OPERATORS: [&str; 24] = [
    "rank",
    "zscore",
    "normalize",
    "winsorize",
    "quantile",
    "scale",
    "group_neutralize",
    "group_rank",
    "group_zscore",
    "ts_rank",
    "ts_zscore",
    "ts_mean",
    "ts_sum",
    "ts_delta",
    "ts_decay_linear",
    "ts_std_dev",
    "ts_corr",
    "ts_regression",
    "vec_avg",
    "vec_sum",
    "vec_max",
    "vec_min",
    "if_else",
    "trade_when",
];

/// Identifiers in an expression, split into (operators called, bare names).
pub fn identifiers(expression: &str) -> (Vec<String>, Vec<String>) {
    let bytes = expression.as_bytes();
    let mut operators = Vec::new();
    let mut names = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let token = &expression[start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                if !operators.iter().any(|o: &String| o == token) {
                    operators.push(token.to_string());
                }
            } else if !names.iter().any(|n: &String| n == token) {
                names.push(token.to_string());
            }
        } else {
            i += 1;
        }
    }
    (operators, names)
}

/// Bare names that look like data fields (not groups, keywords or locals
/// assigned with `name = ...`).
pub fn expression_fields(expression: &str) -> Vec<String> {
    let (_, names) = identifiers(expression);
    let assigned: HashSet<String> = expression
        .split(';')
        .filter_map(|stmt| {
            let (lhs, _) = stmt.split_once('=')?;
            let lhs = lhs.trim();
            (!lhs.is_empty() && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                .then(|| lhs.to_string())
        })
        .collect();
    names
        .into_iter()
        .filter(|n| {
            !GROUP_NAMES.contains(&n.as_str())
                && !matches!(n.as_str(), "true" | "false" | "nan" | "inf")
                && !assigned.contains(n)
        })
        .collect()
}

/// Replace every whole-identifier occurrence of `from` with `to`.
pub fn replace_identifier(expression: &str, from: &str, to: &str) -> String {
    let bytes = expression.as_bytes();
    let mut out = String::with_capacity(expression.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let token = &expression[start..i];
            out.push_str(if token == from { to } else { token });
        } else {
            let ch_len = expression[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&expression[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}

/// Scale integer window literals (5..=250) by a factor, keeping them in a
/// sane range. Used by Remix/Evolution local variations.
pub fn scale_windows(expression: &str, factor: f64) -> String {
    let bytes = expression.as_bytes();
    let mut out = String::with_capacity(expression.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let token = &expression[start..i];
            match token.parse::<f64>() {
                Ok(value)
                    if token.chars().all(|c| c.is_ascii_digit())
                        && (5.0..=250.0).contains(&value) =>
                {
                    let scaled = ((value * factor).round() as i64).clamp(2, 500);
                    out.push_str(&scaled.to_string());
                }
                _ => out.push_str(token),
            }
        } else {
            let ch_len = expression[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&expression[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}

/// Basic FastExpr sanity: non-empty, balanced parentheses, no leftover
/// `$variables`, and — when the operator catalog is synced — every called
/// operator is known (built-ins always allowed).
pub fn validate_expression(expression: &str, operators: &[Value]) -> Result<(), String> {
    let expr = expression.trim();
    if expr.is_empty() {
        return Err("Expression cannot be empty".into());
    }
    if expr.contains('$') {
        return Err("Expression still contains an unexpanded $variable".into());
    }
    alphalabs_core::validate_fastexpr(expr).map_err(str::to_string)?;
    if !operators.is_empty() {
        let known: HashSet<&str> = operators
            .iter()
            .filter_map(|o| o["name"].as_str())
            .collect();
        let (called, _) = identifiers(expr);
        for op in called {
            if !known.contains(op.as_str()) && !BUILTIN_OPERATORS.contains(&op.as_str()) {
                return Err(format!("Unknown operator: {op}"));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Run construction
// ---------------------------------------------------------------------------

/// One simulation run: expression (or SUPER selection/combo) + settings.
pub fn make_run(expression: &str, settings: Value) -> Value {
    json!({
        "expression": expression,
        "simType": "REGULAR",
        "settings": settings,
    })
}

pub fn base_settings(body: &Value) -> Value {
    json!({
        "region": body["region"].as_str().unwrap_or("USA"),
        "delay": body["delay"].as_i64().unwrap_or(1),
        "universe": body["universe"].as_str()
            .or_else(|| body["universes"][0].as_str())
            .unwrap_or("TOP3000"),
        "neutralization": body["neutralization"].as_str()
            .or_else(|| body["neutralizations"][0].as_str())
            .unwrap_or("SUBINDUSTRY"),
        "decay": body["decay"].as_i64().unwrap_or(6),
        "truncation": body["truncation"].as_f64().unwrap_or(0.08),
        "pasteurization": body["pasteurization"].as_str().unwrap_or("ON"),
        "nanHandling": body["nan_handling"].as_str()
            .or_else(|| body["nanHandling"].as_str())
            .unwrap_or("OFF"),
        "maxTrade": body["maxTrade"].as_str().unwrap_or("OFF"),
        "maxPosition": body["maxPosition"].as_str().unwrap_or("OFF"),
    })
}

fn with_setting(mut settings: Value, key: &str, value: Value) -> Value {
    settings[key] = value;
    settings
}

/// Dedupe runs by expression+settings, keep order, cap at `target`.
fn finish(mut runs: Vec<Value>, target: usize) -> Vec<Value> {
    let mut seen = HashSet::new();
    runs.retain(|run| {
        let key = format!(
            "{}|{}|{}|{}",
            run["expression"].as_str().unwrap_or(""),
            run["selection"].as_str().unwrap_or(""),
            run["combo"].as_str().unwrap_or(""),
            run["settings"].to_string()
        );
        seen.insert(key)
    });
    runs.truncate(target.max(1));
    runs
}

fn wrap_field(field: &Value, vector_operators: &[String], rng: &mut Rng) -> String {
    let id = field_id(field).unwrap_or_default();
    if field_type(field) == "VECTOR" {
        let op = if vector_operators.is_empty() {
            "vec_avg"
        } else {
            vector_operators[rng.below(vector_operators.len())].as_str()
        };
        format!("{op}({id})")
    } else {
        id.to_string()
    }
}

// ---------------------------------------------------------------------------
// Search Lab: first/second-degree expressions over chosen datasets.
// ---------------------------------------------------------------------------

pub fn search_generate(
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let dataset_ids = string_list(body, "dataset_ids");
    let search = body["field_filter"]["search"].as_str();
    let pool = scoped_fields(fields, region, delay, &dataset_ids, search);
    let usable: Vec<&Value> = pool
        .into_iter()
        .filter(|f| matches!(field_type(f), "MATRIX" | "VECTOR"))
        .collect();
    if usable.is_empty() {
        return Err(format!(
            "No synced fields for {region} delay {delay}{}; sync the catalog first",
            if dataset_ids.is_empty() {
                String::new()
            } else {
                format!(" in dataset(s) {}", dataset_ids.join(", "))
            }
        ));
    }
    let vector_ops = string_list(body, "vector_operators");
    let neutralizations = {
        let list = string_list(body, "neutralizations");
        if list.is_empty() {
            vec!["SUBINDUSTRY".to_string()]
        } else {
            list
        }
    };
    let decays = {
        let list = i64_list(body, "decays");
        if list.is_empty() { vec![0, 4, 6] } else { list }
    };
    let only_universe = body["only_universe"].as_bool().unwrap_or(false);
    let mut rng = Rng::new(request_seed(body));
    let windows = [5_i64, 10, 20, 21, 60, 120];
    let groups = ["subindustry", "industry", "sector"];
    let mut runs = Vec::new();
    let mut attempts = 0usize;
    while runs.len() < target && attempts < target.saturating_mul(40).max(200) {
        attempts += 1;
        let field = usable[rng.below(usable.len())];
        let f = wrap_field(field, &vector_ops, &mut rng);
        let w = windows[rng.below(windows.len())];
        let group = groups[rng.below(groups.len())];
        let sign = if rng.chance(0.25) { "-" } else { "" };
        // First-degree forms, then second-degree (two fields / ratio).
        let expression = match rng.below(10) {
            0 => format!("{sign}rank({f})"),
            1 => format!("{sign}ts_rank({f}, {w})"),
            2 => format!("{sign}ts_zscore({f}, {w})"),
            3 => format!("{sign}group_neutralize(rank({f}), {group})"),
            4 => format!("{sign}ts_decay_linear(rank({f}), {})", w / 2 + 2),
            5 => format!("{sign}rank(ts_delta({f}, {w}))"),
            6 => format!("{sign}rank({f} / ts_std_dev({f}, {w}))"),
            7 if usable.len() > 1 => {
                let other = wrap_field(usable[rng.below(usable.len())], &vector_ops, &mut rng);
                format!("{sign}rank({f} - {other})")
            }
            8 if usable.len() > 1 => {
                let other = wrap_field(usable[rng.below(usable.len())], &vector_ops, &mut rng);
                format!("{sign}group_neutralize(ts_rank({f} / ({other} + 0.0001), {w}), {group})")
            }
            _ => format!("{sign}winsorize(ts_zscore({f}, {w}), std = 4)"),
        };
        if validate_expression(&expression, operators).is_err() {
            continue;
        }
        let mut settings = base_settings(body);
        settings = with_setting(
            settings,
            "neutralization",
            json!(neutralizations[rng.below(neutralizations.len())]),
        );
        settings = with_setting(settings, "decay", json!(decays[rng.below(decays.len())]));
        if only_universe {
            settings = with_setting(settings, "neutralization", json!("NONE"));
        }
        runs.push(make_run(&expression, settings));
        runs = finish(runs, target);
    }
    if runs.is_empty() {
        return Err(
            "Search Lab could not generate any valid expression from the synced fields".into(),
        );
    }
    Ok(runs)
}

// ---------------------------------------------------------------------------
// Template Lab: full cartesian expansion of $variables × settings choices.
// ---------------------------------------------------------------------------

/// Candidate values for one template variable (values list or catalog fields).
pub fn variable_candidates(
    name: &str,
    def: &Value,
    fields: &[Value],
    region: &str,
    delay: i64,
) -> Result<Vec<String>, String> {
    match def {
        Value::String(text) => Ok(split_values(text)),
        Value::Number(n) => Ok(vec![n.to_string()]),
        Value::Array(items) => Ok(items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect()),
        Value::Object(_) => match def["kind"].as_str() {
            Some("fields") => {
                let dataset_ids = string_list(def, "dataset_ids");
                let search = def["filter"]["search"].as_str();
                let vector_ops = string_list(def, "vector_operators");
                let mut rng = Rng::new(1);
                let mut out: Vec<String> = Vec::new();
                for field in scoped_fields(fields, region, delay, &dataset_ids, search) {
                    if matches!(field_type(field), "MATRIX" | "VECTOR") {
                        let wrapped = wrap_field(field, &vector_ops, &mut rng);
                        if !out.contains(&wrapped) {
                            out.push(wrapped);
                        }
                    }
                }
                if out.is_empty() {
                    return Err(format!(
                        "Template variable ${name} needs fields from dataset(s) [{}], but none are synced locally; sync the catalog first",
                        dataset_ids.join(", ")
                    ));
                }
                Ok(out)
            }
            _ => {
                if let Some(text) = def["values"].as_str() {
                    Ok(split_values(text))
                } else if def["values"].is_array() {
                    variable_candidates(name, &def["values"], fields, region, delay)
                } else if let Some(text) = def["value"].as_str() {
                    Ok(vec![text.to_string()])
                } else if let Some(n) = def["value"].as_f64() {
                    Ok(vec![n.to_string()])
                } else {
                    Err(format!(
                        "Template variable ${name} has a definition this engine cannot expand"
                    ))
                }
            }
        },
        _ => Err(format!(
            "Template variable ${name} has a definition this engine cannot expand"
        )),
    }
}

fn split_values(text: &str) -> Vec<String> {
    text.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn template_variables(template: &str) -> Vec<String> {
    crate::engine::template_variables(template)
}

/// Substitute chosen values into a template.
pub fn substitute(template: &str, chosen: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let name = &template[start..end];
            match chosen.get(name) {
                Some(value) => out.push_str(value),
                None => return Err(format!("Template variable ${name} could not be expanded")),
            }
            i = end;
        } else {
            let ch_len = template[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&template[i..i + ch_len]);
            i += ch_len;
        }
    }
    if out.contains('$') {
        return Err("Template still contains an unexpanded $variable".into());
    }
    Ok(out.trim().to_string())
}

/// Total combination count (variables × universes × neutralizations ×
/// investability), saturating.
pub fn template_combinations(body: &Value, fields: &[Value]) -> Result<u64, String> {
    let template = body["template"]
        .as_str()
        .or_else(|| body["text"].as_str())
        .unwrap_or("");
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let mut total: u64 = 1;
    for name in template_variables(template) {
        let def = body["variables"].get(&name).ok_or_else(|| {
            format!(
                "Template variable ${name} has no definition, so the expression cannot be expanded"
            )
        })?;
        let count = variable_candidates(&name, def, fields, region, delay)?.len() as u64;
        total = total.saturating_mul(count.max(1));
    }
    let universes = string_list(body, "universes").len().max(1) as u64;
    let neutralizations = string_list(body, "neutralizations").len().max(1) as u64;
    let investability = string_list(body, "investability").len().max(1) as u64;
    Ok(total
        .saturating_mul(universes)
        .saturating_mul(neutralizations)
        .saturating_mul(investability))
}

pub fn template_generate(
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    let template = body["template"]
        .as_str()
        .or_else(|| body["text"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if template.is_empty() {
        return Err("Template expression cannot be empty.".into());
    }
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let names = template_variables(&template);
    let mut candidate_lists: Vec<Vec<String>> = Vec::new();
    for name in &names {
        let def = body["variables"].get(name).ok_or_else(|| {
            format!(
                "Template variable ${name} has no definition, so the expression cannot be expanded"
            )
        })?;
        let candidates = variable_candidates(name, def, fields, region, delay)?;
        if candidates.is_empty() {
            return Err(format!(
                "Template variable ${name} has no candidate values to expand"
            ));
        }
        candidate_lists.push(candidates);
    }
    // Cartesian product of variable values (bounded materialisation: the
    // full product is only built when it is not astronomically larger
    // than the target; otherwise combinations are drawn deterministically).
    let mut combos: Vec<BTreeMap<String, String>> = vec![BTreeMap::new()];
    for (idx, candidates) in candidate_lists.iter().enumerate() {
        let mut next = Vec::new();
        for combo in &combos {
            for candidate in candidates {
                let mut extended = combo.clone();
                extended.insert(names[idx].clone(), candidate.clone());
                next.push(extended);
                if next.len() > 200_000 {
                    break;
                }
            }
            if next.len() > 200_000 {
                break;
            }
        }
        combos = next;
    }
    let universes = {
        let list = string_list(body, "universes");
        if list.is_empty() {
            vec![body["universe"].as_str().unwrap_or("TOP3000").to_string()]
        } else {
            list
        }
    };
    let neutralizations = {
        let list = string_list(body, "neutralizations");
        if list.is_empty() {
            vec!["SUBINDUSTRY".to_string()]
        } else {
            list
        }
    };
    let investability = {
        let list = string_list(body, "investability");
        if list.is_empty() {
            vec!["none".to_string()]
        } else {
            list
        }
    };
    let mut rng = Rng::new(request_seed(body));
    let mut runs = Vec::new();
    'outer: for combo in &combos {
        let expression = substitute(&template, combo)?;
        validate_expression(&expression, operators)
            .map_err(|e| format!("Expanded template is not valid: {e}"))?;
        for universe in &universes {
            for neutralization in &neutralizations {
                for invest in &investability {
                    let mut settings = base_settings(body);
                    settings = with_setting(settings, "universe", json!(universe));
                    settings = with_setting(settings, "neutralization", json!(neutralization));
                    let (max_trade, max_position) = match invest.as_str() {
                        "max_trade" => ("ON", "OFF"),
                        "max_position" => ("OFF", "ON"),
                        _ => ("OFF", "OFF"),
                    };
                    settings = with_setting(settings, "maxTrade", json!(max_trade));
                    settings = with_setting(settings, "maxPosition", json!(max_position));
                    if let Some(test_period) = body["test_period"].as_str() {
                        settings = with_setting(settings, "testPeriod", json!(test_period));
                    }
                    runs.push(make_run(&expression, settings));
                    if runs.len() >= target.saturating_mul(4).max(target) && combos.len() > target {
                        // Enough material to sample across the space.
                        break 'outer;
                    }
                }
            }
        }
    }
    if runs.len() > target {
        // Deterministic sample spread over the whole combination space,
        // keeping the first combination (the preview sample) in place.
        let first = runs[0].clone();
        rng.shuffle(&mut runs);
        runs.truncate(target);
        if !runs.iter().any(|r| r == &first) && !runs.is_empty() {
            runs[0] = first;
        }
    }
    Ok(finish(runs, target))
}

// ---------------------------------------------------------------------------
// Evolution / GA Lab
// ---------------------------------------------------------------------------

/// Objective from stored metrics: Sharpe-led, fitness/turnover aware.
/// Higher is better; missing figures score as neutral-bad, never invented.
pub fn objective(metrics: &Value) -> f64 {
    let sharpe = metrics["sharpe"].as_f64().unwrap_or(0.0);
    let fitness = metrics["fitness"].as_f64().unwrap_or(0.0);
    let turnover = metrics["turnover"].as_f64().unwrap_or(0.5);
    let drawdown = metrics["drawdown"].as_f64().unwrap_or(0.0).abs();
    sharpe + 0.5 * fitness - 0.5 * turnover - drawdown
}

pub fn seed_score(alpha: &Value) -> f64 {
    objective(alpha)
}

/// Rank stored alphas as evolution seeds for a market (best objective
/// first); alphas without an expression are skipped with a reason.
pub fn evolution_seeds(
    alphas: &[Value],
    region: &str,
    delay: i64,
    universe: &str,
    wanted_ids: &[String],
    count: usize,
) -> (Vec<Value>, Vec<Value>) {
    let mut seeds: Vec<&Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for alpha in alphas {
        let id = alpha["alphaId"].as_str().unwrap_or("");
        if !wanted_ids.is_empty() && !wanted_ids.iter().any(|w| w == id) {
            continue;
        }
        let in_market = alpha["region"].as_str().is_none_or(|r| r == region)
            && alpha["delay"].as_i64().is_none_or(|d| d == delay)
            && alpha["universe"].as_str().is_none_or(|u| u == universe);
        if !in_market && wanted_ids.is_empty() {
            continue;
        }
        if alpha["expression"]
            .as_str()
            .is_none_or(|e| e.trim().is_empty())
        {
            skipped.push(json!({ "alphaId": id, "reason": "No stored expression" }));
            continue;
        }
        seeds.push(alpha);
    }
    seeds.sort_by(|a, b| {
        seed_score(b)
            .partial_cmp(&seed_score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let rows = seeds
        .into_iter()
        .take(count.max(1))
        .map(|a| {
            json!({
                "alphaId": a["alphaId"],
                "expression": a["expression"],
                "sharpe": a["sharpe"],
                "fitness": a["fitness"],
                "turnover": a["turnover"],
                "returns": a["returns"],
                "drawdown": a["drawdown"],
                "margin": a["margin"],
                "testSharpe": a["testSharpe"],
                "testFitness": a["testFitness"],
                "score": (seed_score(a) * 1000.0).round() / 1000.0,
            })
        })
        .collect();
    (rows, skipped)
}

const OPERATOR_SWAPS: [(&str, &str); 8] = [
    ("ts_mean", "ts_decay_linear"),
    ("ts_decay_linear", "ts_mean"),
    ("ts_rank", "ts_zscore"),
    ("ts_zscore", "ts_rank"),
    ("rank", "zscore"),
    ("zscore", "rank"),
    ("ts_delta", "ts_sum"),
    ("group_neutralize", "group_rank"),
];

/// One mutation step on an expression: field swap (same dataset when
/// possible), window scaling, operator swap, wrap, or sign flip.
pub fn mutate(expression: &str, fields: &[Value], rng: &mut Rng, rate: f64) -> String {
    let mut expr = expression.trim().to_string();
    let steps = if rng.chance(rate) { 2 } else { 1 };
    for _ in 0..steps {
        match rng.below(5) {
            0 => {
                // Field swap: prefer a field from the same dataset.
                let used = expression_fields(&expr);
                if let Some(victim) = rng.pick(&used).cloned() {
                    let victim_dataset = fields
                        .iter()
                        .find(|f| field_id(f) == Some(victim.as_str()))
                        .and_then(field_dataset)
                        .map(str::to_string);
                    let mut candidates: Vec<&Value> = fields
                        .iter()
                        .filter(|f| {
                            matches!(field_type(f), "MATRIX" | "VECTOR")
                                && field_id(f).is_some_and(|id| id != victim)
                                && victim_dataset
                                    .as_deref()
                                    .is_none_or(|d| field_dataset(f) == Some(d))
                        })
                        .collect();
                    if candidates.is_empty() {
                        candidates = fields
                            .iter()
                            .filter(|f| matches!(field_type(f), "MATRIX" | "VECTOR"))
                            .collect();
                    }
                    if let Some(replacement) = rng.pick(&candidates) {
                        let mut inner = Rng::new(rng.next_u64());
                        let wrapped = wrap_field(replacement, &[], &mut inner);
                        // A vector wrap inside an existing call is fine;
                        // a bare swap keeps the shape closest.
                        let to = if field_type(replacement) == "VECTOR" {
                            wrapped
                        } else {
                            field_id(replacement).unwrap_or_default().to_string()
                        };
                        expr = replace_identifier(&expr, &victim, &to);
                    }
                }
            }
            1 => {
                let factor = [0.5, 0.75, 1.5, 2.0][rng.below(4)];
                expr = scale_windows(&expr, factor);
            }
            2 => {
                let (called, _) = identifiers(&expr);
                let swappable: Vec<(&str, &str)> = OPERATOR_SWAPS
                    .iter()
                    .filter(|(from, _)| called.iter().any(|c| c == from))
                    .copied()
                    .collect();
                if let Some((from, to)) = rng.pick(&swappable).copied() {
                    expr = replace_identifier(&expr, from, to);
                }
            }
            3 => {
                let group = ["subindustry", "industry", "sector"][rng.below(3)];
                expr = match rng.below(3) {
                    0 => format!("group_neutralize({expr}, {group})"),
                    1 => format!("ts_decay_linear({expr}, {})", [4, 6, 10][rng.below(3)]),
                    _ => format!("rank({expr})"),
                };
            }
            _ => {
                expr = if let Some(stripped) = expr.strip_prefix('-') {
                    stripped.trim().to_string()
                } else {
                    format!("-({expr})")
                };
            }
        }
    }
    expr
}

/// Crossover: blend two parents, or graft one's field set into the other.
pub fn crossover(a: &str, b: &str, rng: &mut Rng) -> String {
    match rng.below(3) {
        0 => format!("rank(0.5 * rank({a}) + 0.5 * rank({b}))"),
        1 => format!("rank(0.7 * rank({a}) + 0.3 * rank({b}))"),
        _ => {
            // Graft: replace a's fields with b's where counts allow.
            let a_fields = expression_fields(a);
            let b_fields = expression_fields(b);
            let mut expr = a.to_string();
            for (from, to) in a_fields.iter().zip(b_fields.iter()) {
                expr = replace_identifier(&expr, from, to);
            }
            expr
        }
    }
}

pub fn evolution_generate(
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    alphas: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let universe = body["universe"].as_str().unwrap_or("TOP3000");
    let wanted = string_list(body, "alpha_ids");
    let population = body["population"].as_u64().unwrap_or(20).clamp(2, 200) as usize;
    let mutation_rate = body["mutation_rate"]
        .as_f64()
        .unwrap_or(0.2)
        .clamp(0.0, 1.0);
    let (seeds, _) = evolution_seeds(alphas, region, delay, universe, &wanted, population);
    if seeds.is_empty() {
        return Err(format!(
            "No seed alphas with stored expressions for {region} D{delay} {universe}; sync alphas first or pick seeds from another market"
        ));
    }
    let seed_exprs: Vec<String> = seeds
        .iter()
        .filter_map(|s| s["expression"].as_str().map(str::to_string))
        .collect();
    let pool: Vec<Value> = scoped_fields(fields, region, delay, &[], None)
        .into_iter()
        .cloned()
        .collect();
    let neutralizations = {
        let list = string_list(body, "neutralizations");
        if list.is_empty() {
            vec!["SUBINDUSTRY".to_string()]
        } else {
            list
        }
    };
    let mut rng = Rng::new(request_seed(body));
    // Generation 0 is the seeds themselves (re-run at task settings when
    // keep_decay is off the decay is normalised); later generations are
    // mutants/crossovers of the fittest seeds. Objective ranking of the
    // *results* happens in the engine via `objective`.
    let mut runs = Vec::new();
    let mut generation = 0usize;
    while runs.len() < target && generation < 64 {
        let mut children: Vec<String> = Vec::new();
        if generation == 0 {
            children.extend(seed_exprs.iter().cloned());
        }
        while children.len() < population {
            let parent = seed_exprs[rng.below(seed_exprs.len())].clone();
            let child = if seed_exprs.len() > 1 && rng.chance(0.4) {
                let other = seed_exprs[rng.below(seed_exprs.len())].clone();
                crossover(&parent, &other, &mut rng)
            } else {
                mutate(&parent, &pool, &mut rng, mutation_rate)
            };
            children.push(child);
        }
        for child in children {
            if validate_expression(&child, operators).is_err() {
                continue;
            }
            let mut settings = base_settings(body);
            settings = with_setting(
                settings,
                "neutralization",
                json!(neutralizations[rng.below(neutralizations.len())]),
            );
            if !body["keep_decay"].as_bool().unwrap_or(false) {
                settings = with_setting(settings, "decay", json!(6));
            }
            let mut run = make_run(&child, settings);
            run["generation"] = json!(generation);
            runs.push(run);
            if runs.len() >= target {
                break;
            }
        }
        runs = finish(runs, target);
        generation += 1;
        if generation > 1 && runs.len() < target && seed_exprs.len() == 1 && pool.is_empty() {
            break;
        }
    }
    if runs.is_empty() {
        return Err("Evolution Lab could not generate valid children from the seeds".into());
    }
    Ok(runs)
}

// ---------------------------------------------------------------------------
// Power Pool Lab: single-dataset, low-operator-count generation.
// Correlation is only ever *measured* (stored PnL / BRAIN), never claimed.
// ---------------------------------------------------------------------------

pub fn power_pool_generate(
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    let region = body["region"].as_str().unwrap_or("USA");
    let delay = body["delay"].as_i64().unwrap_or(1);
    let dataset_ids = string_list(body, "dataset_ids");
    let search = body["field_filter"]["search"].as_str();
    let pool = scoped_fields(fields, region, delay, &dataset_ids, search);
    let usable: Vec<&Value> = pool
        .into_iter()
        .filter(|f| matches!(field_type(f), "MATRIX" | "VECTOR"))
        .collect();
    if usable.is_empty() {
        return Err(format!(
            "No synced fields for {region} delay {delay}{}; sync the catalog first",
            if dataset_ids.is_empty() {
                String::new()
            } else {
                format!(" in dataset(s) {}", dataset_ids.join(", "))
            }
        ));
    }
    // Group by dataset so every expression stays single-dataset.
    let mut by_dataset: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for field in &usable {
        by_dataset
            .entry(field_dataset(field).unwrap_or("").to_string())
            .or_default()
            .push(field);
    }
    let favour = string_list(body, "favour_operators");
    let neutralizations = {
        let list = string_list(body, "neutralizations");
        if list.is_empty() {
            vec!["SUBINDUSTRY".to_string()]
        } else {
            list
        }
    };
    let universes = {
        let list = string_list(body, "universes");
        if list.is_empty() {
            vec![body["universe"].as_str().unwrap_or("TOP3000").to_string()]
        } else {
            list
        }
    };
    let mut rng = Rng::new(request_seed(body));
    let datasets: Vec<&String> = by_dataset.keys().collect();
    let windows = [5_i64, 10, 20, 60];
    let mut runs = Vec::new();
    let mut attempts = 0usize;
    while runs.len() < target && attempts < target.saturating_mul(40).max(200) {
        attempts += 1;
        let dataset = datasets[rng.below(datasets.len())];
        let members = &by_dataset[dataset];
        let f = wrap_field(members[rng.below(members.len())], &[], &mut rng);
        let w = windows[rng.below(windows.len())];
        let sign = if rng.chance(0.2) { "-" } else { "" };
        // Power Pool alphas must stay small: at most ~4 operators, 1-2 fields.
        let expression = if !favour.is_empty() && rng.chance(0.5) {
            let op = favour[rng.below(favour.len())].clone();
            // Only use favoured operators in a shape we know is valid.
            match op.as_str() {
                "ts_rank" | "ts_zscore" | "ts_mean" | "ts_sum" | "ts_delta" | "ts_decay_linear"
                | "ts_std_dev" => format!("{sign}rank({op}({f}, {w}))"),
                "rank" | "zscore" | "normalize" | "winsorize" => format!("{sign}{op}({f})"),
                _ => format!("{sign}rank(ts_rank({f}, {w}))"),
            }
        } else {
            match rng.below(6) {
                0 => format!("{sign}rank({f})"),
                1 => format!("{sign}ts_rank({f}, {w})"),
                2 => format!("{sign}group_neutralize(rank({f}), subindustry)"),
                3 if members.len() > 1 => {
                    let other = wrap_field(members[rng.below(members.len())], &[], &mut rng);
                    format!("{sign}rank({f} - {other})")
                }
                4 => format!("{sign}rank(ts_delta({f}, {w}))"),
                _ => format!("{sign}ts_decay_linear(rank({f}), 6)"),
            }
        };
        let (called, _) = identifiers(&expression);
        if called.len() > 4 || validate_expression(&expression, operators).is_err() {
            continue;
        }
        let mut settings = base_settings(body);
        settings = with_setting(
            settings,
            "neutralization",
            json!(neutralizations[rng.below(neutralizations.len())]),
        );
        settings = with_setting(
            settings,
            "universe",
            json!(universes[rng.below(universes.len())]),
        );
        settings = with_setting(settings, "decay", json!([0, 4, 6][rng.below(3)]));
        let mut run = make_run(&expression, settings);
        run["datasetId"] = json!(dataset);
        runs.push(run);
        runs = finish(runs, target);
    }
    if runs.is_empty() {
        return Err(
            "Power Pool Lab could not generate valid expressions from the synced fields".into(),
        );
    }
    Ok(runs)
}

// ---------------------------------------------------------------------------
// Remix Lab local variations (deterministic, labelled by the caller).
// The LLM path lives in lib.rs and is used when a key is configured.
// ---------------------------------------------------------------------------

pub fn remix_local_generate(
    parent_expression: &str,
    parent_settings: &Value,
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    if parent_expression.trim().is_empty() {
        return Err("Parent alpha has no stored expression to remix".into());
    }
    let axes = string_list(body, "axes");
    let tiers = string_list(body, "tiers");
    let explore = tiers.iter().any(|t| t.contains("explore")) || tiers.is_empty();
    let mut rng = Rng::new(request_seed(body));
    let pool: Vec<Value> = fields.to_vec();
    let mut runs = Vec::new();
    let mut attempts = 0usize;
    while runs.len() < target && attempts < target.saturating_mul(40).max(200) {
        attempts += 1;
        let mut expr = parent_expression.trim().to_string();
        let axis = if axes.is_empty() {
            ["operators", "windows", "fields", "settings"][rng.below(4)].to_string()
        } else {
            axes[rng.below(axes.len())].clone()
        };
        let mut settings = parent_settings.clone();
        match axis.as_str() {
            "windows" => {
                let factor = if explore {
                    [0.5, 0.75, 1.5, 2.0][rng.below(4)]
                } else {
                    [0.75, 1.5][rng.below(2)]
                };
                expr = scale_windows(&expr, factor);
            }
            "fields" => {
                expr = mutate(&expr, &pool, &mut rng, 0.0);
            }
            "settings" => {
                let neutralization = ["SUBINDUSTRY", "INDUSTRY", "SECTOR", "MARKET"][rng.below(4)];
                settings = with_setting(settings, "neutralization", json!(neutralization));
                settings = with_setting(settings, "decay", json!([0, 2, 4, 6, 10][rng.below(5)]));
            }
            _ => {
                // operators axis
                let (called, _) = identifiers(&expr);
                let swappable: Vec<(&str, &str)> = OPERATOR_SWAPS
                    .iter()
                    .filter(|(from, _)| called.iter().any(|c| c == from))
                    .copied()
                    .collect();
                if let Some((from, to)) = rng.pick(&swappable).copied() {
                    expr = replace_identifier(&expr, from, to);
                } else {
                    expr = format!("ts_decay_linear({expr}, {})", [4, 6, 10][rng.below(3)]);
                }
                if explore && rng.chance(0.4) {
                    expr = scale_windows(&expr, [0.5, 2.0][rng.below(2)]);
                }
            }
        }
        if expr == parent_expression.trim() && settings == *parent_settings {
            continue;
        }
        if validate_expression(&expr, operators).is_err() {
            continue;
        }
        let mut run = make_run(&expr, settings);
        run["axis"] = json!(axis);
        run["source"] = json!("local-variation");
        runs.push(run);
        runs = finish(runs, target);
    }
    if runs.is_empty() {
        return Err("Remix could not produce a valid variation of the parent expression".into());
    }
    Ok(runs)
}

// ---------------------------------------------------------------------------
// Super Lab: selection × combo × decay × activation SUPER simulations.
// ---------------------------------------------------------------------------

pub fn super_recipes(selection_limit: i64, operators: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let cap = (8000 / selection_limit.max(10)).max(1);
    let budget = format!("(operator_count <= {cap})");
    let selections = vec![
        json!({ "name": "Least correlated", "code": format!("{budget} * (self_correlation < 0.7) * (1 - prod_correlation)") }),
        json!({ "name": "Tradeable turnover", "code": format!("{budget} * (turnover >= 0.02) * (turnover < 0.35) * (1 - self_correlation)") }),
        json!({ "name": "Broad books", "code": format!("{budget} * (long_count + short_count) / sqrt(universe_size(universe))") }),
        json!({ "name": "Slow core", "code": format!("{budget} * (turnover < 0.25) / (turnover + 0.05)") }),
        json!({ "name": "Many sources", "code": format!("{budget} * (1 + datacategory_count) * (1 - prod_correlation)") }),
    ];
    let has_ts_ir = operators
        .iter()
        .any(|o| o["name"].as_str() == Some("ts_ir"));
    let rolling_ir = if has_ts_ir {
        "stats = generate_stats(alpha);\nmax(ts_ir(stats.returns, 250), 0)"
    } else {
        "stats = generate_stats(alpha);\nmax(ts_mean(stats.returns, 250) / (ts_std_dev(stats.returns, 250) + 0.0001), 0)"
    };
    let combos = vec![
        json!({ "name": "Equal weight", "code": "1" }),
        json!({ "name": "Rolling IR", "code": rolling_ir }),
        json!({ "name": "Inverse volatility", "code": "stats = generate_stats(alpha);\n1 / (ts_std_dev(stats.returns, 120) + 0.0001)" }),
        json!({ "name": "Least crowded", "code": "stats = generate_stats(alpha);\ninnerCorr = self_corr(stats.returns, 500);\nic = if_else(innerCorr == 1.0, nan, innerCorr);\nmaxCorr = reduce_max(ic);\nmax(1 - maxCorr, 0.05)" }),
    ];
    (selections, combos)
}

pub fn super_generate(body: &Value, operators: &[Value]) -> Result<Vec<Value>, String> {
    let selection_limit = body["selectionLimit"]
        .as_i64()
        .or_else(|| body["selection_limit"].as_i64())
        .unwrap_or(30);
    let (default_selections, default_combos) = super_recipes(selection_limit, operators);
    let selections = body["selections"]
        .as_array()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or(default_selections);
    let combos = body["combos"]
        .as_array()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or(default_combos);
    let activation = body["activation"].as_str().unwrap_or("BOTH");
    let activations: Vec<&str> = match activation {
        "IS" => vec!["IS"],
        "OS" => vec!["OS"],
        _ => vec!["IS", "OS"],
    };
    let mut runs = Vec::new();
    for act in &activations {
        for decay in [4_i64, 10] {
            for selection in &selections {
                for combo in &combos {
                    let selection_code = selection["code"].as_str().unwrap_or("");
                    let combo_code = combo["code"].as_str().unwrap_or("");
                    if selection_code.is_empty() || combo_code.is_empty() {
                        continue;
                    }
                    let mut settings = base_settings(body);
                    settings = with_setting(settings, "decay", json!(decay));
                    settings = with_setting(settings, "truncation", json!(0.05));
                    settings = with_setting(settings, "selectionHandling", json!("POSITIVE"));
                    settings = with_setting(settings, "selectionLimit", json!(selection_limit));
                    settings = with_setting(settings, "componentActivation", json!(act));
                    settings = with_setting(settings, "simulationMode", json!("FULL"));
                    runs.push(json!({
                        "expression": format!("{} · {} · Decay {decay} · {act}",
                            selection["name"].as_str().unwrap_or("Selection"),
                            combo["name"].as_str().unwrap_or("Combo")),
                        "simType": "SUPER",
                        "selection": selection_code,
                        "combo": combo_code,
                        "settings": settings,
                    }));
                }
            }
        }
    }
    if runs.is_empty() {
        return Err("Super Lab needs at least one selection and one combo".into());
    }
    Ok(finish(runs, usize::MAX))
}

// ---------------------------------------------------------------------------
// Settings Sampler: one expression across markets × neutralizations × pairs.
// ---------------------------------------------------------------------------

pub fn settings_sampler_generate(
    expression: &str,
    body: &Value,
    operators: &[Value],
) -> Result<Vec<Value>, String> {
    if expression.trim().is_empty() {
        return Err("Expression cannot be empty.".into());
    }
    validate_expression(expression, operators)?;
    let markets = body["markets"].as_array().cloned().unwrap_or_default();
    if markets.is_empty() {
        return Err("Pick at least one market to sample settings across".into());
    }
    let neutralizations = {
        let list = string_list(body, "neutralizations");
        if list.is_empty() {
            vec!["SUBINDUSTRY".to_string()]
        } else {
            list
        }
    };
    let pairs = body["pairs"].as_array().cloned().unwrap_or_default();
    let pairs = if pairs.is_empty() {
        vec![json!({ "maxTrade": "OFF", "maxPosition": "OFF" })]
    } else {
        pairs
    };
    let decays = {
        let list = i64_list(body, "decays");
        if list.is_empty() {
            vec![body["decay"].as_i64().unwrap_or(6)]
        } else {
            list
        }
    };
    let mut runs = Vec::new();
    for market in &markets {
        for neutralization in &neutralizations {
            for pair in &pairs {
                for decay in &decays {
                    let mut settings = base_settings(body);
                    settings = with_setting(
                        settings,
                        "region",
                        json!(market["region"].as_str().unwrap_or("USA")),
                    );
                    settings = with_setting(
                        settings,
                        "delay",
                        json!(market["delay"].as_i64().unwrap_or(1)),
                    );
                    settings = with_setting(
                        settings,
                        "universe",
                        json!(market["universe"].as_str().unwrap_or("TOP3000")),
                    );
                    settings = with_setting(settings, "neutralization", json!(neutralization));
                    settings = with_setting(settings, "decay", json!(decay));
                    settings = with_setting(
                        settings,
                        "maxTrade",
                        json!(pair["maxTrade"].as_str().unwrap_or("OFF")),
                    );
                    settings = with_setting(
                        settings,
                        "maxPosition",
                        json!(pair["maxPosition"].as_str().unwrap_or("OFF")),
                    );
                    if body["truncationAgent"].as_bool().unwrap_or(false) {
                        settings = with_setting(settings, "truncation", json!(0.01));
                    }
                    if let Some(truncation) = body["truncation"].as_f64() {
                        settings = with_setting(settings, "truncation", json!(truncation));
                    }
                    runs.push(make_run(expression.trim(), settings));
                }
            }
        }
    }
    Ok(finish(runs, usize::MAX))
}

// ---------------------------------------------------------------------------
// Fields Sampler + field buckets
// ---------------------------------------------------------------------------

/// Split a dataset's fields into buckets, one per seed field, by token
/// similarity of id + description (a small TF-IDF-free cosine over word
/// sets — deterministic and offline).
pub fn field_buckets(fields: &[Value], seeds: &[String]) -> Vec<Vec<String>> {
    fn tokens(field: &Value) -> BTreeSet<String> {
        let mut text = String::new();
        if let Some(id) = field_id(field) {
            text.push_str(&id.replace('_', " "));
        }
        if let Some(desc) = field["description"].as_str() {
            text.push(' ');
            text.push_str(desc);
        }
        text.to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| w.len() > 2)
            .map(str::to_string)
            .collect()
    }
    let seed_fields: Vec<Option<&Value>> = seeds
        .iter()
        .map(|seed| fields.iter().find(|f| field_id(f) == Some(seed.as_str())))
        .collect();
    let seed_tokens: Vec<BTreeSet<String>> = seed_fields
        .iter()
        .map(|f| f.map(|f| tokens(f)).unwrap_or_default())
        .collect();
    let mut buckets: Vec<Vec<String>> = seeds.iter().map(|s| vec![s.clone()]).collect();
    if seeds.is_empty() {
        return buckets;
    }
    for field in fields {
        let Some(id) = field_id(field) else { continue };
        if seeds.iter().any(|s| s == id) {
            continue;
        }
        // Only bucket fields from the same dataset as a seed.
        let dataset = field_dataset(field);
        let field_tokens = tokens(field);
        let mut best: Option<(usize, f64)> = None;
        for (idx, seed_field) in seed_fields.iter().enumerate() {
            let same_dataset = match (seed_field, dataset) {
                (Some(seed), Some(ds)) => field_dataset(seed) == Some(ds),
                _ => false,
            };
            if !same_dataset {
                continue;
            }
            let overlap = field_tokens.intersection(&seed_tokens[idx]).count() as f64;
            let denom = (field_tokens.len().max(1) * seed_tokens[idx].len().max(1)) as f64;
            let score = overlap / denom.sqrt();
            if best.is_none_or(|(_, s)| score > s) {
                best = Some((idx, score));
            }
        }
        if let Some((idx, _)) = best {
            buckets[idx].push(id.to_string());
        }
    }
    buckets
}

/// Swap candidates for one field: same dataset first, then same category,
/// ranked by coverage.
pub fn swap_candidates(field: &str, fields: &[Value], limit: usize) -> Vec<Value> {
    let origin = fields.iter().find(|f| field_id(f) == Some(field));
    let origin_dataset = origin.and_then(field_dataset).map(str::to_string);
    let origin_category = origin.and_then(field_category).map(str::to_string);
    let mut candidates: Vec<(i32, f64, &Value)> = fields
        .iter()
        .filter(|f| {
            field_id(f).is_some_and(|id| id != field)
                && matches!(field_type(f), "MATRIX" | "VECTOR")
        })
        .filter_map(|f| {
            let tier = if origin_dataset.is_some() && field_dataset(f) == origin_dataset.as_deref()
            {
                0
            } else if origin_category.is_some() && field_category(f) == origin_category.as_deref() {
                1
            } else {
                return None;
            };
            Some((tier, field_coverage(f).unwrap_or(0.0), f))
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| field_id(a.2).cmp(&field_id(b.2)))
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|(tier, coverage, f)| {
            json!({
                "field": field_id(f),
                "dataset": field_dataset(f).unwrap_or(""),
                "coverage": coverage,
                "tier": if tier == 0 { "same-dataset" } else { "same-category" },
            })
        })
        .collect()
}

pub fn fields_sampler_generate(
    parent_expression: &str,
    parent_settings: &Value,
    body: &Value,
    fields: &[Value],
    operators: &[Value],
    target: usize,
) -> Result<Vec<Value>, String> {
    if parent_expression.trim().is_empty() {
        return Err("Parent alpha has no stored expression to sample fields from".into());
    }
    let mode = body["mode"].as_str().unwrap_or("sweep");
    let k = body["k"].as_u64().unwrap_or(5).clamp(1, 50) as usize;
    let chosen = string_list(body, "fields");
    let slots: Vec<String> = {
        let used = expression_fields(parent_expression);
        if chosen.is_empty() {
            used
        } else {
            used.into_iter().filter(|f| chosen.contains(f)).collect()
        }
    };
    if slots.is_empty() {
        return Err("No data fields found in the parent expression to swap".into());
    }
    let mut rng = Rng::new(request_seed(body));
    let mut runs = Vec::new();
    if mode == "buckets" {
        // Swap every slot together, one bucket member per slot per run.
        let buckets = field_buckets(fields, &slots);
        let width = buckets.iter().map(|b| b.len()).max().unwrap_or(0);
        for offset in 1..width {
            let mut expr = parent_expression.to_string();
            for (slot, bucket) in slots.iter().zip(buckets.iter()) {
                if let Some(replacement) = bucket.get(offset % bucket.len().max(1)) {
                    expr = replace_identifier(&expr, slot, replacement);
                }
            }
            if expr != parent_expression && validate_expression(&expr, operators).is_ok() {
                runs.push(make_run(&expr, parent_settings.clone()));
            }
            if runs.len() >= target {
                break;
            }
        }
    } else {
        // sweep / similar: one slot at a time, round-robin across slots.
        let per_slot: Vec<Vec<Value>> = slots
            .iter()
            .map(|slot| swap_candidates(slot, fields, k * 4))
            .collect();
        if per_slot.iter().all(|c| c.is_empty()) {
            return Err(
                "No swap candidates in the synced catalog for this alpha's fields; sync the catalog first"
                    .into(),
            );
        }
        let mut round = 0usize;
        while runs.len() < target && round < k * 4 {
            for (slot, candidates) in slots.iter().zip(per_slot.iter()) {
                if runs.len() >= target {
                    break;
                }
                // similar: only same-dataset tier; sweep: any candidate.
                let usable: Vec<&Value> = candidates
                    .iter()
                    .filter(|c| mode != "similar" || c["tier"].as_str() == Some("same-dataset"))
                    .collect();
                if let Some(candidate) = usable.get(round) {
                    if let Some(replacement) = candidate["field"].as_str() {
                        let expr = replace_identifier(parent_expression, slot, replacement);
                        if validate_expression(&expr, operators).is_ok() {
                            let mut run = make_run(&expr, parent_settings.clone());
                            run["slot"] = json!(slot);
                            run["swap"] = json!(replacement);
                            runs.push(run);
                        }
                    }
                }
            }
            round += 1;
        }
        let _ = &mut rng;
    }
    if runs.is_empty() {
        return Err("Fields Sampler could not generate any swap from the synced catalog".into());
    }
    Ok(finish(runs, target))
}

// ---------------------------------------------------------------------------
// Correlation Breaker: reshape variants of a stored alpha. Correlation
// itself is only reported from measured data by the caller.
// ---------------------------------------------------------------------------

pub fn breaker_recipes() -> Vec<Value> {
    vec![
        json!({ "id": "ts_rank_wrap", "name": "Time-Series Rank Wrap", "why": "Re-ranks the signal through time, changing its daily shape", "transform": "ts_rank(alpha, 20)" }),
        json!({ "id": "group_neutralize", "name": "Group Neutralize", "why": "Removes sector/industry exposure the pool may already hold", "transform": "group_neutralize(alpha, subindustry)" }),
        json!({ "id": "decay_sweep", "name": "Decay Sweep", "why": "Smooths turnover, decorrelating daily weights", "transform": "decay sweep" }),
        json!({ "id": "winsorize", "name": "Winsorize Outliers", "why": "Clips extreme weights that dominate correlation", "transform": "winsorize(alpha, std = 4)" }),
        json!({ "id": "window_scale", "name": "Window Rescale", "why": "A different lookback reads different information", "transform": "windows × 0.5 / × 2" }),
        json!({ "id": "field_swap", "name": "Field Swap", "why": "Same dataset, different field: related idea, different data", "transform": "swap fields within dataset" }),
    ]
}

pub fn correlation_breaker_generate(
    parent_expression: &str,
    parent_settings: &Value,
    body: &Value,
    fields: &[Value],
    operators: &[Value],
) -> Result<Vec<Value>, String> {
    if parent_expression.trim().is_empty() {
        return Err("Parent alpha has no stored expression to reshape".into());
    }
    let chosen = string_list(body, "recipes");
    let want = |id: &str| chosen.is_empty() || chosen.iter().any(|c| c == id);
    let expr = parent_expression.trim();
    let mut runs = Vec::new();
    let push = |expression: String, settings: Value, recipe: &str, runs: &mut Vec<Value>| {
        if validate_expression(&expression, operators).is_ok() {
            let mut run = make_run(&expression, settings);
            run["recipe"] = json!(recipe);
            runs.push(run);
        }
    };
    if want("ts_rank_wrap") {
        for w in [10, 20, 60] {
            push(
                format!("ts_rank({expr}, {w})"),
                parent_settings.clone(),
                "ts_rank_wrap",
                &mut runs,
            );
        }
    }
    if want("group_neutralize") {
        for group in ["subindustry", "industry", "sector"] {
            push(
                format!("group_neutralize({expr}, {group})"),
                parent_settings.clone(),
                "group_neutralize",
                &mut runs,
            );
        }
    }
    if want("decay_sweep") {
        for decay in [0, 4, 10, 20] {
            let settings = with_setting(parent_settings.clone(), "decay", json!(decay));
            push(expr.to_string(), settings, "decay_sweep", &mut runs);
        }
    }
    if want("winsorize") {
        for std in [3, 4] {
            push(
                format!("winsorize({expr}, std = {std})"),
                parent_settings.clone(),
                "winsorize",
                &mut runs,
            );
        }
    }
    if want("window_scale") {
        for factor in [0.5, 2.0] {
            let scaled = scale_windows(expr, factor);
            if scaled != expr {
                push(scaled, parent_settings.clone(), "window_scale", &mut runs);
            }
        }
    }
    if want("field_swap") {
        for slot in expression_fields(expr).into_iter().take(3) {
            for candidate in swap_candidates(&slot, fields, 2) {
                if let Some(replacement) = candidate["field"].as_str() {
                    push(
                        replace_identifier(expr, &slot, replacement),
                        parent_settings.clone(),
                        "field_swap",
                        &mut runs,
                    );
                }
            }
        }
    }
    // Custom reshapes: `alpha` in the code stands for the parent.
    if let Some(custom) = body["custom"].as_array() {
        for reshape in custom {
            if let Some(code) = reshape["code"].as_str().filter(|c| !c.trim().is_empty()) {
                let expression = replace_identifier(code.trim(), "alpha", &format!("({expr})"));
                push(
                    expression,
                    parent_settings.clone(),
                    reshape["id"].as_str().unwrap_or("custom"),
                    &mut runs,
                );
            }
        }
    }
    if runs.is_empty() {
        return Err(
            "Correlation Breaker produced no valid reshape; pick at least one recipe".into(),
        );
    }
    Ok(finish(runs, usize::MAX))
}

// ---------------------------------------------------------------------------
// Paste Alphas: local parser for pasted expressions + settings lines.
// ---------------------------------------------------------------------------

const SETTING_KEYS: [(&str, &str); 14] = [
    ("region", "region"),
    ("delay", "delay"),
    ("universe", "universe"),
    ("neutralization", "neutralization"),
    ("decay", "decay"),
    ("truncation", "truncation"),
    ("pasteurization", "pasteurization"),
    ("nanhandling", "nanHandling"),
    ("nan handling", "nanHandling"),
    ("maxtrade", "maxTrade"),
    ("max trade", "maxTrade"),
    ("maxposition", "maxPosition"),
    ("max position", "maxPosition"),
    ("testperiod", "testPeriod"),
];

fn setting_key(raw: &str) -> Option<&'static str> {
    let normalised = raw.trim().to_lowercase().replace(['_', '-'], " ");
    let squashed = normalised.replace(' ', "");
    SETTING_KEYS
        .iter()
        .find_map(|(key, canonical)| (*key == normalised || *key == squashed).then_some(*canonical))
}

/// Parse pasted text into drafts: fenced code blocks, bare expression
/// lines, and `key: value` / `key = value` settings lines attached to the
/// preceding (or following) expression. Purely local — the AI reader in
/// lib.rs is only used when an LLM key is configured.
pub fn parse_pasted(text: &str) -> Vec<Value> {
    let mut drafts: Vec<Value> = Vec::new();
    let mut pending_settings = serde_json::Map::new();
    let mut in_fence = false;
    let mut fence_lines: Vec<String> = Vec::new();

    let push_draft =
        |expression: &str, given: &serde_json::Map<String, Value>, drafts: &mut Vec<Value>| {
            let expression = expression.trim();
            if expression.is_empty() {
                return;
            }
            drafts.push(json!({
                "expression": expression,
                "given": Value::Object(given.clone()),
                "verbatim": true,
            }));
        };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") {
            if in_fence {
                let joined = fence_lines.join("\n");
                // A fenced block may hold several expressions separated
                // by blank lines; settings lines inside attach to them.
                let mut block_settings = pending_settings.clone();
                let mut block_expr: Vec<String> = Vec::new();
                for inner in joined.lines() {
                    let inner = inner.trim();
                    if inner.is_empty() {
                        if !block_expr.is_empty() {
                            push_draft(&block_expr.join("\n"), &block_settings, &mut drafts);
                            block_expr.clear();
                        }
                        continue;
                    }
                    if let Some((key, value)) = parse_setting_line(inner) {
                        block_settings.insert(key.to_string(), json!(value));
                    } else {
                        block_expr.push(inner.to_string());
                    }
                }
                if !block_expr.is_empty() {
                    push_draft(&block_expr.join("\n"), &block_settings, &mut drafts);
                }
                fence_lines.clear();
                pending_settings.clear();
            }
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            fence_lines.push(raw_line.to_string());
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = parse_setting_line(line) {
            // Settings after an expression belong to it; before, to the next.
            if let Some(last) = drafts.last_mut()
                && pending_settings.is_empty()
            {
                if let Some(given) = last["given"].as_object_mut() {
                    given.insert(key.to_string(), json!(value));
                }
            } else {
                pending_settings.insert(key.to_string(), json!(value));
            }
            continue;
        }
        // Markdown table row / list bullet cleanup.
        let cleaned = line
            .trim_start_matches(['-', '*', '•'])
            .trim()
            .trim_matches('|')
            .trim();
        if cleaned.is_empty() || cleaned.chars().all(|c| c == '-' || c == '|') {
            continue;
        }
        // Prose around pasted expressions ("Here are ideas:") is not an
        // alpha: a bare line must look like FastExpr — a call, an
        // assignment, an operator expression, or a lone field name.
        let looks_like_expression = cleaned.contains('(')
            || cleaned.contains('=')
            || !cleaned.contains(char::is_whitespace)
            || cleaned.chars().any(|c| "+-*/<>".contains(c));
        if !looks_like_expression {
            continue;
        }
        push_draft(cleaned, &pending_settings, &mut drafts);
        pending_settings.clear();
    }
    if in_fence && !fence_lines.is_empty() {
        let joined = fence_lines.join("\n");
        push_draft(&joined, &pending_settings, &mut drafts);
    }
    drafts
}

fn parse_setting_line(line: &str) -> Option<(&'static str, String)> {
    let (key, value) = line.split_once(':').or_else(|| line.split_once('='))?;
    // An expression assignment (`x = rank(close)`) is not a setting.
    let canonical = setting_key(key)?;
    let value = value.trim().trim_matches([',', ';', '"', '\'']).trim();
    if value.is_empty() || value.contains('(') {
        return None;
    }
    Some((canonical, value.to_string()))
}

/// Resolve one pasted draft + fill choices into concrete runs. Settings
/// given as comma lists expand into variants (capped).
pub fn paste_generate(
    body: &Value,
    operators: &[Value],
) -> Result<(Vec<Value>, Vec<Value>), String> {
    let drafts = body["alphas"].as_array().cloned().unwrap_or_default();
    if drafts.is_empty() {
        return Err("Paste at least one expression.".into());
    }
    let fill = &body["fill"];
    let draws = fill["draws"].as_u64().unwrap_or(1).clamp(1, 20) as usize;
    let mut runs = Vec::new();
    let mut planned: Vec<Value> = Vec::new();
    for (index, draft) in drafts.iter().enumerate() {
        let expression = draft["expression"]
            .as_str()
            .or_else(|| draft.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let given = draft["given"].as_object().cloned().unwrap_or_default();
        let mut problems = Vec::new();
        if let Err(e) = validate_expression(&expression, operators) {
            problems.push(e);
        }
        // Variant axes from comma-listed given settings.
        let mut axes: Vec<(String, Vec<String>)> = Vec::new();
        for (key, value) in &given {
            if let Some(text) = value.as_str() {
                let parts: Vec<String> = text
                    .split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                if parts.len() > 1 {
                    axes.push((key.clone(), parts));
                }
            }
        }
        let mut variants: Vec<BTreeMap<String, String>> = vec![BTreeMap::new()];
        for (key, parts) in &axes {
            let mut next = Vec::new();
            for variant in &variants {
                for part in parts {
                    let mut extended = variant.clone();
                    extended.insert(key.clone(), part.clone());
                    next.push(extended);
                }
            }
            variants = next;
            if variants.len() > 64 {
                variants.truncate(64);
                break;
            }
        }
        let mut draft_runs: Vec<Value> = Vec::new();
        let mut defaulted: Vec<String> = Vec::new();
        for variant in &variants {
            for _ in 0..draws {
                let pick = |key: &str, fill_key: &str| -> Option<String> {
                    variant
                        .get(key)
                        .cloned()
                        .or_else(|| {
                            given
                                .get(key)
                                .and_then(|v| v.as_str())
                                .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
                        })
                        .or_else(|| {
                            fill[fill_key]
                                .as_str()
                                .map(str::to_string)
                                .or_else(|| fill[fill_key].as_i64().map(|n| n.to_string()))
                        })
                };
                let mut settings = json!({
                    "region": pick("region", "region").unwrap_or_else(|| "USA".into()),
                    "delay": pick("delay", "delay").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1),
                    "universe": pick("universe", "universe").unwrap_or_else(|| "TOP3000".into()),
                    "neutralization": pick("neutralization", "neutralization").unwrap_or_else(|| "SUBINDUSTRY".into()),
                    "decay": pick("decay", "decay").and_then(|v| v.parse::<i64>().ok()).unwrap_or(6),
                    "truncation": pick("truncation", "truncation").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.08),
                    "pasteurization": pick("pasteurization", "pasteurization").unwrap_or_else(|| "ON".into()),
                    "nanHandling": pick("nanHandling", "nanHandling").unwrap_or_else(|| "OFF".into()),
                    "maxTrade": pick("maxTrade", "maxTrade").unwrap_or_else(|| "OFF".into()),
                    "maxPosition": pick("maxPosition", "maxPosition").unwrap_or_else(|| "OFF".into()),
                });
                if fill["everywhere"].as_bool().unwrap_or(false) {
                    // "Everywhere" is realised by the caller expanding
                    // markets; here it is recorded on the run.
                    settings["everywhere"] = json!(true);
                }
                for key in [
                    "region",
                    "delay",
                    "universe",
                    "neutralization",
                    "decay",
                    "truncation",
                ] {
                    if !given.contains_key(key)
                        && fill[key].is_null()
                        && !defaulted.iter().any(|d| d == key)
                    {
                        defaulted.push(key.to_string());
                    }
                }
                if problems.is_empty() {
                    draft_runs.push(make_run(&expression, settings));
                }
            }
        }
        let duplicate_of = planned
            .iter()
            .position(|p: &Value| p["expression"].as_str() == Some(expression.as_str()))
            .map(|i| i + 1);
        planned.push(json!({
            "number": index + 1,
            "expression": expression,
            "verbatim": draft["verbatim"].as_bool().unwrap_or(true),
            "categories": [],
            "defaulted": defaulted,
            "duplicateOf": duplicate_of,
            "explored": axes.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
            "problems": problems,
            "runs": draft_runs.iter().map(|r| json!({
                "labels": {},
                "settings": r["settings"],
            })).collect::<Vec<_>>(),
        }));
        runs.extend(draft_runs);
    }
    if runs.is_empty() {
        return Err(
            "No pasted alpha could be turned into a simulation; check the problems listed".into(),
        );
    }
    Ok((finish(runs, usize::MAX), planned))
}

// ---------------------------------------------------------------------------
// Description generator (template-based fallback; LLM path in lib.rs)
// ---------------------------------------------------------------------------

pub fn template_description(alpha: &Value, fields: &[Value]) -> String {
    let expression = alpha["expression"].as_str().unwrap_or("");
    let used = expression_fields(expression);
    let (called, _) = identifiers(expression);
    let field_lines: Vec<String> = used
        .iter()
        .map(|name| {
            let meta = fields.iter().find(|f| field_id(f) == Some(name.as_str()));
            match meta.and_then(|f| f["description"].as_str()) {
                Some(desc) if !desc.trim().is_empty() => format!("- {name}: {}", desc.trim()),
                _ => format!("- {name}"),
            }
        })
        .collect();
    let region = alpha["region"].as_str().unwrap_or("USA");
    let delay = alpha["delay"].as_i64().unwrap_or(1);
    let universe = alpha["universe"].as_str().unwrap_or("TOP3000");
    let neutralization = alpha["neutralization"].as_str().unwrap_or("SUBINDUSTRY");
    format!(
        "Idea: a systematic signal built from {} field(s) ({}) using {} operator(s) ({}), \
         traded in {region} {universe} at delay {delay} with {neutralization} neutralization.\n\n\
         Data used:\n{}\n\n\
         Expression:\n{expression}\n\n\
         (Template-generated description — no LLM key was configured. Edit before submitting.)",
        used.len(),
        used.join(", "),
        called.len(),
        called.join(", "),
        if field_lines.is_empty() {
            "- (no fields detected)".to_string()
        } else {
            field_lines.join("\n")
        }
    )
}

// ---------------------------------------------------------------------------
// Vault auto-tagging + yields from stored alphas
// ---------------------------------------------------------------------------

/// Tags for one stored alpha from its fields/datasets/tier/market.
pub fn auto_tags(alpha: &Value, fields: &[Value]) -> Vec<String> {
    let mut tags: BTreeSet<String> = BTreeSet::new();
    if let Some(existing) = alpha["tags"].as_array() {
        for tag in existing.iter().filter_map(|t| t.as_str()) {
            if !tag.is_empty() {
                tags.insert(tag.to_string());
            }
        }
    }
    let expression = alpha["expression"].as_str().unwrap_or("");
    for name in expression_fields(expression) {
        if let Some(field) = fields.iter().find(|f| field_id(f) == Some(name.as_str())) {
            if let Some(dataset) = field_dataset(field) {
                tags.insert(format!("dataset:{dataset}"));
            }
            if let Some(category) = field_category(field) {
                tags.insert(format!(
                    "category:{}",
                    category.to_lowercase().replace(' ', "-")
                ));
            }
        }
    }
    let region = alpha["region"].as_str().unwrap_or("USA");
    let delay = alpha["delay"].as_i64().unwrap_or(1);
    tags.insert(format!("{region}-D{delay}"));
    let sharpe = alpha["sharpe"].as_f64().unwrap_or(0.0);
    let tier = if alpha["submittable"].as_bool() == Some(true) {
        if alpha["classifications"].as_array().is_some_and(|arr| {
            arr.iter()
                .any(|c| c.as_str().is_some_and(|c| c.contains("POWER_POOL")))
        }) || alpha["powerPoolCorrelation"]
            .as_f64()
            .is_some_and(|c| c < 0.7)
        {
            "tier:power-pool"
        } else {
            "tier:regular"
        }
    } else if sharpe >= 1.25 {
        "tier:near-miss"
    } else {
        "tier:unsubmittable"
    };
    tags.insert(tier.to_string());
    if alpha["status"].as_str() == Some("ACTIVE") {
        tags.insert("submitted".to_string());
    }
    tags.into_iter().collect()
}

/// Yield summary over stored alphas: how many are submittable, by tier
/// and market, from stored figures only.
pub fn vault_yields(alphas: &[Value], fields: &[Value]) -> Value {
    let total = alphas.len();
    let submittable = alphas
        .iter()
        .filter(|a| a["submittable"].as_bool() == Some(true))
        .count();
    let submitted = alphas
        .iter()
        .filter(|a| a["status"].as_str() == Some("ACTIVE"))
        .count();
    let mut by_tier: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_market: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for alpha in alphas {
        for tag in auto_tags(alpha, fields) {
            if let Some(tier) = tag.strip_prefix("tier:") {
                *by_tier.entry(tier.to_string()).or_insert(0) += 1;
            }
        }
        let market = format!(
            "{} D{} {}",
            alpha["region"].as_str().unwrap_or("USA"),
            alpha["delay"].as_i64().unwrap_or(1),
            alpha["universe"].as_str().unwrap_or("TOP3000")
        );
        let entry = by_market.entry(market).or_insert((0, 0));
        entry.0 += 1;
        if alpha["submittable"].as_bool() == Some(true) {
            entry.1 += 1;
        }
    }
    json!({
        "total": total,
        "submitted": submitted,
        "submittable": submittable,
        "yieldRate": if total > 0 { submittable as f64 / total as f64 } else { 0.0 },
        "byTier": by_tier,
        "byMarket": by_market.iter().map(|(market, (count, sub))| json!({
            "market": market,
            "alphas": count,
            "submittable": sub,
            "yieldRate": if *count > 0 { *sub as f64 / *count as f64 } else { 0.0 },
        })).collect::<Vec<_>>(),
    })
}

/// Pearson correlation of two equal-length series; `None` when it cannot
/// be measured (too few points or a constant series). Measured only.
pub fn pearson(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len().min(b.len());
    if n < 10 {
        return None;
    }
    let (a, b) = (&a[..n], &b[..n]);
    let mean_a = a.iter().sum::<f64>() / n as f64;
    let mean_b = b.iter().sum::<f64>() / n as f64;
    let mut cov = 0.0;
    let mut var_a = 0.0;
    let mut var_b = 0.0;
    for i in 0..n {
        cov += (a[i] - mean_a) * (b[i] - mean_b);
        var_a += (a[i] - mean_a).powi(2);
        var_b += (b[i] - mean_b).powi(2);
    }
    if var_a <= 0.0 || var_b <= 0.0 {
        return None;
    }
    Some((cov / (var_a.sqrt() * var_b.sqrt())).clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn fixture_fields() -> Vec<Value> {
        let mut fields = Vec::new();
        for (dataset, category, names) in [
            (
                "pv1",
                "Price Volume",
                vec!["close", "open", "volume", "vwap", "returns"],
            ),
            (
                "fundamental6",
                "Fundamental",
                vec!["assets", "sales", "debt", "equity"],
            ),
            (
                "analyst4",
                "Analyst",
                vec!["eps_mean", "eps_std", "target_price"],
            ),
            ("news12", "News", vec!["news_sentiment", "news_volume"]),
        ] {
            for (i, name) in names.iter().enumerate() {
                fields.push(json!({
                    "field_id": name,
                    "field_type": if *name == "news_sentiment" { "VECTOR" } else { "MATRIX" },
                    "dataset_id": dataset,
                    "category_name": category,
                    "description": format!("{name} description"),
                    "coverage": 0.9 - i as f64 * 0.05,
                    "region": "USA",
                    "delay": 1,
                    "universe": "TOP3000",
                }));
            }
        }
        fields
    }

    fn fixture_operators() -> Vec<Value> {
        [
            "rank",
            "zscore",
            "winsorize",
            "group_neutralize",
            "ts_rank",
            "ts_zscore",
            "ts_mean",
            "ts_sum",
            "ts_delta",
            "ts_decay_linear",
            "ts_std_dev",
            "vec_avg",
        ]
        .iter()
        .map(|name| json!({ "name": name }))
        .collect()
    }

    fn fixture_alphas() -> Vec<Value> {
        vec![
            json!({ "alphaId": "a1", "expression": "rank(ts_delta(close, 5))", "region": "USA", "delay": 1, "universe": "TOP3000", "sharpe": 2.0, "fitness": 1.5, "turnover": 0.2, "drawdown": 0.05, "status": "UNSUBMITTED", "submittable": true }),
            json!({ "alphaId": "a2", "expression": "group_neutralize(ts_rank(volume, 20), industry)", "region": "USA", "delay": 1, "universe": "TOP3000", "sharpe": 1.4, "fitness": 1.0, "turnover": 0.3, "drawdown": 0.08, "status": "ACTIVE", "submittable": false }),
            json!({ "alphaId": "a3", "expression": "rank(assets / sales)", "region": "USA", "delay": 1, "universe": "TOP3000", "sharpe": 0.8, "fitness": 0.5, "turnover": 0.1, "drawdown": 0.1, "status": "UNSUBMITTED", "submittable": false }),
        ]
    }

    #[test]
    fn search_generates_deterministic_target_count() {
        let body = json!({ "region": "USA", "delay": 1, "universe": "TOP3000", "dataset_ids": ["pv1"], "neutralizations": ["INDUSTRY", "SECTOR"], "decays": [0, 6] });
        let fields = fixture_fields();
        let ops = fixture_operators();
        let runs = search_generate(&body, &fields, &ops, 25).unwrap();
        assert_eq!(runs.len(), 25);
        let again = search_generate(&body, &fields, &ops, 25).unwrap();
        assert_eq!(runs, again, "same request, same generation");
        for run in &runs {
            validate_expression(run["expression"].as_str().unwrap(), &ops).unwrap();
        }
        // Empty catalog is an honest error, not invented fields.
        assert!(search_generate(&body, &[], &ops, 5).is_err());
    }

    #[test]
    fn template_expands_full_cartesian_product() {
        let body = json!({
            "region": "USA", "delay": 1,
            "template": "rank(ts_delta($field, $window))",
            "variables": {
                "field": { "kind": "values", "values": "close, open, volume" },
                "window": { "kind": "values", "values": "5, 10" }
            },
            "universes": ["TOP3000", "TOP1000"],
            "neutralizations": ["INDUSTRY"],
            "investability": ["none", "max_trade"],
        });
        let fields = fixture_fields();
        assert_eq!(
            template_combinations(&body, &fields).unwrap(),
            3 * 2 * 2 * 2
        );
        let runs = template_generate(&body, &fields, &fixture_operators(), 100).unwrap();
        assert_eq!(runs.len(), 24);
        let capped = template_generate(&body, &fields, &fixture_operators(), 5).unwrap();
        assert_eq!(capped.len(), 5);
        assert!(
            runs.iter()
                .all(|r| !r["expression"].as_str().unwrap().contains('$'))
        );
    }

    #[test]
    fn template_field_variable_uses_catalog() {
        let body = json!({
            "region": "USA", "delay": 1,
            "template": "rank($field)",
            "variables": { "field": { "kind": "fields", "dataset_ids": ["fundamental6"] } },
            "universes": ["TOP3000"], "neutralizations": ["INDUSTRY"],
        });
        let runs = template_generate(&body, &fixture_fields(), &fixture_operators(), 50).unwrap();
        assert_eq!(runs.len(), 4);
    }

    #[test]
    fn evolution_seeds_ranked_and_children_generated() {
        let alphas = fixture_alphas();
        let (seeds, _) = evolution_seeds(&alphas, "USA", 1, "TOP3000", &[], 10);
        assert_eq!(seeds[0]["alphaId"], "a1");
        let body = json!({ "region": "USA", "delay": 1, "universe": "TOP3000", "population": 6, "mutation_rate": 0.3, "neutralizations": ["INDUSTRY"] });
        let runs = evolution_generate(&body, &fixture_fields(), &fixture_operators(), &alphas, 18)
            .unwrap();
        assert_eq!(runs.len(), 18);
        assert!(runs.iter().any(|r| r["generation"] == 0));
        assert!(
            runs.iter()
                .any(|r| r["generation"].as_u64().unwrap_or(0) > 0)
        );
        let again = evolution_generate(&body, &fixture_fields(), &fixture_operators(), &alphas, 18)
            .unwrap();
        assert_eq!(runs, again);
        assert!(
            evolution_generate(&body, &fixture_fields(), &fixture_operators(), &[], 5).is_err()
        );
    }

    #[test]
    fn mutate_and_crossover_stay_valid() {
        let fields = fixture_fields();
        let ops = fixture_operators();
        let mut rng = Rng::new(7);
        for _ in 0..50 {
            let child = mutate("rank(ts_delta(close, 5))", &fields, &mut rng, 0.5);
            validate_expression(&child, &ops).unwrap();
            let crossed = crossover("rank(close)", "rank(volume)", &mut rng);
            validate_expression(&crossed, &ops).unwrap();
        }
        assert!(
            objective(&json!({ "sharpe": 2.0, "fitness": 1.0, "turnover": 0.2 }))
                > objective(&json!({ "sharpe": 0.5, "fitness": 0.2, "turnover": 0.8 }))
        );
    }

    #[test]
    fn power_pool_single_dataset_small_expressions() {
        let body = json!({ "region": "USA", "delay": 1, "universe": "TOP3000", "dataset_ids": ["pv1", "fundamental6"], "neutralizations": ["SUBINDUSTRY"], "universes": ["TOP3000"] });
        let fields = fixture_fields();
        let runs = power_pool_generate(&body, &fields, &fixture_operators(), 20).unwrap();
        assert_eq!(runs.len(), 20);
        for run in &runs {
            let (called, _) = identifiers(run["expression"].as_str().unwrap());
            assert!(called.len() <= 4, "{}", run["expression"]);
            let datasets: BTreeSet<&str> = expression_fields(run["expression"].as_str().unwrap())
                .iter()
                .filter_map(|name| {
                    fields
                        .iter()
                        .find(|f| field_id(f) == Some(name.as_str()))
                        .and_then(field_dataset)
                })
                .collect();
            assert!(datasets.len() <= 1, "{}", run["expression"]);
        }
    }

    #[test]
    fn remix_local_variations_differ_from_parent() {
        let parent = "group_neutralize(ts_rank(close, 20), industry)";
        let settings = base_settings(&json!({ "region": "USA", "delay": 1 }));
        let body = json!({ "alpha_id": "a1", "axes": ["windows", "operators", "fields", "settings"], "tiers": ["explore"] });
        let runs = remix_local_generate(
            parent,
            &settings,
            &body,
            &fixture_fields(),
            &fixture_operators(),
            12,
        )
        .unwrap();
        assert_eq!(runs.len(), 12);
        assert!(runs.iter().all(|r| r["source"] == "local-variation"));
    }

    #[test]
    fn super_crosses_selections_combos_decays_activations() {
        let body = json!({ "region": "USA", "delay": 1, "universe": "TOP3000", "neutralization": "SUBINDUSTRY", "selectionLimit": 30, "activation": "BOTH" });
        let runs = super_generate(&body, &[]).unwrap();
        assert_eq!(runs.len(), 5 * 4 * 2 * 2);
        assert!(runs.iter().all(|r| r["simType"] == "SUPER"));
        assert!(
            runs.iter()
                .all(|r| r["settings"]["selectionHandling"] == "POSITIVE")
        );
        let chosen = json!({
            "region": "USA", "delay": 1, "selectionLimit": 10, "activation": "IS",
            "selections": [{ "name": "Mine", "code": "1 - prod_correlation" }],
            "combos": [{ "name": "Eq", "code": "1" }],
        });
        assert_eq!(super_generate(&chosen, &[]).unwrap().len(), 2);
    }

    #[test]
    fn settings_sampler_crosses_markets_and_pairs() {
        let body = json!({
            "markets": [
                { "region": "USA", "delay": 1, "universe": "TOP3000" },
                { "region": "EUR", "delay": 1, "universe": "TOP2500" }
            ],
            "neutralizations": ["INDUSTRY", "SECTOR"],
            "pairs": [{ "maxTrade": "OFF", "maxPosition": "OFF" }, { "maxTrade": "ON", "maxPosition": "OFF" }],
        });
        let runs = settings_sampler_generate("rank(close)", &body, &fixture_operators()).unwrap();
        assert_eq!(runs.len(), 8);
    }

    #[test]
    fn fields_sampler_swaps_and_buckets() {
        let fields = fixture_fields();
        let settings = base_settings(&json!({ "region": "USA", "delay": 1 }));
        let body = json!({ "alphaId": "a1", "mode": "sweep", "k": 3, "budget": 6 });
        let runs = fields_sampler_generate(
            "rank(close / volume)",
            &settings,
            &body,
            &fields,
            &fixture_operators(),
            6,
        )
        .unwrap();
        assert_eq!(runs.len(), 6);
        assert!(
            runs.iter()
                .all(|r| r["expression"] != "rank(close / volume)")
        );
        let buckets = field_buckets(&fields, &["close".to_string(), "assets".to_string()]);
        assert_eq!(buckets.len(), 2);
        assert!(buckets[0].contains(&"close".to_string()));
        assert!(buckets[1].contains(&"assets".to_string()));
        // Bucket members come only from the seed's dataset.
        assert!(
            buckets[0]
                .iter()
                .all(|id| ["close", "open", "volume", "vwap", "returns"].contains(&id.as_str()))
        );
    }

    #[test]
    fn correlation_breaker_reshapes() {
        let settings = base_settings(&json!({ "region": "USA", "delay": 1 }));
        let body = json!({ "alphaId": "a1", "recipes": ["ts_rank_wrap", "decay_sweep", "field_swap"], "custom": [{ "id": "c1", "name": "Mine", "code": "rank(alpha)" }] });
        let runs = correlation_breaker_generate(
            "rank(ts_delta(close, 5))",
            &settings,
            &body,
            &fixture_fields(),
            &fixture_operators(),
        )
        .unwrap();
        assert!(runs.len() >= 3 + 4 + 1);
        assert!(runs.iter().any(|r| r["recipe"] == "c1"));
    }

    #[test]
    fn paste_parser_reads_expressions_and_settings() {
        let text = "Here are ideas:\n```fastexpr\nrank(close)\nregion: EUR\ndecay: 4\n\nts_rank(volume, 20)\n```\n- rank(assets)\nneutralization = SECTOR\n";
        let drafts = parse_pasted(text);
        assert_eq!(drafts.len(), 3, "{drafts:?}");
        assert_eq!(drafts[0]["given"]["region"], "EUR");
        let body = json!({
            "alphas": drafts,
            "fill": { "region": null, "delay": null, "universe": null, "neutralization": null, "decay": null, "truncation": null, "draws": 1, "everywhere": false },
            "cores": 2,
        });
        let (runs, planned) = paste_generate(&body, &fixture_operators()).unwrap();
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0]["settings"]["region"], "EUR");
        assert_eq!(planned.len(), 3);
    }

    #[test]
    fn paste_variants_expand_setting_lists() {
        let body = json!({
            "alphas": [{ "expression": "rank(close)", "given": { "decay": "0, 4, 8" }, "verbatim": true }],
            "fill": { "draws": 1 },
        });
        let (runs, planned) = paste_generate(&body, &[]).unwrap();
        assert_eq!(runs.len(), 3);
        assert_eq!(planned[0]["explored"][0], "decay");
    }

    #[test]
    fn auto_tags_and_yields_from_stored_data() {
        let alphas = fixture_alphas();
        let fields = fixture_fields();
        let tags = auto_tags(&alphas[0], &fields);
        assert!(tags.contains(&"dataset:pv1".to_string()), "{tags:?}");
        assert!(tags.contains(&"tier:regular".to_string()));
        let yields = vault_yields(&alphas, &fields);
        assert_eq!(yields["total"], 3);
        assert_eq!(yields["submittable"], 1);
    }

    #[test]
    fn pearson_measured_only() {
        let a: Vec<f64> = (0..20).map(|i| i as f64).collect();
        let b: Vec<f64> = (0..20).map(|i| i as f64 * 2.0).collect();
        assert!(pearson(&a, &b).unwrap() > 0.99);
        assert!(pearson(&a[..5], &b[..5]).is_none());
        assert!(pearson(&vec![1.0; 20], &b).is_none());
    }

    #[test]
    fn validate_rejects_unknown_operators_when_catalog_present() {
        let ops = fixture_operators();
        assert!(validate_expression("rank(close)", &ops).is_ok());
        assert!(validate_expression("made_up_op(close)", &ops).is_err());
        assert!(validate_expression("rank($field)", &ops).is_err());
        assert!(validate_expression("rank(close", &ops).is_err());
    }
}
