use bip32::{
    ChildNumber,
    DerivationPath,
    XPrv,
};
use hodl_core::error::{
    Error,
    Result,
};
use zeroize::Zeroizing;

use crate::address;

/// BIP-44 derivation path for Ethereum: `m/44'/60'/account'/0/index`.
fn eth_path(account: u32, index: u32) -> String {
    format!("m/44'/60'/{}'/0/{}", account, index)
}

/// Derive the 32-byte secp256k1 secret scalar for a given account/index.
pub fn derive_secret_key(seed: &[u8; 64], account: u32, index: u32) -> Result<Zeroizing<[u8; 32]>> {
    let path: DerivationPath = eth_path(account, index)
        .parse()
        .map_err(|e: bip32::Error| Error::Chain(format!("derivation path: {e}")))?;
    let xprv = XPrv::derive_from_path(seed, &path)
        .map_err(|e| Error::Chain(format!("key derivation: {e}")))?;
    Ok(Zeroizing::new(xprv.to_bytes()))
}

/// Derive the EIP-55 checksummed Ethereum address for a given account/index.
///
/// Path: `m/44'/60'/account'/0/index`.
/// Secret key → k256 public key → uncompressed 64-byte X||Y → keccak256 → last 20 bytes.
pub fn derive_address(seed: &[u8; 64], account: u32, index: u32) -> Result<String> {
    let secret_bytes = derive_secret_key(seed, account, index)?;
    let signing_key = k256::ecdsa::SigningKey::from_bytes((&*secret_bytes).into())
        .map_err(|e| Error::Chain(format!("invalid secret key: {e}")))?;
    Ok(address_of(signing_key.verifying_key()))
}

/// [`derive_address`] at index 0 of each of the first `count` accounts, in
/// about half the work: what the accounts share is derived once, and what
/// follows an account key from its public half.
pub fn account_addresses(seed: &[u8; 64], count: u32) -> Result<Vec<String>> {
    let failed = |e: bip32::Error| Error::Chain(format!("key derivation: {e}"));
    let path: DerivationPath = "m/44'/60'".parse().map_err(failed)?;
    let coin = XPrv::derive_from_path(seed, &path).map_err(failed)?;
    let unhardened = ChildNumber::new(0, false).map_err(failed)?;
    (0..count)
        .map(|account| {
            let account = ChildNumber::new(account, true).map_err(failed)?;
            let xpub = coin
                .derive_child(account)
                .map_err(failed)?
                .public_key()
                .derive_child(unhardened)
                .and_then(|change| change.derive_child(unhardened))
                .map_err(failed)?;
            let key = k256::ecdsa::VerifyingKey::from_sec1_bytes(&xpub.to_bytes())
                .map_err(|e| Error::Chain(format!("invalid public key: {e}")))?;
            Ok(address_of(&key))
        })
        .collect()
}

/// The EIP-55 checksummed address of a public key.
fn address_of(verifying_key: &k256::ecdsa::VerifyingKey) -> String {
    // Uncompressed point: 0x04 || X || Y (65 bytes). Drop the 0x04 prefix.
    let point = verifying_key.to_sec1_point(false);
    let uncompressed = point.as_bytes();
    debug_assert_eq!(uncompressed.len(), 65, "uncompressed pubkey is 65 bytes");
    let xy: &[u8; 64] = uncompressed[1..].try_into().expect("65 - 1 = 64");
    let addr_bytes = address::from_pubkey(xy);
    address::to_eip55(&addr_bytes)
}

#[cfg(test)]
mod tests {
    use zeroize::ZeroizeOnDrop;

    use super::*;

    // "abandon" × 11 + "about", no passphrase — standard BIP-39 test seed.
    // Seed hex from bip39 spec / trezor reference.
    const ABANDON_SEED_HEX: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";

    fn seed_bytes() -> [u8; 64] {
        hex::decode(ABANDON_SEED_HEX).unwrap().try_into().unwrap()
    }

    #[test]
    fn derive_eth_address_abandon_mnemonic() {
        let seed = seed_bytes();
        // m/44'/60'/0'/0/0 — canonical vector from ethers-rs / MyEtherWallet.
        let addr = derive_address(&seed, 0, 0).unwrap();
        assert_eq!(addr, "0x9858EfFD232B4033E47d90003D41EC34EcaEda94");
    }

    #[test]
    fn a_secret_key_is_wiped_on_drop() {
        fn wipes<T: ZeroizeOnDrop>(_: &T) {}
        wipes(&derive_secret_key(&seed_bytes(), 0, 0).unwrap());
    }

    #[test]
    fn account_addresses_are_those_derived_one_at_a_time() {
        let seed = seed_bytes();
        let addresses = account_addresses(&seed, 4).unwrap();
        assert_eq!(addresses.len(), 4);
        assert_eq!(addresses[0], "0x9858EfFD232B4033E47d90003D41EC34EcaEda94");
        for (account, address) in (0u32..).zip(&addresses) {
            assert_eq!(*address, derive_address(&seed, account, 0).unwrap());
        }
    }

    /// BSC reuses coin_type 60 (BEP-44), so m/44'/60'/0'/0/0 yields the
    /// same address as Ethereum for a given seed.
    #[test]
    fn derive_bsc_address_matches_eth() {
        let seed = seed_bytes();
        // derive_address is hardcoded to m/44'/60'/account'/0/index, so
        // the result is identical regardless of NetworkParams instance.
        let bsc_addr = derive_address(&seed, 0, 0).unwrap();
        let eth_addr = "0x9858EfFD232B4033E47d90003D41EC34EcaEda94";
        assert_eq!(
            bsc_addr, eth_addr,
            "BSC m/44'/60'/0'/0/0 must match ETH (BEP-44 reuse)"
        );
    }
}
