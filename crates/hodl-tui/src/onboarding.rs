//! Onboarding TUI: create-wallet and restore-wallet flows.
//!
//! Both flows are `hjkl_form::Form` dialogs. After a successful Create
//! submit the mnemonic is shown on a confirmation pane ("write this down");
//! pressing Enter there gates the final vault persist. All sensitive field
//! text is zeroized on submit regardless of outcome. Every text field holds a
//! secret and is drawn masked, until a key shows the one being filled.

use std::path::PathBuf;
use std::time::Duration;

use crate::keys;
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
#[cfg(feature = "keyring")]
use hjkl_form::CheckboxField;
use hjkl_form::{
    Field, FieldMeta, Form, FormMode, SelectField, SubmitField, TextFieldEditor, Validator,
};
use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use zeroize::{Zeroize, Zeroizing};

use hodl_wallet::Wallet;
use hodl_wallet::mnemonic::{self, WordCount};
use hodl_wallet::vault::KdfParams;
#[cfg(feature = "keyring")]
use hodl_wallet::{WalletMeta, keyring as wallet_keyring};

use crate::events;
use crate::help::{HelpAction, HelpOverlay};
use crate::idle::IdleTimer;
use crate::secret_form::{self, REVEAL_KEY, REVEAL_KEY_NAME, Scroll};

/// Result of onboarding — either a ready wallet or a user quit.
#[derive(Debug)]
pub enum OnboardingOutcome {
    Created(Wallet),
    Restored(Wallet),
    Quit,
}

/// Top-level onboarding mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingMode {
    Create,
    Restore,
}

// ── Field indices for Create form ──────────────────────────────────────────

const CREATE_PASSPHRASE: usize = 1;
const CREATE_PASSPHRASE_CONFIRM: usize = 2;
const CREATE_PASSWORD: usize = 3;
const CREATE_CONFIRM: usize = 4;

// ── Field indices for Restore form ─────────────────────────────────────────

const RESTORE_MNEMONIC: usize = 1;
const RESTORE_PASSPHRASE: usize = 2;
const RESTORE_PASSWORD: usize = 3;
const RESTORE_CONFIRM: usize = 4;

// ── Validators ─────────────────────────────────────────────────────────────

/// Validator: 12 or 24 BIP-39 words, valid checksum.
pub fn validate_mnemonic(s: &str) -> Result<(), String> {
    let count = s.split_whitespace().count();
    if count != 12 && count != 24 {
        return Err(format!("expected 12 or 24 words, got {count}"));
    }
    mnemonic::parse(s).map(|_| ()).map_err(|e| e.to_string())
}

/// Validator: non-empty password.
pub fn validate_password_nonempty(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("password cannot be empty".into());
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Create flow
// ─────────────────────────────────────────────────────────────────────────────

fn make_create_form() -> Form {
    let mut password_field =
        TextFieldEditor::with_meta(FieldMeta::new("vault password").required(true), 1);
    password_field.validator = Some(mk_validator(validate_password_nonempty));

    let form = Form::new()
        .with_title("Create wallet")
        .with_field(Field::Select(SelectField::new(
            FieldMeta::new("word count"),
            vec!["12".into(), "24".into()],
        )))
        .with_field(Field::SingleLineText(TextFieldEditor::with_meta(
            FieldMeta::new("BIP-39 passphrase (optional)"),
            1,
        )))
        // A passphrase mistyped here would make a wallet that the written-down
        // words and the intended passphrase do not restore.
        .with_field(Field::SingleLineText(TextFieldEditor::with_meta(
            FieldMeta::new("confirm BIP-39 passphrase"),
            1,
        )))
        .with_field(Field::SingleLineText(password_field))
        .with_field(Field::SingleLineText(TextFieldEditor::with_meta(
            FieldMeta::new("confirm password").required(true),
            1,
        )));
    #[cfg(feature = "keyring")]
    let form = form.with_field(Field::Checkbox(CheckboxField::new(FieldMeta::new(
        "store password in OS keyring",
    ))));
    form.with_field(Field::Submit(SubmitField::new(FieldMeta::new(
        "Create wallet",
    ))))
}

fn mk_validator<F>(f: F) -> Validator
where
    F: Fn(&str) -> Result<(), String> + Send + 'static,
{
    Box::new(f)
}

// ─────────────────────────────────────────────────────────────────────────────
// Restore flow
// ─────────────────────────────────────────────────────────────────────────────

fn make_restore_form() -> Form {
    let mut mnemonic_field = TextFieldEditor::with_meta(
        FieldMeta::new("mnemonic phrase")
            .required(true)
            .placeholder("enter 12 or 24 BIP-39 words separated by spaces"),
        3,
    );
    mnemonic_field.validator = Some(mk_validator(validate_mnemonic));

    let mut password_field =
        TextFieldEditor::with_meta(FieldMeta::new("vault password").required(true), 1);
    password_field.validator = Some(mk_validator(validate_password_nonempty));

    let form = Form::new()
        .with_title("Restore wallet")
        .with_field(Field::Select(SelectField::new(
            FieldMeta::new("word count"),
            vec!["12".into(), "24".into()],
        )))
        .with_field(Field::MultiLineText(mnemonic_field))
        .with_field(Field::SingleLineText(TextFieldEditor::with_meta(
            FieldMeta::new("BIP-39 passphrase (optional)"),
            1,
        )))
        .with_field(Field::SingleLineText(password_field))
        .with_field(Field::SingleLineText(TextFieldEditor::with_meta(
            FieldMeta::new("confirm password").required(true),
            1,
        )));
    #[cfg(feature = "keyring")]
    let form = form.with_field(Field::Checkbox(CheckboxField::new(FieldMeta::new(
        "store password in OS keyring",
    ))));
    form.with_field(Field::Submit(SubmitField::new(
        SubmitField::new(FieldMeta::new("Restore wallet")).meta,
    )))
}

// ─────────────────────────────────────────────────────────────────────────────
// State machine
// ─────────────────────────────────────────────────────────────────────────────

enum Phase {
    Form,
    /// Mnemonic confirmation gate (create-only). Text = generated phrase.
    Confirm(String),
}

pub struct OnboardingState {
    mode: OnboardingMode,
    form: Form,
    phase: Phase,
    message: Option<(String, bool)>, // (text, is_error)
    /// A mnemonic is kept off the screen until a key is pressed.
    hidden: bool,
    /// The focused field is shown as typed rather than masked.
    revealed: bool,
    /// What of each field of the form is on screen.
    scroll: Vec<Scroll>,
    data_root: PathBuf,
    wallet_name: String,
}

impl OnboardingState {
    pub fn new(mode: OnboardingMode, data_root: PathBuf, wallet_name: String) -> Self {
        Self::new_with_keyring(mode, data_root, wallet_name, false)
    }

    pub fn new_with_keyring(
        mode: OnboardingMode,
        data_root: PathBuf,
        wallet_name: String,
        use_keyring: bool,
    ) -> Self {
        let mut form = match mode {
            OnboardingMode::Create => make_create_form(),
            OnboardingMode::Restore => make_restore_form(),
        };
        // Pre-tick the in-form checkbox when the user passed `--keyring` so
        // the CLI flag and the TUI toggle stay in sync; the user can still
        // un-tick it before submitting. It is the forms' only checkbox, and
        // builds without the `keyring` feature have none.
        if use_keyring {
            for field in &mut form.fields {
                if let Field::Checkbox(c) = field {
                    c.value = true;
                }
            }
        }
        Self {
            mode,
            form,
            phase: Phase::Form,
            message: None,
            hidden: false,
            revealed: false,
            scroll: Vec::new(),
            data_root,
            wallet_name,
        }
    }

    /// Read the keyring checkbox value at submit time. The form's checkbox is
    /// the source of truth — the CLI `--keyring` flag only seeds its initial
    /// value.
    #[cfg(feature = "keyring")]
    fn keyring_requested(&self) -> bool {
        self.form
            .fields
            .iter()
            .any(|f| matches!(f, Field::Checkbox(c) if c.value))
    }

    /// Keybind reference for the contextual help overlay.
    /// Sub-state-aware: Confirm pane binds differ from Form binds.
    ///
    /// `F1` is used as the help trigger instead of `?` so `?` can still be
    /// typed in form fields while in Insert mode.
    pub fn help_lines(&self) -> Vec<(String, String)> {
        match &self.phase {
            Phase::Confirm(_) => vec![
                ("Enter".into(), "Confirm mnemonic written — continue".into()),
                ("Esc".into(), "Back to form".into()),
                ("F1".into(), "Show this help".into()),
            ],
            Phase::Form => {
                let reveal = (
                    REVEAL_KEY_NAME.into(),
                    "Show or hide the focused field".into(),
                );
                if self.form.mode == FormMode::Insert {
                    vec![
                        ("Esc".into(), "Return to Normal mode".into()),
                        reveal,
                        ("F1".into(), "Show this help".into()),
                    ]
                } else {
                    let mode_name = match self.mode {
                        OnboardingMode::Create => "Create wallet",
                        OnboardingMode::Restore => "Restore wallet",
                    };
                    vec![
                        (
                            "i".into(),
                            format!("Enter Insert mode to fill {}", mode_name),
                        ),
                        ("Tab / j / k".into(), "Move focus between fields".into()),
                        ("h / l".into(), "Cycle select options".into()),
                        reveal,
                        ("Enter".into(), "Submit (on Submit field)".into()),
                        ("Esc".into(), "Quit onboarding".into()),
                        ("Ctrl+C / Ctrl+D".into(), "Quit".into()),
                        ("F1".into(), "Show this help".into()),
                    ]
                }
            }
        }
    }

    fn field_text(&self, idx: usize) -> String {
        match self.form.fields.get(idx) {
            Some(Field::SingleLineText(f)) | Some(Field::MultiLineText(f)) => f.text(),
            _ => String::new(),
        }
    }

    /// Whether a mnemonic is on screen: a new one to write down, or one being
    /// restored.
    fn shows_mnemonic(&self) -> bool {
        matches!(self.phase, Phase::Confirm(_))
            || (self.mode == OnboardingMode::Restore
                && matches!(
                    self.form.fields.get(RESTORE_MNEMONIC),
                    Some(Field::MultiLineText(f)) if f.buffer().rope().len_chars() > 0
                ))
    }

    fn word_count(&self) -> WordCount {
        match self.form.fields.first() {
            Some(Field::Select(s)) => {
                if s.selected() == Some("24") {
                    WordCount::TwentyFour
                } else {
                    WordCount::Twelve
                }
            }
            _ => WordCount::Twelve,
        }
    }

    /// Whether the vault password may be used, for Create and Restore alike:
    /// not empty, and typed the same twice. Says why not in the message.
    fn password_accepted(&mut self, password: usize, confirm: usize) -> bool {
        let password = Zeroizing::new(self.field_text(password));
        let confirm = Zeroizing::new(self.field_text(confirm));
        let problem = if password.is_empty() {
            "password cannot be empty"
        } else if *password != *confirm {
            "passwords do not match"
        } else {
            return true;
        };
        self.message = Some((problem.into(), true));
        false
    }

    /// Run the create submit: check the passphrase and the password, generate
    /// the mnemonic, move to the confirmation pane.
    fn try_create_submit(&mut self) -> Option<OnboardingOutcome> {
        if *Zeroizing::new(self.field_text(CREATE_PASSPHRASE))
            != *Zeroizing::new(self.field_text(CREATE_PASSPHRASE_CONFIRM))
        {
            self.message = Some(("passphrases do not match".into(), true));
            return None;
        }
        if !self.password_accepted(CREATE_PASSWORD, CREATE_CONFIRM) {
            return None;
        }

        let wc = self.word_count();
        match mnemonic::generate(wc) {
            Ok(m) => {
                self.phase = Phase::Confirm(m.to_string());
                self.message = Some((
                    "WRITE THIS DOWN — then press Enter to continue".into(),
                    false,
                ));
                None
            }
            Err(e) => {
                self.message = Some((format!("generate failed: {e}"), true));
                None
            }
        }
    }

    /// Persist the wallet after confirmation gate.
    fn finalize_create(&mut self, phrase: &str) -> Option<OnboardingOutcome> {
        let mut passphrase = self.field_text(CREATE_PASSPHRASE);
        let mut pw = self.field_text(CREATE_PASSWORD);

        let result = Wallet::create(
            &self.data_root,
            &self.wallet_name,
            phrase,
            &passphrase,
            pw.as_bytes(),
            KdfParams::default(),
        );

        // Store keyring + meta BEFORE zeroizing pw.
        #[cfg(feature = "keyring")]
        {
            if result.is_ok() && self.keyring_requested() {
                if let Err(e) = wallet_keyring::store_password(&self.wallet_name, pw.as_bytes()) {
                    tracing::warn!("keyring store failed (non-fatal): {e}");
                } else {
                    let meta = WalletMeta { keyring: true };
                    if let Err(e) = meta.save(&self.data_root, &self.wallet_name) {
                        tracing::warn!("meta save failed (non-fatal): {e}");
                    }
                }
            }
        }

        passphrase.zeroize();
        pw.zeroize();
        self.wipe_sensitive_fields_create();

        match result {
            Ok(w) => Some(OnboardingOutcome::Created(w)),
            Err(e) => {
                self.message = Some((format!("create failed: {e}"), true));
                self.phase = Phase::Form;
                None
            }
        }
    }

    fn try_restore_submit(&mut self) -> Option<OnboardingOutcome> {
        if !self.password_accepted(RESTORE_PASSWORD, RESTORE_CONFIRM) {
            return None;
        }
        let phrase = self.field_text(RESTORE_MNEMONIC);
        let mut passphrase = self.field_text(RESTORE_PASSPHRASE);
        let mut pw = self.field_text(RESTORE_PASSWORD);

        if let Err(e) = validate_mnemonic(&phrase) {
            self.message = Some((e, true));
            passphrase.zeroize();
            pw.zeroize();
            return None;
        }

        let result = Wallet::create(
            &self.data_root,
            &self.wallet_name,
            &phrase,
            &passphrase,
            pw.as_bytes(),
            KdfParams::default(),
        );

        // Store keyring + meta BEFORE zeroizing pw.
        #[cfg(feature = "keyring")]
        {
            if result.is_ok() && self.keyring_requested() {
                if let Err(e) = wallet_keyring::store_password(&self.wallet_name, pw.as_bytes()) {
                    tracing::warn!("keyring store failed (non-fatal): {e}");
                } else {
                    let meta = WalletMeta { keyring: true };
                    if let Err(e) = meta.save(&self.data_root, &self.wallet_name) {
                        tracing::warn!("meta save failed (non-fatal): {e}");
                    }
                }
            }
        }

        passphrase.zeroize();
        pw.zeroize();
        self.wipe_sensitive_fields_restore();

        match result {
            Ok(w) => Some(OnboardingOutcome::Restored(w)),
            Err(e) => {
                self.message = Some((format!("restore failed: {e}"), true));
                None
            }
        }
    }

    fn wipe_sensitive_fields_create(&mut self) {
        for idx in [
            CREATE_PASSPHRASE,
            CREATE_PASSPHRASE_CONFIRM,
            CREATE_PASSWORD,
            CREATE_CONFIRM,
        ] {
            if let Some(Field::SingleLineText(f)) = self.form.fields.get_mut(idx) {
                f.set_text("");
            }
        }
    }

    fn wipe_sensitive_fields_restore(&mut self) {
        for idx in [
            RESTORE_MNEMONIC,
            RESTORE_PASSPHRASE,
            RESTORE_PASSWORD,
            RESTORE_CONFIRM,
        ] {
            match self.form.fields.get_mut(idx) {
                Some(Field::SingleLineText(f)) | Some(Field::MultiLineText(f)) => {
                    f.set_text("");
                }
                _ => {}
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Event loop
// ─────────────────────────────────────────────────────────────────────────────

/// Run the onboarding modal. Returns when the user creates/restores a wallet
/// or explicitly quits. Once no key has been pressed for `idle_timeout`, a field
/// being shown is masked again and a mnemonic on screen is hidden; nothing
/// typed or generated is thrown away.
pub fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    state: &mut OnboardingState,
    idle_timeout: Duration,
) -> Result<OnboardingOutcome>
where
    B::Error: Send + Sync + 'static,
{
    let mut help_overlay: Option<HelpOverlay> = None;
    let mut idle = IdleTimer::new(idle_timeout);

    loop {
        // Before drawing, so that waking from a suspend shows no frame of it.
        if idle.expired() {
            state.revealed = false;
            if state.shows_mnemonic() {
                state.hidden = true;
            }
        }

        terminal.draw(|f| {
            let area = f.area();
            draw(f, state);
            if let Some(ref mut overlay) = help_overlay {
                overlay.draw(f, area);
            }
        })?;

        if !events::poll(Duration::from_millis(250))? {
            continue;
        }

        match events::read()? {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                let away = state.hidden || idle.expired();
                idle.restart();
                // As after a suspend: the deadline passed in the wait for this
                // key, with nothing drawn since.
                if away {
                    state.revealed = false;
                }

                if k.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('d'))
                {
                    return Ok(OnboardingOutcome::Quit);
                }

                // A key after the idle time only brings the mnemonic back: what
                // else it did would be done unseen.
                if away && state.shows_mnemonic() {
                    state.hidden = false;
                    continue;
                }

                // Overlay absorbs all keys when open.
                if let Some(ref mut overlay) = help_overlay {
                    if overlay.handle_key(k) == HelpAction::Close {
                        help_overlay = None;
                    }
                    continue;
                }

                // F1 opens the help overlay from any sub-state/mode.
                // `?` is not used here so it can still be typed in form fields.
                if k.code == KeyCode::F(1) {
                    state.revealed = false;
                    help_overlay = Some(HelpOverlay::new(
                        match state.mode {
                            OnboardingMode::Create => "Create wallet",
                            OnboardingMode::Restore => "Restore wallet",
                        },
                        state.help_lines(),
                    ));
                    continue;
                }

                match &state.phase {
                    Phase::Confirm(_) => {
                        if k.code == KeyCode::Enter {
                            // Take the phrase out of Phase::Confirm.
                            let phrase = match &state.phase {
                                Phase::Confirm(p) => p.clone(),
                                _ => unreachable!(),
                            };
                            if let Some(o) = state.finalize_create(&phrase) {
                                return Ok(o);
                            }
                        } else if k.code == KeyCode::Esc {
                            state.phase = Phase::Form;
                            state.message = None;
                        }
                        continue;
                    }
                    Phase::Form => {}
                }

                if k.code == REVEAL_KEY {
                    state.revealed = !state.revealed;
                    continue;
                }

                // Enter on a Submit field fires the submit handler.
                if k.code == KeyCode::Enter && state.form.mode == FormMode::Normal {
                    let focused_is_submit = matches!(
                        state.form.fields.get(state.form.focused()),
                        Some(Field::Submit(_))
                    );
                    if focused_is_submit {
                        let outcome = match state.mode {
                            OnboardingMode::Create => state.try_create_submit(),
                            OnboardingMode::Restore => state.try_restore_submit(),
                        };
                        if let Some(o) = outcome {
                            return Ok(o);
                        }
                        continue;
                    }
                }

                if k.code == KeyCode::Esc && state.form.mode == FormMode::Normal {
                    return Ok(OnboardingOutcome::Quit);
                }

                let focused = state.form.focused();
                keys::form_key(&mut state.form, k);
                // Leaving a field masks it again.
                if state.form.focused() != focused {
                    state.revealed = false;
                }
            }
            Event::Resize(_, _) => continue,
            _ => continue,
        }
    }
}

fn draw(f: &mut ratatui::Frame, state: &mut OnboardingState) {
    let area = f.area();
    if state.hidden {
        draw_hidden(f, area);
        return;
    }
    match &state.phase.clone_phrase() {
        Some(phrase) => draw_confirm(f, area, phrase, &state.message),
        None => draw_form_phase(f, area, state),
    }
}

trait ClonePhrase {
    fn clone_phrase(&self) -> Option<String>;
}

impl ClonePhrase for Phase {
    fn clone_phrase(&self) -> Option<String> {
        match self {
            Phase::Confirm(p) => Some(p.clone()),
            Phase::Form => None,
        }
    }
}

fn draw_form_phase(f: &mut ratatui::Frame, area: Rect, state: &mut OnboardingState) {
    let block = Block::default()
        .title(match state.mode {
            OnboardingMode::Create => " hodl • Create wallet ",
            OnboardingMode::Restore => " hodl • Restore wallet ",
        })
        .borders(Borders::ALL);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(2)])
        .split(inner);

    let cursor = secret_form::draw_form(
        f.buffer_mut(),
        chunks[0],
        &mut state.form,
        state.revealed,
        &mut state.scroll,
    );
    if let Some(at) = cursor {
        f.set_cursor_position(at);
    }

    if let Some((msg, is_error)) = &state.message {
        let style = if *is_error {
            Style::default().fg(Color::Red)
        } else {
            Style::default().fg(Color::Cyan)
        };
        let p = Paragraph::new(Line::from(Span::styled(msg.clone(), style)))
            .alignment(Alignment::Center);
        f.render_widget(p, chunks[1]);
    } else {
        let mode_hint = if state.form.mode == FormMode::Insert {
            "Esc to Normal • Tab/j/k focus • h/l select option"
        } else {
            "i to edit • Tab/j/k focus • h/l select option • Esc quit"
        };
        let p = Paragraph::new(Line::from(Span::styled(
            mode_hint,
            Style::default().fg(Color::DarkGray),
        )))
        .alignment(Alignment::Center);
        f.render_widget(p, chunks[1]);
    }
}

fn draw_hidden(f: &mut ratatui::Frame, area: Rect) {
    let block = Block::default()
        .title(" hodl • Hidden ")
        .borders(Borders::ALL);
    let text = Paragraph::new(vec![
        Line::from(""),
        Line::from("Hidden after a while without a key."),
        Line::from("press any key to show it again"),
    ])
    .block(block)
    .alignment(Alignment::Center);
    f.render_widget(text, area);
}

fn draw_confirm(
    f: &mut ratatui::Frame,
    area: Rect,
    phrase: &str,
    message: &Option<(String, bool)>,
) {
    let block = Block::default()
        .title(" hodl • Write down your mnemonic ")
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Yellow));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let words: Vec<&str> = phrase.split_whitespace().collect();
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "YOUR SEED PHRASE — WRITE THIS DOWN AND KEEP IT SAFE:",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];

    // Display 4 words per line.
    for chunk in words.chunks(4) {
        lines.push(Line::from(Span::styled(
            chunk.join("  "),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(""));
    if let Some((msg, is_error)) = message {
        let style = if *is_error {
            Style::default().fg(Color::Red)
        } else {
            Style::default().fg(Color::Green)
        };
        lines.push(Line::from(Span::styled(msg.clone(), style)));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Press Enter when written down  •  Esc to go back",
        Style::default().fg(Color::DarkGray),
    )));

    let p = Paragraph::new(lines).alignment(Alignment::Center);
    f.render_widget(p, inner);
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(feature = "keyring"))]
    use crossterm::event::KeyEvent;

    /// Run onboarding over `events` with a deadline of half a second, and return
    /// what it showed last.
    fn onboarding_after(state: &mut OnboardingState, events: Vec<(Duration, Event)>) -> String {
        for (after, event) in events {
            events::push(after, event);
        }
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        // Ends as the script does.
        assert!(event_loop(&mut terminal, state, Duration::from_millis(500)).is_err());
        let buffer = terminal.backend().buffer();
        buffer.content().iter().map(|c| c.symbol()).collect()
    }

    /// Nothing for longer than the deadline, and one more event to draw by.
    fn idle_a_while() -> Vec<(Duration, Event)> {
        let resize = Event::Resize(80, 30);
        vec![
            (Duration::from_secs(1), resize.clone()),
            (Duration::ZERO, resize),
        ]
    }

    #[test]
    fn an_idle_new_mnemonic_is_hidden_until_a_key_is_pressed() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let mut state = OnboardingState::new(OnboardingMode::Create, root, "test".into());
        for field in [CREATE_PASSWORD, CREATE_CONFIRM] {
            if let Some(Field::SingleLineText(f)) = state.form.fields.get_mut(field) {
                f.set_text("hunter2");
            }
        }
        assert!(state.try_create_submit().is_none());
        let Phase::Confirm(phrase) = &state.phase else {
            panic!("no mnemonic to write down");
        };
        let first_line = phrase
            .split_whitespace()
            .take(4)
            .collect::<Vec<_>>()
            .join("  ");

        let shown = onboarding_after(&mut state, idle_a_while());
        assert!(shown.contains("press any key"), "{shown}");
        assert!(!shown.contains(&first_line), "{shown}");

        // Enter would confirm a mnemonic that was not on screen.
        let enter = Event::Key(KeyCode::Enter.into());
        let resize = (Duration::ZERO, Event::Resize(80, 30));
        let shown = onboarding_after(&mut state, vec![(Duration::ZERO, enter), resize]);
        assert!(shown.contains(&first_line), "{shown}");
        assert!(matches!(state.phase, Phase::Confirm(_)));
        assert!(
            Wallet::open(dir.path(), "test").is_err(),
            "a wallet was made"
        );
    }

    #[test]
    fn an_idle_restored_mnemonic_is_hidden_and_kept() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let mut state = OnboardingState::new(OnboardingMode::Restore, root, "test".into());
        if let Some(Field::MultiLineText(f)) = state.form.fields.get_mut(RESTORE_MNEMONIC) {
            f.set_text("zebra zebra zebra");
        }
        let shown = onboarding_after(&mut state, idle_a_while());
        assert!(shown.contains("press any key"), "{shown}");
        assert!(!shown.contains("zebra"), "{shown}");
        assert_eq!(state.field_text(RESTORE_MNEMONIC), "zebra zebra zebra");
    }

    /// Put `text` into the text field at `idx`.
    fn set(state: &mut OnboardingState, idx: usize, text: &str) {
        match state.form.fields.get_mut(idx) {
            Some(Field::SingleLineText(f)) | Some(Field::MultiLineText(f)) => f.set_text(text),
            _ => panic!("field {idx} is not a text field"),
        }
    }

    /// A form of each kind with every secret field filled.
    fn filled(root: &std::path::Path) -> [OnboardingState; 2] {
        let new = |mode| OnboardingState::new(mode, root.to_path_buf(), "test".into());
        let mut create = new(OnboardingMode::Create);
        set(&mut create, CREATE_PASSPHRASE, "quokka");
        set(&mut create, CREATE_PASSPHRASE_CONFIRM, "quokka");
        set(&mut create, CREATE_PASSWORD, "hunter2");
        set(&mut create, CREATE_CONFIRM, "hunter2");
        let mut restore = new(OnboardingMode::Restore);
        set(&mut restore, RESTORE_MNEMONIC, "zebra zebra zebra");
        set(&mut restore, RESTORE_PASSPHRASE, "quokka");
        set(&mut restore, RESTORE_PASSWORD, "hunter2");
        set(&mut restore, RESTORE_CONFIRM, "hunter2");
        [create, restore]
    }

    fn key(code: KeyCode) -> (Duration, Event) {
        (Duration::ZERO, Event::Key(code.into()))
    }

    #[test]
    fn every_secret_field_is_drawn_masked() {
        let dir = tempfile::TempDir::new().unwrap();
        for mut state in filled(dir.path()) {
            let shown = onboarding_after(&mut state, vec![]);
            for secret in ["zebra", "quokka", "hunter2"] {
                assert!(!shown.contains(secret), "{shown}");
            }
            assert!(shown.contains("*******"), "{shown}");
        }
    }

    #[test]
    fn f2_shows_the_focused_field_until_it_is_left() {
        let dir = tempfile::TempDir::new().unwrap();
        let [mut state, _] = filled(dir.path());
        state.form.set_focus(CREATE_PASSPHRASE);

        let shown = onboarding_after(&mut state, vec![key(REVEAL_KEY)]);
        assert!(shown.contains("quokka"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
        let shown = onboarding_after(&mut state, vec![key(REVEAL_KEY)]);
        assert!(!shown.contains("quokka"), "{shown}");

        let away_and_back = vec![key(REVEAL_KEY), key(KeyCode::Tab), key(KeyCode::Char('k'))];
        let shown = onboarding_after(&mut state, away_and_back);
        assert_eq!(state.form.focused(), CREATE_PASSPHRASE);
        assert!(!shown.contains("quokka"), "{shown}");

        onboarding_after(&mut state, vec![key(REVEAL_KEY), key(KeyCode::F(1))]);
        assert!(!state.revealed, "the help leaves the field shown");
    }

    #[test]
    fn a_shown_field_is_masked_again_after_the_idle_time() {
        let dir = tempfile::TempDir::new().unwrap();
        let [mut state, _] = filled(dir.path());
        state.form.set_focus(CREATE_PASSPHRASE);

        let mut events = vec![key(REVEAL_KEY)];
        events.extend(idle_a_while());
        let shown = onboarding_after(&mut state, events);
        assert!(shown.contains("BIP-39 passphrase"), "{shown}");
        assert!(!shown.contains("quokka"), "{shown}");
    }

    /// As after a suspend with a field shown: no turn of the loop comes between
    /// the deadline and the key.
    #[test]
    fn a_key_read_after_the_idle_time_masks_the_field() {
        let dir = tempfile::TempDir::new().unwrap();
        let [mut state, _] = filled(dir.path());
        state.form.set_focus(CREATE_PASSPHRASE);

        let late = (Duration::from_secs(1), Event::Key(KeyCode::F(12).into()));
        let shown = onboarding_after(&mut state, vec![key(REVEAL_KEY), late]);
        assert!(!shown.contains("quokka"), "{shown}");
    }

    #[test]
    fn create_refuses_a_passphrase_typed_two_ways() {
        let dir = tempfile::TempDir::new().unwrap();
        let [mut state, _] = filled(dir.path());
        set(&mut state, CREATE_PASSPHRASE_CONFIRM, "quoka");
        assert!(state.try_create_submit().is_none());
        assert!(matches!(state.phase, Phase::Form));
        assert_eq!(
            state.message,
            Some(("passphrases do not match".into(), true))
        );
    }

    #[test]
    fn the_button_of_each_form_fits_80_by_24() {
        let dir = tempfile::TempDir::new().unwrap();
        for (mut state, button) in filled(dir.path())
            .into_iter()
            .zip(["[ Create wallet ]", "[ Restore wallet ]"])
        {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| draw(f, &mut state)).unwrap();
            let buffer = terminal.backend().buffer();
            let shown: String = buffer.content().iter().map(|c| c.symbol()).collect();
            assert!(shown.contains(button), "{shown}");
        }
    }

    #[test]
    fn an_empty_password_is_refused_on_create_and_restore() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();

        let mut create =
            OnboardingState::new(OnboardingMode::Create, root.clone(), "created".into());
        assert!(create.try_create_submit().is_none());
        assert!(matches!(create.phase, Phase::Form));

        let mut restore = OnboardingState::new(OnboardingMode::Restore, root, "restored".into());
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        set(&mut restore, RESTORE_MNEMONIC, phrase);
        assert!(restore.try_restore_submit().is_none());
        assert_eq!(
            restore.message,
            Some(("password cannot be empty".into(), true))
        );
        assert!(
            Wallet::open(dir.path(), "restored").is_err(),
            "a wallet was made"
        );
    }

    #[test]
    fn validate_mnemonic_rejects_short() {
        let err = validate_mnemonic("abandon abandon").unwrap_err();
        assert!(err.contains("expected 12 or 24 words"));
    }

    #[test]
    fn validate_mnemonic_rejects_18() {
        let phrase = "abandon ".repeat(17) + "about";
        let err = validate_mnemonic(&phrase).unwrap_err();
        assert!(err.contains("18") || err.contains("expected"));
    }

    #[test]
    fn validate_mnemonic_rejects_bad_checksum() {
        let bad = "abandon ".repeat(11) + "abandon";
        assert!(validate_mnemonic(&bad).is_err());
    }

    #[test]
    fn validate_mnemonic_accepts_valid_12() {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        assert!(validate_mnemonic(phrase).is_ok());
    }

    #[test]
    fn validate_mnemonic_accepts_valid_24() {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        assert!(validate_mnemonic(phrase).is_ok());
    }

    #[test]
    fn validate_password_nonempty_rejects_empty() {
        assert!(validate_password_nonempty("").is_err());
    }

    #[test]
    fn validate_password_nonempty_accepts_nonempty() {
        assert!(validate_password_nonempty("hunter2").is_ok());
    }

    #[test]
    fn onboarding_create_mismatch_stays_in_form() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut state = OnboardingState::new(
            OnboardingMode::Create,
            dir.path().to_path_buf(),
            "test".into(),
        );
        // Inject mismatched passwords.
        if let Some(Field::SingleLineText(f)) = state.form.fields.get_mut(CREATE_PASSWORD) {
            f.set_text("aaa");
        }
        if let Some(Field::SingleLineText(f)) = state.form.fields.get_mut(CREATE_CONFIRM) {
            f.set_text("bbb");
        }
        let outcome = state.try_create_submit();
        assert!(outcome.is_none());
        assert!(
            state
                .message
                .as_ref()
                .map(|(m, _)| m.contains("match"))
                .unwrap_or(false)
        );
    }

    /// A build without the `keyring` feature offers no checkbox, even when the
    /// caller asks for the keyring, and Tab goes from the last text field to
    /// Submit.
    #[cfg(not(feature = "keyring"))]
    #[test]
    fn forms_without_keyring_have_no_checkbox() {
        for (mode, last_text) in [
            (OnboardingMode::Create, CREATE_CONFIRM),
            (OnboardingMode::Restore, RESTORE_CONFIRM),
        ] {
            let dir = tempfile::TempDir::new().unwrap();
            let mut state = OnboardingState::new_with_keyring(
                mode,
                dir.path().to_path_buf(),
                "test".into(),
                true,
            );
            assert!(
                !state
                    .form
                    .fields
                    .iter()
                    .any(|f| matches!(f, Field::Checkbox(_)))
            );
            state.form.set_focus(last_text);
            keys::form_key(
                &mut state.form,
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            );
            assert!(matches!(state.form.focused_field(), Some(Field::Submit(_))));
        }
    }

    #[cfg(not(feature = "keyring"))]
    #[test]
    fn forms_without_keyring_still_submit() {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let dir = tempfile::TempDir::new().unwrap();
        let set = |state: &mut OnboardingState, idx: usize, text: &str| match state
            .form
            .fields
            .get_mut(idx)
        {
            Some(Field::SingleLineText(f)) | Some(Field::MultiLineText(f)) => f.set_text(text),
            _ => panic!("field {idx} is not a text field"),
        };

        let mut create = OnboardingState::new(
            OnboardingMode::Create,
            dir.path().to_path_buf(),
            "created".into(),
        );
        set(&mut create, CREATE_PASSWORD, "hunter2");
        set(&mut create, CREATE_CONFIRM, "hunter2");
        assert!(create.try_create_submit().is_none());
        assert!(matches!(create.phase, Phase::Confirm(_)));

        // A caller can still ask for the keyring; nothing may record that it did.
        let mut restore = OnboardingState::new_with_keyring(
            OnboardingMode::Restore,
            dir.path().to_path_buf(),
            "restored".into(),
            true,
        );
        set(&mut restore, RESTORE_MNEMONIC, phrase);
        set(&mut restore, RESTORE_PASSWORD, "hunter2");
        set(&mut restore, RESTORE_CONFIRM, "hunter2");
        assert!(matches!(
            restore.try_restore_submit(),
            Some(OnboardingOutcome::Restored(_))
        ));
        assert!(!hodl_wallet::meta::meta_path(dir.path(), "restored").exists());
    }
}
