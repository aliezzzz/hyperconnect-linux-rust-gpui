use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

const KEYRING_SERVICE: &str = "hyperconnect-gpui";
const KEYRING_ACCOUNT: &str = "xiaomi-account";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credentials {
    pub user_id: String,
    pub c_user_id: Option<String>,
    pub pass_token: String,
    #[serde(default)]
    pub nick_name: Option<String>,
}

fn credentials_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("hyperconnect-gpui/credentials.json")
}

fn keyring_entry() -> Option<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT).ok()
}

pub fn load() -> Option<Credentials> {
    if let Some(entry) = keyring_entry() {
        if let Ok(serialized) = entry.get_password() {
            if let Ok(credentials) = serde_json::from_str(&serialized) {
                return Some(credentials);
            }
        }
    }
    let bytes = std::fs::read(credentials_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save(credentials: &Credentials) -> Result<()> {
    let serialized = serde_json::to_string(credentials)?;
    if let Some(entry) = keyring_entry() {
        if entry.set_password(&serialized).is_ok() {
            let _ = std::fs::remove_file(credentials_path());
            return Ok(());
        }
    }

    let path = credentials_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .context("无法创建凭据文件")?;
    file.write_all(serialized.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

pub fn clear() {
    if let Some(entry) = keyring_entry() {
        let _ = entry.delete_credential();
    }
    let _ = std::fs::remove_file(credentials_path());
}
