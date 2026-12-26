use std::path::PathBuf;

pub fn default_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("ALPHALAB_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(base) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(base).join("AlphaLAB");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("AlphaLAB");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("AlphaLAB");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("AlphaLAB");
    }
    PathBuf::from("AlphaLAB")
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bind_addr: String,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub web_dir: PathBuf,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let data_dir = default_data_dir();
        let db_path = data_dir.join("alphalabs.db");
        let bind_addr =
            std::env::var("ALPHALAB_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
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
