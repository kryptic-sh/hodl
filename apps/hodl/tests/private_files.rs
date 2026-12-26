//! What the built binary makes in its data directory, and finds open there, is
//! the user's alone.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{
    Command,
    Stdio,
};

/// Run hodl with its config and data under `home`, and a config that does not
/// load: it stops once the data directory is dealt with, before the TUI.
fn start(home: &Path, args: &[&str]) {
    let config = home.join("config").join("hodl").join("config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "[tor\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hodl"))
        .args(args)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .stdin(Stdio::null())
        .output()
        .expect("spawn hodl");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A data directory as an earlier hodl left it under the usual umask. Returns
/// each path in it with the mode it is to be narrowed to.
fn left_open(root: &Path) -> Vec<(&'static str, u32)> {
    let dirs = ["", "wallets", "cache", "cache/w"];
    let files = [
        "wallets/w.vault",
        "wallets/w.meta.toml",
        "cache/w/btc.cache",
        "hodl.log",
        "known_hosts.lock",
    ];
    for dir in dirs {
        fs::create_dir_all(root.join(dir)).unwrap();
        set_mode(&root.join(dir), 0o755);
    }
    for file in files {
        fs::write(root.join(file), "").unwrap();
        set_mode(&root.join(file), 0o644);
    }
    let dirs = dirs.into_iter().map(|path| (path, 0o700));
    dirs.chain(files.into_iter().map(|path| (path, 0o600)))
        .collect()
}

#[test]
fn a_new_data_directory_and_log_are_the_users_alone() {
    let home = tempfile::tempdir().unwrap();
    start(home.path(), &["unlock"]);

    let root = home.path().join("data").join("hodl");
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&root.join("hodl.log")), 0o600);
}

#[test]
fn what_was_left_open_is_narrowed_at_start() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("data").join("hodl");
    let paths = left_open(&root);
    let config = home.path().join("config").join("hodl");
    fs::create_dir_all(&config).unwrap();
    let settings = ["config.toml", "address_book.toml"].map(|name| config.join(name));
    for file in &settings {
        fs::write(file, "").unwrap();
        set_mode(file, 0o644);
    }
    // As a write of the vault that was cut short leaves it.
    let copy = root.join("wallets/w.vault.1.0.tmp");
    fs::write(&copy, "").unwrap();
    start(home.path(), &["unlock", "w"]);

    for (path, narrowed) in paths {
        assert_eq!(mode(&root.join(path)), narrowed, "{path:?}");
    }
    for file in &settings {
        assert_eq!(mode(file), 0o600, "{file:?}");
    }
    assert!(!copy.exists());
}

#[test]
fn a_named_data_directory_keeps_its_mode() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("named");
    left_open(&root);
    start(
        home.path(),
        &["--data-dir", root.to_str().unwrap(), "unlock", "w"],
    );

    assert_eq!(mode(&root), 0o755);
    assert_eq!(mode(&root.join("wallets")), 0o700);
    assert_eq!(mode(&root.join("wallets/w.vault")), 0o600);
}
