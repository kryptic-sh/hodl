//! `--completions`, `--man` and `--man-dir` on the built binary.

use std::path::Path;
use std::process::{
    Command,
    Output,
    Stdio,
};

/// Run hodl with its data directory under `data_home`, which hjkl reads from
/// `XDG_DATA_HOME` on every OS.
fn hodl(data_home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hodl"))
        .args(args)
        .env("XDG_DATA_HOME", data_home)
        .stdin(Stdio::null())
        .output()
        .expect("spawn hodl")
}

#[test]
fn documentation_flags_leave_the_data_directory_alone() {
    let data_home = tempfile::tempdir().unwrap();
    let pages = tempfile::tempdir().unwrap();
    let pages_arg = pages.path().to_str().unwrap();

    for args in [
        &["--completions", "bash"][..],
        &["--man"],
        &["--man-dir", pages_arg],
    ] {
        let out = hodl(data_home.path(), args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        assert_eq!(stderr, "", "{args:?}");
        // Only `--man-dir` is silent on stdout.
        assert_eq!(out.stdout.is_empty(), args[0] == "--man-dir", "{args:?}");
    }

    assert!(pages.path().join("hodl.1").is_file());
    let created: Vec<_> = std::fs::read_dir(data_home.path()).unwrap().collect();
    assert!(created.is_empty(), "created {created:?}");
}

#[test]
fn man_dir_names_a_missing_directory() {
    let data_home = tempfile::tempdir().unwrap();
    let missing = data_home.path().join("missing");
    let out = hodl(data_home.path(), &["--man-dir", missing.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("write the man pages to"), "got {stderr:?}");
}
