//! A settings file that does not load stops the built binary before the TUI.

use std::path::Path;
use std::process::{
    Command,
    Stdio,
};
use std::time::{
    Duration,
    Instant,
};

/// Put `content` at `file`, start hodl with its config and data under
/// `home`, and check the refusal. Returns stderr.
fn refused(home: &Path, file: &Path, content: &str) -> String {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, content).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hodl"))
        .args(["unlock", "none"])
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hodl");
    // A hodl that does not refuse sits in the TUI for good.
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{content:?}: hodl did not stop");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "{content:?}: {stderr}");
    for want in [
        file.to_str().unwrap(),
        "nothing was changed and no server was contacted",
    ] {
        assert!(stderr.contains(want), "{content:?}: {stderr}");
    }
    assert_eq!(std::fs::read_to_string(file).unwrap(), content);
    stderr
}

#[test]
fn a_config_that_does_not_load_stops_the_start() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config").join("hodl").join("config.toml");
    for (content, place, reason) in [
        ("[tor\n", "at line 1, col ", "TOML parse error"),
        (
            "[lock]\nidle_timeout_secs = 60\n[torr]\nenabled = true\n",
            "at line 3, col ",
            "unknown field `torr`",
        ),
        (
            "[lock]\nidle_timeout_secs = \"https://rpc.example/v3/SECRET\"\n",
            "at line 2, col ",
            "invalid type: string, expected u64",
        ),
    ] {
        let stderr = refused(home.path(), &file, content);
        assert!(stderr.contains(place), "{content:?}: {stderr}");
        assert!(stderr.contains(reason), "{content:?}: {stderr}");
        assert!(!stderr.contains("SECRET"), "{stderr}");
    }
}

#[test]
fn pinned_certificates_that_do_not_load_stop_the_start() {
    let home = tempfile::tempdir().unwrap();
    let file = home
        .path()
        .join("data")
        .join("hodl")
        .join("known_hosts.toml");
    let stderr = refused(home.path(), &file, "[entries\n");
    assert!(stderr.contains("at line 1, col "), "{stderr}");
}
