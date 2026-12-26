use std::fs::OpenOptions;
use std::io::{
    self,
    IsTerminal,
    Write,
};
use std::path::{
    Path,
    PathBuf,
};
use std::sync::Mutex;

use anyhow::{
    Context,
    Result,
};
use clap::error::ErrorKind;
use clap::{
    CommandFactory,
    Parser,
    Subcommand,
};
use clap_complete::Shell;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[cfg(feature = "keyring")]
use hodl_wallet::{
    WalletMeta,
    keyring as wallet_keyring,
};
use hodl_wallet::{
    private,
    storage,
};

/// ASCII-art banner. Single source of truth lives at
/// `crates/hodl-tui/src/splash/art.txt` — also embedded by
/// `hodl_tui::splash::ART`. Regenerate with:
///
/// ```sh
/// figlet -f "ANSI Regular" hodl > crates/hodl-tui/src/splash/art.txt
/// ```
const LONG_ABOUT: &str = concat!(
    "\n",
    include_str!("../../../crates/hodl-tui/src/splash/art.txt"),
    "\n",
    env!("CARGO_PKG_DESCRIPTION"),
    " · v",
    env!("CARGO_PKG_VERSION"),
);

#[derive(Parser, Debug)]
#[command(
    name = "hodl",
    version,
    about,
    long_about = LONG_ABOUT,
)]
struct Cli {
    /// Override the data directory (defaults to `$XDG_DATA_HOME/hodl`).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Print the completion script for SHELL and exit.
    #[arg(long, value_enum, value_name = "SHELL", exclusive = true)]
    completions: Option<Shell>,

    /// Print the roff man page and exit.
    #[arg(long, exclusive = true)]
    man: bool,

    /// Write the man pages of hodl and its subcommands into DIR and exit.
    #[arg(long, value_name = "DIR", exclusive = true)]
    man_dir: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

impl Cli {
    /// Refuse a documentation flag beside a subcommand, which `exclusive` does
    /// not see.
    fn validate(self) -> Result<Self, clap::Error> {
        if self.cmd.is_some() {
            for (given, flag) in [
                (self.completions.is_some(), "--completions <SHELL>"),
                (self.man, "--man"),
                (self.man_dir.is_some(), "--man-dir <DIR>"),
            ] {
                if given {
                    return Err(Self::command().error(
                        ErrorKind::ArgumentConflict,
                        format!("the argument '{flag}' cannot be used with a subcommand"),
                    ));
                }
            }
        }
        Ok(self)
    }
}

/// Write the completion script for `shell` to `out`.
fn write_completions(shell: Shell, out: &mut impl Write) -> io::Result<()> {
    // `generate` panics on a failed write, such as a closed pipe, so it
    // writes into a buffer.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), "hodl", &mut script);
    out.write_all(&script)
}

/// The command the man pages are rendered from: without the ASCII-art banner,
/// which comes out garbled in roff.
fn man_command() -> clap::Command {
    Cli::command().long_about(None)
}

/// Write the roff man page `hodl.1`, as [`write_man_dir`] writes it, to `out`.
fn write_man(out: &mut impl Write) -> io::Result<()> {
    // No `help` subcommand, as in `generate_to`: it has no page to point at.
    clap_mangen::Man::new(man_command().disable_help_subcommand(true)).render(out)
}

/// Write the man page of `hodl` and of each of its subcommands into `dir`,
/// which must exist.
fn write_man_dir(dir: &Path) -> io::Result<()> {
    clap_mangen::generate_to(man_command(), dir)
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Create a new wallet vault (modal TUI onboarding).
    Init {
        /// Wallet name (vault file is `<name>.vault`).
        #[arg(default_value = "default")]
        name: String,
        /// Store the vault password in the OS keyring on creation so
        /// subsequent launches skip the password prompt. Falls back to
        /// prompt if the keyring is unavailable. Note: the keyring entry
        /// is a bearer credential — do not use on shared machines.
        // Always `false`, and no flag, without the `keyring` feature.
        #[cfg_attr(feature = "keyring", arg(long))]
        #[cfg_attr(not(feature = "keyring"), arg(skip))]
        keyring: bool,
    },

    /// Restore a wallet from an existing BIP-39 mnemonic (modal TUI).
    Restore {
        /// Wallet name.
        #[arg(default_value = "default")]
        name: String,
        /// Store the vault password in the OS keyring after restore so
        /// subsequent launches skip the password prompt. Falls back to
        /// prompt if the keyring is unavailable.
        #[cfg_attr(feature = "keyring", arg(long))]
        #[cfg_attr(not(feature = "keyring"), arg(skip))]
        keyring: bool,
    },

    /// Open the lock screen for an existing wallet.
    Unlock {
        /// Wallet name.
        #[arg(default_value = "default")]
        name: String,
    },

    /// Manage the OS keyring entry for a wallet's vault password.
    #[cfg(feature = "keyring")]
    Keyring {
        #[command(subcommand)]
        sub: KeyringSub,
    },
}

#[cfg(feature = "keyring")]
#[derive(Subcommand, Debug)]
enum KeyringSub {
    /// Remove the keyring entry for this wallet and disable keyring
    /// auto-unlock in its metadata. Subsequent launches will prompt
    /// for the vault password as normal.
    Remove {
        /// Wallet name.
        #[arg(default_value = "default")]
        name: String,
        /// Skip the interactive [y/N] confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse().validate().unwrap_or_else(|e| e.exit());

    // Answered before the data directory is looked up or created: packagers run
    // these while building.
    if let Some(shell) = cli.completions {
        return write_completions(shell, &mut io::stdout().lock())
            .context("write the completion script");
    }
    if cli.man {
        return write_man(&mut io::stdout().lock()).context("write the man page");
    }
    if let Some(dir) = &cli.man_dir {
        return write_man_dir(dir)
            .with_context(|| format!("write the man pages to {}", dir.display()));
    }

    let data_root = match cli.data_dir.clone() {
        Some(p) => p,
        None => storage::default_data_dir()?,
    };

    init_logging(&data_root)?;
    for (path, e) in private::remove_stale_copies(&data_root) {
        tracing::warn!(path = %path.display(), "a leftover copy of a vault was not removed: {e}");
    }
    // The default directory is hodl's own; one the user named keeps its mode.
    let mut still_open = private::restrict(&data_root, cli.data_dir.is_none());
    still_open.extend(hodl_tui::restrict_config_files(&data_root));
    for (path, e) in still_open {
        tracing::warn!(path = %path.display(), "cannot close this to other users: {e}");
    }

    match cli.cmd.unwrap_or(Cmd::Unlock {
        name: "default".into(),
    }) {
        Cmd::Init { name, keyring } => hodl_tui::run_create(data_root, name, keyring),
        Cmd::Restore { name, keyring } => hodl_tui::run_restore(data_root, name, keyring),
        Cmd::Unlock { name } => {
            // First-run convenience: bare `hodl` with no vault routes to
            // onboarding instead of failing with "vault not found".
            if !storage::vault_path(&data_root, &name).exists() {
                hodl_tui::run_create(data_root, name, false)
            } else {
                hodl_tui::run(data_root, name)
            }
        }
        #[cfg(feature = "keyring")]
        Cmd::Keyring { sub } => match sub {
            KeyringSub::Remove { name, yes } => {
                if !yes && !confirm_keyring_remove(&name)? {
                    println!("aborted");
                    return Ok(());
                }
                // Delete the OS keyring entry (idempotent — missing entry = ok).
                if let Err(e) = wallet_keyring::delete_password(&name) {
                    eprintln!("warning: could not remove keyring entry: {e}");
                }
                // Flip keyring = false in the meta file.
                match WalletMeta::load(&data_root, &name) {
                    Ok(mut meta) => {
                        meta.keyring = false;
                        if let Err(e) = meta.save(&data_root, &name) {
                            eprintln!("warning: could not update wallet meta: {e}");
                        }
                    }
                    Err(e) => {
                        eprintln!("warning: could not load wallet meta: {e}");
                    }
                }
                println!("removed keyring entry for \"{name}\"");
                Ok(())
            }
        },
    }
}

/// Interactive [y/N] gate for `hodl keyring remove`. Default-no — Enter on
/// an empty line aborts. Non-TTY stdin (piped input) treats EOF as abort,
/// so unattended scripts must pass `--yes` rather than relying on input
/// redirection silently doing the wrong thing.
#[cfg(feature = "keyring")]
fn confirm_keyring_remove(name: &str) -> Result<bool> {
    use std::io::BufRead;

    print!("Remove OS keyring entry for wallet \"{name}\"? [y/N] ");
    io::stdout().flush().ok();
    let mut line = String::new();
    let n = io::stdin().lock().read_line(&mut line)?;
    if n == 0 {
        // EOF — treat as no.
        return Ok(false);
    }
    let trimmed = line.trim();
    Ok(matches!(trimmed, "y" | "Y" | "yes" | "Yes" | "YES"))
}

/// Initialize tracing.
///
/// - Always writes to `<data_root>/hodl.log` (append, no ANSI). Sync writes
///   so a panic mid-render still leaves a usable trail for post-mortem.
/// - Also tees to stderr when **stdout is not a TTY** (piped / non-interactive
///   runs). When stdout is a TTY the TUI owns the terminal — extra stderr
///   output would corrupt the alt-screen frame, so we stay silent there and
///   the file is the only sink.
/// - Filter defaults to `info,hodl*=debug`; honor `RUST_LOG` if set.
fn init_logging(data_root: &Path) -> Result<()> {
    private::create_dir_all(data_root)
        .with_context(|| format!("create data dir {}", data_root.display()))?;

    let log_path = data_root.join("hodl.log");
    let file = private::options(OpenOptions::new().create(true).append(true))
        .open(&log_path)
        .with_context(|| format!("open log file {}", log_path.display()))?;

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            "info,hodl=debug,hodl_tui=debug,hodl_wallet=debug,\
             hodl_chain_bitcoin=debug,hodl_chain_ethereum=debug,hodl_chain_monero=debug",
        )
    });

    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .with_target(true);

    let stderr_layer = (!std::io::stdout().is_terminal()).then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_ansi(std::io::stderr().is_terminal())
            .with_target(true)
    });

    tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stderr_layer)
        .init();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        data_dir = %data_root.display(),
        log = %log_path.display(),
        "hodl starting"
    );
    Ok(())
}

#[cfg(test)]
mod cli_tests {
    use std::collections::BTreeSet;

    use super::*;
    use clap::ValueEnum;

    /// The pages `--man-dir` owes: one for `cmd` and one for each visible
    /// subcommand under it, each named after the path to its command.
    fn man_page_names(cmd: &clap::Command, name: &str, names: &mut BTreeSet<String>) {
        assert!(
            names.insert(format!("{name}.1")),
            "two commands share {name}.1"
        );
        for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            man_page_names(sub, &format!("{name}-{}", sub.get_name()), names);
        }
    }

    /// The pages `--man-dir` writes, as name and content.
    fn written_man_pages() -> Vec<(String, String)> {
        let dir = tempfile::tempdir().unwrap();
        write_man_dir(dir.path()).unwrap();
        std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, std::fs::read_to_string(entry.path()).unwrap())
            })
            .collect()
    }

    fn completion_script(shell: Shell) -> String {
        let mut script = Vec::new();
        write_completions(shell, &mut script).unwrap();
        String::from_utf8(script).unwrap()
    }

    #[test]
    fn completions_are_generated_for_every_shell() {
        for shell in Shell::value_variants() {
            let script = completion_script(*shell);
            assert!(script.contains("restore"), "{shell}: {script:?}");
            assert!(script.contains("man-dir"), "{shell}: {script:?}");
        }
    }

    #[test]
    fn man_dir_writes_a_page_for_every_command_and_nothing_else() {
        let mut expected = BTreeSet::new();
        man_page_names(&Cli::command(), "hodl", &mut expected);
        assert!(expected.contains("hodl-init.1"), "got {expected:?}");

        let pages = written_man_pages();
        let written: BTreeSet<String> = pages.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(written, expected);

        for (name, page) in &pages {
            let title = name.strip_suffix(".1").unwrap();
            assert!(
                page.contains(&format!(".TH {title} 1 ")),
                "{name}: {page:?}"
            );
            assert!(
                !page.contains('\u{2588}'),
                "{name} holds the banner: {page}"
            );
        }
    }

    #[test]
    fn man_prints_the_root_page_man_dir_writes() {
        let mut page = Vec::new();
        write_man(&mut page).unwrap();
        let page = String::from_utf8(page).unwrap();
        let written = written_man_pages()
            .into_iter()
            .find(|(name, _)| name == "hodl.1")
            .map(|(_, page)| page);
        assert_eq!(Some(page), written);
    }

    #[test]
    fn man_dir_fails_when_the_directory_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_man_dir(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn documentation_flags_refuse_other_arguments_and_subcommands() {
        let kind = |args: &[&str]| {
            Cli::try_parse_from(args)
                .and_then(Cli::validate)
                .map(|_| ())
                .map_err(|e| e.kind())
        };
        for args in [
            &["hodl", "--completions", "bash", "--man"][..],
            &["hodl", "--man-dir", "d", "--man"],
            &["hodl", "--man-dir", "d", "--completions", "bash"],
            &["hodl", "--completions", "bash", "--data-dir", "d"],
            &["hodl", "--man", "--data-dir", "d"],
            &["hodl", "--man-dir", "d", "--data-dir", "d"],
            &["hodl", "--completions", "bash", "unlock"],
            &["hodl", "--man", "init"],
            &["hodl", "--man-dir", "d", "restore"],
        ] {
            assert_eq!(kind(args), Err(ErrorKind::ArgumentConflict), "{args:?}");
        }
        assert_eq!(kind(&["hodl", "--data-dir", "d", "init"]), Ok(()));
    }

    /// Without the `keyring` feature the packages may not document it.
    #[cfg(not(feature = "keyring"))]
    #[test]
    fn completions_and_man_pages_leave_keyring_out() {
        for shell in Shell::value_variants() {
            let script = completion_script(*shell).to_lowercase();
            assert!(!script.contains("keyring"), "{shell}: {script}");
        }
        let pages = written_man_pages();
        assert!(!pages.is_empty());
        for (name, page) in pages {
            assert!(!page.to_lowercase().contains("keyring"), "{name}: {page}");
        }
    }

    /// Without the `keyring` feature nothing may accept a request for it.
    #[cfg(not(feature = "keyring"))]
    #[test]
    fn keyring_flags_and_subcommand_are_refused() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).map(|_| ()).map_err(|e| e.kind());
        for cmd in ["init", "restore"] {
            assert_eq!(parse(&["hodl", cmd]), Ok(()));
            assert_eq!(
                parse(&["hodl", cmd, "--keyring"]),
                Err(ErrorKind::UnknownArgument)
            );
        }
        assert_eq!(
            parse(&["hodl", "keyring", "remove"]),
            Err(ErrorKind::InvalidSubcommand)
        );
    }

    #[test]
    fn version_flag_returns_pkg_version() {
        let cmd = Cli::command();
        let version = cmd.render_version();
        assert!(
            version.contains(env!("CARGO_PKG_VERSION")),
            "render_version output {version:?} missing CARGO_PKG_VERSION"
        );
    }

    #[test]
    fn long_help_contains_ascii_art() {
        let mut cmd = Cli::command();
        let help = cmd.render_long_help().to_string();
        assert!(
            help.contains(hodl_tui::splash::ART),
            "long_help missing embedded splash art; got:\n{help}"
        );
    }

    #[test]
    fn long_help_contains_pkg_version() {
        let mut cmd = Cli::command();
        let help = cmd.render_long_help().to_string();
        assert!(
            help.contains(env!("CARGO_PKG_VERSION")),
            "long_help missing CARGO_PKG_VERSION; got:\n{help}"
        );
    }
}
