//! Send screen — build + sign + broadcast a transaction on the active chain.
//!
//! Driven by `hjkl-form`. Fields:
//!   0 = recipient (address TextFieldEditor + per-chain validator)
//!   1 = amount (TextFieldEditor + validator)
//!   2 = fee tier SelectField (Slow / Normal / Fast / Custom)
//!   3 = custom sat/vB (TextFieldEditor; Bitcoin family only, as is the Custom
//!       tier: the other chains' forms have neither, and the fields below move
//!       up one)
//!   4 = RBF checkbox (BIP-125; Bitcoin only: the other chains' forms have none,
//!       and the field below moves up)
//!   5 = "Review & send" SubmitField
//!
//! Submit pipeline (all network I/O off the UI thread):
//!   1. Validate recipient address per active chain codec.
//!   2. Build `ActiveChain`, run `estimate_fee` + `build_send` → `PreparedSend`.
//!      Shown as `building…  ⠋` spinner.
//!   3. The confirm screen shows the recipient, amount, fee, total, what is
//!      left and the change. Nothing is signed until a `y` pressed after the
//!      keys have been still for a moment; Esc drops the send. A `y` more than
//!      `QUOTE_MAX_AGE` after the send was built builds it again, with the fee
//!      asked anew, and shows it.
//!   4. Sign and broadcast → `TxId` displayed in result pane.
//!      Shown as `broadcasting…  ⠋` spinner.
//!
//! After broadcast: result pane shows TxId.
//! `q` / Esc returns to Accounts. So does the error of a transaction that may
//! have been sent, which leads nowhere else.
//!
//! Tab/Enter are blocked while building or broadcasting so the user cannot
//! double-submit. Text editing in form fields is still allowed during the
//! build phase (the build thread has already captured the values).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool,
    AtomicU32,
    Ordering,
};
use std::sync::mpsc::{
    self,
    Receiver,
};
use std::thread::JoinHandle;
use std::time::{
    Duration,
    Instant,
    SystemTime,
};

use crate::keys;
use anyhow::Result;
use crossterm::event::{
    Event,
    KeyCode,
    KeyEventKind,
    KeyModifiers,
};
use hjkl_editor_tui::form::{
    FormPalette,
    draw_form,
};
use hjkl_form::{
    CheckboxField,
    Field,
    FieldMeta,
    Form,
    FormMode,
    SelectField,
    SubmitField,
    TextFieldEditor,
    Validator,
};
use hjkl_picker::{
    PickerAction,
    PickerEvent,
    PickerLogic,
};
use hodl_chain_bitcoin::{
    NetworkParams as BtcNetworkParams,
    WalletScan,
    check_sendable,
};
use hodl_config::{
    AddressBook,
    Config,
    ConfigError,
    Contact,
    KnownHosts,
};
use hodl_core::{
    Address,
    Amount,
    Cancel,
    CancelOnDrop,
    ChainId,
    FeeRate,
    TxId,
};
use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::{
    Alignment,
    Constraint,
    Direction,
    Layout,
    Rect,
};
use ratatui::style::{
    Color,
    Modifier,
    Style,
};
use ratatui::text::{
    Line,
    Span,
};
use ratatui::widgets::{
    Block,
    Borders,
    Clear,
    Paragraph,
    Wrap,
};
use tracing::debug;

use hodl_wallet::UnlockedWallet;
use hodl_wallet::mnemonic::Seed;

use crate::active_chain::{
    ActiveChain,
    PreparedSend,
    SendOpts,
};
use crate::broadcasts::{
    BroadcastOutcome,
    PendingBroadcast,
};
use crate::events;
use crate::format::{
    format_amount,
    parse_amount,
};
use crate::help::{
    HelpAction,
    HelpOverlay,
};
use crate::idle::IdleTimer;
use crate::retry::{
    self,
    MAX_ATTEMPTS as MAX_SEND_ATTEMPTS,
};
use crate::tofu_overlay::{
    TofuAction,
    TofuOverlay,
    trust_new,
};

mod confirm;

use confirm::{
    Quote,
    draw_confirm,
};

// ── Field indices ──────────────────────────────────────────────────────────

const FIELD_RECIPIENT: usize = 0;
const FIELD_AMOUNT: usize = 1;
const FIELD_FEE_TIER: usize = 2;
/// Only where [`takes_custom_fee`]; elsewhere another field stands here.
const FIELD_CUSTOM_FEE: usize = 3;

const FEE_TIERS: &[&str] = &[
    "Slow (12 blocks)",
    "Normal (6 blocks)",
    "Fast (2 blocks)",
    // Last, as it is left out where no sat/vB rate applies.
    "Custom",
];

/// Whether a send on `chain` can be given a fee rate in sat/vB.
fn takes_custom_fee(chain: ChainId) -> bool {
    use ChainId::*;
    match chain {
        Bitcoin | BitcoinTestnet | Litecoin | Dogecoin | BitcoinCash | Navio => true,
        Ethereum | BscMainnet | Monero => false,
    }
}

/// Whether a send on `chain` can be marked replaceable (BIP-125) to any use.
fn replaces_by_fee(chain: ChainId) -> bool {
    matches!(chain, ChainId::Bitcoin | ChainId::BitcoinTestnet)
}

/// The sat/vB rate typed for a send, `None` for one of the estimated tiers. A
/// rate that would not be used is refused rather than dropped.
fn custom_fee(chain: ChainId, tier: &str, typed: &str) -> std::result::Result<Option<u64>, String> {
    let custom = tier.starts_with("Custom");
    if !takes_custom_fee(chain) {
        return if custom || !typed.is_empty() {
            Err(format!(
                "a custom fee cannot be set on {}",
                chain.display_name()
            ))
        } else {
            Ok(None)
        };
    }
    if !custom {
        return if typed.is_empty() {
            Ok(None)
        } else {
            Err("a custom fee is typed but the fee tier is not Custom: \
                 choose Custom or empty the field"
                .into())
        };
    }
    match typed.parse::<u64>() {
        Ok(v) if v > 0 => Ok(Some(v)),
        _ => Err("invalid custom fee rate".into()),
    }
}

/// Action emitted by the send screen.
#[derive(Debug)]
pub enum SendAction {
    Back,
    Quit,
    /// The idle deadline passed.
    Lock,
}

// ── Validators ─────────────────────────────────────────────────────────────

/// Validate a recipient address for the given chain.
///
/// Per chain:
/// - BTC / BTC-testnet / LTC / Navio: bech32 segwit v0 (P2WPKH) preferred,
///   legacy base58check (P2PKH or P2SH) accepted as fallback.
/// - Navio additionally rejects BLSCT (`nav1…`) addresses with a specific
///   message: hodl cannot yet build the confidential transaction that pays
///   one.
/// - DOGE: base58check P2PKH or P2SH — DOGE never deployed bech32. Signing
///   accepts P2PKH only.
/// - BCH: CashAddr only — BCH replaced base58 P2PKH. This checks the
///   `bitcoincash:` prefix and length; signing accepts P2PKH (`q…`) only.
/// - ETH / BSC: EIP-55 hex.
/// - Monero: not yet implemented.
///
/// The chain crate's `decode_address_to_script` re-validates against the
/// chain's prefix bytes so a wrong-chain address is caught at signing time
/// even if it slips past this front-door check.
pub fn validate_recipient(s: &str, chain: ChainId) -> std::result::Result<(), String> {
    if s.is_empty() {
        return Err("recipient cannot be empty".into());
    }
    use ChainId::*;
    match chain {
        Navio => {
            if hodl_chain_navio::looks_like_address(hodl_chain_navio::MAINNET_HRP, s) {
                return Err(
                    "BLSCT (nav1…) recipients are not supported yet — hodl cannot build \
                     confidential Navio transactions. Use a transparent nv1… address."
                        .into(),
                );
            }
            validate_for_chain(s, &BtcNetworkParams::NAVIO_MAINNET)
        }
        Bitcoin => validate_for_chain(s, &BtcNetworkParams::BITCOIN_MAINNET),
        BitcoinTestnet => validate_for_chain(s, &BtcNetworkParams::BITCOIN_TESTNET),
        Litecoin => validate_for_chain(s, &BtcNetworkParams::LITECOIN_MAINNET),
        // Dogecoin: base58 only — DOGE never deployed bech32.
        Dogecoin => validate_base58_for_chain(s, &BtcNetworkParams::DOGECOIN_MAINNET),
        BitcoinCash => {
            if !s.starts_with("bitcoincash:") {
                return Err("BCH recipient must be CashAddr (bitcoincash:q…)".into());
            }
            // Quick shape check; full polymod verify happens at sign time.
            if s.len() < 14 {
                return Err("BCH CashAddr too short".into());
            }
            Ok(())
        }
        Ethereum | BscMainnet => hodl_chain_ethereum::address::from_str_normalized(s)
            .map(|_| ())
            .map_err(|e| e.to_string()),
        Monero => Err("Monero send not implemented".into()),
    }
}

/// Accept an address for `params`' chain: bech32 segwit v0, or legacy
/// base58check P2PKH / P2SH.
///
/// Both halves check chain identity — the bech32 HRP, or the base58 version
/// byte — mirroring `decode_address_to_script`, which enforces the same rules
/// at signing time. This is the front door, so the user hears about a
/// wrong-chain address before filling in an amount rather than after.
fn validate_for_chain(s: &str, params: &BtcNetworkParams) -> std::result::Result<(), String> {
    if let Ok((got_hrp, ver, prog)) = bech32::segwit::decode(s) {
        if !got_hrp.as_str().eq_ignore_ascii_case(params.bech32_hrp) {
            return Err(format!(
                "address is for another chain (prefix '{}', expected '{}')",
                got_hrp.as_str(),
                params.bech32_hrp
            ));
        }
        return if ver == bech32::segwit::VERSION_0 && prog.len() == 20 {
            Ok(())
        } else {
            Err("address is not a P2WPKH bech32 (witness v0, 20-byte program)".into())
        };
    }
    validate_base58_for_chain(s, params)
}

/// Validate a base58check address against this chain's P2PKH / P2SH version
/// bytes.
fn validate_base58_for_chain(
    s: &str,
    params: &BtcNetworkParams,
) -> std::result::Result<(), String> {
    let decoded = validate_base58_shape(s)?;
    if decoded[0] == params.p2pkh_prefix || decoded[0] == params.p2sh_prefix {
        Ok(())
    } else {
        Err(format!(
            "address is for another chain (version byte 0x{:02x}, expected 0x{:02x} or 0x{:02x})",
            decoded[0], params.p2pkh_prefix, params.p2sh_prefix
        ))
    }
}

/// Validate a base58check-encoded address shape (21 bytes after decode).
fn validate_base58_shape(s: &str) -> std::result::Result<Vec<u8>, String> {
    let decoded = bs58::decode(s)
        .with_check(None)
        .into_vec()
        .map_err(|e| format!("base58 decode: {e}"))?;
    if decoded.len() != 21 {
        return Err(format!(
            "P2PKH address must decode to 21 bytes (got {})",
            decoded.len()
        ));
    }
    Ok(decoded)
}

/// Validate an amount of a coin with `decimals` places: a positive decimal
/// number with no more places than that.
pub fn validate_amount(s: &str, decimals: u32) -> std::result::Result<(), String> {
    parse_amount(s, decimals).map(drop)
}

/// Validate a custom sat/vB rate: positive integer.
pub fn validate_custom_fee(s: &str) -> std::result::Result<(), String> {
    match s.parse::<u64>() {
        Ok(v) if v > 0 => Ok(()),
        Ok(_) => Err("fee rate must be > 0 sat/vB".into()),
        Err(_) => Err(format!("'{s}' is not a valid integer sat/vB")),
    }
}

fn mk_validator<F>(f: F) -> Validator
where
    F: Fn(&str) -> std::result::Result<(), String> + Send + 'static,
{
    Box::new(f)
}

// ── What the build thread makes and the broadcast thread takes ─────────────

/// Everything the broadcast thread needs, after the user confirms.
struct BroadcastPayload {
    chain: ChainId,
    config: Config,
    /// Wiped as it is dropped, whatever ends the thread.
    seed: Seed,
    account: u32,
    send_params: hodl_core::SendParams,
    prepared: PreparedSend,
    known_hosts: Arc<Mutex<KnownHosts>>,
    data_root: PathBuf,
}

// ── State machine ──────────────────────────────────────────────────────────

/// Outcome of one send attempt (build or broadcast). Parallel to
/// `retry::AttemptResult` but carries a success value `T` on `Done` so the
/// send threads can return their result by value rather than via a channel.
enum SendAttempt<T> {
    /// Attempt succeeded; carry the result.
    Done(T),
    /// Non-retryable error; stop immediately.
    Fatal(String),
    /// Retryable error; outer loop will try again.
    Retry(String),
    /// TOFU cert mismatch — not retryable; surface the remediation overlay.
    TofuMismatch {
        host: String,
        pinned: String,
        presented: String,
    },
}

/// Typed result returned by the build worker thread over its channel.
enum BuildOutcome {
    Ok(Box<Quote>),
    Err(String),
    TofuMismatch {
        host: String,
        pinned: String,
        presented: String,
    },
}

enum Phase {
    Form,
    /// Off-thread: estimate_fee + build_send. Carries the channel and an
    /// atomic attempt counter updated by the worker on each retry.
    Building(Receiver<BuildOutcome>, Arc<AtomicU32>),
    /// Built, and waiting for the user's yes.
    Confirm {
        quote: Box<Quote>,
        /// Since when no key has been pressed with all of it on screen; `None`
        /// while it has not been drawn whole.
        quiet_since: Option<Instant>,
    },
    /// Off-thread: sign_and_broadcast.
    Broadcasting(PendingBroadcast),
    /// Broadcast succeeded; hold TxId string.
    Result(String),
    /// Submit failed with nothing sent; error message.
    Error(String),
    /// A broadcast failed that a server may have taken. The form is not offered
    /// again, so that the send is not made twice.
    MaybeSent(String),
    /// TOFU cert mismatch detected — show remediation overlay.
    TofuPrompt {
        overlay: TofuOverlay,
        /// Of the broadcast the mismatch stopped, if it was one: it stays
        /// whatever the user answers.
        warning: Option<String>,
        /// Whether that broadcast's transaction may have been sent.
        maybe_sent: bool,
    },
}

pub struct SendState {
    chain: ChainId,
    account: u32,
    total_balance_sats: u64,
    form: Form,
    phase: Phase,
    config: Config,
    known_hosts: Arc<Mutex<KnownHosts>>,
    data_root: PathBuf,
    /// The contacts, or why they could not be read.
    book: Result<AddressBook, ConfigError>,
    book_picker: Option<hjkl_picker::Picker>,
    flash: Option<String>,
    /// The quote on screen replaces one that had grown old.
    requoted: bool,
    /// How the last broadcast ended, for as long as this screen says so.
    report: Option<String>,
    /// The finished scan of this account, for a build not to walk it again.
    known: Option<Arc<WalletScan>>,
    /// Stops the build thread when the screen is left, so it does not go on
    /// connecting. A broadcast has a flag of its own.
    cancel: CancelOnDrop,
}

impl SendState {
    pub fn new(
        chain: ChainId,
        account: u32,
        total_balance_sats: u64,
        config: Config,
        known_hosts: Arc<Mutex<KnownHosts>>,
        data_root: PathBuf,
    ) -> Self {
        let book_path =
            AddressBook::default_path().unwrap_or_else(|_| data_root.join("address_book.toml"));
        let book = AddressBook::load(&book_path);
        Self::with_book(
            chain,
            account,
            total_balance_sats,
            config,
            known_hosts,
            data_root,
            book,
        )
    }

    /// Have the builds of this send draw on `scan`, a finished one of this
    /// account.
    pub(crate) fn reuse_scan(&mut self, scan: Option<Arc<WalletScan>>) {
        self.known = scan;
    }

    fn with_book(
        chain: ChainId,
        account: u32,
        total_balance_sats: u64,
        config: Config,
        known_hosts: Arc<Mutex<KnownHosts>>,
        data_root: PathBuf,
        book: Result<AddressBook, ConfigError>,
    ) -> Self {
        let form = make_send_form(chain, total_balance_sats);
        let flash = book.as_ref().err().map(|e| {
            tracing::warn!("address book: {e}");
            book_error(e)
        });
        Self {
            chain,
            account,
            total_balance_sats,
            form,
            phase: Phase::Form,
            config,
            known_hosts,
            data_root,
            book,
            book_picker: None,
            flash,
            requoted: false,
            report: None,
            known: None,
            cancel: CancelOnDrop::default(),
        }
    }

    #[cfg(test)]
    fn new_with_book(chain: ChainId, total_balance_sats: u64, book: AddressBook) -> Self {
        Self::with_book(
            chain,
            0,
            total_balance_sats,
            Config::default(),
            Arc::new(Mutex::new(KnownHosts::default())),
            PathBuf::from("/tmp"),
            Ok(book),
        )
    }

    /// Open the address-book picker filtered to contacts matching `self.chain`.
    /// Sets `self.flash` and returns without opening if no matching contacts exist.
    fn open_book_picker(&mut self) {
        let book = match &self.book {
            Ok(book) => book,
            Err(e) => {
                self.flash = Some(book_error(e));
                return;
            }
        };
        let contacts: Vec<Contact> = book
            .entries
            .iter()
            .filter(|c| c.chain == self.chain)
            .cloned()
            .collect();
        if contacts.is_empty() {
            self.flash = Some(format!("no contacts for {}", self.chain.display_name()));
            return;
        }
        self.flash = None;
        let source = ContactPickerSource { contacts };
        self.book_picker = Some(hjkl_picker::Picker::new(Box::new(source)));
    }

    /// Route a key event into the open book picker. Returns `true` if the picker
    /// handled the key and the caller should skip normal form handling.
    fn handle_book_picker_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        let Some(picker) = &mut self.book_picker else {
            return false;
        };
        match keys::picker_key(picker, key) {
            PickerEvent::Cancel => {
                self.book_picker = None;
            }
            PickerEvent::Select(PickerAction::Custom(payload)) => {
                let addr = payload.downcast::<String>().map(|a| *a).unwrap_or_default();
                if let Some(Field::SingleLineText(f)) = self.form.fields.get_mut(FIELD_RECIPIENT) {
                    f.set_text(&addr);
                }
                self.book_picker = None;
            }
            PickerEvent::Select(_) | PickerEvent::None => {
                if let Some(p) = &mut self.book_picker {
                    p.refresh();
                }
            }
        }
        true
    }

    fn field_text(&self, idx: usize) -> String {
        match self.form.fields.get(idx) {
            Some(Field::SingleLineText(f)) => f.text(),
            _ => String::new(),
        }
    }

    fn selected_tier(&self) -> Option<&str> {
        match self.form.fields.get(FIELD_FEE_TIER) {
            Some(Field::Select(s)) => s.selected(),
            _ => None,
        }
    }

    fn fee_target_blocks(&self) -> u32 {
        match self.selected_tier().unwrap_or("Normal") {
            t if t.starts_with("Slow") => 12,
            t if t.starts_with("Fast") => 2,
            _ => 6,
        }
    }

    fn rbf_checked(&self) -> bool {
        self.form
            .fields
            .iter()
            .any(|f| matches!(f, Field::Checkbox(c) if c.value))
    }

    /// `true` while a background operation is in flight.
    pub fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Building(_, _) | Phase::Broadcasting(_))
    }

    /// Answer the TOFU prompt.
    fn handle_tofu_key(&mut self, key: crossterm::event::KeyEvent) {
        let Phase::TofuPrompt {
            overlay,
            warning,
            maybe_sent,
        } = &mut self.phase
        else {
            return;
        };
        let action = overlay.handle_key(key);
        if matches!(action, TofuAction::Nav | TofuAction::None) {
            return;
        }
        let host = overlay.host().to_string();
        let presented = overlay.presented().to_string();
        let warning = warning.take();
        let maybe_sent = *maybe_sent;
        let ended: fn(String) -> Phase = if maybe_sent {
            Phase::MaybeSent
        } else {
            Phase::Error
        };
        if action == TofuAction::TrustNew {
            let unsaved = trust_new(&self.known_hosts, &self.data_root, &host, &presented);
            // No retry is offered for a transaction that may have been sent.
            let retry = if maybe_sent {
                ""
            } else {
                "; press Enter to retry"
            };
            self.phase = match warning {
                // No form to show the flash: a pin that was not saved is told
                // here.
                Some(message) if maybe_sent => Phase::MaybeSent(match &unsaved {
                    Some(why) => format!("{message} {why}"),
                    None => message,
                }),
                _ => Phase::Form,
            };
            self.flash = Some(unsaved.unwrap_or_else(|| format!("pin updated for {host}{retry}")));
            if matches!(self.phase, Phase::Form) {
                self.report = None;
            }
        } else {
            self.phase = ended(warning.unwrap_or_else(|| "TOFU mismatch — see logs".into()));
        }
    }

    #[cfg(test)]
    pub(crate) fn set_broadcast(&mut self, broadcast: PendingBroadcast) {
        self.phase = Phase::Broadcasting(broadcast);
    }

    /// How a broadcast ended, if this screen still says so: for the caller to
    /// tell once a lock takes the screen away.
    pub fn take_report(&mut self) -> Option<String> {
        self.report.take()
    }

    /// The broadcast in progress, for the caller to follow once this screen is
    /// left.
    pub fn take_broadcast(&mut self) -> Option<PendingBroadcast> {
        match std::mem::replace(&mut self.phase, Phase::Form) {
            Phase::Broadcasting(broadcast) => Some(broadcast),
            other => {
                self.phase = other;
                None
            }
        }
    }

    /// Poll in-flight channels. Returns `true` if the phase changed.
    pub fn poll(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;
        match &mut self.phase {
            Phase::Building(rx, _attempt) => match rx.try_recv() {
                Ok(BuildOutcome::Ok(quote)) => {
                    self.phase = Phase::Confirm {
                        quote,
                        quiet_since: None,
                    };
                    true
                }
                Ok(BuildOutcome::Err(msg)) => {
                    self.phase = Phase::Error(msg);
                    true
                }
                Ok(BuildOutcome::TofuMismatch {
                    host,
                    pinned,
                    presented,
                }) => {
                    self.phase = Phase::TofuPrompt {
                        overlay: TofuOverlay::new(host, pinned, presented),
                        warning: None,
                        maybe_sent: false,
                    };
                    true
                }
                Err(TryRecvError::Disconnected) => {
                    self.phase = Phase::Error("build thread panicked — try again".into());
                    true
                }
                Err(TryRecvError::Empty) => false,
            },
            Phase::Broadcasting(broadcast) => {
                let outcome = match broadcast.rx.try_recv() {
                    Err(TryRecvError::Empty) => return false,
                    outcome => outcome.ok(),
                };
                let report = broadcast.report(outcome.as_ref());
                let maybe_sent = broadcast.may_have_been_sent();
                self.report = Some(report.clone());
                self.phase = match outcome {
                    Some(BroadcastOutcome::Ok(txid)) => Phase::Result(txid),
                    Some(BroadcastOutcome::TofuMismatch {
                        host,
                        pinned,
                        presented,
                    }) => Phase::TofuPrompt {
                        overlay: TofuOverlay::new(host, pinned, presented),
                        warning: Some(report),
                        maybe_sent,
                    },
                    _ if maybe_sent => Phase::MaybeSent(report),
                    _ => Phase::Error(report),
                };
                true
            }
            _ => false,
        }
    }

    /// Keybind reference for the contextual help overlay.
    /// Mode-aware: form-input binds when in Insert mode, navigation binds otherwise.
    ///
    /// `F1` is used as the help trigger instead of `?` so `?` can still be typed
    /// in form fields while in Insert mode.
    pub fn help_lines(&self) -> Vec<(String, String)> {
        match &self.phase {
            Phase::Form => {
                if self.form.mode == FormMode::Insert {
                    vec![
                        ("Esc".into(), "Return to Normal mode".into()),
                        ("F1".into(), "Show this help".into()),
                    ]
                } else {
                    vec![
                        ("i".into(), "Enter Insert mode to edit field".into()),
                        ("Tab / j / k".into(), "Move focus between fields".into()),
                        ("h / l".into(), "Cycle select/checkbox options".into()),
                        ("Ctrl+B".into(), "Pick from address book".into()),
                        ("Enter".into(), "Submit (on Review & send field)".into()),
                        ("Esc".into(), "Back to accounts".into()),
                        ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
                        ("F1".into(), "Show this help".into()),
                    ]
                }
            }
            Phase::Building(_, _) | Phase::Broadcasting(_) | Phase::TofuPrompt { .. } => {
                vec![
                    ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
                    ("F1".into(), "Show this help".into()),
                ]
            }
            Phase::Confirm { .. } => vec![
                ("y".into(), "Sign and send what is shown".into()),
                ("Esc / n".into(), "Back to the form".into()),
                ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
                ("F1".into(), "Show this help".into()),
            ],
            Phase::Result(_) => vec![
                ("Enter / q / Esc".into(), "Return to accounts".into()),
                ("F1".into(), "Show this help".into()),
            ],
            Phase::MaybeSent(_) => vec![
                ("q / Esc".into(), "Back to accounts".into()),
                ("F1".into(), "Show this help".into()),
            ],
            Phase::Error(_) => vec![
                ("q / Esc".into(), "Back to accounts".into()),
                ("any other".into(), "Clear error, return to form".into()),
                ("F1".into(), "Show this help".into()),
            ],
        }
    }

    /// Answer a screen that ends a send: the result or an error. Returns what
    /// to do if that leaves the Send screen.
    fn handle_ended_key(&mut self, code: KeyCode) -> Option<SendAction> {
        let leaves = match self.phase {
            Phase::Result(_) => matches!(code, KeyCode::Enter | KeyCode::Char('q') | KeyCode::Esc),
            Phase::Error(_) | Phase::MaybeSent(_) => {
                matches!(code, KeyCode::Char('q') | KeyCode::Esc)
            }
            _ => false,
        };
        if leaves {
            return Some(SendAction::Back);
        }
        // Nothing was sent: any other key goes back to the form.
        if matches!(self.phase, Phase::Error(_)) {
            self.phase = Phase::Form;
            self.report = None;
        }
        None
    }

    /// Validate inputs and spawn the build thread. Transitions to
    /// `Phase::Building` on success, `Phase::Error` on validation failure.
    fn start_build(&mut self, seed: &[u8; 64]) {
        let recipient_str = self.field_text(FIELD_RECIPIENT);
        if let Err(e) = validate_recipient(&recipient_str, self.chain) {
            self.phase = Phase::Error(format!("recipient: {e}"));
            return;
        }

        let amount_str = self.field_text(FIELD_AMOUNT);
        let amount_atoms = match parse_amount(&amount_str, self.chain.decimals()) {
            Ok(atoms) => atoms,
            Err(e) => {
                self.phase = Phase::Error(format!("amount: {e}"));
                return;
            }
        };

        if amount_atoms > u128::from(self.total_balance_sats) {
            self.phase = Phase::Error(format!(
                "amount exceeds balance ({} available)",
                format_amount(self.total_balance_sats, self.chain)
            ));
            return;
        }

        let typed = self.field_text(FIELD_CUSTOM_FEE);
        let tier = self.selected_tier().unwrap_or_default();
        let custom_fee_sats = match custom_fee(self.chain, tier, &typed) {
            Ok(fee) => fee,
            Err(e) => {
                self.phase = Phase::Error(e);
                return;
            }
        };

        let chain = self.chain;
        let config = self.config.clone();
        // The worker's one copy, wiped as it is dropped.
        let seed = Seed::copy_of(seed);
        let account = self.account;
        let fee_target = self.fee_target_blocks();
        let rbf = self.rbf_checked();
        let chain_cfg = config.chains.get(&chain).cloned().unwrap_or_default();
        let to_addr = Address::new(recipient_str, chain);
        let amount = Amount::from_atoms(amount_atoms, chain);
        let send_params = hodl_core::SendParams {
            from: Address::new(String::new(), chain),
            to: to_addr,
            amount,
            fee: FeeRate::SatsPerVbyte { sats: 1, chain }, // placeholder; overwritten in thread
        };
        let known_hosts = Arc::clone(&self.known_hosts);
        let data_root = self.data_root.clone();
        let cancel = self.cancel.0.clone();
        let known = self.known.clone();

        let (tx, rx) = mpsc::channel();
        let build_attempt = Arc::new(AtomicU32::new(1));
        let build_attempt_worker = Arc::clone(&build_attempt);
        std::thread::spawn(move || {
            let result = build_thread(
                chain,
                &config,
                seed.as_bytes(),
                account,
                send_params,
                fee_target,
                custom_fee_sats,
                rbf,
                chain_cfg.gap_limit,
                known.as_deref(),
                &known_hosts,
                &data_root,
                &cancel,
                build_attempt_worker,
            );
            // Wiped on every exit path, a panic included.
            drop(seed);
            let _ = tx.send(result);
        });

        self.phase = Phase::Building(rx, build_attempt);
    }
}

// ── Worker functions ────────────────────────────────────────────────────────

/// Build thread: open chain, estimate fee, build_send. Returns a `BuildOutcome`.
/// Retries up to `MAX_SEND_ATTEMPTS` times on transient network errors.
/// A TOFU mismatch exits immediately (no retry) and returns `TofuMismatch`.
///
/// The seed reference stays live across build retries. The caller owns the copy
/// and wipes it.
#[allow(clippy::too_many_arguments)]
fn build_thread(
    chain: ChainId,
    config: &Config,
    seed: &[u8; 64],
    account: u32,
    send_params: hodl_core::SendParams,
    fee_target: u32,
    custom_fee_sats: Option<u64>,
    rbf: bool,
    gap_limit: u32,
    known: Option<&WalletScan>,
    known_hosts: &Arc<Mutex<KnownHosts>>,
    data_root: &std::path::Path,
    cancel: &Cancel,
    attempt_counter: Arc<AtomicU32>,
) -> BuildOutcome {
    debug!("build_thread for chain {:?}", chain);

    for attempt in 1..=MAX_SEND_ATTEMPTS {
        attempt_counter.store(attempt, Ordering::Relaxed);
        match try_build_once(
            chain,
            config,
            seed,
            account,
            send_params.clone(),
            fee_target,
            custom_fee_sats,
            rbf,
            gap_limit,
            known,
            known_hosts,
            data_root,
            cancel,
        ) {
            SendAttempt::Done(quote) => return BuildOutcome::Ok(Box::new(quote)),
            SendAttempt::Fatal(msg) => return BuildOutcome::Err(msg),
            SendAttempt::TofuMismatch {
                host,
                pinned,
                presented,
            } => {
                // Security signal — propagate as typed outcome so the UI can
                // surface the remediation overlay.
                return BuildOutcome::TofuMismatch {
                    host,
                    pinned,
                    presented,
                };
            }
            SendAttempt::Retry(reason) => {
                debug!("build attempt {attempt} failed: {reason}; retrying");
                if attempt == MAX_SEND_ATTEMPTS {
                    return BuildOutcome::Err(format!(
                        "all {MAX_SEND_ATTEMPTS} endpoints failed — last: {reason}"
                    ));
                }
            }
        }
    }
    unreachable!("loop always returns before exhausting attempts")
}

/// One attempt at building a transaction. Never retries internally.
#[allow(clippy::too_many_arguments)]
fn try_build_once(
    chain: ChainId,
    config: &Config,
    seed: &[u8; 64],
    account: u32,
    mut send_params: hodl_core::SendParams,
    fee_target: u32,
    custom_fee_sats: Option<u64>,
    rbf: bool,
    gap_limit: u32,
    known: Option<&WalletScan>,
    known_hosts: &Arc<Mutex<KnownHosts>>,
    data_root: &std::path::Path,
    cancel: &Cancel,
) -> SendAttempt<Quote> {
    // Before connecting, so that no server is asked about a send that cannot be.
    if let Err(e) = check_sendable(chain) {
        return send_classify(chain, "build", e);
    }

    let active = match ActiveChain::from_chain_id(chain, config, known_hosts, data_root, cancel) {
        Ok(a) => a,
        Err(e) => return send_classify(chain, "connect", e),
    };

    let fee_rate = if let Some(sats) = custom_fee_sats {
        FeeRate::SatsPerVbyte { sats, chain }
    } else {
        debug!("estimating fee for {fee_target} blocks on {chain:?}");
        match active.estimate_fee(fee_target) {
            Ok(r) => r,
            Err(e) => return send_classify(chain, "fee estimate", e),
        }
    };

    send_params.fee = fee_rate;
    // A node is asked about the sender: the account's own first address.
    send_params.from = match active.derive(seed, account, 0) {
        Ok(address) => address,
        Err(e) => return send_classify(chain, "derive", e),
    };

    debug!("build_send for account {account} on {chain:?}");
    let opts = SendOpts { rbf, gap_limit };
    match active.build_send(seed, account, &send_params, opts, known) {
        Ok((prepared, summary)) => SendAttempt::Done(Quote {
            send_params,
            prepared,
            summary,
            // The wait for a yes starts here, however long the build took.
            built: SystemTime::now(),
        }),
        Err(e) => send_classify(chain, "build", e),
    }
}

/// Start the broadcast thread of a built transaction.
fn start_broadcast(payload: BroadcastPayload) -> PendingBroadcast {
    let (tx, rx) = mpsc::channel();
    let chain = payload.chain;
    let attempt = Arc::new(AtomicU32::new(1));
    let attempt_worker = Arc::clone(&attempt);
    let cancel = Cancel::default();
    let cancel_worker = cancel.clone();
    let signed = Arc::new(OnceLock::new());
    let signed_worker = Arc::clone(&signed);
    std::thread::spawn(move || {
        let result = broadcast_thread(payload, &cancel_worker, attempt_worker, &signed_worker);
        let _ = tx.send(result);
    });
    PendingBroadcast {
        chain,
        rx,
        attempt,
        cancel,
        signed,
    }
}

/// Broadcast thread: sign **once**, then broadcast with retry.
/// Returns a `BroadcastOutcome` (Ok with TxId, Err with message, or TofuMismatch).
///
/// The signing step is deterministic and local (no network), so it runs
/// outside the retry loop: the seed is dropped as soon as it has ended, and
/// the resulting `SignedTx` (raw bytes, `Clone`-able) is what we re-submit
/// against alternate endpoints on broadcast failure.
///
/// Connect or broadcast errors classified as retryable trigger a fresh
/// `ActiveChain::from_chain_id` (which re-shuffles endpoints) up to
/// `MAX_SEND_ATTEMPTS` times. The signed bytes are reused — re-signing on
/// retry would waste CPU and would not change the tx (deterministic).
///
/// `payload.seed` is wiped on **every** exit path: dropped once signing is over,
/// or with `payload` on an exit before that.
fn broadcast_thread(
    payload: BroadcastPayload,
    cancel: &Cancel,
    attempt_counter: Arc<AtomicU32>,
    signed_id: &OnceLock<TxId>,
) -> BroadcastOutcome {
    debug!("broadcast_thread for chain {:?}", payload.chain);

    // ── Phase 1: connect once + sign locally ────────────────────────────────
    //
    // Signing needs `&self` on the BitcoinChain/EthereumChain wrapper, so
    // we have to build an ActiveChain to sign. The connection that ships
    // with it is then thrown away — broadcasting will reconnect anyway so
    // each attempt picks a fresh server via `try_endpoints`.
    attempt_counter.store(1, Ordering::Relaxed);
    let signing_chain = match ActiveChain::from_chain_id(
        payload.chain,
        &payload.config,
        &payload.known_hosts,
        &payload.data_root,
        cancel,
    ) {
        Ok(a) => a,
        Err(e) => {
            return match send_classify::<()>(payload.chain, "connect", e) {
                SendAttempt::Done(_) => unreachable!(),
                SendAttempt::Fatal(msg) | SendAttempt::Retry(msg) => BroadcastOutcome::Err(msg),
                SendAttempt::TofuMismatch {
                    host,
                    pinned,
                    presented,
                } => BroadcastOutcome::TofuMismatch {
                    host,
                    pinned,
                    presented,
                },
            };
        }
    };

    let signed = signing_chain.sign_only(
        payload.seed.as_bytes(),
        payload.account,
        &payload.send_params,
        payload.prepared,
    );
    // Not needed past signing, so the broadcast retry loop never holds it.
    drop(payload.seed);
    let signed = match signed {
        Ok(s) => s,
        Err(e) => {
            // Sign failures are always fatal — re-trying with a different
            // server won't change the result (signing is local and
            // deterministic).
            return BroadcastOutcome::Err(format!("{}: sign: {e}", payload.chain.display_name()));
        }
    };
    // Set before anything is sent: from here a failure names the transaction
    // and says that it may have been sent.
    match signing_chain.tx_id(&signed) {
        // Set here only.
        Ok(id) => {
            let _ = signed_id.set(id);
        }
        Err(e) => {
            return BroadcastOutcome::Err(format!("{}: {e}", payload.chain.display_name()));
        }
    }
    drop(signing_chain);

    // ── Phase 2: broadcast with retry against fresh endpoints ───────────────
    let mut last_reason: Option<String> = None;
    for attempt in 1..=MAX_SEND_ATTEMPTS {
        attempt_counter.store(attempt, Ordering::Relaxed);
        let active = match ActiveChain::from_chain_id(
            payload.chain,
            &payload.config,
            &payload.known_hosts,
            &payload.data_root,
            cancel,
        ) {
            Ok(a) => a,
            Err(e) => match send_classify::<()>(payload.chain, "connect", e) {
                SendAttempt::Done(_) => unreachable!(),
                SendAttempt::Fatal(msg) => return BroadcastOutcome::Err(msg),
                SendAttempt::Retry(reason) => {
                    debug!("broadcast attempt {attempt} connect failed: {reason}");
                    last_reason = Some(reason);
                    continue;
                }
                SendAttempt::TofuMismatch {
                    host,
                    pinned,
                    presented,
                } => {
                    return BroadcastOutcome::TofuMismatch {
                        host,
                        pinned,
                        presented,
                    };
                }
            },
        };

        match active.broadcast_only(signed.clone()) {
            Ok(txid) => return BroadcastOutcome::Ok(txid.0),
            Err(e) => match send_classify::<()>(payload.chain, "broadcast", e) {
                SendAttempt::Done(_) => unreachable!(),
                SendAttempt::Fatal(msg) => return BroadcastOutcome::Err(msg),
                SendAttempt::Retry(reason) => {
                    debug!("broadcast attempt {attempt} failed: {reason}");
                    last_reason = Some(reason);
                }
                SendAttempt::TofuMismatch {
                    host,
                    pinned,
                    presented,
                } => {
                    return BroadcastOutcome::TofuMismatch {
                        host,
                        pinned,
                        presented,
                    };
                }
            },
        }
    }
    let reason = last_reason.unwrap_or_else(|| "no detail".into());
    BroadcastOutcome::Err(format!(
        "all {MAX_SEND_ATTEMPTS} endpoints failed — last: {reason}"
    ))
}

/// Classify a `hodl_core::Error` for a send attempt (build or connect stage).
fn send_classify<T>(chain: ChainId, stage: &str, e: hodl_core::error::Error) -> SendAttempt<T> {
    match retry::classify(chain, stage, e) {
        crate::retry::AttemptResult::Done => unreachable!(),
        crate::retry::AttemptResult::Fatal(msg) => SendAttempt::Fatal(msg),
        crate::retry::AttemptResult::Retry(msg) => SendAttempt::Retry(msg),
        crate::retry::AttemptResult::TofuMismatch {
            host,
            pinned,
            presented,
        } => SendAttempt::TofuMismatch {
            host,
            pinned,
            presented,
        },
    }
}

fn book_error(e: &ConfigError) -> String {
    format!("address book could not be read: {e}")
}

// ── Form builder ───────────────────────────────────────────────────────────

fn make_send_form(chain: ChainId, balance_atoms: u64) -> Form {
    let mut recipient_field = TextFieldEditor::with_meta(
        FieldMeta::new("recipient address")
            .required(true)
            .placeholder(recipient_placeholder(chain)),
        1,
    );
    // Inline form validator; closes over chain. Authoritative check is in start_build.
    recipient_field.validator = Some(mk_validator(move |s| validate_recipient(s, chain)));

    let amount_placeholder = format!("0.0 (max {})", format_amount(balance_atoms, chain));
    let mut amount_field = TextFieldEditor::with_meta(
        FieldMeta::new(format!("amount ({})", chain.ticker()))
            .required(true)
            .placeholder(amount_placeholder),
        1,
    );
    let decimals = chain.decimals();
    amount_field.validator = Some(mk_validator(move |s| validate_amount(s, decimals)));

    let custom = takes_custom_fee(chain);
    let tiers = if custom {
        FEE_TIERS
    } else {
        &FEE_TIERS[..FEE_TIERS.len() - 1]
    };

    let mut form = Form::new()
        .with_title(format!("Send {}", chain.display_name()))
        .with_field(Field::SingleLineText(recipient_field))
        .with_field(Field::SingleLineText(amount_field))
        .with_field(Field::Select(SelectField::new(
            FieldMeta::new("fee tier"),
            tiers.iter().map(|s| s.to_string()).collect(),
        )));
    if custom {
        let mut field =
            TextFieldEditor::with_meta(FieldMeta::new("custom fee (sat/vB)").placeholder("10"), 1);
        field.validator = Some(mk_validator(validate_custom_fee));
        form = form.with_field(Field::SingleLineText(field));
    }
    if replaces_by_fee(chain) {
        form = form.with_field(Field::Checkbox(CheckboxField::new(FieldMeta::new(
            "RBF (replace-by-fee)",
        ))));
    }
    form.with_field(Field::Submit(SubmitField::new(FieldMeta::new(
        "Review & send",
    ))))
}

fn recipient_placeholder(chain: ChainId) -> &'static str {
    use ChainId::*;
    match chain {
        Bitcoin | BitcoinTestnet => "bc1q…",
        Litecoin => "ltc1q…",
        Dogecoin => "D…",
        BitcoinCash => "bitcoincash:q…",
        Navio => "nv1q…",
        Ethereum | BscMainnet => "0x…",
        Monero => "4…",
    }
}

// ── Event loop ─────────────────────────────────────────────────────────────

pub fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    state: &mut SendState,
    wallet: &UnlockedWallet,
    idle: &mut IdleTimer,
) -> Result<SendAction>
where
    B::Error: Send + Sync + 'static,
{
    let mut help_overlay: Option<HelpOverlay> = None;

    loop {
        // Drain in-flight channel events first so phase/spinner state is
        // current before we render.
        if state.poll() && matches!(state.phase, Phase::Confirm { .. }) {
            // Keys typed before the confirm screen was up do not answer it.
            while events::poll(Duration::ZERO)? {
                events::read()?;
            }
        }

        // After the poll, so that a broadcast that has ended is on record.
        if idle.expired() {
            return Ok(SendAction::Lock);
        }

        // Single render per iteration — covers both the timeout (spinner
        // animation) and post-event (form echo) paths uniformly.
        terminal.draw(|f| {
            let area = f.area();
            draw(f, state);
            if let Some(ref mut overlay) = help_overlay {
                overlay.draw(f, area);
            }
        })?;

        // Short timeout while busy so spinner animates; idle otherwise.
        let wait = if state.is_busy() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(250)
        };

        if !events::poll(wait)? {
            continue;
        }

        let event = events::read()?;
        // Before the key is looked at: a `y` read too late sends nothing.
        if !idle.admits(&event) {
            return Ok(SendAction::Lock);
        }
        match event {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                if k.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('d'))
                {
                    return Ok(SendAction::Quit);
                }

                // Overlay absorbs all keys when open.
                if let Some(ref mut overlay) = help_overlay {
                    state.note_key(Instant::now());
                    if overlay.handle_key(k) == HelpAction::Close {
                        help_overlay = None;
                    }
                    continue;
                }

                // F1 opens the help overlay from any phase/mode.
                if k.code == KeyCode::F(1) {
                    state.note_key(Instant::now());
                    help_overlay = Some(HelpOverlay::new("Send", state.help_lines()));
                    continue;
                }

                // TOFU prompt: route keys to the overlay, handle resolution.
                if matches!(state.phase, Phase::TofuPrompt { .. }) {
                    state.handle_tofu_key(k);
                    continue;
                }

                if matches!(state.phase, Phase::Confirm { .. }) {
                    state.handle_confirm_key(k, wallet.seed().as_bytes(), Instant::now());
                    continue;
                }

                if matches!(
                    state.phase,
                    Phase::Result(_) | Phase::Error(_) | Phase::MaybeSent(_)
                ) {
                    if let Some(action) = state.handle_ended_key(k.code) {
                        return Ok(action);
                    }
                    continue;
                }

                // While building or broadcasting: block Tab/Enter (no double-submit);
                // allow text editing and Esc-to-Normal so user can still type.
                if state.is_busy() {
                    // Only allow Esc to return to Normal mode (cosmetic).
                    if k.code == KeyCode::Esc {
                        keys::form_key(&mut state.form, k);
                    }
                    continue;
                }

                if k.code == KeyCode::Esc && state.form.mode == FormMode::Normal {
                    return Ok(SendAction::Back);
                }

                if k.code == KeyCode::Enter && state.form.mode == FormMode::Normal {
                    let focused_is_submit = matches!(
                        state.form.fields.get(state.form.focused()),
                        Some(Field::Submit(_))
                    );
                    if focused_is_submit {
                        state.requoted = false;
                        state.start_build(wallet.seed().as_bytes());
                        continue;
                    }
                }

                // Picker open: route all keys through picker, skip form.
                if state.book_picker.is_some() {
                    state.handle_book_picker_key(k);
                    continue;
                }

                // Ctrl+B in Normal mode on the recipient field opens the picker.
                if k.modifiers.contains(KeyModifiers::CONTROL)
                    && k.code == KeyCode::Char('b')
                    && state.form.mode == FormMode::Normal
                    && state.form.focused() == FIELD_RECIPIENT
                    && matches!(state.phase, Phase::Form)
                {
                    state.open_book_picker();
                    continue;
                }

                keys::form_key(&mut state.form, k);
            }
            // A repeat or a release is a key that is not still.
            Event::Key(_) => state.note_key(Instant::now()),
            Event::Resize(_, _) => continue,
            _ => continue,
        }
    }
}

// ── Drawing ────────────────────────────────────────────────────────────────

pub fn draw(f: &mut ratatui::Frame, state: &mut SendState) {
    let area = f.area();
    // Check for TofuPrompt before the general match so we can clone what we
    // need without holding a borrow on `state` across `draw_form_phase`.
    if matches!(state.phase, Phase::TofuPrompt { .. }) {
        draw_form_phase(f, area, state);
        if let Phase::TofuPrompt {
            overlay, warning, ..
        } = &state.phase
        {
            overlay.draw(f, area);
            // On screen as long as the prompt is: Ctrl+C leaves from here too.
            if let Some(warning) = warning {
                let top = Rect::new(area.x, area.y, area.width, area.height.min(4));
                let text = Paragraph::new(warning.as_str())
                    .style(Style::default().fg(Color::Yellow))
                    .wrap(Wrap { trim: true });
                f.render_widget(Clear, top);
                f.render_widget(text, top);
            }
        }
        return;
    }
    if let Phase::Confirm { quote, quiet_since } = &mut state.phase {
        if draw_confirm(f, area, state.chain, quote, state.requoted) {
            quiet_since.get_or_insert_with(Instant::now);
        } else {
            *quiet_since = None;
        }
        return;
    }
    match &state.phase {
        Phase::Result(txid) => draw_result(f, area, txid.clone()),
        Phase::Error(msg) | Phase::MaybeSent(msg) => draw_error(f, area, msg.clone(), state),
        Phase::Building(_, _) | Phase::Broadcasting(_) => draw_busy(f, area, state),
        Phase::Form => draw_form_phase(f, area, state),
        Phase::Confirm { .. } | Phase::TofuPrompt { .. } => unreachable!(),
    }
}

fn draw_form_phase(f: &mut ratatui::Frame, area: Rect, state: &mut SendState) {
    let block = Block::default()
        .title(format!(
            " hodl • Send {} — account {} (total {}) ",
            state.chain.display_name(),
            state.account,
            format_amount(state.total_balance_sats, state.chain),
        ))
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Yellow));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            // A message can be a path and a reason: give it room to wrap.
            Constraint::Length(if state.flash.is_some() { 4 } else { 2 }),
        ])
        .split(inner);

    let result = draw_form(f, chunks[0], &mut state.form, &FormPalette::dark());
    if let Some((cx, cy)) = result.cursor {
        f.set_cursor_position((cx, cy));
    }

    let hint_content: Line = if let Some(msg) = &state.flash {
        Line::from(Span::styled(
            msg.clone(),
            Style::default().fg(Color::Yellow),
        ))
    } else {
        let mode_hint = if state.form.mode == FormMode::Insert {
            "Esc Normal • Tab/j/k focus • h/l select tier"
        } else {
            "i edit • Tab/j/k focus • h/l tier • Ctrl+B book • Enter submit • Esc back"
        };
        Line::from(Span::styled(
            mode_hint,
            Style::default().fg(Color::DarkGray),
        ))
    };
    let p = Paragraph::new(hint_content)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    f.render_widget(p, chunks[1]);

    if state.book_picker.is_some() {
        draw_book_picker_overlay(f, area, state);
    }
}

fn draw_book_picker_overlay(f: &mut ratatui::Frame, area: Rect, state: &mut SendState) {
    let Some(picker) = &mut state.book_picker else {
        return;
    };
    picker.refresh();

    let w = area.width.min(60);
    let h = area.height.min(14);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let overlay = Rect::new(x, y, w, h);

    let block = Block::default()
        .title(format!(" {} ", picker.title()))
        .borders(Borders::ALL)
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(overlay);
    f.render_widget(Clear, overlay);
    f.render_widget(block, overlay);

    let entries = picker.visible_entries();
    let selected = picker.selected;

    let rows: Vec<Line> = entries
        .iter()
        .enumerate()
        .map(|(i, (label, _))| {
            if i == selected {
                Line::from(Span::styled(
                    format!("> {label}"),
                    Style::default().bg(Color::DarkGray),
                ))
            } else {
                Line::from(Span::raw(format!("  {label}")))
            }
        })
        .collect();

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let query = picker.query.text();
    let query_para = Paragraph::new(query)
        .block(Block::default().borders(Borders::BOTTOM))
        .style(Style::default().fg(Color::White));
    f.render_widget(query_para, chunks[0]);
    f.render_widget(Paragraph::new(rows), chunks[1]);
}

/// Render the form in the background with a spinner overlay at the bottom.
fn draw_busy(f: &mut ratatui::Frame, area: Rect, state: &mut SendState) {
    let (base_label, attempt) = match &state.phase {
        Phase::Building(_, a) => ("building…", a.load(Ordering::Relaxed)),
        Phase::Broadcasting(b) => ("broadcasting…", b.attempt.load(Ordering::Relaxed)),
        _ => return,
    };
    let attempt_suffix = if attempt > 1 {
        format!(" (attempt {attempt}/{MAX_SEND_ATTEMPTS})")
    } else {
        String::new()
    };
    let label_owned = format!("{base_label}{attempt_suffix}");
    let label = label_owned.as_str();

    let block = Block::default()
        .title(format!(
            " hodl • Send {} — account {} ",
            state.chain.display_name(),
            state.account,
        ))
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Yellow));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(2)])
        .split(inner);

    // Render the (now read-only) form behind the spinner so the user can see
    // what they submitted.
    draw_form(f, chunks[0], &mut state.form, &FormPalette::dark());

    let spinner_text = format!("{label}  {}", hjkl_editor_tui::spinner::frame());
    let spinner_line = Line::from(Span::styled(spinner_text, Style::default().fg(Color::Cyan)));
    let p = Paragraph::new(spinner_line).alignment(Alignment::Center);
    f.render_widget(p, chunks[1]);
}

fn draw_result(f: &mut ratatui::Frame, area: Rect, txid: String) {
    let block = Block::default()
        .title(" hodl • Send — broadcast successful ")
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Green));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let url = format!("https://mempool.space/tx/{txid}");
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "Transaction broadcast!",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled("TxID:", Style::default().fg(Color::DarkGray))),
        Line::from(Span::styled(txid, Style::default().fg(Color::White))),
        Line::from(""),
        Line::from(Span::styled(
            "View on mempool.space:",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(url, Style::default().fg(Color::Cyan))),
        Line::from(""),
        Line::from(Span::styled(
            "Enter / q to return to accounts",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let p = Paragraph::new(lines).alignment(Alignment::Center);
    f.render_widget(p, inner);
}

fn draw_error(f: &mut ratatui::Frame, area: Rect, msg: String, state: &mut SendState) {
    let block = Block::default()
        .title(" hodl • Send — error ")
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Red));
    let inner = block.inner(area);
    f.render_widget(block, area);

    // No form under a transaction that may have been sent: it is not offered
    // again, and the whole message has the room.
    let editable = matches!(state.phase, Phase::Error(_));
    let hint = if editable {
        "Press any key to edit  •  q / Esc to go back"
    } else {
        "q / Esc to go back to Accounts"
    };

    // Room for a wrapped message, and the blank lines and hint around it.
    let message_rows = msg.chars().count() / usize::from(inner.width.max(1)) + 2;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if editable {
            [
                Constraint::Length(message_rows.min(8) as u16 + 3),
                Constraint::Min(1),
            ]
        } else {
            [Constraint::Min(1), Constraint::Length(0)]
        })
        .split(inner);

    let error_lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            msg,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray))),
    ];
    let p = Paragraph::new(error_lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    f.render_widget(p, chunks[0]);

    if editable {
        let result = draw_form(f, chunks[1], &mut state.form, &FormPalette::dark());
        if let Some((cx, cy)) = result.cursor {
            f.set_cursor_position((cx, cy));
        }
    }
}

// ── Contact picker source ──────────────────────────────────────────────────

/// The two ends of a long address, cut between characters: a contact's address
/// is whatever was typed.
fn short_address(addr: &str) -> String {
    let chars = addr.chars().count();
    if chars <= 16 {
        return addr.to_string();
    }
    let head: String = addr.chars().take(6).collect();
    let tail: String = addr.chars().skip(chars - 4).collect();
    format!("{head}…{tail}")
}

struct ContactPickerSource {
    contacts: Vec<Contact>,
}

impl PickerLogic for ContactPickerSource {
    fn title(&self) -> &str {
        "address book"
    }

    fn item_count(&self) -> usize {
        self.contacts.len()
    }

    fn label(&self, idx: usize) -> String {
        self.contacts
            .get(idx)
            .map(|c| format!("{} — {}", c.label, short_address(&c.address)))
            .unwrap_or_default()
    }

    fn match_text(&self, idx: usize) -> String {
        self.contacts
            .get(idx)
            .map(|c| format!("{} {}", c.label, c.address))
            .unwrap_or_default()
    }

    fn has_preview(&self) -> bool {
        false
    }

    fn select(&self, idx: usize) -> PickerAction {
        let addr = self
            .contacts
            .get(idx)
            .map(|c| c.address.clone())
            .unwrap_or_default();
        PickerAction::Custom(Box::new(addr))
    }

    fn enumerate(
        &mut self,
        _query: Option<&str>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<JoinHandle<()>> {
        None
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::confirm::{
        CONFIRM_QUIET,
        QUOTE_MAX_AGE,
    };
    use super::*;
    use crate::broadcasts::LeftBroadcasts;

    #[test]
    fn validate_recipient_rejects_empty() {
        assert!(validate_recipient("", ChainId::Bitcoin).is_err());
    }

    #[test]
    fn validate_recipient_rejects_garbage() {
        assert!(validate_recipient("not-an-address", ChainId::Bitcoin).is_err());
    }

    #[test]
    fn validate_recipient_accepts_p2wpkh() {
        let addr = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        assert!(validate_recipient(addr, ChainId::Bitcoin).is_ok());
    }

    #[test]
    fn validate_recipient_accepts_legacy_btc() {
        // Satoshi's address — legacy P2PKH, base58check, version byte 0x00.
        let addr = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        assert!(validate_recipient(addr, ChainId::Bitcoin).is_ok());
    }

    #[test]
    fn validate_recipient_accepts_doge_legacy() {
        // Random valid DOGE address (base58 P2PKH, prefix 0x1e → "D...").
        let addr = "DH5yaieqoZN36fDVciNyRueRGvGLR3mr7L";
        assert!(validate_recipient(addr, ChainId::Dogecoin).is_ok());
    }

    #[test]
    fn validate_recipient_accepts_bch_cashaddr() {
        let addr = "bitcoincash:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
        assert!(validate_recipient(addr, ChainId::BitcoinCash).is_ok());
    }

    #[test]
    fn validate_recipient_rejects_legacy_for_bch() {
        // BCH only accepts CashAddr; a base58 P2PKH must fail.
        let addr = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        assert!(validate_recipient(addr, ChainId::BitcoinCash).is_err());
    }

    #[test]
    fn validate_recipient_accepts_eth_address() {
        // All-lowercase ETH address (no checksum required for all-lower).
        let addr = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed";
        assert!(validate_recipient(addr, ChainId::Ethereum).is_ok());
    }

    #[test]
    fn validate_recipient_accepts_navio_segwit() {
        // m/84'/130'/0'/0/0 under NAVIO_MAINNET's "nv" HRP.
        let seed = [0x42u8; 64];
        let addr = hodl_chain_bitcoin::derive::derive_address(
            &seed,
            hodl_chain_bitcoin::derive::Purpose::Bip84,
            &hodl_chain_bitcoin::NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        assert!(
            addr.starts_with("nv1"),
            "expected an nv1 address, got {addr}"
        );
        assert!(validate_recipient(&addr, ChainId::Navio).is_ok());
    }

    /// A Bitcoin legacy address must not pass the Navio form either. The
    /// bech32 half of the guard does not cover base58, so this is a separate
    /// path from `validate_recipient_rejects_btc_address_on_navio`.
    #[test]
    fn validate_recipient_rejects_btc_legacy_on_navio() {
        let err =
            validate_recipient("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", ChainId::Navio).unwrap_err();
        assert!(
            err.contains("another chain"),
            "error should say it's the wrong chain; got: {err}"
        );
    }

    /// And a Dogecoin address on Navio: both are base58 P2PKH, so only the
    /// version byte separates them.
    #[test]
    fn validate_recipient_rejects_doge_legacy_on_navio() {
        assert!(validate_recipient("DH5yaieqoZN36fDVciNyRueRGvGLR3mr7L", ChainId::Navio).is_err());
    }

    #[test]
    fn validate_recipient_accepts_navio_legacy() {
        let seed = [0x42u8; 64];
        let addr = hodl_chain_bitcoin::derive::derive_address(
            &seed,
            hodl_chain_bitcoin::derive::Purpose::Bip44,
            &hodl_chain_bitcoin::NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        assert!(validate_recipient(&addr, ChainId::Navio).is_ok());
    }

    /// A BLSCT address is well-formed but unspendable by this wallet, so the
    /// rejection has to name the reason rather than read as "bad address".
    #[test]
    fn validate_recipient_rejects_navio_blsct_with_a_reason() {
        let keys = hodl_chain_navio::BlsctKeys::from_bip39_seed(&[0x42u8; 64]);
        let addr = hodl_chain_navio::encode_address(
            hodl_chain_navio::MAINNET_HRP,
            &keys.sub_address(0, 0),
        )
        .unwrap();
        let err = validate_recipient(&addr, ChainId::Navio).unwrap_err();
        assert!(
            err.contains("BLSCT"),
            "error should explain the BLSCT limitation; got: {err}"
        );
    }

    /// A Bitcoin address must not pass the Navio send form: both chains use
    /// segwit v0 P2WPKH, so only the HRP distinguishes them.
    #[test]
    fn validate_recipient_rejects_btc_address_on_navio() {
        let btc = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        let err = validate_recipient(btc, ChainId::Navio).unwrap_err();
        assert!(
            err.contains("another chain"),
            "error should say it's the wrong chain; got: {err}"
        );
    }

    /// And the reverse.
    #[test]
    fn validate_recipient_rejects_navio_address_on_btc() {
        let seed = [0x42u8; 64];
        let nav = hodl_chain_bitcoin::derive::derive_address(
            &seed,
            hodl_chain_bitcoin::derive::Purpose::Bip84,
            &hodl_chain_bitcoin::NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        assert!(validate_recipient(&nav, ChainId::Bitcoin).is_err());
    }

    #[test]
    fn validate_recipient_rejects_monero() {
        assert!(validate_recipient("4anything", ChainId::Monero).is_err());
    }

    #[test]
    fn validate_amount_rejects_zero() {
        assert!(validate_amount("0", 8).is_err());
        assert!(validate_amount("0.0", 8).is_err());
    }

    #[test]
    fn validate_amount_rejects_empty() {
        assert!(validate_amount("", 8).is_err());
    }

    #[test]
    fn validate_amount_rejects_negative() {
        assert!(validate_amount("-1.0", 8).is_err());
    }

    #[test]
    fn validate_amount_accepts_positive() {
        assert!(validate_amount("0.001", 8).is_ok());
        assert!(validate_amount("1.5", 8).is_ok());
    }

    #[test]
    fn a_typed_fee_rate_applies_on_every_chain_that_takes_one() {
        use ChainId::*;
        for chain in [Bitcoin, BitcoinTestnet, Litecoin, Dogecoin, BitcoinCash] {
            assert_eq!(
                custom_fee(chain, "Custom", "1000"),
                Ok(Some(1000)),
                "{chain:?}"
            );
        }
        assert_eq!(custom_fee(Dogecoin, "Normal (6 blocks)", ""), Ok(None));
    }

    #[test]
    fn a_fee_rate_that_would_not_be_used_is_refused() {
        use ChainId::*;
        for chain in [Ethereum, BscMainnet, Monero] {
            let state = SendState::new_with_book(chain, 1, make_book());
            let Some(Field::Select(tiers)) = state.form.fields.get(FIELD_FEE_TIER) else {
                panic!("no fee tier");
            };
            assert!(!tiers.options.iter().any(|t| t == "Custom"), "{chain:?}");
            assert!(custom_fee(chain, "Custom", "5").is_err(), "{chain:?}");
        }
        // Typed with another tier chosen.
        assert!(custom_fee(Dogecoin, "Normal (6 blocks)", "5").is_err());
        assert!(custom_fee(Bitcoin, "Slow (12 blocks)", "5").is_err());
        for bad in ["", "0", "1.5", "x"] {
            assert!(custom_fee(Bitcoin, "Custom", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn validate_custom_fee_rejects_zero() {
        assert!(validate_custom_fee("0").is_err());
    }

    #[test]
    fn validate_custom_fee_accepts_positive() {
        assert!(validate_custom_fee("10").is_ok());
        assert!(validate_custom_fee("1").is_ok());
    }

    fn make_book() -> AddressBook {
        AddressBook {
            entries: vec![
                Contact {
                    label: "Alice BTC".into(),
                    address: "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu".into(),
                    chain: ChainId::Bitcoin,
                    note: None,
                },
                Contact {
                    label: "Bob ETH".into(),
                    address: "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed".into(),
                    chain: ChainId::Ethereum,
                    note: None,
                },
            ],
        }
    }

    #[test]
    fn book_picker_filters_to_matching_chain() {
        let book = make_book();
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, book);
        state.open_book_picker();
        assert!(
            state.book_picker.is_some(),
            "picker should open for Bitcoin send with a BTC contact"
        );
        assert!(
            state.flash.is_none(),
            "no flash when contacts exist for the chain"
        );
        let picker = state.book_picker.as_mut().unwrap();
        assert_eq!(picker.visible_entries().len(), 1, "only the BTC contact");
        let (label, _) = &picker.visible_entries()[0];
        assert!(label.contains("Alice BTC"), "label contains contact name");
    }

    #[test]
    fn only_bitcoin_offers_replace_by_fee() {
        use ChainId::*;
        for chain in [
            Bitcoin,
            BitcoinTestnet,
            Litecoin,
            Dogecoin,
            BitcoinCash,
            Navio,
            Ethereum,
            BscMainnet,
            Monero,
        ] {
            let state = SendState::new_with_book(chain, 1, make_book());
            let offered = state
                .form
                .fields
                .iter()
                .any(|f| matches!(f, Field::Checkbox(_)));
            assert_eq!(
                offered,
                matches!(chain, Bitcoin | BitcoinTestnet),
                "{chain:?}"
            );
        }
    }

    #[test]
    fn a_contact_whose_address_is_not_ascii_is_listed() {
        let mut book = make_book();
        // Bytes 6 and length - 4 both fall inside a character.
        book.entries[0].address = format!("a{}b", "é".repeat(20));
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, book);
        state.open_book_picker();
        let picker = state.book_picker.as_mut().expect("a picker");
        let (label, _) = &picker.visible_entries()[0];
        assert!(label.ends_with("aééééé…éééb"), "{label}");
    }

    #[test]
    fn book_picker_shows_flash_when_no_matching_contacts() {
        let book = make_book();
        let mut state = SendState::new_with_book(ChainId::Litecoin, 500_000, book);
        state.open_book_picker();
        assert!(
            state.book_picker.is_none(),
            "picker must not open when no contacts match"
        );
        assert!(
            state.flash.is_some(),
            "flash message must be set when no contacts match"
        );
        let flash = state.flash.as_ref().unwrap();
        assert!(flash.contains("Litecoin"), "flash names the chain");
    }

    #[test]
    fn book_picker_says_why_an_unreadable_book_has_no_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("address_book.toml");
        std::fs::write(&path, "[[entries]\n").unwrap();
        let mut state = SendState::with_book(
            ChainId::Bitcoin,
            0,
            1_000_000,
            Config::default(),
            Arc::new(Mutex::new(KnownHosts::default())),
            dir.path().to_path_buf(),
            AddressBook::load(&path),
        );
        let shown = |state: &SendState| {
            state
                .flash
                .as_deref()
                .is_some_and(|f| f.starts_with("address book could not be read"))
        };
        assert!(shown(&state), "on opening the screen");
        state.flash = None;
        state.open_book_picker();
        assert!(state.book_picker.is_none());
        assert!(shown(&state), "on opening the picker");
    }

    #[test]
    fn a_navio_send_is_refused_before_any_server_is_asked() {
        let chain = ChainId::Navio;
        let mut config = Config::default();
        // Nothing listens here, so that a connect would fail in other words.
        let endpoint = hodl_config::Endpoint::Electrum {
            url: "tcp://127.0.0.1:1".into(),
            tls: false,
        };
        config.chains.insert(
            chain,
            hodl_config::ChainConfig {
                endpoints: vec![endpoint],
                ..Default::default()
            },
        );
        let send_params = hodl_core::SendParams {
            from: Address::new(String::new(), chain),
            to: Address::new(String::new(), chain),
            amount: Amount::from_atoms(1, chain),
            fee: FeeRate::SatsPerVbyte { sats: 1, chain },
        };
        let data_root = tempfile::tempdir().unwrap();
        let attempt = try_build_once(
            chain,
            &config,
            &[7; 64],
            0,
            send_params,
            6,
            None,
            false,
            1,
            None,
            &Arc::new(Mutex::new(KnownHosts::default())),
            data_root.path(),
            &Cancel::default(),
        );
        let SendAttempt::Fatal(why) = attempt else {
            panic!("not refused");
        };
        assert!(why.contains("sending NAV does not work yet"), "{why}");
    }

    #[test]
    fn leaving_the_send_screen_cancels_its_workers() {
        let state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, make_book());
        let worker = state.cancel.0.clone();
        assert!(worker.check().is_ok());
        drop(state);
        assert!(worker.check().is_err());
    }

    /// A JSON-RPC node that answers each request with what `answer` makes of
    /// its body, the first only once released. It hands on each body.
    fn fake_node(
        mut answer: impl FnMut(&str) -> String + Send + 'static,
    ) -> (String, Receiver<String>, mpsc::Sender<()>) {
        use std::io::{
            BufRead,
            BufReader,
            Read,
            Write,
        };

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (seen_tx, seen) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let mut released = Some(released);
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    request.read_line(&mut line).unwrap();
                    let line = line.trim().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                request.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let reply = answer(&body);
                let _ = seen_tx.send(body);
                if let Some(released) = released.take() {
                    let _ = released.recv();
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        (url, seen, release)
    }

    /// Answers each request with the next of `replies`, the last one from then
    /// on.
    fn in_turn(replies: &'static [&'static str]) -> impl FnMut(&str) -> String + Send + 'static {
        let mut next = 0;
        move |_| {
            let reply = replies[next.min(replies.len() - 1)];
            next += 1;
            reply.to_string()
        }
    }

    /// A node of an account holding one coin, at a gas price of one gwei.
    fn ethereum_node(request: &str) -> String {
        let method = |name| request.contains(name);
        let result = if method("eth_gasPrice") || method("eth_maxPriorityFeePerGas") {
            "0x3b9aca00"
        } else if method("eth_getTransactionCount") {
            "0x0"
        } else if method("eth_estimateGas") {
            "0x5208"
        } else if method("eth_getBalance") {
            "0xde0b6b3a7640000"
        } else if method("eth_sendRawTransaction") {
            "0xabc"
        } else {
            panic!("unexpected {request}")
        };
        format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{result}"}}"#)
    }

    fn ethereum_config(url: String) -> Config {
        let mut config = Config::default();
        config.chains.insert(
            ChainId::Ethereum,
            hodl_config::ChainConfig {
                endpoints: vec![hodl_config::Endpoint::JsonRpc { url }],
                ..Default::default()
            },
        );
        config
    }

    /// The BIP-39 seed of the "abandon … about" mnemonic, whose first Ethereum
    /// address is widely published.
    fn abandon_seed() -> [u8; 64] {
        let hex = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1\
                   9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
        std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
    }

    #[test]
    fn an_ethereum_send_asks_about_the_accounts_own_address() {
        let chain = ChainId::Ethereum;
        let (url, seen, release) = fake_node(ethereum_node);
        drop(release);
        let data_root = tempfile::tempdir().unwrap();
        let send_params = hodl_core::SendParams {
            from: Address::new(String::new(), chain),
            to: Address::new("0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed", chain),
            amount: Amount::from_atoms(1, chain),
            fee: FeeRate::SatsPerVbyte { sats: 1, chain },
        };
        let attempt = try_build_once(
            chain,
            &ethereum_config(url),
            &abandon_seed(),
            0,
            send_params,
            6,
            None,
            false,
            1,
            None,
            &Arc::new(Mutex::new(KnownHosts::default())),
            data_root.path(),
            &Cancel::default(),
        );
        assert!(matches!(attempt, SendAttempt::Done(_)), "not built");
        let asked: Vec<String> = seen.try_iter().collect();
        for method in ["eth_getTransactionCount", "eth_estimateGas"] {
            let request = asked.iter().find(|r| r.contains(method)).expect(method);
            assert!(
                request.contains("0x9858EfFD232B4033E47d90003D41EC34EcaEda94"),
                "{request}"
            );
        }
    }

    #[test]
    fn a_quote_ages_from_when_the_send_was_built() {
        let chain = ChainId::Ethereum;
        let answered = Arc::new(Mutex::new(SystemTime::UNIX_EPOCH));
        let last = Arc::clone(&answered);
        let (url, _seen, release) = fake_node(move |request: &str| {
            // A server that takes its time, so that the build does.
            std::thread::sleep(Duration::from_millis(20));
            *last.lock().unwrap() = SystemTime::now();
            ethereum_node(request)
        });
        drop(release);
        let data_root = tempfile::tempdir().unwrap();
        let send_params = hodl_core::SendParams {
            from: Address::new(String::new(), chain),
            to: Address::new(PAYEE, chain),
            amount: Amount::from_atoms(1, chain),
            fee: FeeRate::SatsPerVbyte { sats: 1, chain },
        };
        let attempt = try_build_once(
            chain,
            &ethereum_config(url),
            &abandon_seed(),
            0,
            send_params,
            6,
            None,
            false,
            1,
            None,
            &Arc::new(Mutex::new(KnownHosts::default())),
            data_root.path(),
            &Cancel::default(),
        );
        let SendAttempt::Done(quote) = attempt else {
            panic!("not built");
        };
        assert!(quote.built >= *answered.lock().unwrap());
    }

    fn ethereum_payload(url: String, data_root: &std::path::Path) -> BroadcastPayload {
        let chain = ChainId::Ethereum;
        let config = ethereum_config(url);
        let unsigned = format!(
            r#"{{"chain_id":1,"nonce":0,"max_priority_fee_per_gas":1,"max_fee_per_gas":1,"gas_limit":21000,"to":{:?},"value_wei":1,"data":[],"access_list":[]}}"#,
            [0u8; 20]
        );
        BroadcastPayload {
            chain,
            config,
            seed: Seed::copy_of(&[7; 64]),
            account: 0,
            send_params: hodl_core::SendParams {
                from: Address::new(String::new(), chain),
                to: Address::new(String::new(), chain),
                amount: Amount::from_atoms(1, chain),
                fee: FeeRate::SatsPerVbyte { sats: 1, chain },
            },
            prepared: PreparedSend::Ethereum {
                unsigned: hodl_core::UnsignedTx {
                    chain,
                    raw: unsigned.into_bytes(),
                },
            },
            known_hosts: Arc::new(Mutex::new(KnownHosts::default())),
            data_root: data_root.to_path_buf(),
        }
    }

    const REFUSED: &str = r#"{"jsonrpc":"2.0","id":1,"error":"refused"}"#;
    /// The hash of the transaction [`ethereum_payload`] signs, made apart from
    /// hodl.
    const PAYLOAD_ID: &str = "0xd92da2cd34f0c18bfcce8362bb3df531acf18a5d2854253ff38eb862e44d49ab";
    const ACCEPTED: &str = r#"{"jsonrpc":"2.0","id":1,"result":"0xd92da2cd34f0c18bfcce8362bb3df531acf18a5d2854253ff38eb862e44d49ab"}"#;
    const ANOTHER: &str = r#"{"jsonrpc":"2.0","id":1,"result":"0xabc"}"#;
    const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// A Send screen whose broadcast the node holds until released.
    fn broadcasting(
        replies: &'static [&'static str],
    ) -> (SendState, mpsc::Sender<()>, tempfile::TempDir) {
        let (url, seen, release) = fake_node(in_turn(replies));
        let data_root = tempfile::tempdir().unwrap();
        let mut state = SendState::new_with_book(ChainId::Ethereum, 1, make_book());
        let payload = ethereum_payload(url, data_root.path());
        state.phase = Phase::Broadcasting(start_broadcast(payload));
        seen.recv_timeout(WAIT).unwrap();
        (state, release, data_root)
    }

    fn until(mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + WAIT;
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn screen_of(state: &mut SendState) -> String {
        screen_sized(state, 30)
    }

    fn screen_sized(state: &mut SendState, height: u16) -> String {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, height)).unwrap();
        terminal.draw(|f| draw(f, state)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer.content().iter().map(|c| c.symbol()).collect()
    }

    const PAYEE: &str = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed";

    /// A send of a quarter of the one coin [`ethereum_node`] holds, built and
    /// waiting for a yes.
    fn quoted() -> (SendState, Receiver<String>, tempfile::TempDir) {
        asked_to_send(1_000_000_000_000_000_000, "0.25")
    }

    /// The Send screen once `amount` has been asked for on an account shown as
    /// holding `balance` wei.
    fn asked_to_send(
        balance: u64,
        amount: &str,
    ) -> (SendState, Receiver<String>, tempfile::TempDir) {
        let (url, seen, release) = fake_node(ethereum_node);
        drop(release);
        let data_root = tempfile::tempdir().unwrap();
        let chain = ChainId::Ethereum;
        let mut state = SendState::new_with_book(chain, balance, make_book());
        state.config = ethereum_config(url);
        state.data_root = data_root.path().to_path_buf();
        for (field, text) in [(FIELD_RECIPIENT, PAYEE), (FIELD_AMOUNT, amount)] {
            let Some(Field::SingleLineText(f)) = state.form.fields.get_mut(field) else {
                panic!("no field {field}");
            };
            f.set_text(text);
        }
        state.start_build(&abandon_seed());
        until(|| {
            state.poll();
            !matches!(state.phase, Phase::Building(_, _))
        });
        (state, seen, data_root)
    }

    fn broadcasts_asked(seen: &Receiver<String>) -> usize {
        seen.try_iter()
            .filter(|r| r.contains("eth_sendRawTransaction"))
            .count()
    }

    /// When the keys will have been still long enough for a `y`.
    fn when_still(state: &SendState) -> Instant {
        match &state.phase {
            Phase::Confirm {
                quiet_since: Some(since),
                ..
            } => *since + CONFIRM_QUIET,
            _ => Instant::now(),
        }
    }

    fn press_at(state: &mut SendState, key: impl Into<crossterm::event::KeyEvent>, now: Instant) {
        state.handle_confirm_key(key.into(), &abandon_seed(), now);
    }

    /// A key pressed after a still moment.
    fn press(state: &mut SendState, code: KeyCode) {
        let now = when_still(state);
        press_at(state, code, now);
    }

    /// The wallet of [`abandon_seed`].
    fn abandon_wallet(dir: &std::path::Path) -> UnlockedWallet {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon \
                      abandon abandon abandon about";
        let kdf = hodl_wallet::vault::KdfParams::testing();
        let wallet = hodl_wallet::Wallet::create(dir, "w", phrase, "", b"pw", kdf).unwrap();
        wallet.unlock(b"pw").unwrap()
    }

    /// Run the Send screen's own loop with a deadline of `timeout`.
    fn run_screen(state: &mut SendState, timeout: Duration) -> Result<SendAction> {
        let dir = tempfile::tempdir().unwrap();
        let wallet = abandon_wallet(dir.path());
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        let mut idle = IdleTimer::new(timeout);
        event_loop(&mut terminal, state, &wallet, &mut idle)
    }

    #[test]
    fn a_built_send_locks_when_idle() {
        let (mut state, seen, _data_root) = quoted();
        let action = run_screen(&mut state, Duration::ZERO);
        assert!(matches!(action, Ok(SendAction::Lock)), "{action:?}");
        assert_eq!(broadcasts_asked(&seen), 0);
    }

    /// As after a suspend with the send on screen.
    #[test]
    fn a_y_read_after_the_deadline_sends_nothing() {
        let (mut state, seen, _data_root) = quoted();
        let y = Event::Key(KeyCode::Char('y').into());
        events::push(Duration::from_millis(1500), y);
        let action = run_screen(&mut state, Duration::from_secs(1));
        assert!(matches!(action, Ok(SendAction::Lock)), "{action:?}");
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        assert_eq!(broadcasts_asked(&seen), 0);
    }

    #[test]
    fn a_held_y_does_not_confirm_what_nobody_has_read() {
        let (mut state, seen, _data_root) = quoted();
        screen_of(&mut state);
        // Held down from before the screen: it repeats and repeats.
        let mut now = when_still(&state) - CONFIRM_QUIET;
        for _ in 0..100 {
            now += CONFIRM_QUIET / 3;
            press_at(&mut state, KeyCode::Char('y'), now);
            screen_of(&mut state);
        }
        assert!(matches!(state.phase, Phase::Confirm { .. }));

        // Still long enough, but not a plain `y`.
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let key = crossterm::event::KeyEvent::new(KeyCode::Char('y'), modifiers);
            let now = when_still(&state);
            press_at(&mut state, key, now);
        }
        assert!(matches!(state.phase, Phase::Confirm { .. }));

        // A moment short of still, which starts the wait over.
        let soon = when_still(&state) - Duration::from_millis(1);
        press_at(&mut state, KeyCode::Char('y'), soon);
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        assert_eq!(broadcasts_asked(&seen), 0);

        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Broadcasting(_)));
    }

    #[test]
    fn nothing_is_sent_before_the_whole_send_is_confirmed() {
        let (mut state, seen, _data_root) = quoted();
        assert!(matches!(state.phase, Phase::Confirm { .. }), "not asked");
        let screen = screen_of(&mut state);
        for shown in [
            PAYEE,
            "0x9858EfFD232B4033E47d90003D41EC34EcaEda94 (account 0)",
            "Amount     0.250000000000000000 ETH",
            "Fee        at most 0.000063000000000000 ETH",
            "at most 3.000000000 gwei per gas",
            "Total      0.250063000000000000 ETH",
            "Left after 0.749937000000000000 ETH",
            "y send, after a moment without keys",
        ] {
            assert!(screen.contains(shown), "{shown}: {screen}");
        }
        // Not the key that submitted the form, nor any other.
        for key in [KeyCode::Enter, KeyCode::Char('Y'), KeyCode::Char(' ')] {
            press(&mut state, key);
        }
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        assert_eq!(broadcasts_asked(&seen), 0);

        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Broadcasting(_)));
        until(|| {
            state.poll();
            !state.is_busy()
        });
        assert!(broadcasts_asked(&seen) > 0);
    }

    #[test]
    fn a_whole_balance_can_be_typed_to_the_last_wei() {
        const BALANCE: u64 = 123_456_789_012_345_678;
        let (mut state, _seen, _data_root) = asked_to_send(BALANCE, "0.123456789012345678");
        let screen = screen_of(&mut state);
        assert!(
            screen.contains("Amount     0.123456789012345678 ETH"),
            "{screen}"
        );

        let (state, _seen, _data_root) = asked_to_send(BALANCE, "0.123456789012345679");
        let Phase::Error(message) = &state.phase else {
            panic!("more than the balance was taken");
        };
        assert_eq!(
            message,
            "amount exceeds balance (0.123456789012345678 ETH available)"
        );
    }

    #[test]
    fn escape_drops_a_built_send() {
        let (mut state, seen, _data_root) = quoted();
        screen_of(&mut state);
        press(&mut state, KeyCode::Esc);
        assert!(matches!(state.phase, Phase::Form));
        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Form));
        assert_eq!(broadcasts_asked(&seen), 0);
    }

    #[test]
    fn a_yes_to_an_old_fee_asks_for_it_again() {
        let (mut state, seen, _data_root) = quoted();
        let Phase::Confirm { quote, .. } = &mut state.phase else {
            panic!("not asked");
        };
        quote.built = SystemTime::now() - QUOTE_MAX_AGE;
        screen_of(&mut state);
        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Building(_, _)));
        until(|| {
            state.poll();
            !matches!(state.phase, Phase::Building(_, _))
        });
        // The new one has to be seen before it can be answered.
        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        assert_eq!(broadcasts_asked(&seen), 0);
        let screen = screen_of(&mut state);
        assert!(screen.contains("Fee asked for again"), "{screen}");
        // Nor at once: the new screen starts its own wait.
        press_at(&mut state, KeyCode::Char('y'), Instant::now());
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Broadcasting(_)));
    }

    #[test]
    fn a_window_that_cuts_the_send_off_cannot_confirm_it() {
        let (mut state, seen, _data_root) = quoted();
        let screen = screen_sized(&mut state, 9);
        assert!(screen.contains("Window too small"), "{screen}");
        press(&mut state, KeyCode::Char('y'));
        assert!(matches!(state.phase, Phase::Confirm { .. }));
        assert_eq!(broadcasts_asked(&seen), 0);
    }

    /// The node refuses the first attempt: a retry that leaving had stopped
    /// would never get its transaction id.
    #[test]
    fn a_broadcast_left_behind_is_retried_and_reported() {
        let (mut state, release, _data_root) = broadcasting(&[REFUSED, ACCEPTED]);
        let mut left = LeftBroadcasts::default();
        left.follow(state.take_broadcast().expect("a broadcast to follow"));
        drop(state);
        release.send(()).unwrap();
        until(|| {
            left.poll();
            !left.is_waiting()
        });
        assert_eq!(
            left.notice().expect("an outcome"),
            format!(
                "{} transaction sent: {PAYLOAD_ID}",
                ChainId::Ethereum.display_name()
            )
        );
    }

    #[test]
    fn a_failed_broadcast_warns_before_another_send() {
        let (mut state, release, _data_root) = broadcasting(&[REFUSED]);
        release.send(()).unwrap();
        until(|| {
            state.poll();
            !state.is_busy()
        });
        let Phase::MaybeSent(message) = &state.phase else {
            panic!("not taken for maybe sent");
        };
        assert!(
            message.contains(&format!("all {MAX_SEND_ATTEMPTS} endpoints failed")),
            "{message}"
        );
        let screen = screen_of(&mut state);
        assert!(screen.contains("check before sending again"), "{screen}");
    }

    #[test]
    fn another_id_from_the_server_is_not_taken_for_success() {
        let (mut state, release, _data_root) = broadcasting(&[ANOTHER]);
        release.send(()).unwrap();
        until(|| {
            state.poll();
            !state.is_busy()
        });
        let Phase::MaybeSent(message) = &state.phase else {
            panic!("taken for sent");
        };
        assert!(message.contains("may have been sent"), "{message}");
        assert!(message.contains(PAYLOAD_ID), "{message}");
    }

    #[test]
    fn a_send_that_may_have_been_made_is_not_offered_again() {
        let (mut state, release, _data_root) = broadcasting(&[REFUSED]);
        release.send(()).unwrap();
        until(|| {
            state.poll();
            !state.is_busy()
        });
        // A `y` still held from the confirm screen, and others.
        for code in [KeyCode::Char('y'), KeyCode::Enter, KeyCode::Char(' ')] {
            assert!(state.handle_ended_key(code).is_none(), "{code:?}");
            assert!(matches!(state.phase, Phase::MaybeSent(_)), "{code:?}");
        }
        let screen = screen_of(&mut state);
        assert!(screen.contains("check before sending again"), "{screen}");
        assert!(screen.contains("go back to Accounts"), "{screen}");
        assert!(!screen.contains("Review & send"), "{screen}");
        for code in [KeyCode::Esc, KeyCode::Char('q')] {
            let action = state.handle_ended_key(code);
            assert!(matches!(action, Some(SendAction::Back)), "{code:?}");
        }
    }

    #[test]
    fn a_send_that_stopped_before_signing_says_it_was_not_sent() {
        let data_root = tempfile::tempdir().unwrap();
        let mut state = SendState::new_with_book(ChainId::Ethereum, 1, make_book());
        // No server at all, so that the connect fails.
        let mut payload = ethereum_payload(String::new(), data_root.path());
        payload.config.chains.insert(
            ChainId::Ethereum,
            hodl_config::ChainConfig {
                endpoints: vec![],
                ..Default::default()
            },
        );
        state.phase = Phase::Broadcasting(start_broadcast(payload));
        until(|| {
            state.poll();
            !state.is_busy()
        });
        let Phase::Error(message) = &state.phase else {
            panic!("not an error");
        };
        assert!(message.contains("was not sent"), "{message}");
        assert!(!message.contains("may have been sent"), "{message}");
        assert!(state.handle_ended_key(KeyCode::Char('y')).is_none());
        assert!(matches!(state.phase, Phase::Form));
    }

    #[test]
    fn every_answer_to_a_broadcast_mismatch_keeps_the_warning() {
        for answer in ['t', 's', 'a'] {
            let data_root = tempfile::tempdir().unwrap();
            let mut state = SendState::new_with_book(ChainId::Bitcoin, 1, make_book());
            state.data_root = data_root.path().to_path_buf();
            let (tx, broadcast) = crate::broadcasts::pending(ChainId::Bitcoin);
            state.set_broadcast(broadcast);
            tx.send(BroadcastOutcome::TofuMismatch {
                host: "h:1".into(),
                pinned: "aa".into(),
                presented: "bb".into(),
            })
            .unwrap();
            assert!(state.poll());
            let prompt = screen_of(&mut state);
            assert!(prompt.contains("check before sending again"), "{prompt}");

            state.handle_tofu_key(KeyCode::Char(answer).into());
            let after = screen_of(&mut state);
            assert!(after.contains("check before sending again"), "{after}");
            assert!(!after.contains("press Enter to retry"), "{after}");
            let flash = state.flash.unwrap_or_default();
            assert!(!flash.contains("retry"), "{flash}");
        }
    }

    #[test]
    fn a_mismatch_before_signing_leaves_the_send_to_be_retried() {
        let data_root = tempfile::tempdir().unwrap();
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1, make_book());
        state.data_root = data_root.path().to_path_buf();
        let (tx, mut broadcast) = crate::broadcasts::pending(ChainId::Bitcoin);
        broadcast.signed = Arc::default();
        state.set_broadcast(broadcast);
        tx.send(BroadcastOutcome::TofuMismatch {
            host: "h:1".into(),
            pinned: "aa".into(),
            presented: "bb".into(),
        })
        .unwrap();
        assert!(state.poll());
        let prompt = screen_of(&mut state);
        assert!(prompt.contains("was not sent"), "{prompt}");

        state.handle_tofu_key(KeyCode::Char('t').into());
        assert!(matches!(state.phase, Phase::Form));
        let flash = state.flash.unwrap_or_default();
        assert!(flash.contains("retry"), "{flash}");
    }

    #[test]
    fn a_long_message_wraps_instead_of_being_cut() {
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, make_book());
        state.flash = Some(format!("{}END", "word ".repeat(40)));
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        terminal.draw(|f| draw(f, &mut state)).unwrap();
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("END"), "{screen}");
    }

    #[test]
    fn book_picker_enter_writes_the_picked_address_to_recipient() {
        let book = make_book();
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, book);
        state.open_book_picker();
        assert!(state.handle_book_picker_key(crossterm::event::KeyEvent::from(KeyCode::Enter)));
        assert!(state.book_picker.is_none(), "selecting closes the picker");
        assert_eq!(
            state.field_text(FIELD_RECIPIENT),
            "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu"
        );
    }

    #[test]
    fn set_recipient_from_picker_writes_to_field() {
        let btc_addr = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        let book = make_book();
        let mut state = SendState::new_with_book(ChainId::Bitcoin, 1_000_000, book);
        if let Some(Field::SingleLineText(f)) = state.form.fields.get_mut(FIELD_RECIPIENT) {
            f.set_text(btc_addr);
        }
        let actual = state.field_text(FIELD_RECIPIENT);
        assert_eq!(actual, btc_addr);
    }
}
