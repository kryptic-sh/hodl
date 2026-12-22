//! Ratatui-based terminal UI for hodl.
//!
//! M2 surfaces: lock screen, onboarding (create + restore), accounts list,
//! receive (QR + OSC-52 clipboard yank), settings — all driven by
//! `hjkl-form` + `hjkl-picker` + `hjkl-clipboard`.

pub mod account;
pub mod active_chain;
pub mod address_book;
pub mod addresses;
pub mod app;
pub mod clipboard;
pub mod format;
pub mod help;
pub mod keys;
pub mod lock;
pub mod onboarding;
pub mod receive;
pub mod retry;
pub mod scan_cache;
pub mod send;
pub mod settings;
pub mod splash;
pub mod tofu_overlay;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use hodl_config::Config;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

pub use app::DEFAULT_IDLE_TIMEOUT;

/// Run the lock-screen TUI against an existing vault.
///
/// Idle timeout is read from `Config.lock.idle_timeout_secs` at startup.
pub fn run(data_root: PathBuf, wallet_name: String) -> Result<()> {
    let splash_enabled = splash_enabled_from_data_root(&data_root);
    let mut app = app::App::new_unlock(data_root, wallet_name)?;
    with_terminal(splash_enabled, |terminal| app.run(terminal))
}

/// Same as [`run`] but overrides the idle timeout (used in tests).
pub fn run_with_timeout(
    data_root: PathBuf,
    wallet_name: String,
    idle_timeout: Duration,
) -> Result<()> {
    let splash_enabled = splash_enabled_from_data_root(&data_root);
    let mut app = app::App::new_unlock_with_timeout(data_root, wallet_name, idle_timeout)?;
    with_terminal(splash_enabled, |terminal| app.run(terminal))
}

/// Run the create-wallet onboarding TUI, then drop into the lock screen.
///
/// If `use_keyring` is `true`, the vault password is stored in the OS keyring
/// after successful creation. Falls back silently if the keyring is unavailable.
/// Without the `keyring` feature there is no keyring and `use_keyring` has no
/// effect.
pub fn run_create(data_root: PathBuf, wallet_name: String, use_keyring: bool) -> Result<()> {
    let splash_enabled = splash_enabled_from_data_root(&data_root);
    let mut app = app::App::new_create(data_root, wallet_name, use_keyring)?;
    with_terminal(splash_enabled, |terminal| app.run(terminal))
}

/// Run the restore-wallet onboarding TUI, then drop into the lock screen.
///
/// If `use_keyring` is `true`, the vault password is stored in the OS keyring
/// after successful restore. Falls back silently if the keyring is unavailable.
/// Without the `keyring` feature there is no keyring and `use_keyring` has no
/// effect.
pub fn run_restore(data_root: PathBuf, wallet_name: String, use_keyring: bool) -> Result<()> {
    let splash_enabled = splash_enabled_from_data_root(&data_root);
    let mut app = app::App::new_restore(data_root, wallet_name, use_keyring)?;
    with_terminal(splash_enabled, |terminal| app.run(terminal))
}

/// Stub kept for the bin's existing call shape.
pub fn run_default() -> Result<()> {
    eprintln!("hodl: no wallet name provided; try `hodl init` or `hodl unlock <name>`");
    Ok(())
}

/// Read `[ui] splash` from config. Returns `true` (default-on) if config is
/// missing or the field is absent.
fn splash_enabled_from_data_root(data_root: &Path) -> bool {
    let path = Config::default_path().unwrap_or_else(|_| data_root.join("config.toml"));
    Config::load(&path).unwrap_or_default().ui.splash
}

fn with_terminal<F>(splash_enabled: bool, f: F) -> Result<()>
where
    F: FnOnce(&mut Terminal<CrosstermBackend<std::io::Stdout>>) -> Result<()>,
{
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    // EnableMouseCapture so the TUI can handle scroll events directly and clamp
    // them to one row per tick, instead of letting the terminal emulator
    // translate wheel ticks into repeated arrow-key sequences (which vary in
    // speed across terminals and can jump multiple rows per wheel click).
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    // Wipe the alt-screen buffer before the first draw — some terminals
    // (kitty, wezterm) don't fully clear it on EnterAlternateScreen, and
    // ratatui's diff renderer only repaints changed cells, so prior shell
    // scrollback bleeds through any blank widget background.
    terminal.clear()?;

    splash::run(&mut terminal, splash_enabled)?;

    let result = f(&mut terminal);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    result
}
