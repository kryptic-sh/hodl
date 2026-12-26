//! TOFU cert pinning store — `<data_root>/known_hosts.toml`.
//!
//! Maps `host:port` strings to lowercase-hex SHA-256 fingerprints of the
//! server's leaf TLS certificate DER bytes. Loaded once at startup; saved
//! atomically on the first new pin and on every subsequent update.
//!
//! No file is written until the first `save()` call — in keeping with the
//! project-wide policy of never auto-creating default config files.

use std::collections::{
    BTreeMap,
    BTreeSet,
};
use std::fs::{
    File,
    OpenOptions,
};
use std::path::{
    Path,
    PathBuf,
};

use serde::{
    Deserialize,
    Serialize,
};

use crate::error::ConfigError;
use crate::file::{
    load_toml,
    write_atomic,
};

/// Pinned SHA-256 fingerprints of Electrum server leaf certs, indexed by
/// `host:port` string. Loaded from `<data_root>/known_hosts.toml` at startup;
/// saved on every modification.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KnownHosts {
    /// `host:port` → lowercase hex SHA-256 of the leaf cert DER bytes.
    #[serde(default)]
    pub entries: BTreeMap<String, String>,
    /// Servers that showed another certificate than their pinned one since
    /// hodl started. Not saved.
    #[serde(skip)]
    mismatched: BTreeSet<String>,
}

impl KnownHosts {
    /// Load from `<data_root>/known_hosts.toml`.
    ///
    /// Returns `Self::default()` if the file is missing — no auto-creation of
    /// an empty file (write happens only on the first `save()` call). A file
    /// that is there and does not load is an error: an empty store in its place
    /// would accept any certificate.
    pub fn load(data_root: &Path) -> Result<Self, ConfigError> {
        load_toml(&Self::default_path(data_root))
    }

    /// Persist atomically (temp-file + rename) to `<data_root>/known_hosts.toml`.
    pub fn save(&self, data_root: &Path) -> Result<(), ConfigError> {
        let path = Self::default_path(data_root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ConfigError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
        let content = toml::to_string_pretty(self)
            .map_err(|e| ConfigError::Other(format!("serialize known_hosts: {e}")))?;
        write_atomic(&path, &content).map_err(|e| ConfigError::Io { path, source: e })
    }

    /// Pin `fingerprint` for `host_port` and save it.
    ///
    /// The file is read again first, so what changed in it since hodl read it
    /// is kept, and a file that no longer loads is left alone. `replace` is the
    /// user's "Trust new": without it, a pin already held or in the file
    /// stands, and [`get`](Self::get) returns that one.
    pub fn pin(
        &mut self,
        data_root: &Path,
        host_port: &str,
        fingerprint: &str,
        replace: bool,
    ) -> Result<(), ConfigError> {
        let standing = match self.get(host_port) {
            Some(held) if !replace => held.to_string(),
            _ => fingerprint.to_string(),
        };
        self.insert(host_port, standing.as_str());
        if replace {
            self.clear_mismatch(host_port);
        }
        // Held until the save, so another hodl cannot pin between the two.
        let _lock = lock(data_root)
            .inspect_err(|e| tracing::warn!("saving known_hosts without the lock: {e}"))
            .ok();
        let mut on_disk = Self::load(data_root)?;
        match on_disk.get(host_port) {
            Some(kept) if !replace => self.insert(host_port, kept),
            _ => {
                on_disk.insert(host_port, standing);
                on_disk.save(data_root)?;
            }
        }
        Ok(())
    }

    /// Record that `host_port` showed another certificate than its pinned one.
    pub fn note_mismatch(&mut self, host_port: impl Into<String>) {
        self.mismatched.insert(host_port.into());
    }

    /// Drop the record of `host_port`: its pin and its certificate agree again.
    pub fn clear_mismatch(&mut self, host_port: &str) {
        self.mismatched.remove(host_port);
    }

    /// The servers so recorded, for a screen to warn of.
    pub fn mismatched(&self) -> impl Iterator<Item = &str> {
        self.mismatched.iter().map(String::as_str)
    }

    /// Default path: `<data_root>/known_hosts.toml`.
    pub fn default_path(data_root: &Path) -> PathBuf {
        data_root.join("known_hosts.toml")
    }

    /// Look up a pinned fingerprint for `host:port`.
    pub fn get(&self, host_port: &str) -> Option<&str> {
        self.entries.get(host_port).map(|s| s.as_str())
    }

    /// Insert or update a `host:port → fingerprint` mapping.
    pub fn insert(&mut self, host_port: impl Into<String>, fingerprint: impl Into<String>) {
        self.entries.insert(host_port.into(), fingerprint.into());
    }

    /// Remove an entry, returning the old fingerprint if one existed.
    pub fn remove(&mut self, host_port: &str) -> Option<String> {
        self.entries.remove(host_port)
    }
}

/// Take the lock that keeps two hodl processes from rewriting the store at
/// once. Dropping the file releases it.
fn lock(data_root: &Path) -> Result<File, ConfigError> {
    let path = data_root.join("known_hosts.lock");
    std::fs::create_dir_all(data_root)
        .and_then(|()| {
            let mut options = OpenOptions::new();
            options.create(true).truncate(false).write(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let file = options.open(&path)?;
            file.lock()?;
            Ok(file)
        })
        .map_err(|source| ConfigError::Io { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn missing_file_returns_default() {
        let tmp = TempDir::new().unwrap();
        let kh = KnownHosts::load(tmp.path()).unwrap();
        assert!(kh.entries.is_empty());
    }

    #[test]
    fn round_trip() {
        let tmp = TempDir::new().unwrap();

        let mut kh = KnownHosts::default();
        kh.insert("electrum.example.com:50002", "aabbcc");
        kh.insert("electrum2.example.com:50002", "ddeeff");

        kh.save(tmp.path()).unwrap();

        let loaded = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(kh, loaded);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.get("electrum.example.com:50002"), Some("aabbcc"));
        assert_eq!(loaded.get("electrum2.example.com:50002"), Some("ddeeff"));
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let mut kh = KnownHosts::default();
        kh.pin(tmp.path(), "a:1", "aa", false).unwrap();
        let lock = std::fs::metadata(tmp.path().join("known_hosts.lock")).unwrap();
        assert_eq!(lock.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn remove_entry() {
        let mut kh = KnownHosts::default();
        kh.insert("host:50002", "deadbeef");
        assert_eq!(kh.get("host:50002"), Some("deadbeef"));
        let removed = kh.remove("host:50002");
        assert_eq!(removed, Some("deadbeef".to_string()));
        assert!(kh.get("host:50002").is_none());
    }

    #[test]
    fn a_new_pin_keeps_what_the_file_gained_since_the_load() {
        let tmp = TempDir::new().unwrap();
        let mut held = KnownHosts::load(tmp.path()).unwrap();
        let mut other = KnownHosts::default();
        other.insert("a:1", "aa");
        other.insert("b:1", "bb");
        other.save(tmp.path()).unwrap();

        held.pin(tmp.path(), "c:1", "cc", false).unwrap();
        // On first use the file's pin stands; "Trust new" replaces it.
        held.pin(tmp.path(), "a:1", "new", false).unwrap();
        assert_eq!(held.get("a:1"), Some("aa"));
        held.pin(tmp.path(), "b:1", "new", true).unwrap();

        let saved = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(saved.get("a:1"), Some("aa"));
        assert_eq!(saved.get("b:1"), Some("new"));
        assert_eq!(saved.get("c:1"), Some("cc"));
    }

    #[test]
    fn a_mismatch_is_kept_until_the_new_certificate_is_trusted() {
        let tmp = TempDir::new().unwrap();
        let mut held = KnownHosts::default();
        held.note_mismatch("a:1");
        held.pin(tmp.path(), "a:1", "aa", false).unwrap();
        assert_eq!(held.mismatched().collect::<Vec<_>>(), ["a:1"]);
        held.pin(tmp.path(), "a:1", "new", true).unwrap();
        assert_eq!(held.mismatched().count(), 0);
    }

    #[test]
    fn a_new_pin_leaves_a_file_that_does_not_load() {
        let tmp = TempDir::new().unwrap();
        let path = KnownHosts::default_path(tmp.path());
        std::fs::write(&path, "[entries\n").unwrap();
        let mut held = KnownHosts::default();
        assert!(held.pin(tmp.path(), "a:1", "aa", true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[entries\n");
        assert_eq!(held.get("a:1"), Some("aa"), "still pinned for this run");
    }

    #[test]
    fn a_pin_waits_for_another_writer() {
        let tmp = TempDir::new().unwrap();
        let held = lock(tmp.path()).unwrap();
        let root = tmp.path().to_path_buf();
        let other = std::thread::spawn(move || {
            KnownHosts::default()
                .pin(&root, "a:1", "aa", false)
                .unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        let meanwhile = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(meanwhile.get("a:1"), None, "written past the lock");
        drop(held);
        other.join().unwrap();
        let after = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(after.get("a:1"), Some("aa"));
    }

    /// A directory in the lock file's place stands for a filesystem with no
    /// file locks.
    #[test]
    fn a_pin_is_saved_where_the_file_cannot_be_locked() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join("known_hosts.lock")).unwrap();
        KnownHosts::default()
            .pin(tmp.path(), "a:1", "aa", false)
            .unwrap();
        let saved = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(saved.get("a:1"), Some("aa"));
    }

    #[test]
    fn a_mistyped_table_is_not_an_empty_store() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(
            KnownHosts::default_path(tmp.path()),
            "[entrys]\n\"host:50002\" = \"aabb\"\n",
        )
        .unwrap();
        assert!(KnownHosts::load(tmp.path()).is_err());
    }

    #[test]
    fn no_file_written_on_load() {
        let tmp = TempDir::new().unwrap();
        let path = KnownHosts::default_path(tmp.path());
        KnownHosts::load(tmp.path()).unwrap();
        assert!(
            !path.exists(),
            "load must not create the file if it is missing"
        );
    }

    #[test]
    fn mismatch_overwrite() {
        let tmp = TempDir::new().unwrap();
        let host = "electrum.example.com:50002";
        let fp1 = "aabbccddeeff0011";
        let fp2 = "11223344556677ff";

        // First pin.
        let mut kh = KnownHosts::default();
        kh.insert(host, fp1);
        kh.save(tmp.path()).unwrap();

        // Verify round-trip.
        let loaded1 = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(loaded1.get(host), Some(fp1));

        // Overwrite with new fingerprint (Trust new path).
        let mut kh2 = KnownHosts::load(tmp.path()).unwrap();
        kh2.insert(host, fp2);
        kh2.save(tmp.path()).unwrap();

        // Verify the new fingerprint is persisted.
        let loaded2 = KnownHosts::load(tmp.path()).unwrap();
        assert_eq!(
            loaded2.get(host),
            Some(fp2),
            "second save must overwrite the first pin"
        );
    }
}
