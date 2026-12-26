//! Account screen — per-chain summary card for the unlocked wallet.
//!
//! Chain selection drives `ActiveChain::from_chain_id` — the picker is no
//! longer decorative; switching chains re-scans against the new backend.
//!
//! ## Loading flow
//!
//! `start_load` derives what the scan needs of the wallet, public keys and
//! addresses alone (`ScanKeys`), and spawns a background thread that opens the
//! Electrum/RPC connection, walks the addresses (Bitcoin family) or accounts
//! (EVM) or asks about the one address (Monero), and sends `ScanEvent` messages
//! over a channel. The event loop polls via `poll_scan()` each iteration:
//! - `ScanEvent::Used(used)` → append to `partial_scan`; redraw immediately.
//! - `ScanEvent::Done(scan)` → swap `partial_scan` into `scan`; clear pending.
//! - `ScanEvent::Error(msg)` → set scan_error; clear pending.
//! - `TryRecvError::Empty`   → no state change; wall-clock spinner via `hjkl_editor_tui::spinner::frame()` on next draw.
//! - `TryRecvError::Disconnected` → set scan_error to "scan thread panicked".
//!
//! Navigation keys are responsive even while a scan is in flight:
//! `r`/`b`/`q`/`S`/`p`/`?` always work; `s` works once any scan data
//! (cached, completed, or in-flight partial) is available; `d` opens
//! the streaming Addresses sub-view as soon as any used address is
//! known. Only `R` (force resync) is blocked during a scan to avoid
//! racing the in-flight one. Leaving the Accounts screen mid-scan
//! drops the in-flight worker; returning kicks off a fresh scan
//! (the cache prime keeps the summary card populated meanwhile). A lock does
//! not: the scan runs on, and is shown once the same wallet is unlocked.
//!
//! The summary card shows partial results (live count + running balance) while
//! scanning, with a wall-clock spinner frame next to the numbers. The Addresses
//! sub-view (`d`) opens as soon as the partial scan has any used address.

use std::collections::HashMap;
use std::path::{
    Path,
    PathBuf,
};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{
    self,
    Receiver,
    TryRecvError,
};
use std::sync::{
    Arc,
    Mutex,
    PoisonError,
};
use std::thread::JoinHandle;

use crossterm::event::{
    KeyCode,
    KeyEvent,
    KeyModifiers,
};
use hjkl_picker::{
    PickerAction,
    PickerEvent,
    PickerLogic,
};
use hodl_chain_bitcoin::{
    UsedAddress,
    WalletScan,
};
use hodl_config::{
    Config,
    KnownHosts,
    TokenSpec,
};
use hodl_core::{
    Address,
    Cancel,
    CancelOnDrop,
    Chain,
    ChainId,
};
use ratatui::Frame;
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
    Paragraph,
    Wrap,
};
use tracing::debug;

use hodl_wallet::UnlockedWallet;

use crate::active_chain::{
    ActiveChain,
    ScanKeys,
    derivation_path,
    first_address,
};
use crate::format;
use crate::tofu_overlay::TofuMismatchInfo;

/// A resolved (or failed) ERC-20 / BEP-20 token balance row.
#[derive(Clone, Debug)]
pub struct TokenRow {
    /// HD account index this token balance belongs to (EVM multi-account).
    /// Always 0 for non-EVM chains.
    pub account: u32,
    pub symbol: String,
    pub decimals: u8,
    /// `Ok(atoms)` on successful `balanceOf` read; `Err(msg)` on failure.
    pub balance: std::result::Result<u128, String>,
}

impl TokenRow {
    fn from_spec_result(
        account: u32,
        spec: &TokenSpec,
        result: hodl_core::error::Result<u128>,
    ) -> Self {
        TokenRow {
            account,
            symbol: spec.symbol.clone(),
            decimals: spec.decimals,
            balance: result.map_err(|e| e.to_string()),
        }
    }
}

/// Events sent from the scan worker thread to the UI.
enum ScanEvent {
    /// New used address discovered. Append to partial_scan and bump running total.
    Used(UsedAddress),
    /// Scan finished. Final WalletScan replaces the partial accumulator.
    Done(WalletScan),
    /// Token balances resolved (EVM only). Replaces the token_rows in state.
    Tokens(Vec<TokenRow>),
    /// Scan errored. Surface via scan_error; clear pending.
    Error(String),
    /// Mid-scan network failure — UI should clear `partial_scan` so the
    /// retry attempt rebuilds from scratch (avoids duplicate Used entries
    /// from the previous server's partial result). The worker logs the
    /// underlying reason via `tracing::debug!`; the UI surfaces only the
    /// attempt count in the status line.
    Reset { attempt: u32 },
    /// TOFU fingerprint mismatch detected. The UI should surface the
    /// remediation overlay. No retry will occur; the worker exits after
    /// sending this event.
    TofuMismatch {
        host: String,
        pinned: String,
        presented: String,
    },
    /// Emitted just before the balance round-trip for `address`. The UI adds
    /// this to `in_flight_addresses` so it can render a spinner row.
    AddressDiscovered {
        change: u32,
        index: u32,
        address: String,
    },
    /// Emitted after the balance round-trip (used or empty). The UI removes
    /// the address from `in_flight_addresses`. For used addresses a `Used`
    /// event is also sent; for empty ones only this event fires.
    AddressCompleted { address: String },
}

use crate::retry::{
    self,
    AttemptResult,
    MAX_ATTEMPTS as MAX_SCAN_ATTEMPTS,
};

/// Metadata for an address whose balance fetch is currently in progress.
pub struct InFlightAddress {
    pub change: u32,
    pub index: u32,
}

/// A unified address row for the Addresses sub-view: either a completed
/// fetch (balance known) or an in-flight fetch (spinner shown).
pub enum AddressRow<'a> {
    Final(&'a UsedAddress),
    InFlight {
        change: u32,
        index: u32,
        address: &'a str,
    },
}

/// Action emitted by the account screen to the parent app loop.
#[derive(Debug)]
pub enum AccountAction {
    /// Navigate to the receive screen — app.rs picks the address via
    /// `pick_receive_address` (first used receive address, or derive 0).
    OpenReceive,
    /// Navigate to the send screen for the given HD account.
    ///
    /// `chain` carries the currently-selected chain so `SendState` builds
    /// the right `ActiveChain` without re-reading account state.
    OpenSend {
        chain: ChainId,
        account: u32,
        total_balance_sats: u64,
    },
    /// User switched chains via the picker; parent should call `start_load`.
    ChainSwitched,
    /// Navigate to the address book screen.
    OpenAddressBook,
    /// Navigate to the settings screen.
    OpenSettings,
    /// Open the used-addresses sub-view (Step C wires the routing).
    OpenAddresses,
    /// Force a fresh scan from the network, ignoring any cached snapshot.
    Resync,
    /// Lock the wallet (return to lock screen).
    Lock,
    /// Quit the application.
    Quit,
    /// Open the contextual help overlay.
    ShowHelp,
}

pub struct AccountState {
    /// Background gap-limit scan result — populated by start_load (or by
    /// `start_load`'s `cache` argument before the network roundtrip).
    pub scan: Option<WalletScan>,
    /// Populated when the scan thread returns an error.
    pub scan_error: Option<String>,
    /// Set on `ScanEvent::Done` so the caller (App) can persist the fresh
    /// scan to disk via `ScanCache::put`. `App` is expected to `take()` it
    /// on every poll cycle; if the next poll still sees `Some`, it gets
    /// written again — harmless but wasteful, so always `take()`.
    pub completed_scan: Option<WalletScan>,
    /// In-flight scan event channel. `Some` while the background thread is
    /// running. Dropping it, with this state or for a new scan, stops the
    /// thread's network traffic.
    pending_scan: Option<(Receiver<ScanEvent>, CancelOnDrop)>,
    /// Partial result accumulated from `ScanEvent::Used` events while
    /// `pending_scan` is `Some`. Promoted to `self.scan` on `ScanEvent::Done`.
    partial_scan: WalletScan,
    /// The scan that finished for the chain on show, `None` until one has: see
    /// [`finished_scan`](Self::finished_scan).
    scanned: Option<Arc<WalletScan>>,
    /// Current retry attempt (1 = first attempt, increments on Reset).
    /// Surfaced in the status line so the user can see the wallet is
    /// failing over to a different Electrum server.
    scan_attempt: u32,
    /// Chain picker overlay. `None` when closed.
    picker: Option<hjkl_picker::Picker>,
    /// Ordered chain list parallel to the open picker; used to resolve
    /// the picker's `PickerAction::Custom(idx)` back to a `ChainId`.
    picker_chains: Vec<ChainId>,
    /// Flash message shown in the status/hint bar. Settable by the App layer
    /// (e.g. after a TOFU StayPinned action).
    pub flash: Option<String>,
    /// What became of broadcasts whose Send screen was left. The App layer
    /// sets it; unlike `flash` a new scan keeps it.
    pub broadcast_notice: Option<String>,
    /// The `broadcast_notice` that [`draw`] last put on screen.
    pub drawn_notice: Option<String>,
    config: Config,
    /// Currently-selected chain. Defaults to Bitcoin; updated by the picker.
    pub current_chain: ChainId,
    /// Persistent TOFU cert pin store, shared across scan threads.
    known_hosts: Arc<Mutex<KnownHosts>>,
    /// Root directory for data files (known_hosts.toml, etc.).
    data_root: PathBuf,
    /// Set when a scan worker sends `ScanEvent::TofuMismatch`. The App layer
    /// reads and clears this on each poll cycle to open the remediation overlay.
    pub tofu_mismatch: Option<TofuMismatchInfo>,
    /// ERC-20 / BEP-20 token balance rows for EVM chains. Populated by
    /// `ScanEvent::Tokens` after the native balance scan completes. Empty for
    /// non-EVM chains or when no tokens are configured.
    pub token_rows: Vec<TokenRow>,
    /// Addresses whose balance fetch is currently in progress. Populated by
    /// `ScanEvent::AddressDiscovered`, drained by `ScanEvent::AddressCompleted`.
    /// Keyed by the address string for O(1) membership tests in the renderer.
    pub in_flight_addresses: HashMap<String, InFlightAddress>,
}

impl AccountState {
    pub fn new(data_root: PathBuf, config: Config, known_hosts: Arc<Mutex<KnownHosts>>) -> Self {
        Self {
            scan: None,
            scan_error: None,
            completed_scan: None,
            pending_scan: None,
            partial_scan: WalletScan::default(),
            scanned: None,
            scan_attempt: 0,
            picker: None,
            picker_chains: Vec::new(),
            flash: None,
            broadcast_notice: None,
            drawn_notice: None,
            config,
            current_chain: ChainId::Bitcoin,
            known_hosts,
            data_root,
            tofu_mismatch: None,
            token_rows: Vec::new(),
            in_flight_addresses: HashMap::new(),
        }
    }

    /// A scan in flight until what is returned second is called with its result,
    /// which is to be held till then. The first is the flag that stops it.
    #[cfg(test)]
    pub(crate) fn hang_a_scan(&mut self) -> (Cancel, Box<dyn FnOnce(WalletScan)>) {
        let (tx, rx) = mpsc::channel::<ScanEvent>();
        let cancel = Cancel::default();
        self.pending_scan = Some((rx, CancelOnDrop(cancel.clone())));
        let finish = move |scan| tx.send(ScanEvent::Done(scan)).expect("still wanted");
        (cancel, Box::new(finish))
    }

    /// The scan of this screen once it has finished, never a cached one: what a
    /// send can draw on without walking the addresses again.
    pub(crate) fn finished_scan(&self) -> Option<Arc<WalletScan>> {
        self.scanned.clone()
    }

    /// Drop what was for the eyes of whoever was here, before the screen is
    /// kept past a lock.
    pub(crate) fn put_away(&mut self) {
        self.picker = None;
        self.flash = None;
        // Not on screen until it is drawn again.
        self.drawn_notice = None;
    }

    /// Returns `true` while a scan is in flight.
    pub fn is_scanning(&self) -> bool {
        self.pending_scan.is_some()
    }

    /// Live scan view for the Addresses sub-view: prefer the completed
    /// snapshot when present (so cache-prime + resync shows full data),
    /// otherwise expose the in-flight partial accumulator. Returns the
    /// partial empty-default if neither is populated yet — callers can
    /// check `scan.used.is_empty()` to detect that case.
    pub fn live_scan(&self) -> &WalletScan {
        self.scan.as_ref().unwrap_or(&self.partial_scan)
    }

    /// Unified address rows for the Addresses sub-view. Merges completed
    /// scan entries (balance known) with currently-in-flight entries
    /// (spinner shown). Sorted receive-first, then index ascending.
    pub fn address_rows(&self) -> Vec<AddressRow<'_>> {
        let scan_ref = self.live_scan();
        let mut rows: Vec<AddressRow<'_>> = scan_ref.used.iter().map(AddressRow::Final).collect();
        for (addr, info) in &self.in_flight_addresses {
            // Skip if already in scan.used (race: AddressCompleted might not
            // have fired yet but Used did, or a completed scan holds the entry).
            if !scan_ref.used.iter().any(|u| u.address == *addr) {
                rows.push(AddressRow::InFlight {
                    change: info.change,
                    index: info.index,
                    address: addr.as_str(),
                });
            }
        }
        rows.sort_by_key(|r| match r {
            AddressRow::Final(u) => (u.change, u.index),
            AddressRow::InFlight { change, index, .. } => (*change, *index),
        });
        rows
    }

    /// Poll the pending scan channel, draining all queued events in one pass.
    ///
    /// Returns `true` if state changed (caller should redraw), `false` if the
    /// channel was empty and only the spinner was ticked.
    pub fn poll_scan(&mut self) -> bool {
        let rx = match &self.pending_scan {
            Some((rx, _)) => rx,
            None => return false,
        };
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok(ScanEvent::Used(used)) => {
                    // Defensively remove from in-flight (AddressCompleted may
                    // arrive after Used for the same address; either order is fine).
                    self.in_flight_addresses.remove(&used.address);
                    let total = &mut self.partial_scan.total;
                    total.confirmed = total.confirmed.saturating_add(used.balance.confirmed);
                    total.pending = total.pending.saturating_add(used.balance.pending);
                    self.partial_scan.used.push(used);
                    changed = true;
                }
                Ok(ScanEvent::Done(final_scan)) => {
                    self.scan = Some(final_scan.clone());
                    self.scanned = Some(Arc::new(final_scan.clone()));
                    // Signal the App to persist this fresh snapshot to the
                    // on-disk cache.
                    self.completed_scan = Some(final_scan);
                    self.scan_error = None;
                    self.partial_scan = WalletScan::default();
                    self.in_flight_addresses.clear();
                    self.pending_scan = None;
                    return true;
                }
                Ok(ScanEvent::Tokens(rows)) => {
                    // Append rather than replace: each account streams its own
                    // token rows via a separate ScanEvent::Tokens event.
                    self.token_rows.extend(rows);
                    changed = true;
                }
                Ok(ScanEvent::Error(msg)) => {
                    self.scan_error = Some(msg);
                    self.scan = None;
                    self.partial_scan = WalletScan::default();
                    self.in_flight_addresses.clear();
                    self.pending_scan = None;
                    return true;
                }
                Ok(ScanEvent::TofuMismatch {
                    host,
                    pinned,
                    presented,
                }) => {
                    self.tofu_mismatch = Some(TofuMismatchInfo {
                        host,
                        pinned,
                        presented,
                    });
                    self.scan_error = Some("TOFU mismatch — review trust prompt".into());
                    self.partial_scan = WalletScan::default();
                    self.in_flight_addresses.clear();
                    self.pending_scan = None;
                    return true;
                }
                Ok(ScanEvent::Reset { attempt }) => {
                    // Worker hit a network error and is failing over to a
                    // different Electrum server. Drop the partial state from
                    // the previous attempt; the retry rebuilds from scratch.
                    self.partial_scan = WalletScan::default();
                    self.in_flight_addresses.clear();
                    self.token_rows = Vec::new();
                    self.scan_attempt = attempt;
                    changed = true;
                }
                Ok(ScanEvent::AddressDiscovered {
                    change,
                    index,
                    address,
                }) => {
                    self.in_flight_addresses
                        .insert(address, InFlightAddress { change, index });
                    changed = true;
                }
                Ok(ScanEvent::AddressCompleted { address }) => {
                    self.in_flight_addresses.remove(&address);
                    changed = true;
                }
                Err(TryRecvError::Empty) => {
                    return changed;
                }
                Err(TryRecvError::Disconnected) => {
                    self.scan_error = Some("scan thread panicked".into());
                    self.scan = None;
                    self.partial_scan = WalletScan::default();
                    self.in_flight_addresses.clear();
                    self.pending_scan = None;
                    return true;
                }
            }
        }
    }

    /// Spawn a background thread to run the gap-limit scan.
    ///
    /// For Bitcoin-family chains the worker calls
    /// `scan_used_addresses_streaming` and sends a `ScanEvent::Used` for every
    /// discovered address before a final `ScanEvent::Done`. For EVM/Monero the
    /// degenerate single-address case sends one `Used` followed by `Done` so
    /// the consumer's event loop is uniform across all chain types.
    ///
    /// `cached` — optional snapshot to display **immediately** while the fresh
    /// scan runs in the background. Pass `None` to force a fully cleared
    /// view (used by `R` resync). The cache is *not* mutated here; on
    /// completion the caller persists the new scan via `completed_scan`.
    pub fn start_load(&mut self, wallet: &UnlockedWallet, cached: Option<Arc<WalletScan>>) {
        debug!(
            "start_load (scan) for chain {:?} cached={}",
            self.current_chain,
            cached.is_some()
        );

        // Show cached snapshot if available so the card is populated
        // instantly; the background scan refreshes it transparently.
        self.scan = cached.map(|c| (*c).clone());
        self.scan_error = None;
        self.completed_scan = None;
        self.partial_scan = WalletScan::default();
        self.scanned = None;
        self.in_flight_addresses.clear();
        self.token_rows = Vec::new();
        self.scan_attempt = 1;
        self.flash = None;

        let chain = self.current_chain;
        let config = self.config.clone();
        let gap_limit = config.chains.get(&chain).map(|c| c.gap_limit).unwrap_or(20);

        // The thread goes on past a lock, so it is given no seed.
        let keys = match ScanKeys::derive(chain, wallet.seed().as_bytes(), gap_limit) {
            Ok(keys) => keys,
            Err(e) => {
                self.scan_error = Some(format!("derive: {e}"));
                self.pending_scan = None;
                return;
            }
        };
        let known_hosts = Arc::clone(&self.known_hosts);
        let data_root = self.data_root.clone();
        let cancel = Cancel::default();
        let worker = cancel.clone();

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let ctx = ScanCtx {
                config: &config,
                known_hosts: &known_hosts,
                data_root: &data_root,
                cancel: &worker,
            };
            scan_thread_streaming(chain, &ctx, &keys, gap_limit, &tx);
        });

        self.pending_scan = Some((rx, CancelOnDrop(cancel)));
    }

    /// Open the chain switcher picker.
    fn open_picker(&mut self) {
        let mut chains: Vec<ChainId> = self.config.chains.keys().cloned().collect();
        if chains.is_empty() {
            self.flash = Some("no chains configured — edit settings".into());
            return;
        }
        // Stable sort so the list is deterministic across renders.
        chains.sort_by_key(|c| c.display_name());
        self.picker_chains = chains.clone();
        let source = ChainPickerSource::new(chains);
        self.picker = Some(hjkl_picker::Picker::new(Box::new(source)));
    }

    /// Pick the best receive address + its derivation path for the Receive
    /// screen.
    ///
    /// Returns the first used receive address (change=0) if any exist;
    /// otherwise falls back to deriving index 0. No server is asked: this runs
    /// on the UI thread, where nothing may wait, the idle lock included.
    pub fn pick_receive(&self, wallet: &UnlockedWallet) -> Option<(Address, String)> {
        // Try first used receive address (change=0) from the scan.
        if let Some(scan) = &self.scan
            && let Some(used) = scan.used.iter().find(|u| u.change == 0)
        {
            let addr = Address::new(used.address.clone(), self.current_chain);
            let path = derivation_path(self.current_chain, 0, used.index);
            return Some((addr, path));
        }

        // Fallback: derive index 0 from the wallet seed.
        let addr = first_address(self.current_chain, wallet.seed().as_bytes()).ok()?;
        let path = derivation_path(self.current_chain, 0, 0);
        Some((addr, path))
    }

    /// Keybind reference for the contextual help overlay.
    pub fn help_lines(&self) -> Vec<(String, String)> {
        vec![
            ("r".into(), "Open receive screen".into()),
            ("s".into(), "Open send screen".into()),
            ("b".into(), "Open address book".into()),
            ("d".into(), "View used addresses".into()),
            ("R".into(), "Force resync (ignore cache)".into()),
            ("S".into(), "Open settings".into()),
            ("p".into(), "Open chain picker".into()),
            ("q / Esc".into(), "Lock wallet".into()),
            ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
            ("?".into(), "Show this help".into()),
        ]
    }

    /// Route a keypress. Returns an action when the screen wants to transition.
    ///
    /// Most navigation keys are responsive even while a scan runs; only
    /// `R` (force resync) is blocked. See module-level docs for details.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<AccountAction> {
        // Ctrl-C / Ctrl-D quit.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'))
        {
            return Some(AccountAction::Quit);
        }

        // Picker overlay absorbs keys when open.
        if let Some(picker) = &mut self.picker {
            match crate::keys::picker_key(picker, key) {
                PickerEvent::Cancel => {
                    self.picker = None;
                }
                PickerEvent::Select(PickerAction::None) | PickerEvent::None => {
                    picker.refresh();
                }
                PickerEvent::Select(PickerAction::Custom(payload)) => {
                    self.picker = None;
                    if let Some(&chain) = payload
                        .downcast::<usize>()
                        .ok()
                        .and_then(|idx| self.picker_chains.get(*idx))
                    {
                        self.current_chain = chain;
                        return Some(AccountAction::ChainSwitched);
                    }
                }
            }
            return None;
        }

        match key.code {
            // `r` (Receive) is always available — `pick_receive` falls back
            // to deriving address index 0 when no scan data exists, so the
            // user can always show a deposit address.
            KeyCode::Char('r') => {
                return Some(AccountAction::OpenReceive);
            }
            // `s` (Send) needs a known balance. Allow whenever *any* scan
            // data is present — cached, completed, or in-flight partial —
            // so the user isn't left staring at the spinner. If only the
            // partial accumulator has data we use its running total.
            KeyCode::Char('s') if self.scan.is_some() || !self.partial_scan.used.is_empty() => {
                let total_balance_sats = self
                    .scan
                    .as_ref()
                    .map(|s| s.total.total())
                    .unwrap_or_else(|| self.partial_scan.total.total());
                return Some(AccountAction::OpenSend {
                    chain: self.current_chain,
                    account: 0,
                    total_balance_sats,
                });
            }
            // `b` (Address book) is independent of scan state.
            KeyCode::Char('b') => {
                return Some(AccountAction::OpenAddressBook);
            }
            // `d` opens the streaming Addresses sub-view as long as *some*
            // used address is known — either from a completed scan or from
            // the in-flight partial accumulator. The sub-view borrows the
            // live scan from this AccountState so new used addresses appear
            // as the worker discovers them.
            KeyCode::Char('d')
                if self
                    .scan
                    .as_ref()
                    .map(|s| !s.used.is_empty())
                    .unwrap_or(false)
                    || !self.partial_scan.used.is_empty() =>
            {
                return Some(AccountAction::OpenAddresses);
            }
            // `R` (force resync) is degenerate while a scan is already in
            // flight — block to keep the running scan and avoid races.
            KeyCode::Char('R') if !self.is_scanning() => {
                return Some(AccountAction::Resync);
            }
            KeyCode::Char('S') => {
                return Some(AccountAction::OpenSettings);
            }
            KeyCode::Char('p') => self.open_picker(),
            KeyCode::Char('q') | KeyCode::Esc => return Some(AccountAction::Lock),
            KeyCode::Char('?') => return Some(AccountAction::ShowHelp),
            _ => {}
        }

        None
    }
}

/// Shared context passed to the scan worker and each scan attempt.
/// Bundles connection context to keep argument counts under the clippy limit.
struct ScanCtx<'a> {
    config: &'a Config,
    known_hosts: &'a Arc<Mutex<KnownHosts>>,
    data_root: &'a Path,
    cancel: &'a Cancel,
}

/// Streaming worker function executed on the background thread.
///
/// For Bitcoin-family chains: calls `scan_used_addresses_streaming`, sending a
/// `ScanEvent::Used` for each discovered address as it is found, then
/// `ScanEvent::Done` with the final `WalletScan` once the walk completes.
///
/// For Ethereum / BSC / Monero: builds a degenerate single-entry scan from
/// a single derived address + balance query, sends one `ScanEvent::Used`
/// followed by `ScanEvent::Done` to keep the consumer uniform.
///
/// On any error, sends `ScanEvent::Error(msg)` and returns.
fn scan_thread_streaming(
    chain: ChainId,
    ctx: &ScanCtx<'_>,
    keys: &ScanKeys,
    gap_limit: u32,
    tx: &std::sync::mpsc::Sender<ScanEvent>,
) {
    debug!("scan_thread_streaming for chain {:?}", chain);

    // Outer retry loop: each attempt rebuilds the ActiveChain via
    // `from_chain_id` → `try_endpoints`, which re-shuffles the endpoint
    // list. So consecutive attempts try different servers (with a small
    // random chance of repeating). Capped at MAX_SCAN_ATTEMPTS.
    for attempt in 1..=MAX_SCAN_ATTEMPTS {
        // After the first attempt, signal a reset so the UI clears any
        // partial Used entries from the previous server's run.
        if attempt > 1 {
            let _ = tx.send(ScanEvent::Reset { attempt });
        }

        let outcome = run_scan_attempt(chain, ctx, keys, gap_limit, tx);
        match outcome {
            AttemptResult::Done => return,
            AttemptResult::Fatal(msg) => {
                let _ = tx.send(ScanEvent::Error(msg));
                return;
            }
            AttemptResult::TofuMismatch {
                host,
                pinned,
                presented,
            } => {
                // Security signal — surface the remediation overlay via a
                // dedicated event rather than a plain error string.
                let _ = tx.send(ScanEvent::TofuMismatch {
                    host,
                    pinned,
                    presented,
                });
                return;
            }
            AttemptResult::Retry(reason) => {
                debug!("scan attempt {attempt} failed: {reason}; retrying");
                if attempt == MAX_SCAN_ATTEMPTS {
                    // `reason` is already prefixed with the chain name by
                    // classify(); don't double-prefix.
                    let _ = tx.send(ScanEvent::Error(format!(
                        "all {MAX_SCAN_ATTEMPTS} endpoints failed — last: {reason}"
                    )));
                    return;
                }
            }
        }
    }
}

fn run_scan_attempt(
    chain: ChainId,
    ctx: &ScanCtx<'_>,
    keys: &ScanKeys,
    gap_limit: u32,
    tx: &std::sync::mpsc::Sender<ScanEvent>,
) -> AttemptResult {
    let active = match ActiveChain::from_chain_id(
        chain,
        ctx.config,
        ctx.known_hosts,
        ctx.data_root,
        ctx.cancel,
    ) {
        Ok(a) => a,
        Err(e) => {
            // Connect failure across all endpoints — try_endpoints already
            // retried internally, no point in retrying at this layer.
            return retry::classify(chain, "connect", e);
        }
    };

    match (active, keys) {
        (ActiveChain::Bitcoin(btc_chain), ScanKeys::Bitcoin(key)) => {
            let tx_disc = tx.clone();
            let mut on_discovered = |change: u32, index: u32, addr: &str| {
                let _ = tx_disc.send(ScanEvent::AddressDiscovered {
                    change,
                    index,
                    address: addr.to_string(),
                });
            };
            let tx_comp = tx.clone();
            let mut on_completed =
                |_change: u32, _index: u32, addr: &str, used: Option<&UsedAddress>| {
                    if let Some(u) = used {
                        let _ = tx_comp.send(ScanEvent::Used(u.clone()));
                    }
                    let _ = tx_comp.send(ScanEvent::AddressCompleted {
                        address: addr.to_string(),
                    });
                };
            match btc_chain.scan_used_addresses_streaming(
                key,
                gap_limit,
                &mut on_discovered,
                &mut on_completed,
            ) {
                Ok(scan) => {
                    let _ = tx.send(ScanEvent::Done(scan));
                    AttemptResult::Done
                }
                Err(e) => retry::classify(chain, "scan", e),
            }
        }
        (ActiveChain::Ethereum(eth_chain, tokens), ScanKeys::Ethereum(addresses)) => {
            // Multi-account gap walk: m/44'/60'/N'/0/0 from N=0.
            // Account 0 always reported; gap walk continues until gap_limit
            // consecutive empty accounts stop it.
            //
            // We accumulate the full WalletScan locally so Done carries a
            // correct final snapshot (the UI promotes partial→scan on Done).
            let mut final_scan = hodl_chain_bitcoin::WalletScan::default();

            let scan_result = eth_chain.scan_accounts_streaming(
                addresses,
                gap_limit,
                &tokens,
                &mut |acct, addr_str, native_wei, token_results| {
                    let balance = hodl_chain_bitcoin::BalanceSplit {
                        confirmed: native_wei.min(u64::MAX as u128) as u64,
                        pending: 0,
                    };
                    final_scan.total.confirmed =
                        final_scan.total.confirmed.saturating_add(balance.confirmed);
                    let used = UsedAddress {
                        account: acct,
                        index: 0,
                        change: 0,
                        address: addr_str,
                        balance,
                    };
                    final_scan.used.push(used.clone());
                    let _ = tx.send(ScanEvent::Used(used));

                    if !token_results.is_empty() {
                        let rows: Vec<TokenRow> = token_results
                            .into_iter()
                            .map(|(spec, res)| TokenRow::from_spec_result(acct, &spec, res))
                            .collect();
                        let _ = tx.send(ScanEvent::Tokens(rows));
                    }
                },
            );
            match scan_result {
                Ok(()) => {
                    let _ = tx.send(ScanEvent::Done(final_scan));
                    AttemptResult::Done
                }
                Err(e) => retry::classify(chain, "scan", e),
            }
        }
        (ActiveChain::Monero(xmr_chain), ScanKeys::Monero(address)) => {
            single_address_scan(chain, tx, || {
                let amount = xmr_chain.balance(address).map_err(|e| (e, "balance"))?;
                Ok((address.as_str().to_string(), amount.atoms() as u64))
            })
        }
        _ => unreachable!("the chain and its keys are of one ChainId"),
    }
}

/// Run a single derive-and-balance call as one Used + one Done event.
/// Used by EVM/Monero where the wallet has only one externally-derived
/// address. The closure returns `(address_string, balance_atoms)`.
fn single_address_scan(
    chain: ChainId,
    tx: &std::sync::mpsc::Sender<ScanEvent>,
    work: impl FnOnce() -> std::result::Result<(String, u64), (hodl_core::error::Error, &'static str)>,
) -> AttemptResult {
    match work() {
        Ok((address, atoms)) => {
            let balance = hodl_chain_bitcoin::BalanceSplit {
                confirmed: atoms,
                pending: 0,
            };
            let used = UsedAddress {
                account: 0,
                index: 0,
                change: 0,
                address,
                balance,
            };
            let _ = tx.send(ScanEvent::Used(used.clone()));
            let _ = tx.send(ScanEvent::Done(WalletScan {
                total: balance,
                used: vec![used],
                highest_index_receive: 0,
                highest_index_change: 0,
            }));
            AttemptResult::Done
        }
        Err((e, stage)) => retry::classify(chain, stage, e),
    }
}

// ── Rendering ─────────────────────────────────────────────────────────────

/// As many rows as `text` takes at `width`, with one more per line for what
/// wrapping at word ends costs.
fn wrapped_rows(text: &str, width: usize) -> u16 {
    let rows = text
        .lines()
        .map(|line| line.chars().count().div_ceil(width) + 1)
        .sum::<usize>();
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// Names the servers found showing another certificate than their pinned one.
/// The prompt opens only when no server of the chain connects, so this is what
/// tells the user of one that another server covered for.
fn mismatch_warning(known_hosts: &Mutex<KnownHosts>) -> String {
    let known_hosts = known_hosts.lock().unwrap_or_else(PoisonError::into_inner);
    let hosts: Vec<&str> = known_hosts.mismatched().collect();
    if hosts.is_empty() {
        return String::new();
    }
    format!(
        "Certificate changed, so not used: {}. If expected, remove the line from \
         known_hosts.toml and restart; if not, someone may be intercepting.",
        hosts.join(", ")
    )
}

/// Human-readable purpose label for the card title.
fn purpose_label(chain: ChainId) -> &'static str {
    match chain {
        ChainId::Bitcoin | ChainId::BitcoinTestnet | ChainId::Litecoin => "Bip84 P2WPKH",
        ChainId::Dogecoin => "Bip44 P2PKH",
        ChainId::Navio => "Bip84 P2WPKH",
        ChainId::BitcoinCash => "Bip44 CashAddr",
        ChainId::Ethereum => "Bip44 ERC-20",
        ChainId::BscMainnet => "Bip44 BEP-20",
        ChainId::Monero => "Bip44 XMR",
    }
}

pub fn draw(f: &mut Frame, area: Rect, state: &mut AccountState) {
    let outer_block = Block::default()
        .title(" hodl • Accounts ")
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Green));
    let outer_inner = outer_block.inner(area);
    f.render_widget(outer_block, area);

    // Split outer inner into top padding, card area, messages, status + hint.
    let flash_rows = if state.flash.is_some() { 4 } else { 0 };
    let width = usize::from(outer_inner.width.max(1));
    let spare = outer_inner.height.saturating_sub(flash_rows + 3);
    // The notice gets its rows first: once drawn it can be dismissed, so
    // nothing may push what it says of a send off the screen.
    let notice = state.broadcast_notice.as_deref().unwrap_or_default();
    let notice_rows = wrapped_rows(notice, width).min(spare);
    let notice_fits = wrapped_rows(notice, width) <= notice_rows;
    let warning = mismatch_warning(&state.known_hosts);
    let warning_rows = wrapped_rows(&warning, width).min(spare - notice_rows);
    let outer_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1), // card + padding
            Constraint::Length(warning_rows),
            Constraint::Length(notice_rows),
            Constraint::Length(flash_rows),
            Constraint::Length(1), // status line
            Constraint::Length(1), // hint bar
        ])
        .split(outer_inner);

    // Centre the card horizontally (~50% of width, min 54).
    let card_width = (outer_inner.width / 2).max(54).min(outer_inner.width);
    let card_x = outer_inner.x + (outer_inner.width.saturating_sub(card_width)) / 2;

    // Card height: border top + blank + 3 balance rows + blank + 2 info rows +
    // blank + 2 hint rows + border bottom = 12
    let card_height = 12u16.min(outer_chunks[0].height);
    let card_y = outer_chunks[0].y + (outer_chunks[0].height.saturating_sub(card_height)) / 2;

    let card_area = Rect::new(card_x, card_y, card_width, card_height);

    // Card title: "<chain> · <purpose>"
    let chain_name = state.current_chain.display_name();
    let purpose = purpose_label(state.current_chain);
    let card_title = format!(" {chain_name} · {purpose} ");

    let card_block = Block::default()
        .title(card_title)
        .title_style(Style::default().add_modifier(Modifier::BOLD))
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::White));

    let card_inner = card_block.inner(card_area);
    f.render_widget(card_block, card_area);

    let gap_limit = state
        .config
        .chains
        .get(&state.current_chain)
        .map(|c| c.gap_limit)
        .unwrap_or(20);

    // Pick which scan snapshot to render: the cached/completed one when
    // present (so cache-prime + resync shows the existing numbers), else
    // the partial accumulator that's filling in during a fresh scan.
    let display_scan: Option<&WalletScan> = state.scan.as_ref().or({
        if state.is_scanning() {
            Some(&state.partial_scan)
        } else {
            None
        }
    });
    // Build card body lines.
    let body_lines: Vec<Line> = if let Some(ref err) = state.scan_error.clone() {
        // Scan failed — render error in the card body.
        vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("  error: {err}"),
                Style::default().fg(Color::Red),
            )),
            Line::from(""),
        ]
    } else if let Some(scan) = display_scan {
        let confirmed = format::format_amount(scan.total.confirmed, state.current_chain);
        let pending = format::format_amount(scan.total.pending, state.current_chain);
        let total = format::format_amount(scan.total.total(), state.current_chain);
        let used_count = scan.used.len();
        // Spinner suffix only while a scan is in flight.
        let suffix: Span = if state.is_scanning() {
            Span::styled(
                format!("  {}", hjkl_editor_tui::spinner::frame()),
                Style::default().fg(Color::Cyan),
            )
        } else {
            Span::raw("")
        };
        let mut lines = vec![
            Line::from(""),
            Line::from(vec![
                Span::raw(format!("   confirmed:    {confirmed}")),
                suffix.clone(),
            ]),
            Line::from(vec![
                Span::raw(format!("   pending:      {pending}")),
                suffix.clone(),
            ]),
            Line::from(vec![
                Span::raw(format!("   total:        {total}")),
                suffix.clone(),
            ]),
        ];
        // ERC-20 / BEP-20 token rows (EVM chains only).
        // Each row carries an account index; suffix with [acct N] when N > 0
        // so the user can see which HD account holds each token balance.
        for row in &state.token_rows {
            let acct_suffix = if row.account > 0 {
                format!(" [acct {}]", row.account)
            } else {
                String::new()
            };
            let line = match &row.balance {
                Ok(atoms) => {
                    let formatted = format::format_token(*atoms, row.decimals, &row.symbol);
                    Line::from(Span::raw(format!(
                        "   token:        {formatted}{acct_suffix}"
                    )))
                }
                Err(msg) => Line::from(Span::styled(
                    format!("   err:          {}{acct_suffix} — {msg}", row.symbol),
                    Style::default().fg(Color::DarkGray),
                )),
            };
            lines.push(line);
        }
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::raw(format!("   used addresses:  {used_count}")),
            suffix,
        ]));
        lines.push(Line::from(format!("   gap limit:       {gap_limit}")));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "   r receive · s send · b book · S settings",
            Style::default().fg(Color::DarkGray),
        )));
        lines.push(Line::from(Span::styled(
            "   p picker · d addresses · R resync · q lock · ? help",
            Style::default().fg(Color::DarkGray),
        )));
        lines
    } else {
        // No scan, no error, not scanning — initial placeholder.
        vec![
            Line::from(""),
            Line::from(Span::styled(
                "  press any key to start",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(""),
        ]
    };

    let body_para = Paragraph::new(body_lines);
    f.render_widget(body_para, card_inner);

    let warning = Paragraph::new(warning)
        .style(Style::default().fg(Color::Red))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    f.render_widget(warning, outer_chunks[1]);

    if let Some(msg) = &state.broadcast_notice {
        let notice = Paragraph::new(msg.as_str())
            .style(Style::default().fg(Color::Yellow))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true });
        f.render_widget(notice, outer_chunks[2]);
    }
    // One cut short has not been read, so it is not to be dismissed.
    state.drawn_notice = state.broadcast_notice.clone().filter(|_| notice_fits);

    if let Some(msg) = &state.flash {
        let flash = Paragraph::new(msg.as_str())
            .style(Style::default().fg(Color::Yellow))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true });
        f.render_widget(flash, outer_chunks[3]);
    }

    // Status line.
    let (status_text, status_color) = if state.is_scanning() {
        let frame = hjkl_editor_tui::spinner::frame();
        let attempt_suffix = if state.scan_attempt > 1 {
            format!(" (attempt {}/{MAX_SCAN_ATTEMPTS})", state.scan_attempt)
        } else {
            String::new()
        };
        // If a cached/previous scan is present, frame this as a refresh
        // rather than a from-scratch scan — the user is looking at the
        // cached numbers and we're transparently revalidating them.
        let label = if state.scan.is_some() {
            "refreshing".to_string()
        } else {
            let n = state.partial_scan.used.len();
            format!("scanning {n} used so far")
        };
        (
            format!("{chain_name} · {label}{attempt_suffix}  {frame}"),
            Color::Cyan,
        )
    } else if let Some(ref err) = state.scan_error {
        (format!("{chain_name} · scan failed: {err}"), Color::Red)
    } else if let Some(ref scan) = state.scan {
        let n = scan.used.len();
        (format!("{chain_name} · synced {n}/{n} used"), Color::Green)
    } else {
        (chain_name.to_string(), Color::DarkGray)
    };

    let status = Paragraph::new(Line::from(Span::styled(
        status_text,
        Style::default().fg(status_color),
    )))
    .alignment(Alignment::Center);
    f.render_widget(status, outer_chunks[4]);

    // Hint bar.
    let hint = Paragraph::new(Line::from(Span::styled(
        "r receive · s send · b book · d addresses · R resync · S settings · p picker · q lock · ? help",
        Style::default().fg(Color::DarkGray),
    )))
    .alignment(Alignment::Center);
    f.render_widget(hint, outer_chunks[5]);

    // Picker overlay drawn on top.
    if state.picker.is_some() {
        draw_picker_overlay(f, area, state);
    }
}

fn draw_picker_overlay(f: &mut Frame, area: Rect, state: &mut AccountState) {
    let Some(picker) = &mut state.picker else {
        return;
    };
    picker.refresh();

    // Centre a 50×15 box.
    let w = area.width.min(60);
    let h = area.height.min(16);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let overlay = Rect::new(x, y, w, h);

    let block = Block::default()
        .title(format!(" {} ", picker.title()))
        .borders(Borders::ALL)
        .style(Style::default().bg(Color::Black));
    let inner = block.inner(overlay);
    f.render_widget(ratatui::widgets::Clear, overlay);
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

    // Query input.
    let query = picker.query.text();
    let query_para = Paragraph::new(query)
        .block(Block::default().borders(Borders::BOTTOM))
        .style(Style::default().fg(Color::White));
    f.render_widget(query_para, chunks[0]);

    let list = Paragraph::new(rows);
    f.render_widget(list, chunks[1]);
}

// ── Chain picker source ────────────────────────────────────────────────────

struct ChainPickerSource {
    chains: Vec<ChainId>,
}

impl ChainPickerSource {
    fn new(chains: Vec<ChainId>) -> Self {
        Self { chains }
    }
}

impl PickerLogic for ChainPickerSource {
    fn title(&self) -> &str {
        "chains"
    }

    fn item_count(&self) -> usize {
        self.chains.len()
    }

    fn label(&self, idx: usize) -> String {
        self.chains
            .get(idx)
            .map(|c| c.display_name().to_string())
            .unwrap_or_default()
    }

    fn match_text(&self, idx: usize) -> String {
        self.label(idx)
    }

    fn has_preview(&self) -> bool {
        false
    }

    fn select(&self, idx: usize) -> PickerAction {
        PickerAction::Custom(Box::new(idx))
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
    use std::sync::mpsc;

    use super::*;

    fn make_state() -> AccountState {
        use tempfile::TempDir;
        let tmp = TempDir::new().unwrap();
        AccountState::new(
            tmp.path().to_path_buf(),
            Config::default(),
            Arc::new(Mutex::new(KnownHosts::default())),
        )
    }

    #[test]
    fn a_partial_total_too_large_to_add_up_does_not_wrap() {
        let mut state = make_state();
        let (tx, rx) = mpsc::channel();
        state.pending_scan = Some((rx, CancelOnDrop(Cancel::default())));
        for index in 0..2 {
            let used = UsedAddress {
                account: 0,
                index,
                change: 0,
                address: format!("address {index}"),
                balance: hodl_chain_bitcoin::BalanceSplit {
                    confirmed: u64::MAX,
                    pending: u64::MAX,
                },
            };
            tx.send(ScanEvent::Used(used)).unwrap();
        }
        state.poll_scan();
        assert_eq!(state.partial_scan.total.total(), u64::MAX);
    }

    #[test]
    fn dropping_the_accounts_state_cancels_its_scan() {
        let mut state = make_state();
        let cancel = Cancel::default();
        let (_tx, rx) = mpsc::channel();
        state.pending_scan = Some((rx, CancelOnDrop(cancel.clone())));
        drop(state);
        assert!(cancel.check().is_err());
    }

    /// The wallet of the BIP-39 test phrase, unlocked.
    fn abandon_wallet(dir: &Path) -> UnlockedWallet {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon \
                      abandon abandon abandon about";
        let kdf = hodl_wallet::vault::KdfParams::testing();
        let wallet = hodl_wallet::Wallet::create(dir, "w", phrase, "", b"pw", kdf).unwrap();
        wallet.unlock(b"pw").unwrap()
    }

    #[test]
    fn the_receive_address_needs_no_server() {
        let mut state = make_state();
        state.config.chains.clear();
        let dir = tempfile::tempdir().unwrap();
        let wallet = abandon_wallet(dir.path());
        let (address, path) = state.pick_receive(&wallet).expect("an address");
        assert_eq!(
            address.as_str(),
            "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu"
        );
        assert_eq!(path, "m/84'/0'/0'/0/0");
    }

    #[test]
    fn a_notice_with_no_room_is_not_taken_as_drawn() {
        let mut state = make_state();
        state.broadcast_notice = Some("Bitcoin transaction may have been sent".into());
        // Inside the borders, three rows: none to spare for the notice.
        let backend = ratatui::backend::TestBackend::new(80, 5);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, f.area(), &mut state)).unwrap();
        assert_eq!(state.drawn_notice, None);
    }

    #[test]
    fn a_notice_is_not_pushed_off_by_the_certificate_warning() {
        let mut state = make_state();
        for n in 1..=5 {
            let host = format!("electrum{n}.example.org:50002");
            state.known_hosts.lock().unwrap().note_mismatch(host);
        }
        let notice = format!(
            "Bitcoin transaction {} may have been sent. Broadcast failed: network error: \
             no reply within 30 s END",
            "a".repeat(64)
        );
        state.broadcast_notice = Some(notice);
        // The second has not room for both in full.
        for (height, room_for_all) in [(24, true), (10, false)] {
            let backend = ratatui::backend::TestBackend::new(80, height);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal.draw(|f| draw(f, f.area(), &mut state)).unwrap();
            let buffer = terminal.backend().buffer();
            let shown: String = buffer.content().iter().map(|c| c.symbol()).collect();
            assert!(shown.contains("END"), "{shown}");
            assert!(shown.contains("Certificate changed"), "{shown}");
            if room_for_all {
                assert!(shown.contains("electrum5.example.org"), "{shown}");
            }
        }
    }

    /// The fake server cancels the scan while it answers the handshake: the
    /// scan may send nothing after that, here or on a new connection.
    #[test]
    fn a_cancelled_scan_makes_no_further_request_or_connection() {
        use std::io::{
            BufRead,
            BufReader,
            Write,
        };
        use std::net::{
            TcpListener,
            TcpStream,
        };
        use std::time::Duration;

        use hodl_config::{
            ChainConfig,
            Endpoint,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel = Cancel::default();
        let on_server = cancel.clone();
        let (seen_tx, seen) = mpsc::channel();
        let (accepted_tx, accepted) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            on_server.cancel();
            stream
                .write_all(b"{\"id\":1,\"result\":[\"fake\",\"1.4\"]}\n")
                .unwrap();
            line.clear();
            // Returns on the next request, or when the scan hangs up.
            lines.read_line(&mut line).unwrap();
            seen_tx.send(line).unwrap();
            drop((stream, lines));
            // Hang up on anything further, so a regression cannot block.
            while let Ok((_, peer)) = listener.accept() {
                if accepted_tx.send(peer).is_err() {
                    break;
                }
            }
        });

        let mut config = Config::default();
        config.chains.insert(
            ChainId::Bitcoin,
            ChainConfig {
                endpoints: vec![Endpoint::Electrum {
                    url: format!("tcp://127.0.0.1:{port}"),
                    tls: false,
                }],
                ..ChainConfig::default()
            },
        );
        let known_hosts = Arc::new(Mutex::new(KnownHosts::default()));
        let data_root = tempfile::tempdir().unwrap();
        let ctx = ScanCtx {
            config: &config,
            known_hosts: &known_hosts,
            data_root: data_root.path(),
            cancel: &cancel,
        };
        let (tx, _rx) = mpsc::channel();
        let keys = ScanKeys::derive(ChainId::Bitcoin, &[7; 64], 20).unwrap();
        scan_thread_streaming(ChainId::Bitcoin, &ctx, &keys, 20, &tx);

        let wait = Duration::from_secs(10);
        assert_eq!(seen.recv_timeout(wait).unwrap(), "", "a request was sent");
        // Connections are accepted in order, so ours is next unless the scan
        // made one.
        let ours = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert_eq!(
            accepted.recv_timeout(wait).unwrap(),
            ours.local_addr().unwrap()
        );
    }

    #[test]
    fn a_flash_message_is_drawn() {
        let mut state = make_state();
        state.flash = Some("address book could not be read".into());
        let backend = ratatui::backend::TestBackend::new(80, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, f.area(), &mut state)).unwrap();
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(
            screen.contains("address book could not be read"),
            "{screen}"
        );
    }

    #[test]
    fn a_broadcast_outcome_is_drawn_with_a_flash_message() {
        let mut state = make_state();
        state.broadcast_notice = Some(format!("sent: {}END", "a".repeat(64)));
        state.flash = Some("pin retained".into());
        let backend = ratatui::backend::TestBackend::new(80, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, f.area(), &mut state)).unwrap();
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("END"), "{screen}");
        assert!(screen.contains("pin retained"), "{screen}");
    }

    #[test]
    fn a_long_broadcast_outcome_is_drawn_to_its_end() {
        let mut state = make_state();
        state.broadcast_notice = Some(format!("{}END", "word ".repeat(100)));
        let backend = ratatui::backend::TestBackend::new(80, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, f.area(), &mut state)).unwrap();
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("END"), "{screen}");
        assert_eq!(state.drawn_notice, state.broadcast_notice);
    }

    #[test]
    fn chain_picker_enter_switches_to_the_picked_chain() {
        let mut state = make_state();
        state.config.chains = [ChainId::Ethereum, ChainId::Litecoin]
            .into_iter()
            .map(|c| (c, Default::default()))
            .collect();
        state.current_chain = ChainId::Bitcoin;
        state.open_picker();
        // Sorted by name: Ethereum, then Litecoin.
        assert!(state.handle_key(KeyEvent::from(KeyCode::Down)).is_none());
        let action = state.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(action, Some(AccountAction::ChainSwitched)));
        assert_eq!(state.current_chain, ChainId::Litecoin);
        assert!(state.picker.is_none(), "selecting closes the picker");
    }

    #[test]
    fn poll_scan_sets_tofu_mismatch_and_clears_pending() {
        let mut state = make_state();
        let (tx, rx) = mpsc::channel();
        state.pending_scan = Some((rx, CancelOnDrop::default()));

        tx.send(ScanEvent::TofuMismatch {
            host: "electrum.example.com:50002".into(),
            pinned: "aabbcc".into(),
            presented: "112233".into(),
        })
        .unwrap();
        drop(tx);

        let changed = state.poll_scan();
        assert!(changed, "poll_scan should return true on TofuMismatch");
        assert!(
            state.tofu_mismatch.is_some(),
            "tofu_mismatch must be set after TofuMismatch event"
        );
        assert!(
            state.pending_scan.is_none(),
            "pending_scan must be cleared after TofuMismatch event"
        );
        assert!(
            state.scan_error.is_some(),
            "scan_error should be set to the short prompt string"
        );
        let info = state.tofu_mismatch.as_ref().unwrap();
        assert_eq!(info.host, "electrum.example.com:50002");
        assert_eq!(info.pinned, "aabbcc");
        assert_eq!(info.presented, "112233");
    }
}
