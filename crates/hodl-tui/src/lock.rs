//! Lock-screen UI: password entry, unlock, idle auto-lock.
//!
//! The password field is a single-field [`hjkl_form::Form`] backed by a
//! [`hjkl_form::TextFieldEditor`]. Vim-modal input (Normal / Insert) routes
//! through the form FSM; control keys (Ctrl-C/D, Esc-quit, manual lock) are
//! intercepted before forwarding. The field is drawn masked, as onboarding
//! draws its secrets: hjkl-form has no masked type.
//!
//! `w` opens a wallet-switcher overlay (`hjkl-picker`) listing all `.vault`
//! files discovered in the data root. Selecting one emits `Outcome::SwitchWallet`.
//!
//! ## Unlock flow
//!
//! When the user submits the password, the argon2id KDF (~1–2 s on production
//! params) is run **off the UI thread** via `std::thread::spawn`. A
//! `std::sync::mpsc::channel` carries the result back. While a decrypt attempt
//! is in flight, `pending_unlock` holds the `Receiver` end. The event loop
//! polls it each tick with `try_recv` and renders an animated spinner (wall-clock
//! frame via `hjkl_editor_tui::spinner::frame()`) so the user knows the app is working.
//!
//! Key presses are ignored while `pending_unlock` is `Some` — argon2id is
//! uninterruptible, so cancellation is not meaningful; ignoring keys prevents
//! queueing a second submit attempt on top of the in-flight one.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{
    self,
    Receiver,
};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::keys;
use anyhow::Result;
use crossterm::event::{
    Event,
    KeyCode,
    KeyEventKind,
    KeyModifiers,
};
use hjkl_form::{
    Field,
    FieldMeta,
    Form,
    FormMode,
    TextFieldEditor,
};
use hjkl_picker::{
    PickerAction,
    PickerEvent,
    PickerLogic,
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
};
use zeroize::{
    Zeroize,
    Zeroizing,
};

use hodl_wallet::{
    UnlockedWallet,
    Wallet,
    private,
    storage::list_wallets,
};
#[cfg(feature = "keyring")]
use hodl_wallet::{
    WalletMeta,
    keyring as wallet_keyring,
};

use crate::app::DEFAULT_IDLE_TIMEOUT;
use crate::events;
use crate::help::{
    HelpAction,
    HelpOverlay,
};
use crate::idle::IdleTimer;
use crate::secret_form::{
    Scroll,
    draw_secret,
    secret_text,
};

/// Outcome reported back to the caller.
#[derive(Debug)]
pub enum Outcome {
    Quit,
    AutoLocked,
    Unlocked(UnlockedWallet),
    /// User selected a different wallet; re-enter lock screen for that wallet.
    SwitchWallet(String),
}

/// Run the event loop until the user quits, wallet auto-locks, or unlocks.
pub fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    wallet: &Wallet,
    idle_timeout: Duration,
    data_root: &Path,
) -> Result<Outcome>
where
    B::Error: Send + Sync + 'static,
{
    let mut state = LockState::new();
    state.idle.set_timeout(idle_timeout);
    state.leftover = leftover_copy(data_root);
    let mut help_overlay: Option<HelpOverlay> = None;

    // ── Keyring auto-unlock ───────────────────────────────────────────────
    // Attempt before entering the main loop so the user never sees the
    // password prompt if the keyring entry is present and valid.
    #[cfg(feature = "keyring")]
    let meta = WalletMeta::load(data_root, &wallet.name).unwrap_or_else(|e| {
        // Without it the password prompt shows, and nothing writes the file.
        tracing::warn!(wallet = %wallet.name, "cannot read the wallet meta: {e}");
        WalletMeta::default()
    });
    #[cfg(feature = "keyring")]
    {
        if meta.keyring
            && let Ok(Some(pw_str)) = wallet_keyring::load_password(&wallet.name)
        {
            let pw_bytes = Zeroizing::new(pw_str.into_bytes());
            let unlock_result = wallet.unlock(&pw_bytes);
            if let Ok(unlocked) = unlock_result {
                return Ok(Outcome::Unlocked(unlocked));
            }
            // Stale entry (password changed out-of-band) — fall through to
            // the manual prompt. Leave the stale entry alone; user can run
            // `hodl keyring remove` to clear it.
            tracing::warn!(
                wallet = %wallet.name,
                "keyring auto-unlock failed (stale entry?); falling back to password prompt"
            );
        }
    }

    loop {
        // ── Poll pending unlock ───────────────────────────────────────────
        if let Some(polled) = state.poll_unlock() {
            match polled {
                Ok(Ok(unlocked)) => {
                    state.pending_unlock = None;
                    // Self-recovery: if keyring is enabled but the auto-unlock
                    // didn't fire (entry was missing/wiped), re-store now.
                    #[cfg(feature = "keyring")]
                    {
                        if meta.keyring
                            && let Some(pw) = &state.pending_unlock_pw
                            && let Err(e) = wallet_keyring::store_password(&wallet.name, pw)
                        {
                            tracing::warn!("keyring self-recovery store failed: {e}");
                        }
                    }
                    if let Some(mut pw) = state.pending_unlock_pw.take() {
                        pw.zeroize();
                    }
                    return Ok(Outcome::Unlocked(unlocked));
                }
                Ok(Err(e)) => {
                    state.pending_unlock = None;
                    // Zeroize the saved pw on unlock failure too.
                    if let Some(mut pw) = state.pending_unlock_pw.take() {
                        pw.zeroize();
                    }
                    state.message = Some((format!("{e}"), MessageKind::Error));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // Still computing — redraw below.
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.pending_unlock = None;
                    if let Some(mut pw) = state.pending_unlock_pw.take() {
                        pw.zeroize();
                    }
                    state.message = Some((
                        "unlock thread panicked — try again".into(),
                        MessageKind::Error,
                    ));
                }
            }
        }

        // ── Render ────────────────────────────────────────────────────────
        terminal.draw(|f| {
            let area = f.area();
            draw_locked(f, area, &mut state);
            if let Some(ref mut overlay) = help_overlay {
                overlay.draw(f, area);
            }
        })?;

        // ── Event polling ─────────────────────────────────────────────────
        // Use a short 80 ms timeout while the spinner is running so animation
        // stays smooth; fall back to 250 ms when idle to save CPU.
        let wait = if state.pending_unlock.is_some() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(250)
        };

        if !events::poll(wait)? {
            continue;
        }

        let event = events::read()?;
        // A key read too late is not to submit what was typed before.
        if !state.idle.admits(&event) {
            state.lock_idle();
            continue;
        }
        match event {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                // Ignore ALL keypresses while an unlock is in flight.
                // argon2id is uninterruptible; queuing another submit would
                // cause a double-attempt the moment the first finishes.
                if state.pending_unlock.is_some() {
                    continue;
                }

                // Overlay absorbs all keys when open.
                if let Some(ref mut overlay) = help_overlay {
                    if overlay.handle_key(k) == HelpAction::Close {
                        help_overlay = None;
                    }
                    continue;
                }

                // `?` in Normal mode opens the help overlay.
                if k.code == KeyCode::Char('?') && state.form.mode == FormMode::Normal {
                    help_overlay = Some(HelpOverlay::new("Lock", state.help_lines()));
                    continue;
                }

                match handle_key(&mut state, wallet, k, data_root) {
                    Some(o) => return Ok(o),
                    None => continue,
                }
            }
            Event::Resize(_, _) => continue,
            _ => continue,
        }
    }
}

#[derive(Debug, Copy, Clone)]
enum MessageKind {
    Info,
    Error,
}

pub(crate) struct LockState {
    /// Single-field form — the TextFieldEditor at index 0 holds the password.
    form: Form,
    message: Option<(String, MessageKind)>,
    /// When what was typed is forgotten for want of a key, its timeout set by
    /// `event_loop`. The countdown hint is drawn from it.
    idle: IdleTimer,
    /// Wallet switcher picker overlay. `None` when closed.
    picker: Option<hjkl_picker::Picker>,
    /// In-flight unlock attempt channel. `Some` while argon2id is running.
    /// All key input is ignored while this is `Some` because the KDF is
    /// uninterruptible — accepting more input would only queue a race.
    pending_unlock: Option<Receiver<Result<UnlockedWallet>>>,
    /// Password bytes for the in-flight unlock attempt, kept only in builds
    /// with the `keyring` feature (always `None` otherwise). Used by the keyring
    /// self-recovery path: if `meta.keyring` is true but the auto-unlock
    /// didn't fire (entry was wiped), we re-store after manual success.
    /// Zeroized on every exit path (success, error, drop).
    pending_unlock_pw: Option<Vec<u8>>,
    /// A line on a copy of a vault that was not removed.
    leftover: Option<String>,
}

fn make_password_form() -> Form {
    Form::new().with_field(Field::SingleLineText(TextFieldEditor::with_meta(
        FieldMeta::new("password"),
        1,
    )))
}

impl LockState {
    pub(crate) fn new() -> Self {
        Self {
            form: make_password_form(),
            message: None,
            idle: IdleTimer::new(DEFAULT_IDLE_TIMEOUT),
            picker: None,
            pending_unlock: None,
            pending_unlock_pw: None,
            leftover: None,
        }
    }

    /// Keybind reference for the contextual help overlay.
    pub fn help_lines(&self) -> Vec<(String, String)> {
        vec![
            ("i".into(), "Enter insert mode (type password)".into()),
            ("Esc".into(), "Return to Normal mode / quit".into()),
            ("Enter".into(), "Submit password".into()),
            ("w".into(), "Open wallet switcher".into()),
            ("1–9".into(), "Jump straight to the Nth wallet".into()),
            ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
            ("?".into(), "Show this help".into()),
        ]
    }

    /// What is in the password field.
    fn typed_password(&self) -> Zeroizing<String> {
        match self.form.fields.first() {
            Some(Field::SingleLineText(f)) => secret_text(f),
            _ => Zeroizing::default(),
        }
    }

    /// Spawn the unlock attempt on a background thread and store the receiver
    /// so the event loop can poll for the result. The password bytes are moved
    /// into the thread; the field is emptied as soon as they are read.
    fn start_unlock(&mut self, wallet: &Wallet) {
        let mut pw_text = self.typed_password();
        // The same buffer, so no second copy of it.
        let pw_bytes = Zeroizing::new(std::mem::take(&mut *pw_text).into_bytes());
        self.wipe_field();

        // With the `keyring` feature, keep a copy for self-recovery: if
        // meta.keyring is true but the auto-unlock didn't fire (entry wiped),
        // re-store after success.
        // Zeroized in the poll arm (success) and on drop (error / quit).
        self.pending_unlock_pw = cfg!(feature = "keyring").then(|| pw_bytes.to_vec());

        // Clone the Wallet handle — it only holds a name + PathBuf, no secrets.
        let wallet_clone = wallet.clone();

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = wallet_clone.unlock(&pw_bytes);
            // Wiped before the result is told, as it is if the unlock panics.
            drop(pw_bytes);
            // If the receiver has already been dropped (shouldn't happen), ignore.
            let _ = tx.send(result.map_err(anyhow::Error::from));
        });

        self.pending_unlock = Some(rx);
        self.message = None;
    }

    /// The idle auto-lock, and then what the unlock in flight has come to, if
    /// there is one. In that order: past the deadline it is dropped unread, as
    /// a key read then is, for the KDF may have ended while the computer slept.
    fn poll_unlock(
        &mut self,
    ) -> Option<std::result::Result<Result<UnlockedWallet>, mpsc::TryRecvError>> {
        if self.idle.expired() {
            self.lock_idle();
        }
        self.pending_unlock.as_ref().map(Receiver::try_recv)
    }

    /// The idle deadline has passed: forget what was typed or submitted and go
    /// back to Normal mode, so that whoever comes by cannot submit it.
    fn lock_idle(&mut self) {
        self.pending_unlock = None;
        if let Some(mut pw) = self.pending_unlock_pw.take() {
            pw.zeroize();
        }
        self.wipe_field();
        self.form = make_password_form();
        self.message = Some(("auto-locked (idle)".into(), MessageKind::Info));
        self.idle.restart();
    }

    /// Empty the password field.
    fn wipe_field(&mut self) {
        if let Some(Field::SingleLineText(f)) = self.form.fields.first_mut() {
            f.set_text("");
        }
    }

    /// Synchronous unlock — used only by unit tests where threading is overkill.
    #[cfg(test)]
    fn submit_password(&mut self, wallet: &Wallet) -> Option<UnlockedWallet> {
        let pw_text = self.typed_password();

        let result = match wallet.unlock(pw_text.as_bytes()) {
            Ok(u) => {
                self.message = Some(("unlocked".into(), MessageKind::Info));
                Some(u)
            }
            Err(e) => {
                self.message = Some((format!("{e}"), MessageKind::Error));
                None
            }
        };

        self.wipe_field();
        result
    }
}

impl Drop for LockState {
    fn drop(&mut self) {
        self.wipe_field();
        if let Some(mut pw) = self.pending_unlock_pw.take() {
            pw.zeroize();
        }
    }
}

/// A line naming a copy of a vault that stays in `wallets/`, for a user who
/// does not read the log, where main says why.
fn leftover_copy(data_root: &Path) -> Option<String> {
    let mut left = private::remove_stale_copies(data_root)
        .into_iter()
        .filter_map(|(path, _)| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            name.ends_with(".tmp").then_some(name)
        });
    let first = left.next()?;
    let more = match left.count() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    Some(format!("kept in wallets/: {first}{more} (see hodl.log)"))
}

/// The wallets on disk, or `None` after showing why they cannot be listed.
fn wallet_names(state: &mut LockState, data_root: &Path) -> Option<Vec<String>> {
    list_wallets(data_root)
        .map_err(|e| {
            state.message = Some((format!("cannot list wallets: {e}"), MessageKind::Error));
        })
        .ok()
}

fn handle_key(
    state: &mut LockState,
    wallet: &Wallet,
    k: crossterm::event::KeyEvent,
    data_root: &Path,
) -> Option<Outcome> {
    if k.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('d'))
    {
        return Some(Outcome::Quit);
    }

    // Wallet switcher picker absorbs keys when open.
    if let Some(picker) = &mut state.picker {
        match keys::picker_key(picker, k) {
            PickerEvent::Cancel => {
                state.picker = None;
            }
            PickerEvent::Select(PickerAction::None) | PickerEvent::None => {
                picker.refresh();
            }
            PickerEvent::Select(PickerAction::Custom(payload)) => {
                state.picker = None;
                let name = payload.downcast::<String>().map(|n| *n).unwrap_or_default();
                return Some(Outcome::SwitchWallet(name));
            }
        }
        return None;
    }

    if k.code == KeyCode::Enter {
        state.start_unlock(wallet);
        return None;
    }

    if k.code == KeyCode::Esc && state.form.mode == FormMode::Normal {
        return Some(Outcome::Quit);
    }

    // `w` opens the wallet switcher picker.
    if k.code == KeyCode::Char('w') && state.form.mode == FormMode::Normal {
        let names = wallet_names(state, data_root)?;
        if names.is_empty() {
            state.message = Some(("no other wallets found".into(), MessageKind::Info));
        } else {
            let source = WalletPickerSource::new(names);
            state.picker = Some(hjkl_picker::Picker::new(Box::new(source)));
        }
        return None;
    }

    // `1`–`9` in Normal mode jump straight to the Nth wallet (alphabetical
    // order, same list as the `w` picker shows). Out-of-range silently
    // surfaces a hint instead of falling through to form input.
    if state.form.mode == FormMode::Normal
        && let KeyCode::Char(c @ '1'..='9') = k.code
    {
        let idx = (c as u8 - b'1') as usize;
        let names = wallet_names(state, data_root)?;
        match names.get(idx) {
            Some(name) if name != &wallet.name => {
                return Some(Outcome::SwitchWallet(name.clone()));
            }
            Some(_) => {
                // Pressed the index of the currently-active wallet — no-op.
                return None;
            }
            None => {
                state.message = Some((format!("no wallet at slot {c}"), MessageKind::Info));
                return None;
            }
        }
    }

    keys::form_key(&mut state.form, k);
    None
}

// ── Wallet picker source ───────────────────────────────────────────────────

struct WalletPickerSource {
    names: Vec<String>,
}

impl WalletPickerSource {
    fn new(names: Vec<String>) -> Self {
        Self { names }
    }
}

impl PickerLogic for WalletPickerSource {
    fn title(&self) -> &str {
        "wallets"
    }

    fn item_count(&self) -> usize {
        self.names.len()
    }

    fn label(&self, idx: usize) -> String {
        self.names.get(idx).cloned().unwrap_or_default()
    }

    fn match_text(&self, idx: usize) -> String {
        self.label(idx)
    }

    fn has_preview(&self) -> bool {
        false
    }

    fn select(&self, idx: usize) -> PickerAction {
        let name = self.names.get(idx).cloned().unwrap_or_default();
        PickerAction::Custom(Box::new(name))
    }

    fn enumerate(
        &mut self,
        _query: Option<&str>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<JoinHandle<()>> {
        None
    }
}

// ── Rendering ─────────────────────────────────────────────────────────────

fn draw_locked(f: &mut ratatui::Frame, area: Rect, state: &mut LockState) {
    let block = Block::default()
        .title(" hodl • LOCKED ")
        .borders(Borders::ALL)
        .style(Style::default());
    let inner = block.inner(area);
    f.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Min(1),
        ])
        .split(inner);

    let banner = Paragraph::new(vec![
        Line::from(""),
        Line::from(Span::styled(
            "enter vault password to unlock",
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ])
    .alignment(Alignment::Center);
    f.render_widget(banner, chunks[0]);

    let mode_indicator = if state.form.mode == FormMode::Insert {
        "-- INSERT --  "
    } else {
        ""
    };
    let prompt = Line::from(vec![
        Span::styled(mode_indicator, Style::default().fg(Color::Yellow)),
        Span::raw("password: "),
    ]);
    let frame = Block::default().borders(Borders::ALL);
    let mut typed = frame.inner(chunks[1]);
    let taken = u16::try_from(prompt.width()).map_or(typed.width, |w| w.min(typed.width));
    typed.x += taken;
    typed.width -= taken;
    f.render_widget(Paragraph::new(prompt).block(frame), chunks[1]);
    if let Some(Field::SingleLineText(field)) = state.form.fields.first_mut() {
        draw_secret(f.buffer_mut(), typed, field, false, &mut Scroll::default());
    }

    // Show spinner while decrypting, otherwise show any status message.
    if state.pending_unlock.is_some() {
        let text = format!("decrypting…  {}", hjkl_editor_tui::spinner::frame());
        let line = Line::from(Span::styled(text, Style::default().fg(Color::Cyan)));
        let p = Paragraph::new(line).alignment(Alignment::Center);
        f.render_widget(p, chunks[2]);
    } else if let Some((msg, kind)) = &state.message {
        let style = match kind {
            MessageKind::Info => Style::default().fg(Color::Cyan),
            MessageKind::Error => Style::default().fg(Color::Red),
        };
        let p = Paragraph::new(Line::from(Span::styled(msg.clone(), style)))
            .alignment(Alignment::Center);
        f.render_widget(p, chunks[2]);
    }

    if let Some(leftover) = &state.leftover {
        // Under the message.
        let row = Rect {
            y: chunks[2].y.saturating_add(1),
            height: 1,
            ..chunks[2]
        };
        let line = Line::from(Span::styled(
            leftover.as_str(),
            Style::default().fg(Color::Yellow),
        ));
        let p = Paragraph::new(line).alignment(Alignment::Center);
        f.render_widget(p, row.intersection(chunks[2]));
    }

    // Two stacked hint lines — keybinds on top, idle countdown below.
    let hint_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(chunks[3]);

    let hint = Paragraph::new(Line::from(Span::styled(
        "i to type • enter to submit • w wallets • esc to quit",
        Style::default().fg(Color::DarkGray),
    )))
    .alignment(Alignment::Center);
    f.render_widget(hint, hint_chunks[0]);

    let secs = state.idle.remaining().as_secs();
    let countdown_text = if secs >= 60 {
        format!("auto-lock in {}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("auto-lock in {secs}s")
    };
    // Switch to a more prominent color in the final 30s so the user
    // notices before the timer fires.
    let countdown_style = if secs <= 30 {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let countdown = Paragraph::new(Line::from(Span::styled(countdown_text, countdown_style)))
        .alignment(Alignment::Center);
    f.render_widget(countdown, hint_chunks[1]);

    // Picker overlay drawn on top.
    if state.picker.is_some() {
        draw_wallet_picker_overlay(f, area, state);
    }
}

fn draw_wallet_picker_overlay(f: &mut ratatui::Frame, area: Rect, state: &mut LockState) {
    let Some(picker) = &mut state.picker else {
        return;
    };
    picker.refresh();

    let w = area.width.min(50);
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

#[cfg(test)]
mod tests {
    use super::*;
    use hjkl_form::{
        Input,
        Key,
    };
    use hodl_wallet::{
        Wallet,
        vault::KdfParams,
    };
    use tempfile::TempDir;

    fn test_wallet(dir: &TempDir) -> Wallet {
        Wallet::create(
            dir.path(),
            "test",
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            "",
            b"correct-password",
            KdfParams::testing(),
        )
        .unwrap()
    }

    fn ki(c: char) -> Input {
        Input {
            key: Key::Char(c),
            ..Input::default()
        }
    }

    fn special(k: Key) -> Input {
        Input {
            key: k,
            ..Input::default()
        }
    }

    fn type_password(state: &mut LockState, password: &str) {
        state.form.handle_input(ki('i'));
        for c in password.chars() {
            state.form.handle_input(ki(c));
        }
        state.form.handle_input(special(Key::Esc));
    }

    /// Run the lock screen over `events` with a deadline of half a second, and
    /// return what it showed last.
    fn lock_screen_after(events: Vec<(Duration, Event)>) -> String {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        for (after, event) in events {
            events::push(after, event);
        }
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        let timeout = Duration::from_millis(500);
        // Ends as the script does.
        assert!(event_loop(&mut terminal, &wallet, timeout, dir.path()).is_err());
        let buffer = terminal.backend().buffer();
        buffer.content().iter().map(|c| c.symbol()).collect()
    }

    /// Insert mode and two characters of a password, then `last` after the
    /// deadline and one more event to draw by.
    fn half_typed_then(last: Event) -> Vec<(Duration, Event)> {
        let key = |c| Event::Key(KeyCode::Char(c).into());
        let now = Duration::ZERO;
        vec![
            (now, key('i')),
            (now, key('a')),
            (now, key('b')),
            (Duration::from_secs(1), last),
            (now, Event::Resize(80, 30)),
        ]
    }

    #[test]
    fn an_idle_lock_screen_forgets_what_was_typed() {
        let shown = lock_screen_after(half_typed_then(Event::Resize(80, 30)));
        assert!(shown.contains("auto-locked (idle)"), "{shown}");
        assert!(!shown.contains('*'), "{shown}");
        assert!(!shown.contains("INSERT"), "{shown}");
    }

    /// As after a suspend with a password half typed.
    #[test]
    fn an_enter_read_after_the_deadline_submits_nothing() {
        let enter = Event::Key(KeyCode::Enter.into());
        let shown = lock_screen_after(half_typed_then(enter));
        assert!(shown.contains("auto-locked (idle)"), "{shown}");
        assert!(!shown.contains('*'), "{shown}");
    }

    #[test]
    fn a_typed_password_is_drawn_as_stars() {
        let mut state = LockState::new();
        type_password(&mut state, "hunter2");
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        terminal
            .draw(|f| draw_locked(f, f.area(), &mut state))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let shown: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(shown.contains("password: ******* "), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn an_unlock_that_ends_past_the_deadline_is_dropped() {
        let mut state = LockState::new();
        let (tx, rx) = mpsc::channel();
        tx.send(Err(anyhow::anyhow!("ended while asleep"))).unwrap();
        state.pending_unlock = Some(rx);
        state.pending_unlock_pw = Some(b"pw".to_vec());
        state.idle.set_timeout(Duration::ZERO);
        assert!(state.poll_unlock().is_none());
        assert!(state.pending_unlock.is_none());
        assert!(state.pending_unlock_pw.is_none());
    }

    #[test]
    fn a_leftover_copy_of_a_vault_is_named_on_the_lock_screen() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let copy = dir.path().join("wallets").join("test.vault.1.0.tmp");
        std::fs::write(&copy, b"another vault").unwrap();
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        let timeout = Duration::from_secs(60);
        // Ends as the script does, which is empty.
        assert!(event_loop(&mut terminal, &wallet, timeout, dir.path()).is_err());
        let buffer = terminal.backend().buffer();
        let shown: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(shown.contains("test.vault.1.0.tmp"), "{shown}");
    }

    #[test]
    fn a_wallet_list_that_cannot_be_read_is_not_an_empty_one() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let broken = TempDir::new().unwrap();
        std::fs::write(broken.path().join("wallets"), b"not a directory").unwrap();
        for c in ['w', '2'] {
            let mut state = LockState::new();
            let key = crossterm::event::KeyEvent::from(KeyCode::Char(c));
            assert!(handle_key(&mut state, &wallet, key, broken.path()).is_none());
            assert!(
                matches!(&state.message, Some((m, MessageKind::Error)) if m.starts_with("cannot list")),
                "{c}"
            );
        }
    }

    #[test]
    fn wallet_picker_enter_switches_to_the_picked_wallet() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let mut state = LockState::new();
        let key = |c| crossterm::event::KeyEvent::from(c);

        assert!(handle_key(&mut state, &wallet, key(KeyCode::Char('w')), dir.path()).is_none());
        assert!(state.picker.is_some(), "`w` opens the wallet picker");
        let outcome = handle_key(&mut state, &wallet, key(KeyCode::Enter), dir.path());
        assert!(
            matches!(&outcome, Some(Outcome::SwitchWallet(name)) if name == "test"),
            "Enter switches to the picked wallet"
        );
        assert!(state.picker.is_none(), "selecting closes the picker");
    }

    #[test]
    fn wrong_password_returns_none() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let mut state = LockState::new();

        type_password(&mut state, "wrong-password");
        let result = state.submit_password(&wallet);

        assert!(result.is_none());
        assert!(matches!(&state.message, Some((_, MessageKind::Error))));
    }

    #[test]
    fn correct_password_returns_unlocked() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let mut state = LockState::new();

        type_password(&mut state, "correct-password");
        let result = state.submit_password(&wallet);

        assert!(result.is_some());
    }

    #[test]
    fn field_cleared_after_failed_unlock() {
        let dir = TempDir::new().unwrap();
        let wallet = test_wallet(&dir);
        let mut state = LockState::new();

        type_password(&mut state, "wrong-password");
        state.submit_password(&wallet);

        let text = match state.form.fields.first() {
            Some(Field::SingleLineText(f)) => f.text(),
            _ => panic!("expected text field"),
        };
        assert!(text.is_empty(), "field must be empty after failed unlock");
    }
}
