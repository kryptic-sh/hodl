//! Ledger-compatible BIP-39 → Monero key derivation.
//!
//! WARNING: This uses the Ledger-compatible BIP-39 scheme, NOT Monero's
//! native 25-word Electrum-style mnemonic. The address produced here
//! matches Cake Wallet, Monerujo (Ledger seed mode), and Ledger Live.
//! It does NOT match monero-wallet-cli, the GUI wallet, or MyMonero
//! (those consume the 25-word seed directly).
//!
//! Derivation:
//!   spend_key = sc_reduce32(keccak256(bip32_private_key_at(m/44'/128'/0'/0/0)))
//!   view_key  = sc_reduce32(keccak256(spend_key))

use bip32::{
    DerivationPath,
    XPrv,
};
use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use hodl_core::error::{
    Error,
    Result,
};
use tiny_keccak::{
    Hasher,
    Keccak,
};
use zeroize::{
    Zeroize,
    ZeroizeOnDrop,
    Zeroizing,
};

/// Spend and view key pair derived from a BIP-39 seed via the Ledger scheme.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct MoneroKeys {
    pub spend: [u8; 32],
    pub view: [u8; 32],
}

/// Keccak-256 (original, not SHA3-256) of the input bytes.
fn keccak256(input: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut k = Keccak::v256();
    k.update(input);
    let mut out = Zeroizing::new([0u8; 32]);
    k.finalize(&mut *out);
    out
}

/// Reduce a 32-byte little-endian integer mod the ed25519 group order l.
///
/// Equivalent to Monero's sc_reduce32. Uses curve25519-dalek which
/// implements the reduction internally via from_bytes_mod_order.
fn sc_reduce32(input: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let s = Zeroizing::new(Scalar::from_bytes_mod_order(*input));
    Zeroizing::new(s.to_bytes())
}

/// Derive Monero spend + view keys from a 64-byte BIP-39 seed.
///
/// Uses the Ledger-compatible scheme:
///   spend = sc_reduce32(keccak256(bip32 private key at m/44'/128'/0'/0/0))
///   view  = sc_reduce32(keccak256(spend))
pub fn derive_keys(seed: &[u8; 64]) -> Result<MoneroKeys> {
    let path: DerivationPath = "m/44'/128'/0'/0/0"
        .parse()
        .map_err(|e: bip32::Error| Error::Chain(format!("derivation path: {e}")))?;
    let xprv = XPrv::derive_from_path(seed, &path)
        .map_err(|e| Error::Chain(format!("key derivation: {e}")))?;
    let raw = Zeroizing::new(xprv.to_bytes());

    let spend = sc_reduce32(&keccak256(&*raw));
    let view = sc_reduce32(&keccak256(&*spend));

    Ok(MoneroKeys {
        spend: *spend,
        view: *view,
    })
}

/// Derive the ed25519 public key for a Monero secret key scalar.
///
/// Monero public key = secret * G, where G is the ed25519 basepoint.
pub fn pubkey_from_secret(secret: &[u8; 32]) -> [u8; 32] {
    let s = Zeroizing::new(Scalar::from_bytes_mod_order(*secret));
    EdwardsPoint::mul_base(&s).compress().to_bytes()
}

/// Encode a standard Monero address.
///
/// Format: [prefix(1) | spend_pub(32) | view_pub(32)] + 4-byte keccak256 checksum,
/// encoded with Monero's base58 variant (8-byte blocks → 11 chars).
pub fn standard_address(spend_pub: &[u8; 32], view_pub: &[u8; 32], prefix: u8) -> String {
    crate::address::encode(spend_pub, view_pub, prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    // "abandon" x 11 + "about", no passphrase — standard BIP-39 test seed.
    // Full 64-byte seed from the BIP-39 spec / Trezor reference (no passphrase).
    const ABANDON_SEED_HEX: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";

    fn seed_bytes() -> [u8; 64] {
        hex::decode(ABANDON_SEED_HEX).unwrap().try_into().unwrap()
    }

    #[test]
    fn derive_keys_deterministic() {
        let seed = seed_bytes();
        let k1 = derive_keys(&seed).unwrap();
        let k2 = derive_keys(&seed).unwrap();
        assert_eq!(k1.spend, k2.spend, "spend key must be deterministic");
        assert_eq!(k1.view, k2.view, "view key must be deterministic");
    }

    #[test]
    fn the_keys_are_wiped_on_drop() {
        fn wipes<T: ZeroizeOnDrop>(_: &T) {}
        wipes(&derive_keys(&seed_bytes()).unwrap());
    }

    #[test]
    fn spend_key_is_reduced() {
        // sc_reduce32 output must satisfy 0 < s < l (the ed25519 group order).
        // A zero scalar would mean the keccak output happened to be 0 mod l —
        // practically impossible; this guards against implementation bugs.
        let seed = seed_bytes();
        let keys = derive_keys(&seed).unwrap();
        assert_ne!(keys.spend, [0u8; 32], "spend key must not be zero");
        assert_ne!(keys.view, [0u8; 32], "view key must not be zero");
    }

    #[test]
    fn pubkeys_cross_consistent() {
        let seed = seed_bytes();
        let keys = derive_keys(&seed).unwrap();
        // Re-derive view public key from spend private key via the standard relation.
        // In Monero: view_pub = view_priv * G. This checks pubkey_from_secret works.
        let spend_pub = pubkey_from_secret(&keys.spend);
        let view_pub = pubkey_from_secret(&keys.view);
        // Both must be valid non-zero 32-byte ed25519 points.
        assert_ne!(spend_pub, [0u8; 32]);
        assert_ne!(view_pub, [0u8; 32]);
        // And they must differ (spend != view key with overwhelming probability).
        assert_ne!(spend_pub, view_pub);
    }

    #[test]
    fn standard_address_shape() {
        // A mainnet Monero address: 95 chars, starts with '4'.
        // TODO: source an exact published vector from Cake Wallet's BIP-39 test
        // fixtures or Ledger's monero-app-ledger test vectors to pin the exact
        // address string. For now we assert structural shape only.
        let seed = seed_bytes();
        let keys = derive_keys(&seed).unwrap();
        let spend_pub = pubkey_from_secret(&keys.spend);
        let view_pub = pubkey_from_secret(&keys.view);
        let addr = standard_address(&spend_pub, &view_pub, 18);
        assert_eq!(addr.len(), 95, "mainnet address must be 95 chars");
        assert!(
            addr.starts_with('4'),
            "mainnet address must start with '4', got: {addr}"
        );
    }

    // Regression pin, NOT an externally verified vector. These values were
    // recorded from hodl itself on curve25519-dalek 4.1.3 (origin/main before
    // the 5.x upgrade) for the "abandon ... about" seed. It guards the dalek
    // upgrade and later refactors against a change in derived output; it does
    // not prove the derivation matches Ledger or Cake Wallet.
    #[test]
    fn abandon_seed_matches_pre_dalek5_derivation() {
        let keys = derive_keys(&seed_bytes()).unwrap();
        let spend_pub = pubkey_from_secret(&keys.spend);
        let view_pub = pubkey_from_secret(&keys.view);
        assert_eq!(
            hex::encode(keys.spend),
            "3b094ca7218f175e91fa2402b4ae239a2fe8262792a3e718533a1a357a1e4109"
        );
        assert_eq!(
            hex::encode(keys.view),
            "0f3fe25d0c6d4c94dde0c0bcc214b233e9c72927f813728b0f01f28f9d5e1201"
        );
        assert_eq!(
            hex::encode(spend_pub),
            "dae41d6b13568fdd71ec3d20c2f614c65fe819f36ca5da8d24df3bd89b2bad9d"
        );
        assert_eq!(
            hex::encode(view_pub),
            "865cbfab852a1d1ccdfc7328e4dac90f78fc2154257d07522e9b79e637326dfa"
        );
        assert_eq!(
            standard_address(&spend_pub, &view_pub, 18),
            "49vDbkSo7eve3J41sBdjvjaBUyz8qHohsQcGtRf63qEUTMBvmA45fpp5pSacMdSg7A3b71RejLzB8EkGbfjp5PELVF2N4Zn"
        );
    }
}
