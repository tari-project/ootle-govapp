//! Wallet daemon endpoints per network, and their API keys in the OS keyring.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use ootle_gov_core::Network;
use serde::{Deserialize, Serialize};

const KEYRING_SERVICE: &str = "ootle-governance";
const DEFAULT_WALLETD_URL: &str = "http://127.0.0.1:5100/json_rpc";

pub const NETWORKS: [Network; 6] = [
    Network::LocalNet,
    Network::Esmeralda,
    Network::Igor,
    Network::NextNet,
    Network::StageNet,
    Network::MainNet,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub network: Network,
    /// walletd JSON-RPC URL per network.
    pub endpoints: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            network: Network::LocalNet,
            endpoints: BTreeMap::new(),
        }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("ootle-governance").join("config.json"))
    }

    pub fn load() -> Self {
        Self::path().as_deref().map(Self::load_from).unwrap_or_default()
    }

    pub(crate) fn load_from(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path().ok_or_else(|| anyhow::anyhow!("no per-user config directory"))?;
        self.save_to(&path)
    }

    pub(crate) fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);
        if let Some(dir) = path.parent() &&
            !dir.as_os_str().is_empty()
        {
            fs::create_dir_all(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(self)?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("config.json");
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        drop(file);
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn endpoint(&self, network: Network) -> String {
        self.endpoint_with_env(network, env_walletd_url().as_deref())
    }

    pub(crate) fn endpoint_with_env(&self, network: Network, env_url: Option<&str>) -> String {
        if let Some(url) = env_url.and_then(normalize_non_empty) {
            return url;
        }
        self.endpoints
            .get(network.as_key_str())
            .and_then(|u| normalize_non_empty(u))
            .unwrap_or_else(|| DEFAULT_WALLETD_URL.to_string())
    }

    pub fn set_endpoint(&mut self, network: Network, url: String) {
        if let Some(url) = normalize_non_empty(&url) {
            self.endpoints.insert(network.as_key_str().to_string(), url);
        }
    }
}

pub(crate) fn normalize_non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// A walletd JSON-RPC URL from `OOTLE_GOV_WALLETD_URL`. It applies to whichever network is selected and lasts for
/// the session without overwriting per-network saved endpoints.
pub fn env_walletd_url() -> Option<String> {
    std::env::var("OOTLE_GOV_WALLETD_URL")
        .ok()
        .and_then(|u| normalize_non_empty(&u))
}

/// An API key from `OOTLE_GOV_API_KEY`. It applies to whichever network is selected and lasts for the session.
pub fn env_api_key() -> Option<String> {
    std::env::var("OOTLE_GOV_API_KEY")
        .ok()
        .and_then(|k| normalize_non_empty(&k))
}

pub fn load_api_key(network: Network) -> Option<String> {
    load_api_key_with_env(network, env_api_key().as_deref())
}

pub(crate) fn load_api_key_with_env(network: Network, env_key: Option<&str>) -> Option<String> {
    if let Some(key) = env_key.and_then(normalize_non_empty) {
        return Some(key);
    }
    keyring_core::Entry::new(KEYRING_SERVICE, network.as_key_str())
        .and_then(|e| e.get_password())
        .ok()
        .and_then(|k| normalize_non_empty(&k))
}

pub fn save_api_key(network: Network, api_key: &str) -> anyhow::Result<()> {
    let Some(api_key) = normalize_non_empty(api_key) else {
        anyhow::bail!("API key must not be empty");
    };
    keyring_core::Entry::new(KEYRING_SERVICE, network.as_key_str())?.set_password(&api_key)?;
    Ok(())
}

/// Installs the OS credential store. Without one, API keys last for the session only.
pub fn init_keyring() -> Result<(), String> {
    let store: keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> = {
        #[cfg(target_os = "macos")]
        {
            apple_native_keyring_store::keychain::Store::new().map(|s| s as _)
        }
        #[cfg(target_os = "linux")]
        {
            dbus_secret_service_keyring_store::Store::new().map(|s| s as _)
        }
        #[cfg(target_os = "windows")]
        {
            windows_native_keyring_store::Store::new().map(|s| s as _)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            Err(keyring_core::Error::NotSupportedByStore(
                "no OS keyring on this platform".to_string(),
            ))
        }
    };
    let store = store.map_err(|e| e.to_string())?;
    keyring_core::set_default_store(store);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_or_whitespace_api_keys_and_env_urls_are_ignored() {
        keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());

        let config = Config::default();
        assert_eq!(
            config.endpoint_with_env(Network::LocalNet, Some("   ")),
            "http://127.0.0.1:5100/json_rpc"
        );
        assert_eq!(load_api_key_with_env(Network::LocalNet, Some("   ")), None);

        let entry = keyring_core::Entry::new(KEYRING_SERVICE, Network::LocalNet.as_key_str()).unwrap();
        entry.set_password("   ").unwrap();
        assert_eq!(load_api_key_with_env(Network::LocalNet, None), None);

        assert!(save_api_key(Network::Esmeralda, "   ").is_err());
        assert_eq!(load_api_key_with_env(Network::Esmeralda, None), None);
    }

    #[test]
    fn config_save_to_is_atomic_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("ootle-gov-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");

        let mut cfg = Config {
            network: Network::MainNet,
            endpoints: BTreeMap::new(),
        };
        cfg.set_endpoint(Network::MainNet, "  https://mainnet-walletd.example/json_rpc  ".into());
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path);
        assert_eq!(loaded.network, Network::MainNet);
        assert_eq!(
            loaded.endpoint_with_env(Network::MainNet, None),
            "https://mainnet-walletd.example/json_rpc"
        );

        for entry in fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.ends_with(".tmp"), "unexpected leftover temp file: {name}");
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
