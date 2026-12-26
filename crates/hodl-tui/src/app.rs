//! Top-level app state machine.
//!
//! Drives the Screen enum through its lifecycle:
//! Lock → (unlock) → Accounts → Receive / Settings.
//! Re-entering Lock from any screen is a re-lock, not a quit.

use std::path::{
    Path,
    PathBuf,
};
use std::sync::{
    Arc,
    Mutex,
};
use std::time::Duration;

use anyhow::{
    Result,
    anyhow,
};
use crossterm::event::{
    Event,
    KeyEventKind,
    MouseEventKind,
};
use ratatui::Terminal;
use ratatui::backend::Backend;

use hodl_config::{
    AddressBook,
    Config,
    ConfigError,
    KnownHosts,
};
use hodl_core::ChainId;
use hodl_wallet::{
    UnlockedWallet,
    Wallet,
};

use crate::account::{
    self,
    AccountAction,
    AccountState,
};
use crate::address_book::{
    self,
    AddressBookAction,
    AddressBookState,
};
use crate::addresses::{
    self,
    AddressesAction,
    AddressesState,
};
use crate::broadcasts::LeftBroadcasts;
use crate::clipboard::ClipboardHandle;
use crate::events;
use crate::help::{
    HelpAction,
    HelpOverlay,
};
use crate::idle::IdleTimer;
use crate::lock::{
    self,
    Outcome as LockOutcome,
};
use crate::onboarding::{
    self,
    OnboardingMode,
    OnboardingOutcome,
    OnboardingState,
};
use crate::receive::{
    self,
    ReceiveAction,
    ReceiveState,
};
use crate::scan_cache::ScanCache;
use crate::send::{
    self,
    SendAction,
    SendState,
};
use crate::settings::{
    self,
    SettingsAction,
    SettingsState,
};
use crate::tofu_overlay::{
    TofuAction,
    TofuOverlay,
    trust_new,
};

/// Idle timeout used when the config sets `idle_timeout_secs` to zero.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Which screen triggered the TOFU mismatch (used to decide how to respawn
/// the scan after the user trusts the new cert).
enum TofuOrigin {
    Scan,
}

// Box large variants to keep the enum footprint smaller.
#[allow(clippy::large_enum_variant)]
enum Screen {
    Lock,
    Onboarding(Box<OnboardingState>),
    Accounts(Box<AccountState>),
    AddressBook(Box<AddressBookState>),
    /// Streaming Addresses sub-view. Holds the live `AccountState` so the
    /// scan worker keeps running and new used addresses appear in the
    /// table as they're discovered. On close the `accounts` field is
    /// moved back into `Screen::Accounts` so no re-scan triggers.
    Addresses {
        addresses: Box<AddressesState>,
        accounts: Box<AccountState>,
    },
    Receive(ReceiveState),
    Send(Box<SendState>),
    Settings,
}

pub struct App {
    data_root: PathBuf,
    wallet: Option<Wallet>,
    unlocked: Option<UnlockedWallet>,
    config: Config,
    screen: Screen,
    /// The deadline every unlocked screen locks by, its timeout from
    /// `config.lock.idle_timeout_secs`.
    idle: IdleTimer,
    clipboard: ClipboardHandle,
    /// Contextual help overlay; drawn on top of the active screen when `Some`.
    help_overlay: Option<HelpOverlay>,
    /// TOFU remediation overlay; drawn on top of the active screen when `Some`.
    /// Tuple of (overlay widget, origin screen) so we know what to respawn
    /// after the user trusts the new cert.
    tofu_overlay: Option<(TofuOverlay, TofuOrigin)>,
    /// TOFU cert pin store shared across all scan and send threads.
    known_hosts: Arc<Mutex<KnownHosts>>,
    /// Encrypted, per-wallet on-disk cache of `WalletScan` per chain.
    /// `Some` only while a wallet is unlocked — the cache key is derived
    /// from the unlocked seed so re-locking drops both the in-memory
    /// hashmap and the key, which is wiped as it goes.
    scan_cache: Option<ScanCache>,
    /// Broadcasts that outlived their Send screen. Locking keeps them.
    broadcasts: LeftBroadcasts,
    /// The Accounts screen of a scan that was running at a lock, with the name
    /// of its wallet, to be shown if that wallet is the next one unlocked. It
    /// holds nothing that can spend.
    parked: Option<(String, Box<AccountState>)>,
}

impl App {
    pub fn new_unlock(data_root: PathBuf, wallet_name: String) -> Result<Self> {
        let config = load_config(&data_root)?;
        let known_hosts = load_known_hosts(&data_root)?;
        let wallet = Wallet::open(&data_root, &wallet_name)?;
        let idle_timeout = idle_timeout_from_config(&config);
        let clipboard = ClipboardHandle::new()?;
        Ok(Self {
            data_root,
            wallet: Some(wallet),
            unlocked: None,
            config,
            screen: Screen::Lock,
            idle: IdleTimer::new(idle_timeout),
            clipboard,
            help_overlay: None,
            tofu_overlay: None,
            known_hosts,
            scan_cache: None,
            broadcasts: LeftBroadcasts::default(),
            parked: None,
        })
    }

    pub fn new_create(data_root: PathBuf, wallet_name: String, use_keyring: bool) -> Result<Self> {
        let config = load_config(&data_root)?;
        let known_hosts = load_known_hosts(&data_root)?;
        let idle_timeout = idle_timeout_from_config(&config);
        let clipboard = ClipboardHandle::new()?;
        let ob_state = OnboardingState::new_with_keyring(
            OnboardingMode::Create,
            data_root.clone(),
            wallet_name,
            use_keyring,
        );
        Ok(Self {
            data_root,
            wallet: None,
            unlocked: None,
            config,
            screen: Screen::Onboarding(Box::new(ob_state)),
            idle: IdleTimer::new(idle_timeout),
            clipboard,
            help_overlay: None,
            tofu_overlay: None,
            known_hosts,
            scan_cache: None,
            broadcasts: LeftBroadcasts::default(),
            parked: None,
        })
    }

    pub fn new_restore(data_root: PathBuf, wallet_name: String, use_keyring: bool) -> Result<Self> {
        let config = load_config(&data_root)?;
        let known_hosts = load_known_hosts(&data_root)?;
        let idle_timeout = idle_timeout_from_config(&config);
        let clipboard = ClipboardHandle::new()?;
        let ob_state = OnboardingState::new_with_keyring(
            OnboardingMode::Restore,
            data_root.clone(),
            wallet_name,
            use_keyring,
        );
        Ok(Self {
            data_root,
            wallet: None,
            unlocked: None,
            config,
            screen: Screen::Onboarding(Box::new(ob_state)),
            idle: IdleTimer::new(idle_timeout),
            clipboard,
            help_overlay: None,
            tofu_overlay: None,
            known_hosts,
            scan_cache: None,
            broadcasts: LeftBroadcasts::default(),
            parked: None,
        })
    }

    /// Kept for tests — accepts an explicit timeout, bypasses config.
    pub fn new_unlock_with_timeout(
        data_root: PathBuf,
        wallet_name: String,
        idle_timeout: Duration,
    ) -> Result<Self> {
        let config = load_config(&data_root)?;
        let known_hosts = load_known_hosts(&data_root)?;
        let wallet = Wallet::open(&data_root, &wallet_name)?;
        let clipboard = ClipboardHandle::new()?;
        Ok(Self {
            data_root,
            wallet: Some(wallet),
            unlocked: None,
            config,
            screen: Screen::Lock,
            idle: IdleTimer::new(idle_timeout),
            clipboard,
            help_overlay: None,
            tofu_overlay: None,
            known_hosts,
            scan_cache: None,
            broadcasts: LeftBroadcasts::default(),
            parked: None,
        })
    }

    /// `[ui] splash` of the loaded config.
    pub fn splash_enabled(&self) -> bool {
        self.config.ui.splash
    }

    /// What to tell the user of broadcasts once [`Self::run`] has returned.
    pub fn parting_words(&mut self) -> Option<String> {
        self.broadcasts.parting_words()
    }

    pub fn run<B: Backend>(&mut self, terminal: &mut Terminal<B>) -> Result<()>
    where
        B::Error: Send + Sync + 'static,
    {
        loop {
            if self.lock_if_idle() {
                continue;
            }
            match &self.screen {
                Screen::Lock => {
                    let wallet = match &self.wallet {
                        Some(w) => w,
                        None => return Ok(()),
                    };
                    match lock::event_loop(terminal, wallet, self.idle.timeout(), &self.data_root)?
                    {
                        LockOutcome::Quit => return Ok(()),
                        LockOutcome::AutoLocked => continue,
                        LockOutcome::SwitchWallet(name) => {
                            self.switch_wallet(&name);
                            continue;
                        }
                        LockOutcome::Unlocked(u) => self.enter_unlocked(u),
                    }
                }
                Screen::Onboarding(_) => {
                    let ob_state = match &mut self.screen {
                        Screen::Onboarding(s) => s,
                        _ => unreachable!(),
                    };
                    match onboarding::event_loop(terminal, ob_state, self.idle.timeout())? {
                        OnboardingOutcome::Quit => return Ok(()),
                        OnboardingOutcome::Created(w) | OnboardingOutcome::Restored(w) => {
                            self.wallet = Some(w);
                            self.screen = Screen::Lock;
                        }
                    }
                }
                Screen::Accounts(_) => {
                    self.poll_broadcasts();

                    // Poll the background load channel before waiting for events.
                    // If data just arrived we redraw immediately; if still empty
                    // we fall through to events::poll with the short timeout.
                    if let Screen::Accounts(s) = &mut self.screen
                        && s.poll_scan()
                    {
                        // If the scan just completed (Done), persist the fresh
                        // snapshot to the on-disk cache. `take()` so the same
                        // scan isn't rewritten on every subsequent poll.
                        if let Some(scan) = s.completed_scan.take()
                            && let Some(cache) = self.scan_cache.as_mut()
                        {
                            cache.put(s.current_chain, scan);
                        }
                        // If a TOFU mismatch was detected, open the remediation
                        // overlay. The AccountState has already cleared pending_scan
                        // and set scan_error to the short prompt string.
                        if let Some(info) = s.tofu_mismatch.take() {
                            self.tofu_overlay = Some((
                                TofuOverlay::new(info.host, info.pinned, info.presented),
                                TofuOrigin::Scan,
                            ));
                        }
                        // State changed (rows arrived or error) — redraw.
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Accounts(s) = &mut self.screen {
                                account::draw(f, area, s);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, f.area());
                            }
                        })?;
                        continue;
                    }

                    // Use a short timeout while loading so the spinner animates
                    // smoothly; fall back to 250 ms when idle.
                    let loading = matches!(&self.screen, Screen::Accounts(s) if s.is_scanning());
                    let wait = if loading || self.broadcasts.is_waiting() {
                        Duration::from_millis(80)
                    } else {
                        Duration::from_millis(250)
                    };

                    if !events::poll(wait)? {
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Accounts(s) = &mut self.screen {
                                account::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let ev = events::read()?;
                    if !self.idle.admits(&ev) {
                        continue;
                    }

                    // TOFU overlay absorbs all keys first (higher priority than help).
                    if self.tofu_overlay.is_some() {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                        {
                            let action = self
                                .tofu_overlay
                                .as_mut()
                                .map(|(o, _)| o.handle_key(k))
                                .unwrap_or(TofuAction::None);
                            match action {
                                TofuAction::TrustNew => {
                                    let unsaved = self.tofu_overlay.as_ref().and_then(|(ov, _)| {
                                        trust_new(
                                            &self.known_hosts,
                                            &self.data_root,
                                            ov.host(),
                                            ov.presented(),
                                        )
                                    });
                                    self.tofu_overlay = None;
                                    // Respawn the scan with the updated pin.
                                    if let Screen::Accounts(s) = &mut self.screen
                                        && let Some(unlocked) = &self.unlocked
                                    {
                                        let cached = self
                                            .scan_cache
                                            .as_ref()
                                            .and_then(|c| c.get(s.current_chain));
                                        s.start_load(unlocked, cached);
                                        // `start_load` clears the message.
                                        s.flash = unsaved;
                                    }
                                }
                                TofuAction::StayPinned => {
                                    self.tofu_overlay = None;
                                    if let Screen::Accounts(s) = &mut self.screen {
                                        s.flash = Some(
                                            "Pin retained — endpoint refused. Investigate before retrying."
                                                .into(),
                                        );
                                    }
                                }
                                TofuAction::Abort => {
                                    self.tofu_overlay = None;
                                }
                                TofuAction::Nav | TofuAction::None => {}
                            }
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Accounts(s) = &mut self.screen {
                                account::draw(f, area, s);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    // Help overlay absorbs all keys when open.
                    if let Some(ref mut overlay) = self.help_overlay {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                            && overlay.handle_key(k) == HelpAction::Close
                        {
                            self.help_overlay = None;
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Accounts(s) = &mut self.screen {
                                account::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let action = match &mut self.screen {
                        Screen::Accounts(s) => {
                            if let Event::Key(k) = ev {
                                if k.kind == KeyEventKind::Press {
                                    // handle_key blocks scan-dependent
                                    // actions while is_scanning() is true.
                                    s.handle_key(k)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };

                    match action {
                        Some(AccountAction::Lock) => self.do_lock(),
                        Some(AccountAction::Quit) => return Ok(()),
                        Some(AccountAction::ChainSwitched) => {
                            // Re-load accounts against the new chain. The picker
                            // already updated `current_chain` on the AccountState.
                            // Prime from cache (if any) so the new chain card is
                            // populated immediately while the background scan runs.
                            if let Screen::Accounts(s) = &mut self.screen
                                && let Some(unlocked) = &self.unlocked
                            {
                                let cached = self
                                    .scan_cache
                                    .as_ref()
                                    .and_then(|c| c.get(s.current_chain));
                                s.start_load(unlocked, cached);
                            }
                        }
                        Some(AccountAction::Resync) => {
                            // Force fresh scan — bypass the cache prime so the
                            // user sees the spinner clearly. The on-disk blob
                            // is overwritten on `ScanEvent::Done` below.
                            if let Screen::Accounts(s) = &mut self.screen
                                && let Some(unlocked) = &self.unlocked
                            {
                                s.start_load(unlocked, None);
                            }
                        }
                        Some(AccountAction::OpenAddressBook) => {
                            let book_path = AddressBook::default_path()
                                .unwrap_or_else(|_| self.data_root.join("address_book.toml"));
                            // A book that failed to parse must not be opened
                            // as an empty one: the screen saves the whole
                            // struct back, so the first edit would overwrite
                            // every contact still in the file.
                            match AddressBook::load(&book_path) {
                                Ok(book) => {
                                    let ab_state = AddressBookState::new(book, book_path);
                                    self.screen = Screen::AddressBook(Box::new(ab_state));
                                }
                                Err(e) => {
                                    tracing::warn!("address book: {e}");
                                    if let Screen::Accounts(s) = &mut self.screen {
                                        s.flash = Some(format!(
                                            "address book could not be read ({e}) — not opening it \
                                             so the file is left intact"
                                        ));
                                    }
                                }
                            }
                        }
                        Some(AccountAction::OpenReceive) => {
                            // Resolve the best receive address from the scan
                            // (first used receive, or derive 0 as fallback).
                            if let (Screen::Accounts(s), Some(unlocked)) =
                                (&self.screen, &self.unlocked)
                                && let Some((addr, path)) = s.pick_receive(unlocked)
                            {
                                self.screen = Screen::Receive(ReceiveState::new(addr, path));
                            }
                        }
                        Some(AccountAction::OpenAddresses) => {
                            // Move AccountState into Screen::Addresses so the
                            // scan worker keeps running and the table picks
                            // up new used addresses live. The path components
                            // (purpose + coin) are pure functions of the
                            // chain, computed once at open and cached on
                            // AddressesState — no network access.
                            let old_screen = std::mem::replace(&mut self.screen, Screen::Lock);
                            if let Screen::Accounts(acc_state) = old_screen {
                                let chain = acc_state.current_chain;
                                let coin = chain.slip44();
                                let purpose: u32 = match chain {
                                    ChainId::Ethereum | ChainId::BscMainnet | ChainId::Monero => 44,
                                    _ => hodl_chain_bitcoin::BitcoinChain::default_send_purpose(
                                        chain,
                                    )
                                    .number(),
                                };
                                let addr_state = AddressesState::new(chain, purpose, coin);
                                self.screen = Screen::Addresses {
                                    addresses: Box::new(addr_state),
                                    accounts: acc_state,
                                };
                            }
                        }
                        Some(AccountAction::OpenSend {
                            chain,
                            account,
                            total_balance_sats,
                        }) => {
                            self.open_send(chain, account, total_balance_sats);
                        }
                        Some(AccountAction::OpenSettings) => {
                            self.screen = Screen::Settings;
                        }
                        Some(AccountAction::ShowHelp) => {
                            if let Screen::Accounts(s) = &self.screen {
                                self.help_overlay =
                                    Some(HelpOverlay::new("Accounts", s.help_lines()));
                            }
                        }
                        None => {
                            terminal.draw(|f| {
                                let area = f.area();
                                if let Screen::Accounts(s) = &mut self.screen {
                                    account::draw(f, area, s);
                                }
                            })?;
                        }
                    }
                }
                Screen::AddressBook(_) => {
                    if !events::poll(Duration::from_millis(250))? {
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::AddressBook(s) = &mut self.screen {
                                address_book::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let ev = events::read()?;
                    if !self.idle.admits(&ev) {
                        continue;
                    }

                    // Overlay absorbs all keys when open.
                    if let Some(ref mut overlay) = self.help_overlay {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                            && overlay.handle_key(k) == HelpAction::Close
                        {
                            self.help_overlay = None;
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::AddressBook(s) = &mut self.screen {
                                address_book::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    // Mouse scroll on the address book list: one row per event.
                    if let (Event::Mouse(m), Screen::AddressBook(s)) = (&ev, &mut self.screen) {
                        match m.kind {
                            MouseEventKind::ScrollUp => s.move_selection(-1),
                            MouseEventKind::ScrollDown => s.move_selection(1),
                            _ => {}
                        }
                    }

                    let action = match &mut self.screen {
                        Screen::AddressBook(s) => {
                            if let Event::Key(k) = ev {
                                if k.kind == KeyEventKind::Press {
                                    s.handle_key(k)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };

                    match action {
                        Some(AddressBookAction::Close) => {
                            self.enter_accounts();
                        }
                        Some(AddressBookAction::Quit) => return Ok(()),
                        Some(AddressBookAction::ShowHelp) => {
                            if let Screen::AddressBook(s) = &self.screen {
                                self.help_overlay =
                                    Some(HelpOverlay::new("Address Book", s.help_lines()));
                            }
                        }
                        None => {
                            terminal.draw(|f| {
                                let area = f.area();
                                if let Screen::AddressBook(s) = &mut self.screen {
                                    address_book::draw(f, area, s);
                                }
                            })?;
                        }
                    }
                }
                Screen::Addresses { .. } => {
                    // Poll the live scan worker held by the embedded
                    // AccountState — same channel used by the Accounts
                    // screen — so streaming Used events arrive while the
                    // sub-view is open. Persist completed scans to the
                    // on-disk cache exactly like the Accounts branch.
                    if let Screen::Addresses { accounts, .. } = &mut self.screen
                        && accounts.poll_scan()
                    {
                        if let Some(scan) = accounts.completed_scan.take()
                            && let Some(cache) = self.scan_cache.as_mut()
                        {
                            cache.put(accounts.current_chain, scan);
                        }
                        // Lift any TOFU mismatch from the embedded AccountState.
                        let tofu_info = if let Screen::Addresses { accounts, .. } = &mut self.screen
                        {
                            accounts.tofu_mismatch.take()
                        } else {
                            None
                        };
                        if let Some(info) = tofu_info {
                            self.tofu_overlay = Some((
                                TofuOverlay::new(info.host, info.pinned, info.presented),
                                TofuOrigin::Scan,
                            ));
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Addresses {
                                addresses,
                                accounts,
                                ..
                            } = &mut self.screen
                            {
                                let scanning = accounts.is_scanning();
                                addresses::draw(f, area, addresses, accounts, scanning);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, f.area());
                            }
                        })?;
                        continue;
                    }

                    // Short poll while scanning so streaming feels live;
                    // longer when idle so we don't burn CPU.
                    let scanning = matches!(&self.screen, Screen::Addresses { accounts, .. } if accounts.is_scanning());
                    let wait = if scanning {
                        Duration::from_millis(80)
                    } else {
                        Duration::from_millis(250)
                    };

                    if !events::poll(wait)? {
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Addresses {
                                addresses,
                                accounts,
                                ..
                            } = &mut self.screen
                            {
                                let scanning = accounts.is_scanning();
                                addresses::draw(f, area, addresses, accounts, scanning);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let ev = events::read()?;
                    if !self.idle.admits(&ev) {
                        continue;
                    }

                    // TOFU overlay absorbs all keys first.
                    if self.tofu_overlay.is_some() {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                        {
                            let action = self
                                .tofu_overlay
                                .as_mut()
                                .map(|(o, _)| o.handle_key(k))
                                .unwrap_or(TofuAction::None);
                            match action {
                                TofuAction::TrustNew => {
                                    let unsaved = self.tofu_overlay.as_ref().and_then(|(ov, _)| {
                                        trust_new(
                                            &self.known_hosts,
                                            &self.data_root,
                                            ov.host(),
                                            ov.presented(),
                                        )
                                    });
                                    self.tofu_overlay = None;
                                    // Respawn the scan on the embedded AccountState.
                                    if let (Screen::Addresses { accounts, .. }, Some(unlocked)) =
                                        (&mut self.screen, &self.unlocked)
                                    {
                                        let cached = self
                                            .scan_cache
                                            .as_ref()
                                            .and_then(|c| c.get(accounts.current_chain));
                                        accounts.start_load(unlocked, cached);
                                        accounts.flash = unsaved;
                                    }
                                }
                                TofuAction::StayPinned => {
                                    self.tofu_overlay = None;
                                    if let Screen::Addresses { accounts, .. } = &mut self.screen {
                                        accounts.flash = Some(
                                            "Pin retained — endpoint refused. Investigate before retrying."
                                                .into(),
                                        );
                                    }
                                }
                                TofuAction::Abort => {
                                    self.tofu_overlay = None;
                                }
                                TofuAction::Nav | TofuAction::None => {}
                            }
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Addresses {
                                addresses,
                                accounts,
                                ..
                            } = &mut self.screen
                            {
                                let scanning = accounts.is_scanning();
                                addresses::draw(f, area, addresses, accounts, scanning);
                            }
                            if let Some((ref overlay, _)) = self.tofu_overlay {
                                overlay.draw(f, f.area());
                            }
                        })?;
                        continue;
                    }

                    // Help overlay absorbs all keys when open.
                    if let Some(ref mut overlay) = self.help_overlay {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                            && overlay.handle_key(k) == HelpAction::Close
                        {
                            self.help_overlay = None;
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Addresses {
                                addresses,
                                accounts,
                                ..
                            } = &mut self.screen
                            {
                                let scanning = accounts.is_scanning();
                                addresses::draw(f, area, addresses, accounts, scanning);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    // Mouse scroll: one row per event. `len` is the live
                    // row count from the current scan view (Final + InFlight).
                    if let (
                        Event::Mouse(m),
                        Screen::Addresses {
                            addresses,
                            accounts,
                            ..
                        },
                    ) = (&ev, &mut self.screen)
                    {
                        let len = accounts.address_rows().len();
                        match m.kind {
                            MouseEventKind::ScrollUp => addresses.move_selection(-1, len),
                            MouseEventKind::ScrollDown => addresses.move_selection(1, len),
                            _ => {}
                        }
                    }

                    let action = match &mut self.screen {
                        Screen::Addresses {
                            addresses,
                            accounts,
                            ..
                        } => {
                            if let Event::Key(k) = ev {
                                if k.kind == KeyEventKind::Press {
                                    let len = accounts.address_rows().len();
                                    addresses.handle_key(k, len)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };

                    match action {
                        Some(AddressesAction::Close) => {
                            // Move AccountState back into Screen::Accounts so
                            // the live scan continues there with no re-scan.
                            let old_screen = std::mem::replace(&mut self.screen, Screen::Lock);
                            if let Screen::Addresses { accounts, .. } = old_screen {
                                self.screen = Screen::Accounts(accounts);
                            } else {
                                self.enter_accounts();
                            }
                        }
                        Some(AddressesAction::Quit) => return Ok(()),
                        Some(AddressesAction::ShowHelp) => {
                            if let Screen::Addresses { addresses, .. } = &self.screen {
                                self.help_overlay =
                                    Some(HelpOverlay::new("Addresses", addresses.help_lines()));
                            }
                        }
                        None => {
                            terminal.draw(|f| {
                                let area = f.area();
                                if let Screen::Addresses {
                                    addresses,
                                    accounts,
                                    ..
                                } = &mut self.screen
                                {
                                    let scanning = accounts.is_scanning();
                                    addresses::draw(f, area, addresses, accounts, scanning);
                                }
                            })?;
                        }
                    }
                }
                Screen::Receive(_) => {
                    if !events::poll(Duration::from_millis(250))? {
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Receive(s) = &mut self.screen {
                                receive::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let ev = events::read()?;
                    if !self.idle.admits(&ev) {
                        continue;
                    }

                    // Overlay absorbs all keys when open.
                    if let Some(ref mut overlay) = self.help_overlay {
                        if let Event::Key(k) = ev
                            && k.kind == KeyEventKind::Press
                            && overlay.handle_key(k) == HelpAction::Close
                        {
                            self.help_overlay = None;
                        }
                        terminal.draw(|f| {
                            let area = f.area();
                            if let Screen::Receive(s) = &mut self.screen {
                                receive::draw(f, area, s);
                            }
                            if let Some(ref mut overlay) = self.help_overlay {
                                overlay.draw(f, area);
                            }
                        })?;
                        continue;
                    }

                    let action = match &mut self.screen {
                        Screen::Receive(s) => {
                            if let Event::Key(k) = ev {
                                if k.kind == KeyEventKind::Press {
                                    s.handle_key(k, &self.clipboard)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };

                    match action {
                        Some(ReceiveAction::Back) => {
                            self.enter_accounts();
                        }
                        Some(ReceiveAction::Quit) => return Ok(()),
                        Some(ReceiveAction::ShowHelp) => {
                            if let Screen::Receive(s) = &self.screen {
                                self.help_overlay =
                                    Some(HelpOverlay::new("Receive", s.help_lines()));
                            }
                        }
                        None => {
                            terminal.draw(|f| {
                                let area = f.area();
                                if let Screen::Receive(s) = &mut self.screen {
                                    receive::draw(f, area, s);
                                }
                            })?;
                        }
                    }
                }
                Screen::Send(_) => {
                    let unlocked = match &self.unlocked {
                        Some(u) => u,
                        None => {
                            self.do_lock();
                            continue;
                        }
                    };
                    let send_state = match &mut self.screen {
                        Screen::Send(s) => s,
                        _ => unreachable!(),
                    };
                    let result = send::event_loop(terminal, send_state, unlocked, &mut self.idle);
                    // Before `?`, so that no broadcast goes unreported.
                    self.follow_broadcast();
                    match result? {
                        SendAction::Back | SendAction::Quit => {
                            self.enter_accounts();
                        }
                        SendAction::Lock => self.do_lock(),
                    }
                }
                Screen::Settings => {
                    let cfg_path = Config::default_path()
                        .unwrap_or_else(|_| self.data_root.join("config.toml"));
                    let mut settings_state = SettingsState::new(&self.config, cfg_path);

                    let action = settings::event_loop(
                        terminal,
                        &mut settings_state,
                        &self.config,
                        &mut self.idle,
                    )?;
                    match action {
                        SettingsAction::Saved(new_cfg) => self.apply_settings(new_cfg),
                        SettingsAction::Back => {
                            self.enter_accounts();
                        }
                        SettingsAction::Quit => return Ok(()),
                        SettingsAction::Lock => self.do_lock(),
                    }
                }
            }
        }
    }

    /// Lock once the idle deadline has passed, whichever unlocked screen is up
    /// and whatever it is waiting for. Onboarding and the lock screen have no
    /// open wallet, and see to their secrets themselves.
    fn lock_if_idle(&mut self) -> bool {
        let unlocked = !matches!(self.screen, Screen::Lock | Screen::Onboarding(_));
        let locks = unlocked && self.idle.expired();
        if locks {
            self.do_lock();
        }
        locks
    }

    /// Show the lock screen of the wallet `name` in place of this one's.
    fn switch_wallet(&mut self, name: &str) {
        // Re-lock: discard current unlocked state, load the new vault.
        self.unlocked = None;
        self.scan_cache = None;
        match Wallet::open(&self.data_root, name) {
            Ok(w) => {
                // The other wallet's scan stops here.
                self.parked = None;
                self.wallet = Some(w);
                self.screen = Screen::Lock;
            }
            Err(e) => {
                // Fall back to original wallet; lock screen will display
                // nothing special, so just log and continue.
                tracing::warn!("switch wallet failed: {e}");
            }
        }
    }

    /// Go on to the Accounts screen with the wallet just opened.
    fn enter_unlocked(&mut self, unlocked: UnlockedWallet) {
        // The lock screen kept its own deadline: this one is as old as the last
        // key before the lock.
        self.idle.restart();
        // Build the per-wallet scan cache from the freshly-derived cache key so
        // `start_load` can prime the summary card from disk before the network
        // roundtrip.
        if let Some(wallet) = &self.wallet {
            let key = unlocked.cache_key();
            self.scan_cache = Some(ScanCache::open(&self.data_root, &wallet.name, &key));
        }
        let parked = self.parked.take().filter(|(of, _)| *of == unlocked.name);
        self.unlocked = Some(unlocked);
        match parked {
            Some((_, accounts)) => self.screen = Screen::Accounts(accounts),
            None => self.enter_accounts(),
        }
    }

    /// Take in the broadcasts that have ended, for the Accounts screen.
    fn poll_broadcasts(&mut self) {
        self.broadcasts.poll();
        if let Screen::Accounts(s) = &mut self.screen {
            s.broadcast_notice = self.broadcasts.notice();
        }
    }

    fn open_send(&mut self, chain: ChainId, account: u32, total_balance_sats: u64) {
        let mut scanned = None;
        if let Screen::Accounts(s) = &self.screen {
            scanned = s.finished_scan();
            // This send is new: drop the outcomes the user has had on screen.
            if let Some(drawn) = &s.drawn_notice {
                self.broadcasts.dismiss(drawn);
            }
        }
        let mut send_state = SendState::new(
            chain,
            account,
            total_balance_sats,
            self.config.clone(),
            Arc::clone(&self.known_hosts),
            self.data_root.clone(),
        );
        send_state.reuse_scan(scanned);
        self.screen = Screen::Send(Box::new(send_state));
    }

    /// Take over the broadcast of a Send screen that is about to go.
    fn follow_broadcast(&mut self) {
        if let Screen::Send(s) = &mut self.screen
            && let Some(broadcast) = s.take_broadcast()
        {
            self.broadcasts.follow(broadcast);
        }
    }

    /// Go on with the settings just saved.
    fn apply_settings(&mut self, new_cfg: Config) {
        // A broadcast must not go on over the old network settings.
        if new_cfg.tor != self.config.tor || new_cfg.chains != self.config.chains {
            self.broadcasts.cancel();
        }
        self.config = new_cfg;
        // Re-derive the idle timeout from the updated config.
        self.idle
            .set_timeout(idle_timeout_from_config(&self.config));
        self.enter_accounts();
    }

    fn make_accounts(&self) -> AccountState {
        AccountState::new(
            self.data_root.clone(),
            self.config.clone(),
            Arc::clone(&self.known_hosts),
        )
    }

    /// Build a fresh `AccountState`, prime it from the on-disk scan cache
    /// (if a snapshot exists for the default chain), kick off the background
    /// resync, and switch the screen to it. Used by every "back to accounts"
    /// transition so they all share the same cache-prime + resync behaviour.
    fn enter_accounts(&mut self) {
        let mut acc_state = self.make_accounts();
        if let Some(unlocked) = &self.unlocked {
            let cached = self
                .scan_cache
                .as_ref()
                .and_then(|c| c.get(acc_state.current_chain));
            acc_state.start_load(unlocked, cached);
        }
        self.screen = Screen::Accounts(Box::new(acc_state));
    }

    fn do_lock(&mut self) {
        // A broadcast on the Send screen goes on past the lock, and how one
        // that is still on screen ended is told after the next unlock.
        self.follow_broadcast();
        if let Screen::Send(s) = &mut self.screen
            && let Some(report) = s.take_report()
        {
            self.broadcasts.tell(report);
        }
        let wallet = self.unlocked.as_ref().map(|u| u.name.clone());
        // Dropped where it is, which wipes the seed there.
        self.unlocked = None;
        // Drop the per-wallet cache, its key wiped with it. The on-disk
        // blobs remain (they re-decrypt on the next unlock).
        self.scan_cache = None;
        // A scan has public data alone, so it goes on past the lock.
        let screen = std::mem::replace(&mut self.screen, Screen::Lock);
        if let Screen::Accounts(mut accounts) | Screen::Addresses { mut accounts, .. } = screen
            && accounts.is_scanning()
            && let Some(wallet) = wallet
        {
            accounts.put_away();
            self.parked = Some((wallet, accounts));
        }
        self.idle.restart();
        self.help_overlay = None;
        self.tofu_overlay = None;
    }
}

fn load_config(data_root: &Path) -> Result<Config> {
    let path = Config::default_path().unwrap_or_else(|_| data_root.join("config.toml"));
    Config::load(&path).map_err(refuse_to_start)
}

/// Load the TOFU known-hosts store from `<data_root>/known_hosts.toml`.
/// Returns an empty default if the file is missing. Never writes to disk.
fn load_known_hosts(data_root: &Path) -> Result<Arc<Mutex<KnownHosts>>> {
    let kh = KnownHosts::load(data_root).map_err(refuse_to_start)?;
    Ok(Arc::new(Mutex::new(kh)))
}

/// A file of the user's that does not load stops the start: defaults in its
/// place would turn Tor off, use the public servers and forget the pinned
/// certificates.
fn refuse_to_start(e: ConfigError) -> anyhow::Error {
    anyhow!(
        "{e}\nhodl did not start: nothing was changed and no server was contacted. \
         Fix the file and run hodl again."
    )
}

/// Derive idle timeout from config. Falls back to `DEFAULT_IDLE_TIMEOUT`.
fn idle_timeout_from_config(config: &Config) -> Duration {
    let secs = config.lock.idle_timeout_secs;
    if secs == 0 {
        DEFAULT_IDLE_TIMEOUT
    } else {
        Duration::from_secs(secs)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Sender;

    use hodl_chain_bitcoin::WalletScan;
    use hodl_core::Cancel;

    use super::*;
    use crate::broadcasts::{
        BroadcastOutcome,
        pending,
    };

    fn app(data_root: &Path) -> App {
        App {
            data_root: data_root.to_path_buf(),
            wallet: None,
            unlocked: None,
            config: Config::default(),
            screen: Screen::Lock,
            idle: IdleTimer::new(DEFAULT_IDLE_TIMEOUT),
            clipboard: ClipboardHandle::new().unwrap(),
            help_overlay: None,
            tofu_overlay: None,
            known_hosts: Arc::default(),
            scan_cache: None,
            broadcasts: LeftBroadcasts::default(),
            parked: None,
        }
    }

    /// Open Send, start a broadcast there and leave. Returns its worker's end.
    fn leave_a_broadcast(app: &mut App) -> (Sender<BroadcastOutcome>, Cancel) {
        app.open_send(ChainId::Bitcoin, 0, 0);
        let (tx, broadcast) = pending(ChainId::Bitcoin);
        let cancel = broadcast.cancel.clone();
        let Screen::Send(send) = &mut app.screen else {
            panic!("not on Send");
        };
        send.set_broadcast(broadcast);
        app.follow_broadcast();
        app.enter_accounts();
        (tx, cancel)
    }

    fn notice(app: &mut App) -> Option<String> {
        app.poll_broadcasts();
        let Screen::Accounts(s) = &app.screen else {
            panic!("not on Accounts");
        };
        s.broadcast_notice.clone()
    }

    fn terminal() -> Terminal<ratatui::backend::TestBackend> {
        Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap()
    }

    /// Run `screen` with its deadline passed and no key. It has to lock, and
    /// with no wallet to show a lock screen for, `run` then returns.
    fn locks_when_idle(app: &mut App, screen: Screen) {
        app.screen = screen;
        app.idle.set_timeout(Duration::ZERO);
        app.run(&mut terminal()).expect("locked");
        assert!(matches!(app.screen, Screen::Lock));
    }

    /// A wallet called `name`, its password "pw".
    fn wallet(data_root: &Path, name: &str) -> Wallet {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon \
                      abandon abandon abandon about";
        let kdf = hodl_wallet::vault::KdfParams::testing();
        Wallet::create(data_root, name, phrase, "", b"pw", kdf).unwrap()
    }

    /// Unlock `wallet`, start a scan and let the deadline pass on the Accounts
    /// screen. Returns what [`AccountState::hang_a_scan`] does.
    fn lock_during_a_scan(app: &mut App, wallet: &Wallet) -> (Cancel, Box<dyn FnOnce(WalletScan)>) {
        app.unlocked = Some(wallet.unlock(b"pw").unwrap());
        let mut accounts = app.make_accounts();
        let scan = accounts.hang_a_scan();
        app.screen = Screen::Accounts(Box::new(accounts));
        app.idle.set_timeout(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(60));
        app.run(&mut terminal()).expect("locked");
        assert!(matches!(app.screen, Screen::Lock));
        scan
    }

    #[test]
    fn a_scan_goes_on_past_the_lock_and_is_shown_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let wallet = wallet(tmp.path(), "w");
        let (scan, finish) = lock_during_a_scan(&mut app, &wallet);
        assert!(scan.check().is_ok(), "the lock stopped it");
        let mut found = WalletScan::default();
        found.total.confirmed = 7;
        finish(found);
        app.enter_unlocked(wallet.unlock(b"pw").unwrap());
        let Screen::Accounts(s) = &mut app.screen else {
            panic!("not on Accounts");
        };
        assert!(s.poll_scan());
        assert_eq!(s.finished_scan().unwrap().total.confirmed, 7);
    }

    #[test]
    fn switching_wallets_drops_the_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let first = wallet(tmp.path(), "w");
        wallet(tmp.path(), "other");
        let (scan, _running) = lock_during_a_scan(&mut app, &first);
        app.switch_wallet("other");
        assert!(scan.check().is_err(), "the scan goes on");
    }

    #[test]
    fn a_scan_is_not_shown_to_another_wallet() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        // No server is asked.
        app.config.chains.clear();
        let first = wallet(tmp.path(), "w");
        let other = wallet(tmp.path(), "other");
        let (scan, _running) = lock_during_a_scan(&mut app, &first);
        app.enter_unlocked(other.unlock(b"pw").unwrap());
        assert!(scan.check().is_err(), "the scan goes on");
    }

    #[test]
    fn the_address_book_locks_when_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let book = AddressBookState::new(AddressBook::default(), tmp.path().join("book.toml"));
        locks_when_idle(&mut app, Screen::AddressBook(Box::new(book)));
    }

    #[test]
    fn the_addresses_screen_locks_when_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let screen = Screen::Addresses {
            addresses: Box::new(AddressesState::new(ChainId::Bitcoin, 84, 0)),
            accounts: Box::new(app.make_accounts()),
        };
        locks_when_idle(&mut app, screen);
    }

    fn receive() -> Screen {
        let address = hodl_core::Address::new("bc1qexample", ChainId::Bitcoin);
        Screen::Receive(ReceiveState::new(address, "m/84'/0'/0'/0/0".into()))
    }

    #[test]
    fn the_receive_screen_locks_when_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        locks_when_idle(&mut app, receive());
    }

    /// As after a suspend: the deadline passes while the screen waits for keys,
    /// and the next thing it reads is one.
    #[test]
    fn a_key_read_after_the_deadline_locks_instead() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        app.screen = receive();
        app.idle.set_timeout(Duration::from_millis(500));
        let key = Event::Key(crossterm::event::KeyCode::Char('?').into());
        events::push(Duration::from_secs(1), key);
        app.run(&mut terminal()).expect("locked");
        assert!(matches!(app.screen, Screen::Lock));
        assert!(app.help_overlay.is_none());
    }

    #[test]
    fn unlocking_starts_the_deadline_over() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        // No server is asked.
        app.config.chains.clear();
        let unlocked = wallet(tmp.path(), "w").unlock(b"pw").unwrap();
        app.idle.set_timeout(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(1100));
        app.enter_unlocked(unlocked);
        assert!(!app.idle.expired(), "it would lock at once");
    }

    #[test]
    fn a_lock_keeps_the_broadcast_the_send_screen_follows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        app.open_send(ChainId::Bitcoin, 0, 0);
        let (tx, broadcast) = pending(ChainId::Bitcoin);
        let cancel = broadcast.cancel.clone();
        let Screen::Send(send) = &mut app.screen else {
            panic!("not on Send");
        };
        send.set_broadcast(broadcast);
        app.do_lock();
        assert!(cancel.check().is_ok(), "the lock stopped it");
        app.enter_accounts();
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        assert!(notice(&mut app).unwrap().ends_with("sent: abc"));
    }

    #[test]
    fn a_lock_keeps_the_outcome_still_on_the_send_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        app.open_send(ChainId::Bitcoin, 0, 0);
        let (tx, broadcast) = pending(ChainId::Bitcoin);
        let Screen::Send(send) = &mut app.screen else {
            panic!("not on Send");
        };
        send.set_broadcast(broadcast);
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        assert!(send.poll());
        app.do_lock();
        app.enter_accounts();
        assert!(notice(&mut app).unwrap().ends_with("sent: abc"));
    }

    #[test]
    fn a_broadcast_is_followed_after_the_send_screen_is_left() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let (tx, cancel) = leave_a_broadcast(&mut app);
        assert!(notice(&mut app).unwrap().contains("in progress"));
        assert!(cancel.check().is_ok());
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        assert!(notice(&mut app).unwrap().ends_with("sent: abc"));
    }

    #[test]
    fn only_a_changed_network_setting_stops_a_broadcast() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tor = Config::default();
        tor.tor.enabled = true;
        let mut chains = Config::default();
        chains.chains.clear();
        let timeout = Config {
            lock: hodl_config::LockConfig {
                idle_timeout_secs: 60,
            },
            ..Config::default()
        };
        for (saved, stops) in [(timeout, false), (tor, true), (chains, true)] {
            let mut app = app(tmp.path());
            let (_tx, cancel) = leave_a_broadcast(&mut app);
            app.apply_settings(saved);
            assert_eq!(cancel.check().is_err(), stops);
        }
    }

    #[test]
    fn opening_send_drops_only_an_outcome_that_was_drawn() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(tmp.path());
        let (tx, _) = leave_a_broadcast(&mut app);
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        assert!(notice(&mut app).is_some());
        app.open_send(ChainId::Bitcoin, 0, 0);
        app.enter_accounts();
        assert!(notice(&mut app).is_some(), "dropped unseen");

        let backend = ratatui::backend::TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let Screen::Accounts(s) = &mut app.screen else {
            panic!("not on Accounts");
        };
        terminal.draw(|f| account::draw(f, f.area(), s)).unwrap();
        app.open_send(ChainId::Bitcoin, 0, 0);
        app.enter_accounts();
        assert_eq!(notice(&mut app), None);
    }
}
