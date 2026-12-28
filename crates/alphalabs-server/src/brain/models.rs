use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrainUser {
    pub id: Option<String>,
    pub email: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub level: Option<String>,
    pub genius_level: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrainAuthBody {
    pub user: Option<BrainUserRef>,
    #[serde(default)]
    pub permissions: Vec<String>,
    pub token: Option<BrainToken>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrainToken {
    pub expiry: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrainUserRef {
    pub id: Option<String>,
}

#[derive(Debug, Clone)]
pub enum LoginOutcome {
    Authenticated {
        user_id: Option<String>,
        email: String,
        full_name: String,
        permissions: Vec<String>,
    },
    PersonaRequired {
        verification_url: String,
        inquiry: String,
    },
    Rejected {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub limit: Option<i64>,
    pub remaining: Option<i64>,
    pub reset_secs: Option<i64>,
    /// When the headers were captured, so a stale "0 remaining" from
    /// yesterday does not block dispatch forever.
    #[serde(skip)]
    pub captured_at: Option<std::time::Instant>,
}

impl QuotaSnapshot {
    pub fn empty() -> Self {
        Self {
            limit: None,
            remaining: None,
            reset_secs: None,
            captured_at: None,
        }
    }

    /// Remaining quota, or `None` when unknown/stale. A snapshot older
    /// than its own reset window (or an hour) is treated as unknown.
    pub fn effective_remaining(&self) -> Option<i64> {
        let remaining = self.remaining?;
        if let Some(captured) = self.captured_at {
            let max_age = self.reset_secs.unwrap_or(3600).clamp(60, 86400) as u64;
            if captured.elapsed().as_secs() > max_age {
                return None;
            }
        }
        Some(remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_brain_user_camel_case() {
        let raw = r#"{"id":"AC98326","email":"test@example.com","firstName":"Aman","lastName":"Choudhary","level":"BRONZE","geniusLevel":null}"#;
        let user: BrainUser = serde_json::from_str(raw).expect("parse BrainUser");
        assert_eq!(user.id.as_deref(), Some("AC98326"));
        assert_eq!(user.first_name.as_deref(), Some("Aman"));
        assert_eq!(user.level.as_deref(), Some("BRONZE"));
    }
}
