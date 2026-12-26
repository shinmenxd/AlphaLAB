use serde::{Deserialize, Serialize};

/// Submission readiness tier for a simulated alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlphaTier {
    /// Meets Power Pool thresholds (rendered Green).
    PowerPool,
    /// Meets standard submission thresholds (rendered Blue).
    Regular,
    /// Fails one or more checks (rendered Red).
    Unsubmittable,
}

impl AlphaTier {
    #[must_use]
    pub const fn hex_color(self) -> &'static str {
        match self {
            Self::PowerPool => "#22c55e",
            Self::Regular => "#3b82f6",
            Self::Unsubmittable => "#ef4444",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PowerPool => "Power Pool Submittable",
            Self::Regular => "Regular Submittable",
            Self::Unsubmittable => "Unsubmittable",
        }
    }
}

/// Goal mode on the AlphaLabs dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoalMode {
    Quarter,
    Competition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchGoal {
    pub mode: GoalMode,
    pub scope: String,
    pub target_alphas: u32,
    pub target_sharpe: f64,
    pub submitted: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlphaRecord {
    pub id: String,
    pub expression: String,
    pub universe: String,
    pub sharpe: f64,
    pub fitness: f64,
    pub turnover_pct: f64,
    pub power_pool_corr: Option<f64>,
    pub submittable: bool,
    pub is_power_pool_task: bool,
    pub tier: AlphaTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompetitionInfo {
    pub id: String,
    pub name: String,
    pub scoring: String,
    pub status: String,
}

/// Classify an alpha into Green (`PowerPool`), Blue (`Regular`), or Red (`Unsubmittable`).
#[must_use]
pub fn classify_alpha(
    submittable: bool,
    is_power_pool_task: bool,
    power_pool_corr: Option<f64>,
) -> AlphaTier {
    if !submittable {
        return AlphaTier::Unsubmittable;
    }
    let corr_ok = power_pool_corr.is_some_and(|c| c < 0.70);
    if is_power_pool_task || corr_ok {
        AlphaTier::PowerPool
    } else {
        AlphaTier::Regular
    }
}

/// Fast local check for balanced parentheses and non-empty FastExpr input.
pub fn validate_fastexpr(expr: &str) -> Result<usize, &'static str> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err("Expression cannot be empty");
    }
    let mut depth: i32 = 0;
    for ch in trimmed.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err("Unmatched closing parenthesis");
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("Unclosed opening parenthesis");
    }
    Ok(trimmed.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_tiers_correctly() {
        assert_eq!(classify_alpha(true, true, Some(0.41)), AlphaTier::PowerPool);
        assert_eq!(
            classify_alpha(true, false, Some(0.64)),
            AlphaTier::PowerPool
        );
        assert_eq!(classify_alpha(true, false, None), AlphaTier::Regular);
        assert_eq!(
            classify_alpha(false, true, Some(0.20)),
            AlphaTier::Unsubmittable
        );
    }

    #[test]
    fn validates_fastexpr_parentheses() {
        assert!(validate_fastexpr("ts_rank(close, 21)").is_ok());
        assert!(validate_fastexpr("").is_err());
        assert!(validate_fastexpr("ts_rank(close, 21").is_err());
        assert!(validate_fastexpr("ts_rank(close, 21))").is_err());
    }
}
