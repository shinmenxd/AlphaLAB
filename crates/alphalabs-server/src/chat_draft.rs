use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{AppState, catalog, catalog_download, labs};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Lab {
    Template,
    Search,
    PowerPool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Plan {
    lab: Option<Lab>,
    #[serde(alias = "text", alias = "expression")]
    template: Option<String>,
    hypothesis: Option<String>,
    #[serde(default, alias = "dataset_ids")]
    dataset_ids: Vec<String>,
    #[serde(default)]
    variables: BTreeMap<String, Variable>,
    #[serde(default)]
    settings: Settings,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Variable {
    Fields {
        #[serde(default, alias = "datasetIds")]
        dataset_ids: Vec<String>,
    },
    Values {
        values: String,
    },
}

#[derive(Debug, Default, Deserialize)]
struct Settings {
    region: Option<String>,
    delay: Option<i64>,
    universe: Option<String>,
    decay: Option<i64>,
    neutralization: Option<String>,
    truncation: Option<f64>,
    simulations: Option<i64>,
}

#[derive(Clone, Serialize)]
pub(super) struct Market {
    region: String,
    delay: i64,
    universe: String,
}

impl Market {
    pub(super) fn from_scope(value: &Value) -> Self {
        Self {
            region: value["region"]
                .as_str()
                .unwrap_or("USA")
                .to_ascii_uppercase(),
            delay: value["delay"].as_i64().unwrap_or(1),
            universe: value["universe"]
                .as_str()
                .unwrap_or("TOP3000")
                .to_ascii_uppercase(),
        }
    }

    fn scope(&self) -> catalog::Scope {
        catalog::Scope::new(
            Some(self.region.clone()),
            Some(self.delay),
            Some(self.universe.clone()),
        )
    }

    fn overridden(&self, settings: &Settings) -> Self {
        Self {
            region: settings
                .region
                .as_ref()
                .map(|r| r.to_ascii_uppercase())
                .unwrap_or_else(|| self.region.clone()),
            delay: settings.delay.unwrap_or(self.delay),
            universe: settings
                .universe
                .as_ref()
                .map(|u| u.to_ascii_uppercase())
                .unwrap_or_else(|| self.universe.clone()),
        }
    }

    fn key(&self) -> String {
        format!("{} D{} {}", self.region, self.delay, self.universe)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Draft {
    lab: Lab,
    scope: Market,
    datasets: Vec<Dataset>,
    template: Option<String>,
    hypothesis: Option<String>,
    variables: BTreeMap<String, Variable>,
    decay: Option<i64>,
    neutralization: Option<String>,
    truncation: Option<f64>,
    simulations: Option<i64>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct Dataset {
    id: String,
    name: String,
    description: Option<String>,
    fields: i64,
}

const FENCE: &str = "\x60\x60\x60";

fn fenced_blocks(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut parts = text.split(FENCE);
    parts.next();
    std::iter::from_fn(move || {
        let block = parts.next()?;
        parts.next()?;
        Some(block.split_once('\n').unwrap_or(("", block)))
    })
}

fn plan_json(text: &str) -> Option<Plan> {
    serde_json::from_str::<Plan>(text.trim())
        .ok()
        .filter(|plan| plan.lab.is_some() || plan.template.is_some())
}

pub(super) fn parse_model(text: &str) -> (String, Option<Plan>) {
    if let Some((before, block)) = text.split_once(&format!("{FENCE}alphalab-draft")) {
        let (payload, after) = block.split_once(FENCE).unwrap_or((block, ""));
        return (
            format!("{}{}", before, after).trim().to_owned(),
            plan_json(payload),
        );
    }
    if let Some(plan) = plan_json(text) {
        return (
            "Would you like to review these settings in Laboratory?".into(),
            Some(plan),
        );
    }
    (text.to_owned(), None)
}

pub(super) fn parse_paste(text: &str) -> Option<Plan> {
    if let Some(plan) = plan_json(text).or_else(|| {
        fenced_blocks(text)
            .filter(|(kind, _)| kind.trim().eq_ignore_ascii_case("json"))
            .filter_map(|(_, body)| plan_json(body))
            .last()
    }) {
        return Some(plan);
    }

    let expression = fenced_blocks(text)
        .filter(|(kind, _)| {
            matches!(
                kind.trim().to_ascii_lowercase().as_str(),
                "fastexpr" | "expr" | "alpha" | "template"
            )
        })
        .map(|(_, body)| body.trim().to_owned())
        .last()
        .or_else(|| {
            let expr = text.trim();
            (expr.contains('(')
                && !expr.contains('\n')
                && !expr.contains('`')
                && expr.split('(').next().is_some_and(|name| {
                    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                }))
            .then(|| expr.to_owned())
        })?;
    Some(Plan {
        lab: Some(Lab::Template),
        template: Some(expression),
        ..Plan::default()
    })
}

fn mentioned(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let is_id_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(name).any(|(index, _)| {
        !text[..index].chars().next_back().is_some_and(is_id_char)
            && !text[index + name.len()..]
                .chars()
                .next()
                .is_some_and(is_id_char)
    })
}

fn dataset_id(row: &Value) -> Option<&str> {
    row["dataset_id"].as_str().or_else(|| row["id"].as_str())
}

fn named_datasets(rows: &[Value], text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    rows.iter()
        .filter_map(|row| {
            let id = dataset_id(row)?;
            let name = row["name"].as_str().unwrap_or_default();
            (mentioned(&text, &id.to_ascii_lowercase())
                || (name.len() >= 5 && mentioned(&text, &name.to_lowercase())))
            .then(|| id.to_owned())
        })
        .collect()
}

async fn local_datasets(state: &AppState, market: &Market) -> Vec<Value> {
    catalog::datasets(state.db.pool(), &market.scope(), None, None, None, None, 0)
        .await
        .unwrap_or_default()
}

async fn remote_datasets(state: &AppState, market: &Market) -> anyhow::Result<Vec<Value>> {
    if !*state.signed_in.read().await {
        anyhow::bail!("Sign in to BRAIN to download missing datasets");
    }
    catalog_download::list_datasets(state, &market.region, market.delay, &market.universe).await
}

pub(super) struct Context {
    rows: Vec<Value>,
    pub(super) market: Market,
    remote: Option<Vec<Value>>,
}

impl Context {
    pub(super) async fn load(state: &AppState, market: Market) -> Self {
        let rows = local_datasets(state, &market).await;
        let remote = if rows.is_empty() && !cfg!(test) {
            remote_datasets(state, &market).await.ok()
        } else {
            None
        };
        Self {
            rows,
            market,
            remote,
        }
    }

    fn names(&self, text: &str) -> Vec<String> {
        let mut ids = named_datasets(&self.rows, text);
        if let Some(remote) = &self.remote {
            for id in named_datasets(remote, text) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    pub(super) async fn model_context(
        &self,
        state: &AppState,
        text: &str,
        requested: &[String],
    ) -> Value {
        let mut ids = self.names(text);
        ids.extend_from_slice(requested);
        let all = self.remote.as_deref().unwrap_or(&self.rows);
        let definitions: Vec<_> = all.iter().filter_map(|row| {
            let id = dataset_id(row)?;
            Some(json!({
                "id": id, "name": row["name"],
                "description": ids.iter().any(|i| i.eq_ignore_ascii_case(id))
                    .then(|| row["description"].as_str().unwrap_or_default().chars().take(640).collect::<String>()),
            }))
        }).take(350).collect();
        let mut fields = Vec::new();
        if !ids.is_empty() {
            let local = catalog::fields_page(
                state.db.pool(),
                state.db.fts_available(),
                &self.market.scope(),
                &catalog::FieldFilter::from_value(&json!({"dataset_ids": ids, "limit": 20})),
            )
            .await
            .unwrap_or_default();
            if let Some(rows) = local["results"].as_array() {
                fields.extend(rows.iter().map(|row| json!({
                    "id": row["field_id"], "dataset": row["dataset_id"], "type": row["field_type"],
                    "description": row["description"].as_str().unwrap_or_default().chars().take(240).collect::<String>(),
                })));
            }
            // A fresh installation can still resolve field names before asking the model.
            if fields.is_empty() && self.remote.is_some() {
                for id in ids
                    .iter()
                    .filter(|id| all.iter().any(|row| dataset_id(row) == Some(id)))
                    .take(2)
                {
                    if let Ok(sample) = catalog_download::sample_dataset_fields(
                        state,
                        &self.market.region,
                        self.market.delay,
                        &self.market.universe,
                        id,
                    )
                    .await
                    {
                        fields.extend(sample.into_iter().take(10).map(|row| json!({
                            "id": row["id"], "dataset": id, "type": row["type"],
                            "description": row["description"].as_str().unwrap_or_default().chars().take(240).collect::<String>(),
                        })));
                    }
                }
            }
        }
        json!({"datasets": definitions, "sampleFields": fields})
    }

    pub(super) async fn prepare(
        mut self,
        state: &AppState,
        plan: Plan,
        text: &str,
        requested: &[String],
    ) -> Result<Draft, String> {
        let lab = plan.lab.unwrap_or(Lab::Template);
        let market = self.market.overridden(&plan.settings);
        if market.key() != self.market.key() {
            let offered = if cfg!(test) {
                Vec::new()
            } else {
                super::simulation_options(state, false)
                    .await
                    .map(|options| super::extract_offered_markets_all(&options, true))
                    .unwrap_or_default()
            };
            let next_rows = local_datasets(state, &market).await;
            if next_rows.is_empty()
                && !offered.iter().any(|(r, d, u)| {
                    r == &market.region && *d == market.delay && u == &market.universe
                })
            {
                return Err(format!(
                    "Could not verify {}. Choose an available market in the chatbox.",
                    market.key()
                ));
            }
            self.rows = next_rows;
            self.remote = None;
        }
        self.market = market.clone();

        let mut ids = self.names(text);
        ids.extend(requested.iter().cloned());
        ids.extend(plan.dataset_ids.iter().cloned());
        for variable in plan.variables.values() {
            if let Variable::Fields { dataset_ids } = variable {
                ids.extend(dataset_ids.iter().cloned());
            }
        }
        ids.iter_mut()
            .for_each(|id| *id = id.trim().to_ascii_lowercase());
        ids.retain(|id| !id.is_empty());
        ids.sort();
        ids.dedup();
        if matches!(lab, Lab::Search | Lab::PowerPool) && ids.is_empty() {
            return Err("Name a BRAIN dataset for this draft.".into());
        }
        let template = match (lab, plan.template) {
            (Lab::Template, Some(expr)) if !expr.trim().is_empty() && expr.len() <= 16_000 => {
                Some(expr.trim().to_owned())
            }
            (Lab::Template, _) => {
                return Err("Provide a FastExpr template to prepare Template Lab.".into());
            }
            (Lab::Search | Lab::PowerPool, _) => None,
        };
        let local = |id: &str| self.rows.iter().find(|row| dataset_id(row) == Some(id));
        let complete = |row: &Value| {
            let stored = row["fields_stored"].as_i64().unwrap_or(0);
            stored > 0
                && row["field_count"]
                    .as_i64()
                    .is_none_or(|total| stored >= total)
        };
        if ids
            .iter()
            .any(|id| local(id).is_none_or(|row| !complete(row)))
            && self.remote.is_none()
        {
            self.remote = remote_datasets(state, &market).await.ok();
        }
        if let Some(expr) = &template {
            let replacements = labs::template_variables(expr)
                .into_iter()
                .map(|name| (name, "1".to_owned()))
                .collect();
            labs::validate_expression(&labs::substitute(expr, &replacements)?, &[])?;
        }
        let mut datasets = Vec::new();
        let mut warnings = Vec::new();
        for id in &ids {
            let mut downloaded = local(id).cloned();
            if downloaded.as_ref().is_none_or(|row| !complete(row)) {
                let remote = self
                    .remote
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|row| dataset_id(row) == Some(id.as_str()));
                if let Some(remote) = remote {
                    let imported = catalog_download::import_dataset(
                        state,
                        &market.region,
                        market.delay,
                        &market.universe,
                        remote.clone(),
                        false,
                    )
                    .await;
                    if let Err(error) = imported {
                        tracing::warn!(%error, dataset = %id, "chat catalog import failed");
                        return Err(format!(
                            "Could not download {id} fields for {}. Check BRAIN and try again.",
                            market.key()
                        ));
                    }
                    downloaded = catalog::dataset_detail(state.db.pool(), &market.scope(), id)
                        .await
                        .ok()
                        .flatten();
                }
            }
            let Some(row) = downloaded else {
                return Err(format!(
                    "Could not find dataset {id} for {}. Check its ID or change the market.",
                    market.key()
                ));
            };
            let fields = row["fields_stored"].as_i64().unwrap_or(0);
            if fields == 0 {
                return Err(format!(
                    "Dataset {id} has no downloaded fields for {}.",
                    market.key()
                ));
            }
            if !complete(&row) {
                warnings.push(format!("{id} has a partial local field list."));
            }
            datasets.push(Dataset {
                id: id.clone(),
                name: row["name"].as_str().unwrap_or(id).to_owned(),
                description: row["description"].as_str().map(str::to_owned),
                fields,
            });
        }

        let mut variables = BTreeMap::new();
        if let Some(expr) = &template {
            let names = labs::template_variables(expr);
            for name in &names {
                let definition = plan.variables.get(name).cloned().or_else(|| {
                    (ids.len() == 1
                        && (names.len() == 1 || name.contains("field") || name == &ids[0]))
                        .then(|| Variable::Fields {
                            dataset_ids: ids.clone(),
                        })
                });
                match definition {
                    Some(Variable::Fields { dataset_ids }) => variables.insert(
                        name.clone(),
                        Variable::Fields {
                            dataset_ids: if dataset_ids.is_empty() {
                                ids.clone()
                            } else {
                                dataset_ids
                                    .into_iter()
                                    .map(|id| id.trim().to_ascii_lowercase())
                                    .collect()
                            },
                        },
                    ),
                    Some(Variable::Values { values })
                        if !values.trim().is_empty() && values.len() <= 8_000 =>
                    {
                        variables.insert(name.clone(), Variable::Values { values })
                    }
                    _ => {
                        warnings.push(format!("Define ${name} in Template Lab."));
                        None
                    }
                };
            }
        }

        Ok(Draft {
            lab,
            scope: market,
            datasets,
            template,
            hypothesis: plan.hypothesis.filter(|text| text.len() <= 8_000),
            variables,
            warnings,
            decay: plan.settings.decay.filter(|n| (0..=512).contains(n)),
            neutralization: plan
                .settings
                .neutralization
                .map(|n| n.trim().to_ascii_uppercase())
                .filter(|n| {
                    !n.is_empty()
                        && n.len() <= 40
                        && n.chars().all(|c| c.is_ascii_uppercase() || c == '_')
                }),
            truncation: plan.settings.truncation.filter(|n| (0.0..=1.0).contains(n)),
            simulations: plan
                .settings
                .simulations
                .filter(|n| (1..=100_000).contains(n)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_transcript_does_not_treat_arbitrary_code_as_a_lab_action() {
        assert!(
            parse_paste(
                "```python
print('hello')
```"
            )
            .is_none()
        );
        let plan = parse_paste(
            "Claude output
```fastexpr
rank($field)
```",
        )
        .unwrap();
        assert_eq!(plan.template.as_deref(), Some("rank($field)"));
        assert!(!mentioned("use pv120 here", "pv12"));
        assert!(mentioned("use 'pv12' here", "pv12"));
        let (reply, plan) = parse_model(
            r#"Review this draft.
```alphalab-draft
{"lab":"search","datasetIds":["pv12"]}
```"#,
        );
        assert_eq!(reply, "Review this draft.");
        assert_eq!(plan.unwrap().lab, Some(Lab::Search));
    }
}
