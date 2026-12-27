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
        let bind_addr = loopback_bind_addr(
            &std::env::var("ALPHALAB_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string()),
        );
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

/// The local API has no authentication of its own, so it must never listen
/// on a non-loopback interface. A non-loopback `ALPHALAB_BIND` is coerced
/// to 127.0.0.1 on the same port instead of being honoured.
pub fn loopback_bind_addr(requested: &str) -> String {
    use std::net::SocketAddr;
    match requested.parse::<SocketAddr>() {
        Ok(addr) if addr.ip().is_loopback() => requested.to_string(),
        Ok(addr) => {
            tracing::warn!(
                requested,
                "ignoring non-loopback bind address; AlphaLAB only serves on 127.0.0.1"
            );
            format!("127.0.0.1:{}", addr.port())
        }
        Err(_) => {
            // Hostnames such as "localhost:8080" are fine; anything else
            // unparseable falls back to the loopback default.
            if let Some(port) = requested.strip_prefix("localhost:") {
                format!("127.0.0.1:{port}")
            } else {
                tracing::warn!(requested, "unrecognised bind address; using 127.0.0.1:8080");
                "127.0.0.1:8080".to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::loopback_bind_addr;

    #[test]
    fn bind_addr_is_always_loopback() {
        assert_eq!(loopback_bind_addr("127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(loopback_bind_addr("0.0.0.0:9000"), "127.0.0.1:9000");
        assert_eq!(loopback_bind_addr("192.168.1.5:9000"), "127.0.0.1:9000");
        assert_eq!(loopback_bind_addr("localhost:7000"), "127.0.0.1:7000");
        assert_eq!(loopback_bind_addr("nonsense"), "127.0.0.1:8080");
    }
}
