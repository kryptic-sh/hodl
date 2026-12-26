//! Key management, address derivation, signing.
//!
//! BIP-39 mnemonics, BIP-32 hierarchical derivation, and an encrypted
//! Argon2id + ChaCha20-Poly1305 vault. All sensitive material is wrapped in
//! `Zeroize` / `ZeroizeOnDrop` types so it scrubs on drop.

pub mod cache;
pub mod derive;
pub mod error;
#[cfg(feature = "keyring")]
pub mod keyring;
pub mod meta;
pub mod mnemonic;
pub mod private;
pub mod storage;
pub mod vault;

pub use meta::WalletMeta;

use std::io::ErrorKind;
use std::path::{
    Path,
    PathBuf,
};

use zeroize::{
    ZeroizeOnDrop,
    Zeroizing,
};

use crate::derive::{
    ExtendedPrivKey,
    derive_path,
    master_from_seed,
};
use crate::error::{
    Result,
    WalletError,
};
use crate::mnemonic::Seed;
use crate::vault::{
    KdfParams,
    VaultPlaintext,
};

/// A copy of `secret` on the heap, wiped on drop. Moving the box leaves no copy
/// of the bytes behind.
pub fn boxed_secret<const N: usize>(secret: &[u8; N]) -> Box<Zeroizing<[u8; N]>> {
    // Filled where it stays: boxing a filled array would leave it behind.
    let mut boxed = Box::new(Zeroizing::new([0u8; N]));
    boxed.copy_from_slice(secret);
    boxed
}

/// On-disk representation of a wallet — a path to a vault file and the file's
/// encrypted bytes. Holds nothing sensitive in plaintext.
#[derive(Debug, Clone)]
pub struct Wallet {
    pub name: String,
    pub vault_path: PathBuf,
}

impl Wallet {
    /// Create and persist a new vault at `<data_root>/wallets/<name>.vault`.
    /// Refuses to overwrite an existing vault.
    pub fn create(
        data_root: &Path,
        name: &str,
        mnemonic_phrase: &str,
        passphrase: &str,
        password: &[u8],
        kdf: KdfParams,
    ) -> Result<Wallet> {
        let m = mnemonic::parse(mnemonic_phrase)?;
        let seed = mnemonic::to_seed(&m, passphrase);
        let path = storage::vault_path(data_root, name);
        if path.exists() {
            return Err(WalletError::VaultExists(path.display().to_string()));
        }
        storage::ensure_wallets_dir(data_root)?;

        let pt = VaultPlaintext::new(seed.as_bytes().to_vec());
        let blob = vault::encrypt(&pt, password, kdf)?;
        // Another hodl may have made one since the look above.
        private::create(&path, &blob).map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists if path.exists() => {
                WalletError::VaultExists(path.display().to_string())
            }
            _ => e.into(),
        })?;

        Ok(Wallet {
            name: name.to_string(),
            vault_path: path,
        })
    }

    /// Open a wallet handle for an existing vault file. Does not decrypt.
    pub fn open(data_root: &Path, name: &str) -> Result<Wallet> {
        let path = storage::vault_path(data_root, name);
        if !path.exists() {
            return Err(WalletError::VaultMissing(path.display().to_string()));
        }
        Ok(Wallet {
            name: name.to_string(),
            vault_path: path,
        })
    }

    /// Decrypt the vault and return an in-memory unlocked wallet.
    pub fn unlock(&self, password: &[u8]) -> Result<UnlockedWallet> {
        let blob = std::fs::read(&self.vault_path)?;
        let pt = vault::decrypt(&blob, password)?;
        let seed: &[u8; 64] = pt.seed.as_slice().try_into().map_err(|_| {
            WalletError::VaultFormat(format!("expected 64-byte seed, got {}", pt.seed.len()))
        })?;
        Ok(UnlockedWallet {
            name: self.name.clone(),
            seed: Seed::copy_of(seed),
        })
    }
}

/// In-memory unlocked wallet. Drops zeroize the seed automatically.
#[derive(ZeroizeOnDrop)]
pub struct UnlockedWallet {
    #[zeroize(skip)]
    pub name: String,
    seed: Seed,
}

impl UnlockedWallet {
    pub fn seed(&self) -> &Seed {
        &self.seed
    }

    /// BIP-32 master extended private key.
    pub fn master(&self) -> Result<ExtendedPrivKey> {
        master_from_seed(&self.seed)
    }

    /// Derive a child key at the given path.
    pub fn derive(&self, path: &str) -> Result<ExtendedPrivKey> {
        derive_path(&self.seed, path)
    }

    /// Explicitly drop the unlocked wallet, scrubbing the seed.
    pub fn lock(self) {
        // Drop runs ZeroizeOnDrop.
        drop(self);
    }

    /// Derive a 32-byte ChaCha20-Poly1305 key for encrypting on-disk caches
    /// (scan results, etc) under this wallet. Cheap (single SHA-256) — safe to
    /// recompute as needed; the seed is the only sensitive input.
    pub fn cache_key(&self) -> Zeroizing<[u8; cache::KEY_LEN]> {
        cache::derive_cache_key(self.seed.as_bytes())
    }
}

impl std::fmt::Debug for UnlockedWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnlockedWallet")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Each does so only with a feature of its library turned on.
    #[test]
    fn the_libraries_wipe_what_they_hold() {
        fn wipes<T: ZeroizeOnDrop>() {}
        wipes::<bip39::Mnemonic>();
        wipes::<sha2::Sha256>();
    }

    /// The file is made by `testdata/v0.8.0/make.py`, apart from hodl, as hodl
    /// 0.8.0 writes one.
    #[test]
    fn a_vault_as_0_8_0_wrote_it_still_unlocks() {
        let tmp = TempDir::new().unwrap();
        storage::ensure_wallets_dir(tmp.path()).unwrap();
        let stored = include_bytes!("../testdata/v0.8.0/w.vault");
        std::fs::write(storage::vault_path(tmp.path(), "w"), stored).unwrap();

        let wallet = Wallet::open(tmp.path(), "w").unwrap();
        let unlocked = wallet.unlock(b"not a real password").unwrap();
        let seed: [u8; 64] = std::array::from_fn(|i| i as u8);
        assert_eq!(unlocked.seed().as_bytes(), &seed);
    }

    #[test]
    fn create_unlock_round_trip() {
        let tmp = TempDir::new().unwrap();
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let w = Wallet::create(
            tmp.path(),
            "default",
            phrase,
            "",
            b"correct horse battery staple",
            KdfParams::testing(),
        )
        .unwrap();
        assert!(w.vault_path.exists());

        let opened = Wallet::open(tmp.path(), "default").unwrap();
        let unlocked = opened.unlock(b"correct horse battery staple").unwrap();
        let xprv = unlocked.master().unwrap();
        assert!(xprv.to_extended_key_string().starts_with("xprv"));

        let derived = unlocked.derive("m/44'/0'/0'/0/0").unwrap();
        assert!(derived.to_extended_key_string().starts_with("xprv"));
    }

    #[test]
    fn unlock_wrong_password() {
        let tmp = TempDir::new().unwrap();
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let w = Wallet::create(tmp.path(), "n", phrase, "", b"good", KdfParams::testing()).unwrap();
        match w.unlock(b"bad").unwrap_err() {
            WalletError::Decrypt => {}
            other => panic!("expected Decrypt, got {other:?}"),
        }
    }

    #[test]
    fn create_refuses_overwrite() {
        let tmp = TempDir::new().unwrap();
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        Wallet::create(tmp.path(), "n", phrase, "", b"pw", KdfParams::testing()).unwrap();
        let err =
            Wallet::create(tmp.path(), "n", phrase, "", b"pw", KdfParams::testing()).unwrap_err();
        match err {
            WalletError::VaultExists(_) => {}
            other => panic!("expected VaultExists, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_new_vault_and_its_directories_are_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("data");
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let w = Wallet::create(&root, "n", phrase, "", b"pw", KdfParams::testing()).unwrap();
        WalletMeta::default().save(&root, "n").unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let wallets = storage::wallets_dir(&root);
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&wallets), 0o700);
        assert_eq!(mode(&w.vault_path), 0o600);
        assert_eq!(mode(&meta::meta_path(&root, "n")), 0o600);
        // The vault and the meta file, and no temporary one.
        assert_eq!(std::fs::read_dir(&wallets).unwrap().count(), 2);
    }

    /// As when another hodl makes the vault while this one is busy with the KDF.
    #[test]
    fn a_vault_made_in_between_is_not_overwritten() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("n.vault");
        private::create(&path, b"first").unwrap();

        let err = private::create(&path, b"second").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn open_missing_fails() {
        let tmp = TempDir::new().unwrap();
        match Wallet::open(tmp.path(), "nope").unwrap_err() {
            WalletError::VaultMissing(_) => {}
            other => panic!("expected VaultMissing, got {other:?}"),
        }
    }
}
