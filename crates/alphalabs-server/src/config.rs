use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bind_addr: String,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub web_dir: PathBuf,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let data_dir = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("AlphaLAB");
        let db_path = data_dir.join("alphalabs.db");
        let bind_addr = std::env::var("ALPHALAB_BIND")
            .unwrap_or_else(|_| "127.0.0.1:8080".to_string());
        let web_dir = std::env::var("ALPHALAB_WEB_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("web"));

        Self {
            bind_addr,
            data_dir,
            db_path,
            web_dir,
        }
    }

    pub fn session_file(&self) -> PathBuf {
        self.data_dir.join("session.json")
    }

    pub fn llm_keys_file(&self) -> PathBuf {
        self.data_dir.join("llm_keys.json")
    }

    pub fn chat_history_file(&self) -> PathBuf {
        self.data_dir.join("chat_history.json")
    }
}
