//! The connection to one wallet daemon, shared by every view.

use std::sync::Arc;

use gpui_kit::{Context, Window};
use ootle_gov_core::{
    Network,
    council::{Council, GovernanceView},
    error::PolicyError,
};
use ootle_gov_wallet::{
    Account,
    Wallet,
    WalletInfo,
    WalletKey,
    store::{Store, default_store_dir},
};

use crate::{config::Config, runtime::io};

pub struct Session {
    url: String,
    api_key: String,
    expected_network: Network,
    pub wallet: Wallet,
    pub info: WalletInfo,
    pub governance: Result<GovernanceView, String>,
    pub keys: Vec<WalletKey>,
    pub accounts: Vec<Account>,
    pub store: Store,
}

impl Session {
    async fn load(url: String, api_key: String, network: Network) -> Result<Self, String> {
        let store = default_store_dir(network)
            .ok_or("no per-user data directory")
            .and_then(|dir| Store::open(dir).map_err(|_| "cannot create the data directory"))?;
        Self::load_with_store(url, api_key, network, store).await
    }

    pub(crate) async fn load_with_store(
        url: String,
        api_key: String,
        network: Network,
        store: Store,
    ) -> Result<Self, String> {
        let wallet = Wallet::connect(&url, &api_key).await.map_err(|e| e.to_string())?;
        if wallet.network() != network {
            return Err(format!(
                "{url} is a {} wallet, not {network}. Check the endpoint for {network}.",
                wallet.network()
            ));
        }
        Self::fetch(url, api_key, network, wallet, store).await
    }

    pub(crate) async fn refresh(&self) -> Result<Self, String> {
        Self::load_with_store(
            self.url.clone(),
            self.api_key.clone(),
            self.expected_network,
            self.store.clone(),
        )
        .await
    }

    async fn fetch(
        url: String,
        api_key: String,
        expected_network: Network,
        wallet: Wallet,
        store: Store,
    ) -> Result<Self, String> {
        let info = wallet.info().await.map_err(|e| e.to_string())?;
        let governance = wallet.governance().await.map_err(|e| e.to_string());
        let keys = wallet.signing_keys().await.map_err(|e| e.to_string())?;
        let accounts = wallet.accounts().await.map_err(|e| e.to_string())?;
        Ok(Self {
            url,
            api_key,
            expected_network,
            wallet,
            info,
            governance,
            keys,
            accounts,
            store,
        })
    }

    pub fn network(&self) -> Network {
        self.info.network
    }

    pub fn council(&self) -> Result<&Council, PolicyError> {
        match &self.governance {
            Ok(view) => view.council(),
            Err(e) => Err(PolicyError::UnrecognisedCouncil(e.clone())),
        }
    }

    /// This wallet's keys that are on the council.
    pub fn council_keys(&self) -> Vec<WalletKey> {
        let Ok(council) = self.council() else {
            return Vec::new();
        };
        self.keys
            .iter()
            .filter(|k| council.is_member(&k.public_key))
            .cloned()
            .collect()
    }

    /// On-chain accounts whose owner key this wallet holds: the ones that can pay and seal.
    pub fn owned_accounts(&self) -> Vec<Account> {
        self.accounts
            .iter()
            .filter(|a| a.owner_key_id.is_some() && a.is_confirmed_on_chain)
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    Connecting,
    Connected,
    Failed(String),
}

pub struct Connection {
    pub config: Config,
    pub session: Option<Arc<Session>>,
    pub status: Status,
    /// Bumped whenever local records change, so views showing them reload.
    pub records_revision: u64,
    active_request_id: u64,
}

impl Connection {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            session: None,
            status: Status::Disconnected,
            records_revision: 0,
            active_request_id: 0,
        }
    }

    pub fn connect(&mut self, url: String, api_key: String, network: Network, cx: &mut Context<Self>) {
        let req_id = self.begin_connect();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = io(Session::load(url, api_key, network)).await.map(Arc::new);
            this.update(cx, |this, cx| {
                if this.finish_connect(req_id, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Re-reads the epoch, council, keys, accounts and local records.
    pub fn refresh(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some((req_id, session)) = self.begin_refresh() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = io(async move { session.refresh().await }).await.map(Arc::new);
            this.update(cx, |this, cx| {
                if this.finish_refresh(req_id, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn begin_connect(&mut self) -> u64 {
        self.active_request_id = self.active_request_id.wrapping_add(1);
        self.status = Status::Connecting;
        self.session = None;
        self.active_request_id
    }

    pub(crate) fn finish_connect(&mut self, req_id: u64, result: Result<Arc<Session>, String>) -> bool {
        if req_id != self.active_request_id {
            return false;
        }
        match result {
            Ok(session) => {
                self.session = Some(session);
                self.status = Status::Connected;
            },
            Err(e) => {
                self.session = None;
                self.status = Status::Failed(e);
            },
        }
        self.records_revision += 1;
        true
    }

    pub(crate) fn begin_refresh(&mut self) -> Option<(u64, Arc<Session>)> {
        let session = self.session.clone()?;
        self.active_request_id = self.active_request_id.wrapping_add(1);
        Some((self.active_request_id, session))
    }

    pub(crate) fn finish_refresh(&mut self, req_id: u64, result: Result<Arc<Session>, String>) -> bool {
        if req_id != self.active_request_id {
            return false;
        }
        match result {
            Ok(session) => {
                self.session = Some(session);
                self.status = Status::Connected;
            },
            Err(e) => {
                self.session = None;
                self.status = Status::Failed(e);
            },
        }
        self.records_revision += 1;
        true
    }

    pub(crate) fn fail_validation(&mut self, message: String, cx: &mut Context<Self>) {
        self.active_request_id = self.active_request_id.wrapping_add(1);
        self.session = None;
        self.status = Status::Failed(message);
        self.records_revision += 1;
        cx.notify();
    }

    pub fn records_changed(&mut self, cx: &mut Context<Self>) {
        self.records_revision += 1;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        },
        thread,
    };

    use serde_json::{Value, json};

    use super::*;

    struct MockWalletd {
        url: String,
        network_byte: Arc<AtomicU8>,
    }

    impl MockWalletd {
        fn spawn(initial_network: Network) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let network_byte = Arc::new(AtomicU8::new(initial_network.as_byte()));
            let server_net = network_byte.clone();

            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let net = server_net.clone();
                    thread::spawn(move || handle_conn(stream, net));
                }
            });

            Self {
                url: format!("http://{addr}/json_rpc"),
                network_byte,
            }
        }
    }

    fn handle_conn(mut stream: std::net::TcpStream, network_byte: Arc<AtomicU8>) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let Ok(n) = stream.read(&mut chunk) else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]);
        let content_len = headers
            .lines()
            .find_map(|l| {
                let (name, val) = l.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| val.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let Ok(n) = stream.read(&mut chunk) else {
                return;
            };
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }

        let req: Value = serde_json::from_slice(&buf[header_end..header_end + content_len]).unwrap_or_default();
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let byte = network_byte.load(Ordering::SeqCst);
        let net_name = Network::try_from(byte)
            .map(|n| n.as_key_str().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let body = match method {
            "wallet.get_info" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "version": "0.47.0-test",
                    "network": net_name,
                    "network_byte": byte,
                }
            }),
            "settings.get" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "indexer_url": "http://127.0.0.1:18300",
                    "indexer_urls": ["http://127.0.0.1:18300"],
                    "network": { "name": net_name, "byte": byte },
                    "advanced_ui_features": { "enable_manifest": false },
                    "claimed_accounts": [],
                    "current_epoch": 42,
                    "default_transaction_validity_epochs": 10,
                }
            }),
            "substates.get" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "local_record": null,
                    "substate_from_remote": null,
                }
            }),
            "keys.list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "keys": [] }
            }),
            "accounts.list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "accounts": [], "total": 0 }
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            }),
        };

        let payload = serde_json::to_vec(&body).unwrap();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(&payload);
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Write);
    }

    fn temp_store(tag: &str) -> (std::path::PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!("ootle-gov-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        (dir, store)
    }

    #[test]
    fn refresh_rejects_wallet_daemon_restarted_on_different_network() {
        let daemon = MockWalletd::spawn(Network::LocalNet);
        let (dir, store) = temp_store("net-switch");

        let url = daemon.url.clone();
        let session = crate::runtime::runtime_block_on(Session::load_with_store(
            url,
            "tw_test".to_string(),
            Network::LocalNet,
            store,
        ))
        .expect("initial LocalNet load succeeds");
        assert_eq!(session.network(), Network::LocalNet);

        // Simulate restarting walletd on MainNet at the same localhost endpoint.
        daemon.network_byte.store(Network::MainNet.as_byte(), Ordering::SeqCst);

        let refreshed = crate::runtime::runtime_block_on(session.refresh());
        let _ = std::fs::remove_dir_all(&dir);
        let err = refreshed
            .err()
            .expect("refresh must fail when walletd switched from LocalNet to MainNet");
        assert!(err.contains("mainnet"), "unexpected error: {err}");
    }

    #[test]
    fn stale_connect_and_refresh_generations_and_failed_refresh_do_not_split_session_state() {
        let local_daemon = MockWalletd::spawn(Network::LocalNet);
        let mainnet_daemon = MockWalletd::spawn(Network::MainNet);
        let (dir_a, store_a) = temp_store("gen-a");
        let (dir_b, store_b) = temp_store("gen-b");

        let local_session = Arc::new(
            crate::runtime::runtime_block_on(Session::load_with_store(
                local_daemon.url.clone(),
                "tw_local".to_string(),
                Network::LocalNet,
                store_a,
            ))
            .unwrap(),
        );
        let mainnet_session = Arc::new(
            crate::runtime::runtime_block_on(Session::load_with_store(
                mainnet_daemon.url.clone(),
                "tw_main".to_string(),
                Network::MainNet,
                store_b,
            ))
            .unwrap(),
        );

        let mut conn = Connection::new(Config::default());

        // 1. Slow LocalNet connect (#1) superseded by MainNet connect (#2):
        let req_local = conn.begin_connect();
        let req_main = conn.begin_connect();
        assert!(conn.finish_connect(req_main, Ok(mainnet_session.clone())));
        assert_eq!(conn.status, Status::Connected);
        assert_eq!(conn.session.as_ref().map(|s| s.network()), Some(Network::MainNet));

        // Stale LocalNet completion (Ok or Err) must be ignored.
        assert!(!conn.finish_connect(req_local, Ok(local_session.clone())));
        assert_eq!(conn.session.as_ref().map(|s| s.network()), Some(Network::MainNet));
        assert!(!conn.finish_connect(req_local, Err("late timeout".to_string())));
        assert_eq!(conn.status, Status::Connected);

        // 2. Refresh in flight on MainNet superseded by switching to Esmeralda:
        let (req_refresh, _) = conn.begin_refresh().expect("connected session");
        let _req_esme = conn.begin_connect();
        assert!(!conn.finish_refresh(req_refresh, Ok(mainnet_session.clone())));
        assert!(conn.session.is_none(), "stale refresh must not repopulate session");
        assert_eq!(conn.status, Status::Connecting);

        // 3. Failed refresh clears stale session; subsequent refresh restores Status::Connected.
        let req_main_2 = conn.begin_connect();
        assert!(conn.finish_connect(req_main_2, Ok(mainnet_session.clone())));
        let (req_fail_refresh, _) = conn.begin_refresh().unwrap();
        assert!(conn.finish_refresh(req_fail_refresh, Err("daemon unreachable".to_string())));
        assert!(
            conn.session.is_none(),
            "failed refresh must drop stale session rather than leaving split-brain state"
        );
        assert_eq!(conn.status, Status::Failed("daemon unreachable".to_string()));

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }
}
