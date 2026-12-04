//! Proposing a burn rate change.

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
        input::{Input, InputState, TextareaState},
        v_flex,
    },
    prelude::*,
};
use ootle_gov_core::{
    action::{ACTIVATION_LEAD_EPOCHS, GovernanceAction, format_bps},
    amount::parse_tari,
    council::Council,
};
use ootle_gov_wallet::{Account, KeyId, ProposeRequest, WalletKey, key_ref::format_key_id, store::ProposalRecord};
use tari_template_lib_types::ComponentAddress;

use crate::{runtime::io, session::Connection, ui};

pub struct ProposeView {
    connection: Entity<Connection>,
    rate: Entity<InputState>,
    activation: Entity<InputState>,
    max_fee: Entity<InputState>,
    memo: Entity<InputState>,
    fee_account: Option<ComponentAddress>,
    council_key: Option<KeyId>,
    busy: bool,
    error: Option<String>,
    created: Option<(ProposalRecord, Entity<TextareaState>)>,
}

impl ProposeView {
    pub fn new(connection: Entity<Connection>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rate = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. 700 for 7%"));
        let activation = cx.new(|cx| InputState::new(window, cx).placeholder("epoch number"));
        let max_fee = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        let memo = cx.new(|cx| InputState::new(window, cx).placeholder("Why, for the other members (optional)"));
        for input in [&rate, &activation] {
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        cx.observe(&connection, |this, connection, cx| {
            this.pick_defaults(&connection, cx);
            cx.notify();
        })
        .detach();
        Self {
            connection,
            rate,
            activation,
            max_fee,
            memo,
            fee_account: None,
            council_key: None,
            busy: false,
            error: None,
            created: None,
        }
    }

    /// Selects the default account and, when the fee account's own key is not on the council, this wallet's
    /// only council key.
    fn pick_defaults(&mut self, connection: &Entity<Connection>, cx: &mut Context<Self>) {
        let Some(session) = connection.read(cx).session.clone() else {
            return;
        };
        let accounts = session.owned_accounts();
        let council_keys = session.council_keys();
        let council = session.council().ok();
        let (fee_account, council_key) =
            reconcile_selection(self.fee_account, self.council_key, &accounts, &council_keys, council);
        self.fee_account = fee_account;
        self.council_key = council_key;
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let Some(session) = self.connection.read(cx).session.clone() else {
            return;
        };
        let request = match self.request(cx) {
            Ok(request) => request,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            },
        };
        self.busy = true;
        cx.notify();
        let connection = self.connection.clone();
        cx.spawn_in(window, async move |this, cx| {
            let wallet = session.wallet.clone();
            let result = io(async move { wallet.propose(request).await }).await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(record) => match session.store.save_proposal(&record) {
                        Ok(()) => {
                            let output = ui::new_textarea(12, "", window, cx);
                            ui::set_text(&output, record.proposal.clone(), window, cx);
                            this.created = Some((record, output));
                            connection.update(cx, |c, cx| c.records_changed(cx));
                        },
                        Err(e) => this.error = Some(format!("The proposal could not be saved: {e}")),
                    },
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn request(&self, cx: &Context<Self>) -> Result<ProposeRequest, String> {
        let session = self.connection.read(cx).session.clone().ok_or("Not connected")?;
        let rate_bps: u16 = self
            .rate
            .read(cx)
            .value()
            .trim()
            .parse()
            .map_err(|_| "Enter the rate in basis points, 0 to 10000")?;
        let activation_epoch: u64 = self
            .activation
            .read(cx)
            .value()
            .trim()
            .parse()
            .map_err(|_| "Enter the activation epoch")?;
        let action = GovernanceAction::set_burn_rate(rate_bps, activation_epoch).map_err(|e| e.to_string())?;
        if let Some(current) = session.info.current_epoch {
            let earliest = earliest_activation_epoch(current)
                .ok_or_else(|| format!("Current epoch {current} is too large to schedule an activation"))?;
            if activation_epoch < earliest {
                return Err(format!("The activation epoch must be at least {earliest}"));
            }
        }
        let max_fee = parse_tari(&self.max_fee.read(cx).value())?;
        let fee_account = self.fee_account.ok_or("Choose the account that pays the fee")?;
        let council_keys = session.council_keys();
        let council_key = match self.council_key {
            Some(key_id) => Some(
                council_keys
                    .into_iter()
                    .find(|k| k.key_id == key_id)
                    .ok_or("The selected council key is no longer on the council")?,
            ),
            None => None,
        };
        Ok(ProposeRequest {
            action,
            fee_account,
            max_fee,
            council_key,
            memo: self.memo.read(cx).value().trim().to_string(),
        })
    }
}

impl Render for ProposeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = self.connection.read(cx).session.clone() else {
            return v_flex().child(ui::muted("Connect to a wallet daemon in Settings.", cx));
        };

        if let Some((record, output)) = &self.created {
            let fingerprint = record
                .decode_proposal()
                .map(|p| p.fingerprint().to_string())
                .unwrap_or_default();
            let file_name = format!("proposal-{}.txt", fingerprint.to_lowercase());
            return v_flex()
                .gap_4()
                .child(
                    ui::section("Proposal created", cx)
                        .child(ui::row("Fingerprint", ui::mono(fingerprint, cx).text_xl(), cx))
                        .child(ui::muted(
                            "Send this to the other council members by chat or email, and read the fingerprint to \
                             them over another channel. Add their signatures in Collect.",
                            cx,
                        ))
                        .child(ui::armored_block("proposal", output, file_name, cx)),
                )
                .child(
                    Button::new("another")
                        .label("New proposal")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.created = None;
                            cx.notify();
                        })),
                );
        }

        let current = session.info.current_epoch;
        let rate_hint = self
            .rate
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .ok()
            .map(format_bps)
            .unwrap_or_default();
        let earliest = current.and_then(earliest_activation_epoch);
        let activation_hint = match (
            current,
            earliest,
            self.activation.read(cx).value().trim().parse::<u64>().ok(),
        ) {
            (Some(_), Some(earliest), Some(activation)) if activation >= earliest => {
                let window = activation - earliest;
                format!(
                    "Members have {window} epochs (≈ {} h at 20 min per epoch) to sign and submit, until epoch {}.",
                    window / 3,
                    activation - ACTIVATION_LEAD_EPOCHS
                )
            },
            (Some(current), Some(earliest), _) => format!(
                "The network is at epoch {current}. The earliest activation is {earliest}; leave days for signatures \
                 (about 72 epochs a day)."
            ),
            (Some(current), None, _) => format!("The network is at epoch {current}."),
            (None, _, _) => "The wallet cannot see the current epoch.".to_string(),
        };

        let accounts = session.owned_accounts();
        let council_keys = session.council_keys();
        let council = session.council().ok();
        let fee_account = self.fee_account;
        let account_buttons = accounts.iter().map(|account| {
            let address = account.component_address;
            let member = council.is_some_and(|c| c.is_member(&account.owner_public_key)) ||
                council_keys.iter().any(|k| k.public_key == account.owner_public_key);
            let label = format!(
                "{}{}",
                account.name.clone().unwrap_or_else(|| address.to_string()),
                if member { " (council member)" } else { "" }
            );
            Button::new(SharedString::from(format!("acct-{address}")))
                .label(label)
                .selected(fee_account == Some(address))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fee_account = Some(address);
                    let conn = this.connection.clone();
                    this.pick_defaults(&conn, cx);
                    cx.notify();
                }))
        });
        let key_buttons = council_keys.iter().map(|key| {
            let key_id = key.key_id;
            Button::new(SharedString::from(format!("ck-{}", format_key_id(&key_id))))
                .label(format!("{}  {}", format_key_id(&key_id), key.public_key))
                .selected(self.council_key == Some(key_id))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.council_key = Some(key_id);
                    cx.notify();
                }))
        });

        v_flex()
            .gap_4()
            .child(
                ui::section("Set the exhaust burn rate", cx)
                    .child(ui::row(
                        "Rate (bps)",
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div_w(Input::new(&self.rate)))
                            .child(rate_hint),
                        cx,
                    ))
                    .child(ui::row("Activation epoch", div_w(Input::new(&self.activation)), cx))
                    .child(ui::muted(activation_hint, cx)),
            )
            .child(
                ui::section("Fee and signers", cx)
                    .child(ui::row(
                        "Fee account",
                        if accounts.is_empty() {
                            ui::error("This wallet has no on-chain account it can pay from.", cx)
                        } else {
                            v_flex().gap_1().items_start().children(account_buttons)
                        },
                        cx,
                    ))
                    .child(ui::row("Max fee (TARI)", div_w(Input::new(&self.max_fee)), cx))
                    .child(ui::row(
                        "Your council key",
                        v_flex()
                            .gap_1()
                            .items_start()
                            .child(
                                Button::new("ck-none")
                                    .label("Not adding one")
                                    .selected(self.council_key.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.council_key = None;
                                        cx.notify();
                                    })),
                            )
                            .children(key_buttons),
                        cx,
                    ))
                    .child(ui::muted(
                        "The fee account's key seals the transaction and counts as an approval if it is on the \
                         council. Pick a separate council key only if yours is a different key in this wallet.",
                        cx,
                    ))
                    .child(ui::row("Memo", Input::new(&self.memo), cx)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("create")
                            .primary()
                            .label("Create proposal")
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    )
                    .when_some(self.error.clone(), |el, e| el.child(ui::error(e, cx))),
            )
    }
}

fn div_w(child: impl IntoElement) -> gpui_kit::Div {
    gpui_kit::div().w(gpui_kit::px(240.)).child(child)
}

fn earliest_activation_epoch(current_epoch: u64) -> Option<u64> {
    current_epoch.checked_add(ACTIVATION_LEAD_EPOCHS)
}

fn reconcile_selection(
    fee_account: Option<ComponentAddress>,
    council_key: Option<KeyId>,
    accounts: &[Account],
    council_keys: &[WalletKey],
    council: Option<&Council>,
) -> (Option<ComponentAddress>, Option<KeyId>) {
    let fee_account = fee_account
        .filter(|a| accounts.iter().any(|x| x.component_address == *a))
        .or_else(|| {
            accounts
                .iter()
                .find(|a| a.is_default)
                .or(accounts.first())
                .map(|a| a.component_address)
        });

    let council_key = council_key.filter(|id| council_keys.iter().any(|k| k.key_id == *id));

    let seal_is_member = fee_account
        .and_then(|a| accounts.iter().find(|x| x.component_address == a))
        .is_some_and(|a| {
            council.is_some_and(|c| c.is_member(&a.owner_public_key)) ||
                council_keys.iter().any(|k| k.public_key == a.owner_public_key)
        });

    let council_key = if seal_is_member {
        None
    } else if council_key.is_none() && council_keys.len() == 1 {
        Some(council_keys[0].key_id)
    } else {
        council_key
    };

    (fee_account, council_key)
}

#[cfg(test)]
mod tests {
    use ootle_gov_wallet::key_ref::parse_key_id;
    use tari_template_lib_types::crypto::RistrettoPublicKeyBytes;

    use super::*;

    fn pk(tag: u8) -> RistrettoPublicKeyBytes {
        RistrettoPublicKeyBytes::from_bytes(&[tag; 32]).unwrap()
    }

    fn account(tag: u8, key_id: KeyId, owner_public_key: RistrettoPublicKeyBytes, is_default: bool) -> Account {
        Account {
            name: None,
            component_address: ComponentAddress::from_array([tag; 32]),
            view_only_key_id: key_id,
            owner_key_id: Some(key_id),
            owner_public_key,
            birthday_epoch: Default::default(),
            is_confirmed_on_chain: true,
            is_default,
        }
    }

    #[test]
    fn reconcile_selection_clears_stale_council_key_and_picks_sole_member_key() {
        let stale_id = parse_key_id("account/1").unwrap();
        let active_id = parse_key_id("account/2").unwrap();
        let fee_id = parse_key_id("account/0").unwrap();
        let fee_acct = account(1, fee_id, pk(10), true);
        let council = Council {
            threshold: 2,
            members: vec![pk(20), pk(30)],
        };
        let council_keys = vec![WalletKey {
            key_id: active_id,
            public_key: pk(20),
        }];

        let (selected_acct, selected_key) = reconcile_selection(
            Some(fee_acct.component_address),
            Some(stale_id),
            std::slice::from_ref(&fee_acct),
            &council_keys,
            Some(&council),
        );
        assert_eq!(selected_acct, Some(fee_acct.component_address));
        assert_eq!(selected_key, Some(active_id));
    }

    #[test]
    fn switching_fee_account_between_member_and_non_member_updates_council_key() {
        let member_id = parse_key_id("account/0").unwrap();
        let other_id = parse_key_id("account/1").unwrap();
        let member_acct = account(1, member_id, pk(20), true);
        let payer_acct = account(2, other_id, pk(10), false);
        let council = Council {
            threshold: 2,
            members: vec![pk(20), pk(30)],
        };
        let council_keys = vec![WalletKey {
            key_id: member_id,
            public_key: pk(20),
        }];
        let accounts = vec![member_acct.clone(), payer_acct.clone()];

        // Default member fee account needs no separate council key.
        let (acct, key) = reconcile_selection(None, None, &accounts, &council_keys, Some(&council));
        assert_eq!(acct, Some(member_acct.component_address));
        assert_eq!(key, None);

        // Switching fee account to non-member auto-selects the sole council key.
        let (acct, key) = reconcile_selection(
            Some(payer_acct.component_address),
            key,
            &accounts,
            &council_keys,
            Some(&council),
        );
        assert_eq!(acct, Some(payer_acct.component_address));
        assert_eq!(key, Some(member_id));

        // Switching back to the member fee account clears the redundant council key.
        let (acct, key) = reconcile_selection(
            Some(member_acct.component_address),
            key,
            &accounts,
            &council_keys,
            Some(&council),
        );
        assert_eq!(acct, Some(member_acct.component_address));
        assert_eq!(key, None);
    }

    #[test]
    fn earliest_activation_epoch_checks_overflow() {
        assert_eq!(earliest_activation_epoch(10), Some(10 + ACTIVATION_LEAD_EPOCHS));
        assert_eq!(earliest_activation_epoch(u64::MAX), None);
        assert_eq!(earliest_activation_epoch(u64::MAX - 1), None);
    }
}
