//! Authenticated encryption for secrets stored on disk.
//!
//! The BRAIN password, BRAIN session cookies and LLM API keys are encrypted
//! with XChaCha20-Poly1305 under a random 256-bit key kept in a separate
//! `secret.key` file in the data directory (mode 0600 on Unix). Encrypted
//! values are stored as `enc:v1:<hex nonce>:<hex ciphertext>` so plaintext
//! legacy values are recognisable and can be migrated on first read.
//!
//! If the key file is missing a new one is generated (values encrypted
//! under a lost key simply fail to decrypt and the user signs in again).
//! If the key file exists but is unreadable/corrupt, no store is returned
//! and callers must not fall back to writing plaintext.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit},
};

pub const ENCRYPTED_PREFIX: &str = "enc:v1:";
const KEY_FILE: &str = "secret.key";

pub struct SecretStore {
    key: [u8; 32],
}

impl fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretStore(<redacted>)")
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).ok()?;
    Some(buf)
}

/// Restrict a file to owner read/write where the platform supports it.
/// Best-effort on Windows/Android (app-private storage there).
pub fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Write a file atomically (temp file + rename) with restrictive
/// permissions, so a crash never leaves a half-written secret file.
pub fn write_private_file(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let suffix = random_bytes::<6>().map(|b| to_hex(&b)).unwrap_or_default();
    let tmp = path.with_extension(format!("tmp-{}-{suffix}", std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        let mut file = opts.open(&tmp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    restrict_permissions(&tmp);
    match std::fs::rename(&tmp, path) {
        Ok(()) => {
            restrict_permissions(path);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

impl SecretStore {
    fn key_path(data_dir: &Path) -> PathBuf {
        data_dir.join(KEY_FILE)
    }

    /// Load the existing key only; never creates one. Used by the desktop
    /// shell, which reads cookies in-process rather than over HTTP.
    pub fn load_existing(data_dir: &Path) -> Option<Arc<Self>> {
        let raw = std::fs::read_to_string(Self::key_path(data_dir)).ok()?;
        let bytes = from_hex(raw.trim())?;
        let key: [u8; 32] = bytes.try_into().ok()?;
        Some(Arc::new(Self { key }))
    }

    /// Load the key, generating and persisting a fresh random one when the
    /// file does not exist yet. Returns `None` when an existing key file is
    /// corrupt/unreadable or a new key cannot be persisted — callers then
    /// treat saved secrets as unavailable (sign in again) and must not
    /// write plaintext.
    pub fn load_or_create(data_dir: &Path) -> Option<Arc<Self>> {
        let path = Self::key_path(data_dir);
        if path.exists() {
            let store = Self::load_existing(data_dir);
            if store.is_none() {
                tracing::warn!(
                    "secret key file is unreadable; saved sign-in and API keys are unavailable until it is restored or removed"
                );
            } else {
                restrict_permissions(&path);
            }
            return store;
        }
        if let Err(e) = std::fs::create_dir_all(data_dir) {
            tracing::warn!(error = %e, "could not create data directory for secret key");
            return None;
        }
        let key = random_bytes::<32>()?;
        // create_new so two processes starting together cannot clobber
        // each other's key; the loser re-reads the winner's key.
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        match opts.open(&path) {
            Ok(mut file) => {
                if file
                    .write_all(format!("{}\n", to_hex(&key)).as_bytes())
                    .and_then(|()| file.sync_all())
                    .is_err()
                {
                    let _ = std::fs::remove_file(&path);
                    tracing::warn!("could not persist secret key; secrets will not be saved");
                    return None;
                }
                restrict_permissions(&path);
                Some(Arc::new(Self { key }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::load_existing(data_dir)
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not create secret key file");
                None
            }
        }
    }

    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(ENCRYPTED_PREFIX)
    }

    pub fn encrypt(&self, plaintext: &str) -> Option<String> {
        let nonce = random_bytes::<24>()?;
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let ciphertext = cipher
            .encrypt(XNonce::from_slice(&nonce), plaintext.as_bytes())
            .ok()?;
        Some(format!(
            "{ENCRYPTED_PREFIX}{}:{}",
            to_hex(&nonce),
            to_hex(&ciphertext)
        ))
    }

    /// Decrypt an `enc:v1:` value. Returns `None` for malformed input, a
    /// wrong key, or tampered ciphertext (the Poly1305 tag check fails).
    pub fn decrypt(&self, value: &str) -> Option<String> {
        let rest = value.strip_prefix(ENCRYPTED_PREFIX)?;
        let (nonce_hex, ciphertext_hex) = rest.split_once(':')?;
        let nonce = from_hex(nonce_hex)?;
        let ciphertext = from_hex(ciphertext_hex)?;
        if nonce.len() != 24 {
            return None;
        }
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let plaintext = cipher
            .decrypt(XNonce::from_slice(&nonce), ciphertext.as_slice())
            .ok()?;
        String::from_utf8(plaintext).ok()
    }
}

/// Resolve a stored secret value: decrypt `enc:v1:` values, pass legacy
/// plaintext through (flagging it for migration), and drop values that
/// cannot be decrypted. Returns `(value, was_plaintext)`.
pub fn resolve_stored(
    store: Option<&SecretStore>,
    stored: &str,
) -> (Option<String>, bool) {
    if stored.is_empty() {
        return (Some(String::new()), false);
    }
    if SecretStore::is_encrypted(stored) {
        (store.and_then(|s| s.decrypt(stored)), false)
    } else {
        (Some(stored.to_string()), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "alphalabs_secrets_{}_{}_{}",
            std::process::id(),
            tag,
            random_bytes::<4>().map(|b| to_hex(&b)).unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn encryption_round_trip_and_no_plaintext() {
        let dir = temp_dir("roundtrip");
        let store = SecretStore::load_or_create(&dir).expect("store");
        let enc = store.encrypt("dummy-password-value").expect("encrypt");
        assert!(enc.starts_with(ENCRYPTED_PREFIX));
        assert!(!enc.contains("dummy-password-value"));
        assert_eq!(store.decrypt(&enc).as_deref(), Some("dummy-password-value"));
        // Random nonce: encrypting twice gives different ciphertext.
        assert_ne!(enc, store.encrypt("dummy-password-value").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_or_wrong_key_fails_to_decrypt() {
        let dir_a = temp_dir("tamper-a");
        let dir_b = temp_dir("tamper-b");
        let a = SecretStore::load_or_create(&dir_a).unwrap();
        let b = SecretStore::load_or_create(&dir_b).unwrap();
        let enc = a.encrypt("dummy-secret").unwrap();
        assert_eq!(b.decrypt(&enc), None, "wrong key must not decrypt");
        let mut tampered = enc.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == '0' { '1' } else { '0' });
        assert_eq!(a.decrypt(&tampered), None, "tampering must be detected");
        assert_eq!(a.decrypt("enc:v1:not-hex:zz"), None);
        assert_eq!(a.decrypt("plaintext"), None);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn key_file_is_created_once_with_restrictive_permissions() {
        let dir = temp_dir("perms");
        let first = SecretStore::load_or_create(&dir).unwrap();
        let enc = first.encrypt("dummy").unwrap();
        let second = SecretStore::load_or_create(&dir).unwrap();
        assert_eq!(second.decrypt(&enc).as_deref(), Some("dummy"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "key file must be owner-only");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_key_file_yields_no_store_instead_of_crashing() {
        let dir = temp_dir("corrupt");
        std::fs::write(dir.join(KEY_FILE), "not-a-key").unwrap();
        assert!(SecretStore::load_or_create(&dir).is_none());
        assert!(SecretStore::load_existing(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
