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
