//! Self-update: download a release asset, verify it against the release's
//! SHA256SUMS.txt, stage it under the data directory, and swap it in on the
//! next desktop start (with a backup of the previous binary for rollback).
//!
//! Trust model: the asset and its checksum both come from the same GitHub
//! release over HTTPS, so the checksum guards against truncated/corrupted
//! downloads, not against a compromised release. Signed update artifacts
//! (e.g. Tauri updater signatures) need a signing keypair held in CI
//! secrets; see docs/UPDATES.md for what the maintainer must set up to add
//! that layer. Nothing here fakes a successful install: every step either
//! verifies or reports the failure and leaves the running binary untouched.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Refuse absurd downloads; release assets are tens of MB.
const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;

pub fn version_tuple(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(['.', '-'])
        .filter_map(|part| part.parse::<u64>().ok())
        .collect()
}

/// The release asset this platform installs from, if any.
pub fn platform_asset_name(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("AlphaLAB-windows-x64-setup.exe"),
        ("macos", "aarch64" | "x86_64") => Some("AlphaLAB-macos-universal.dmg"),
        _ => None,
    }
}

pub fn current_platform_asset() -> Option<&'static str> {
    platform_asset_name(std::env::consts::OS, std::env::consts::ARCH)
}

/// Parse `sha256sum` output: `<hex>  <name>` (a leading `*` on the name,
/// binary mode, is tolerated).
pub fn parse_checksums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next()) {
            let name = name.trim_start_matches('*');
            // Only keep bare file names; never let a checksum file point
            // outside the staging directory.
            if hash.len() == 64
                && hash.chars().all(|c| c.is_ascii_hexdigit())
                && !name.contains('/')
                && !name.contains('\\')
            {
                out.insert(name.to_string(), hash.to_ascii_lowercase());
            }
        }
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("updates")
}

fn pending_path(data_dir: &Path) -> PathBuf {
    updates_dir(data_dir).join("pending.json")
}

/// The staged update waiting for a restart, if one is recorded and its
/// asset file is still present.
pub fn pending_update(data_dir: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(pending_path(data_dir)).ok()?;
    let pending: Value = serde_json::from_str(&raw).ok()?;
    let asset = pending["asset"].as_str()?;
    let version = pending["version"].as_str()?;
    if updates_dir(data_dir).join(version).join(asset).is_file() {
        Some(pending)
    } else {
        None
    }
}

async fn download(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = http
        .get(url)
        .header("User-Agent", "AlphaLAB")
        .timeout(std::time::Duration::from_secs(300))
        .send()
        .await
        .map_err(|e| format!("Update download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Update download failed: GitHub returned HTTP {}",
            resp.status()
        ));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_ASSET_BYTES)
    {
        return Err("Update asset is unexpectedly large; refusing to download it".into());
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Update download failed: {e}"))?;
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err("Update asset is unexpectedly large; refusing to install it".into());
    }
    Ok(bytes.to_vec())
}

/// Download + verify + stage the platform asset from a GitHub release JSON
/// payload. Returns the pending-update record. The running binary is not
/// touched; the swap happens in [`apply_pending_update`] on next start.
pub async fn stage_update(
    http: &reqwest::Client,
    data_dir: &Path,
    release: &Value,
) -> Result<Value, String> {
    let version = release["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if version.is_empty() || version.contains(['/', '\\']) {
        return Err("Release has no usable version tag".into());
    }
    let asset_name =
        current_platform_asset().ok_or("No AlphaLAB release asset exists for this platform")?;
    let assets = release["assets"].as_array().cloned().unwrap_or_default();
    let find = |name: &str| {
        assets
            .iter()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
    };
    let asset_url =
        find(asset_name).ok_or_else(|| format!("Release {version} has no {asset_name} asset"))?;
    let sums_url = find("SHA256SUMS.txt").ok_or_else(|| {
        format!(
            "Release {version} publishes no SHA256SUMS.txt, so the download cannot be verified; refusing to stage it"
        )
    })?;

    let sums_text = String::from_utf8_lossy(&download(http, &sums_url).await?).into_owned();
    let expected = parse_checksums(&sums_text)
        .remove(asset_name)
        .ok_or_else(|| format!("SHA256SUMS.txt has no entry for {asset_name}"))?;

    let bytes = download(http, &asset_url).await?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return Err(format!(
            "Downloaded {asset_name} failed checksum verification (expected {expected}, got {actual}); nothing was staged"
        ));
    }

    let dir = updates_dir(data_dir).join(&version);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("Could not create update staging folder: {e}"))?;
    let staged = dir.join(asset_name);
    tokio::fs::write(&staged, &bytes)
        .await
        .map_err(|e| format!("Could not stage the update: {e}"))?;
    let pending = json!({
        "version": version,
        "asset": asset_name,
        "sha256": actual,
        "stagedAt": crate::now_iso_utc(),
        "restartRequired": true,
    });
    tokio::fs::write(
        pending_path(data_dir),
        serde_json::to_string_pretty(&pending).unwrap_or_default(),
    )
    .await
    .map_err(|e| format!("Could not record the staged update: {e}"))?;
    Ok(pending)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Nothing staged, or the staged version is not newer.
    NothingToDo,
    /// The binary was swapped; the caller should relaunch and exit.
    RestartNeeded,
    /// An external silent installer was spawned to update and relaunch after
    /// this process exits.
    #[cfg(windows)]
    ExternalInstallerLaunched,
}

fn run_tool(program: &str, args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("Could not run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

/// Extract a staged archive into `dest` using platform tools that ship with
/// the OS (tar on Linux/macOS, PowerShell Expand-Archive on Windows,
/// hdiutil for the macOS .dmg).
fn extract(asset: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("Could not create extract folder: {e}"))?;
    let name = asset.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let asset_s = asset.to_string_lossy().into_owned();
    let dest_s = dest.to_string_lossy().into_owned();
    if name.ends_with(".exe") {
        std::fs::copy(asset, dest.join(name))
            .map(|_| ())
            .map_err(|e| format!("Could not copy executable update: {e}"))
    } else if name.ends_with(".tar.gz") {
        run_tool("tar", &["-xzf", &asset_s, "-C", &dest_s])
    } else if name.ends_with(".zip") {
        #[cfg(windows)]
        {
            run_tool(
                "powershell",
                &[
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                        asset_s.replace('\'', "''"),
                        dest_s.replace('\'', "''")
                    ),
                ],
            )
        }
        #[cfg(not(windows))]
        {
            run_tool("unzip", &["-o", &asset_s, "-d", &dest_s])
        }
    } else if name.ends_with(".dmg") {
        let mount = dest.join("mount");
        std::fs::create_dir_all(&mount)
            .map_err(|e| format!("Could not create mount folder: {e}"))?;
        let mount_s = mount.to_string_lossy().into_owned();
        run_tool(
            "hdiutil",
            &["attach", &asset_s, "-nobrowse", "-mountpoint", &mount_s],
        )?;
        let copied = copy_tree(&mount, dest);
        let _ = run_tool("hdiutil", &["detach", &mount_s]);
        copied
    } else {
        Err(format!("Do not know how to install {name}"))
    }
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    for entry in std::fs::read_dir(from).map_err(|e| format!("Could not read {from:?}: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            copy_tree(&src, &dst)?;
        } else if src.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Find the new executable (or .app bundle) inside an extracted update.
fn find_payload(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "AlphaLAB.app" || name == "alphalab" || name == "AlphaLAB-windows-x64.exe" {
                return Some(path);
            }
            if path.is_dir() && name != "mount" {
                stack.push(path);
            }
        }
    }
    None
}

/// Swap `current` for `payload`, keeping `current` as `<name>.bak`.
/// Renaming a running executable is allowed on Windows, macOS and Linux,
/// which is what makes an in-place swap possible.
fn swap_in(payload: &Path, current: &Path) -> Result<(), String> {
    let backup = current.with_extension("bak");
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_dir_all(&backup);
    std::fs::rename(current, &backup)
        .map_err(|e| format!("Could not move the current install aside: {e}"))?;
    let install = if payload.is_dir() {
        copy_tree(payload, current)
    } else {
        std::fs::copy(payload, current)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    if let Err(err) = install {
        // Roll back so the user is never left without a working app.
        let _ = std::fs::remove_file(current);
        let _ = std::fs::remove_dir_all(current);
        let _ = std::fs::rename(&backup, current);
        return Err(format!("Update install failed and was rolled back: {err}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let exe = if current.extension().is_some_and(|e| e == "app") {
            current.join("Contents/MacOS/alphalab")
        } else {
            current.to_path_buf()
        };
        let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

/// Apply a staged update at desktop startup. `current_exe` is the running
/// binary; on macOS the whole .app bundle is swapped when the executable
/// lives inside one. The pending record is cleared before any relaunch so
/// a broken update cannot loop.
pub fn apply_pending_update(data_dir: &Path, current_exe: &Path) -> Result<ApplyOutcome, String> {
    let Some(pending) = pending_update(data_dir) else {
        return Ok(ApplyOutcome::NothingToDo);
    };
    let version = pending["version"].as_str().unwrap_or("");
    if version_tuple(version) <= version_tuple(env!("CARGO_PKG_VERSION")) {
        let _ = std::fs::remove_file(pending_path(data_dir));
        return Ok(ApplyOutcome::NothingToDo);
    }
    let asset_name = pending["asset"].as_str().unwrap_or("");
    let staged = updates_dir(data_dir).join(version).join(asset_name);
    // Re-verify at install time: the staged file sat on disk since download.
    let bytes = std::fs::read(&staged).map_err(|e| format!("Staged update unreadable: {e}"))?;
    if let Some(expected) = pending["sha256"].as_str()
        && sha256_hex(&bytes) != expected
    {
        let _ = std::fs::remove_file(pending_path(data_dir));
        return Err("Staged update failed checksum verification; not installing it".into());
    }
    #[cfg(windows)]
    if asset_name.ends_with("-setup.exe") {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::fs::remove_file(pending_path(data_dir));
        let install_dir = current_exe
            .parent()
            .ok_or("Could not resolve AlphaLAB install directory")?;
        let script_path = updates_dir(data_dir).join(version).join("apply.ps1");
        let ps_escape = |s: &str| s.replace('\'', "''");
        // NSIS requires /D= to sit unquoted at the end of the argument line,
        // and alphalab.exe must exit first so the running binary isn't locked.
        let script = format!(
            "Start-Sleep -Milliseconds 1200\n\
             $argsLine = '/S /D={}'\n\
             Start-Process -FilePath '{}' -ArgumentList $argsLine -Wait\n\
             Remove-Item -LiteralPath '{}' -Force -ErrorAction SilentlyContinue\n\
             Start-Process -FilePath '{}'\n",
            ps_escape(&install_dir.to_string_lossy()),
            ps_escape(&staged.to_string_lossy()),
            ps_escape(&staged.to_string_lossy()),
            ps_escape(&current_exe.to_string_lossy()),
        );
        std::fs::write(&script_path, script)
            .map_err(|e| format!("Could not write update helper script: {e}"))?;
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not launch silent installer helper: {e}"))?;
        return Ok(ApplyOutcome::ExternalInstallerLaunched);
    }
    let extract_dir = updates_dir(data_dir).join(version).join("extracted");
    let _ = std::fs::remove_dir_all(&extract_dir);
    extract(&staged, &extract_dir)?;
    let payload = find_payload(&extract_dir)
        .ok_or("Update archive did not contain an AlphaLAB executable")?;

    // On macOS swap the .app bundle; elsewhere swap the executable itself.
    let target = current_exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| current_exe.to_path_buf());
    if payload.is_dir() != target.is_dir() {
        return Err("Update payload does not match this install layout; not installing".into());
    }
    swap_in(&payload, &target)?;
    let _ = std::fs::remove_file(pending_path(data_dir));
    Ok(ApplyOutcome::RestartNeeded)
}

/// Desktop entry point: apply any staged update, relaunching the new binary
/// when one was installed. Returns true when the caller should exit because
/// the new version has been launched.
pub fn apply_pending_update_on_startup() -> bool {
    let data_dir = crate::config::default_data_dir();
    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };
    match apply_pending_update(&data_dir, &current_exe) {
        Ok(ApplyOutcome::RestartNeeded) => match std::process::Command::new(&current_exe).spawn() {
            Ok(_) => true,
            Err(err) => {
                eprintln!("AlphaLAB updated but could not relaunch: {err}");
                false
            }
        },
        #[cfg(windows)]
        Ok(ApplyOutcome::ExternalInstallerLaunched) => true,
        Ok(ApplyOutcome::NothingToDo) => false,
        Err(err) => {
            eprintln!("AlphaLAB update not applied: {err}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_assets_cover_release_matrix() {
        assert_eq!(
            platform_asset_name("windows", "x86_64"),
            Some("AlphaLAB-windows-x64-setup.exe")
        );
        assert_eq!(
            platform_asset_name("macos", "aarch64"),
            Some("AlphaLAB-macos-universal.dmg")
        );
        assert_eq!(
            platform_asset_name("macos", "x86_64"),
            Some("AlphaLAB-macos-universal.dmg")
        );
        assert_eq!(platform_asset_name("linux", "x86_64"), None);
        assert_eq!(platform_asset_name("android", "aarch64"), None);
    }

    #[test]
    fn checksums_parse_and_reject_paths() {
        let good = "a".repeat(64);
        let text = format!(
            "{good}  AlphaLAB-linux-amd64.tar.gz\n{} *AlphaLAB-windows-x64.zip\n{}  ../evil\nnot-a-hash  x\n",
            "B".repeat(64),
            "c".repeat(64)
        );
        let parsed = parse_checksums(&text);
        assert_eq!(parsed["AlphaLAB-linux-amd64.tar.gz"], good);
        assert_eq!(
            parsed["AlphaLAB-windows-x64.zip"],
            "b".repeat(64),
            "binary-mode marker and case are normalised"
        );
        assert!(!parsed.contains_key("../evil"));
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pending_requires_asset_on_disk() {
        let dir = std::env::temp_dir().join(format!("alphalab-updater-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("updates/9.9.9")).unwrap();
        std::fs::write(
            dir.join("updates/pending.json"),
            r#"{"version":"9.9.9","asset":"AlphaLAB-linux-amd64.tar.gz"}"#,
        )
        .unwrap();
        assert!(pending_update(&dir).is_none(), "asset missing");
        std::fs::write(dir.join("updates/9.9.9/AlphaLAB-linux-amd64.tar.gz"), b"x").unwrap();
        assert!(pending_update(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_rejects_tampered_staged_asset() {
        let dir =
            std::env::temp_dir().join(format!("alphalab-updater-tamper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("updates/9.9.9")).unwrap();
        std::fs::write(
            dir.join("updates/9.9.9/AlphaLAB-linux-amd64.tar.gz"),
            b"tampered",
        )
        .unwrap();
        std::fs::write(
            dir.join("updates/pending.json"),
            format!(
                r#"{{"version":"9.9.9","asset":"AlphaLAB-linux-amd64.tar.gz","sha256":"{}"}}"#,
                "0".repeat(64)
            ),
        )
        .unwrap();
        let exe = dir.join("alphalab");
        std::fs::write(&exe, b"old").unwrap();
        let err = apply_pending_update(&dir, &exe).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old", "binary untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_keeps_backup() {
        let dir =
            std::env::temp_dir().join(format!("alphalab-updater-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let current = dir.join("alphalab");
        let payload = dir.join("payload");
        std::fs::write(&current, b"old").unwrap();
        std::fs::write(&payload, b"new").unwrap();
        swap_in(&payload, &current).unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("alphalab.bak")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
