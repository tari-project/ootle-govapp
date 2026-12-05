//! Choosing a network and its wallet daemon.

use gpui_kit::{
    AppContext,
    Context,
    Entity,
    IntoElement,
    ParentElement,
    Render,
    SharedString,
    Styled,
    Window,
    component::{
        Selectable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputState},
        v_flex,
    },
    prelude::*,
};
use ootle_gov_core::Network;

use crate::{
    config::{NETWORKS, env_api_key, env_walletd_url, load_api_key, normalize_non_empty, save_api_key},
    session::{Connection, Status},
    ui,
};

const PERMISSIONS: &str = "signing_requests:create, transaction_requests:create, transactions:read, keys:read, \
                           accounts:read, substates:read, settings:read";

pub struct SettingsView {
    connection: Entity<Connection>,
    network: Network,
    url: Entity<InputState>,
    api_key: Entity<InputState>,
    keyring_error: Option<String>,
}

impl SettingsView {
    pub fn new(
        connection: Entity<Connection>,
        keyring_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let network = connection.read(cx).config.network;
        let url_value = connection.read(cx).config.endpoint(network);
        let url = cx.new(|cx| InputState::new(window, cx).default_value(url_value));
        let key_value = load_api_key(network).unwrap_or_default();
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("tw_…")
                .default_value(key_value)
        });
        cx.observe(&connection, |_, _, cx| cx.notify()).detach();
        Self {
            connection,
            network,
            url,
            api_key,
            keyring_error,
        }
    }

    fn select_network(&mut self, network: Network, window: &mut Window, cx: &mut Context<Self>) {
        self.network = network;
        let url = self.connection.read(cx).config.endpoint(network);
        let key = load_api_key(network).unwrap_or_default();
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.api_key.update(cx, |s, cx| s.set_value(key, window, cx));
        cx.notify();
    }

    /// Saves the endpoint and key, then connects.
    pub fn connect(&mut self, cx: &mut Context<Self>) {
        let network = self.network;
        let raw_url = self.url.read(cx).value().to_string();
        let raw_api_key = self.api_key.read(cx).value().to_string();
        let env_url = env_walletd_url();
        let env_key = env_api_key();
        let prepared = self.connection.update(cx, |connection, cx| {
            match prepare_connect_update(
                &mut connection.config,
                network,
                &raw_url,
                &raw_api_key,
                env_url.as_deref(),
                env_key.as_deref(),
            ) {
                Ok(values) => Ok(values),
                Err(err) => {
                    connection.fail_validation(err, cx);
                    Err(())
                },
            }
        });
        let Ok((url, api_key, persist_key)) = prepared else {
            cx.notify();
            return;
        };
        self.keyring_error = persist_key
            .then(|| save_api_key(network, &api_key).err())
            .flatten()
            .map(|e| {
                format!("The API key could not be stored in the OS keyring ({e}); it lasts for this session only.")
            });
        self.connection.update(cx, |connection, cx| {
            let _ = connection.config.save();
            connection.connect(url, api_key, network, cx);
        });
    }
}

fn prepare_connect_update(
    config: &mut crate::config::Config,
    network: Network,
    raw_url: &str,
    raw_api_key: &str,
    env_url: Option<&str>,
    env_key: Option<&str>,
) -> Result<(String, String, bool), String> {
    let url = normalize_non_empty(raw_url).ok_or_else(|| "Enter the walletd JSON-RPC URL".to_string())?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("The walletd JSON-RPC URL must start with http:// or https://".to_string());
    }
    let api_key = normalize_non_empty(raw_api_key).ok_or_else(|| "Enter the walletd API key".to_string())?;

    let url_from_env = env_url.and_then(normalize_non_empty).is_some_and(|env_u| env_u == url);
    let key_from_env = env_key
        .and_then(normalize_non_empty)
        .is_some_and(|env_k| env_k == api_key);

    config.network = network;
    if !url_from_env {
        config.set_endpoint(network, url.clone());
    }
    Ok((url, api_key, !key_from_env))
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.connection.read(cx).status.clone();
        let network_buttons = NETWORKS.iter().map(|network| {
            let network = *network;
            Button::new(SharedString::from(format!("net-{network}")))
                .label(network.to_string())
                .selected(self.network == network)
                .on_click(cx.listener(move |this, _, window, cx| this.select_network(network, window, cx)))
        });

        v_flex()
            .gap_4()
            .child(
                ui::section("Network", cx)
                    .child(h_flex().gap_2().flex_wrap().children(network_buttons))
                    .when(self.network == Network::MainNet, |s| {
                        s.child(ui::error(
                            "Mainnet: every proposal you sign changes the live network.",
                            cx,
                        ))
                    }),
            )
            .child(
                ui::section("Wallet daemon", cx)
                    .child(ui::row("JSON-RPC URL", Input::new(&self.url), cx))
                    .child(ui::row("API key", Input::new(&self.api_key), cx))
                    .child(ui::muted(
                        format!(
                            "Create the key in the walletd UI with these permissions: {PERMISSIONS}. Never grant \
                             admin or any approve permission: approvals happen in the walletd UI."
                        ),
                        cx,
                    ))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                Button::new("connect")
                                    .primary()
                                    .label("Save and connect")
                                    .loading(status == Status::Connecting)
                                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                            )
                            .child(match &status {
                                Status::Connected => ui::success("Connected", cx),
                                Status::Connecting => ui::muted("Connecting…", cx),
                                Status::Disconnected => ui::muted("Not connected", cx),
                                Status::Failed(e) => ui::error(e.clone(), cx),
                            }),
                    )
                    .children(self.keyring_error.clone().map(|e| ui::error(e, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn env_walletd_url_does_not_overwrite_saved_endpoint_and_blank_inputs_are_refused() {
        let mut config = Config::default();
        config.set_endpoint(Network::MainNet, "https://mainnet-walletd.example/json_rpc".to_string());

        let (url, key, persist_key) = prepare_connect_update(
            &mut config,
            Network::MainNet,
            "http://127.0.0.1:9999/json_rpc",
            "tw_session_token",
            Some("http://127.0.0.1:9999/json_rpc"),
            Some("tw_session_token"),
        )
        .unwrap();
        assert_eq!(url, "http://127.0.0.1:9999/json_rpc");
        assert_eq!(key, "tw_session_token");
        assert!(!persist_key);
        assert_eq!(
            config.endpoints.get(Network::MainNet.as_key_str()).map(String::as_str),
            Some("https://mainnet-walletd.example/json_rpc"),
            "session OOTLE_GOV_WALLETD_URL must not overwrite saved per-network endpoint"
        );

        // Blank URL, non-HTTP(S) URL, or blank API key must be rejected before mutating config or keyring.
        assert!(prepare_connect_update(&mut config, Network::LocalNet, "   ", "tw_key", None, None).is_err());
        assert!(
            prepare_connect_update(
                &mut config,
                Network::LocalNet,
                "127.0.0.1:5100/json_rpc",
                "tw_key",
                None,
                None
            )
            .is_err()
        );
        assert!(
            prepare_connect_update(
                &mut config,
                Network::LocalNet,
                "http://127.0.0.1:5100/json_rpc",
                "   ",
                None,
                None
            )
            .is_err()
        );
    }
}
