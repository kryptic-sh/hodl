use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use serde::{Deserialize, Serialize};

use hodl_core::error::{Error, Result};
use hodl_core::{
    Address, Amount, Chain, ChainId, FeeRate, PrivateKeyBytes, SendParams, SignedTx, TxId, TxRef,
    UnsignedTx,
};

use crate::derive::{AccountPublicKey, Purpose, derive_address, derive_xprv};
use crate::electrum::{ElectrumClient, Utxo, p2pkh_scripthash, p2sh_scripthash, p2wpkh_scripthash};
use crate::network::NetworkParams;
use crate::prevtx::{UNREADABLE, output_of, txid};
use crate::psbt::{
    Outpoint, TxInput, TxOutput, build_psbt, decode_p2wpkh_address, estimate_vsize, hash160,
    in_coins, p2pkh_script, p2sh_p2wpkh_redeem_script, p2sh_script, p2wpkh_script, select_coins,
    select_for_send, sign_inputs, sign_inputs_legacy_p2pkh, sign_inputs_p2sh_p2wpkh,
};

/// No used address is taken at this index of a branch or past it, far above
/// what a wallet comes to: a server that says every address has a history would
/// otherwise have the scan walk on for ever. Small in the tests that reach it.
const MAX_SCAN_ADDRESSES: u32 = if cfg!(test) { 50 } else { 10_000 };

/// Decode a recipient address string to a scriptPubKey for the given purpose.
///
/// The recipient's script type is independent of the wallet's own purpose --
/// a segwit wallet pays a legacy address perfectly well -- so the segwit
/// arms accept a base58 recipient too.
///
/// - Bip84 / Bip86: bech32 P2WPKH, or legacy base58 P2PKH / P2SH.
/// - Bip44: base58check P2PKH or CashAddr P2PKH for BCH.
/// - Bip49: base58check P2SH.
fn decode_address_to_script(
    addr: &str,
    purpose: Purpose,
    params: &NetworkParams,
) -> Result<Vec<u8>> {
    match purpose {
        Purpose::Bip84 | Purpose::Bip86 => {
            // Decide by shape, not by trying each codec in turn: falling
            // through to base58 would answer a wrong-chain bech32 address
            // with a confusing base58 parse error.
            if bech32::segwit::decode(addr).is_ok() {
                let hash = decode_p2wpkh_address(addr, params.bech32_hrp)?;
                return Ok(p2wpkh_script(&hash));
            }
            // Not bech32: a legacy recipient.
            base58_recipient_script(addr, params)
        }
        Purpose::Bip44 => {
            // CashAddr (BCH): contains a colon and uses the chain's HRP.
            if addr.contains(':') {
                let prefix = format!("{}:", params.bech32_hrp);
                if !addr.starts_with(&prefix) {
                    return Err(Error::Codec(format!(
                        "CashAddr prefix mismatch: expected '{}', got '{}'",
                        prefix.trim_end_matches(':'),
                        addr.split(':').next().unwrap_or("")
                    )));
                }
                let h160 = crate::cashaddr::decode_p2pkh_cashaddr(addr)
                    .map_err(|e| Error::Codec(format!("cashaddr decode: {e}")))?;
                return Ok(p2pkh_script(&h160));
            }
            // Legacy base58check P2PKH. Validate version byte against the
            // chain's p2pkh_prefix — sending DOGE to a BTC address (or vice
            // versa) would otherwise silently encode the wrong scriptPubKey
            // and lose the funds.
            let decoded = bs58::decode(addr)
                .with_check(None)
                .into_vec()
                .map_err(|e| Error::Codec(format!("base58 decode: {e}")))?;
            if decoded.len() != 21 {
                return Err(Error::Codec("P2PKH address must decode to 21 bytes".into()));
            }
            if decoded[0] != params.p2pkh_prefix {
                return Err(Error::Codec(format!(
                    "address version byte 0x{:02x} does not match {} (expected 0x{:02x})",
                    decoded[0],
                    params.chain_id.display_name(),
                    params.p2pkh_prefix
                )));
            }
            let mut h160 = [0u8; 20];
            h160.copy_from_slice(&decoded[1..]);
            Ok(p2pkh_script(&h160))
        }
        Purpose::Bip49 => base58_recipient_script(addr, params),
    }
}

/// Decode a base58check recipient into its scriptPubKey.
///
/// The version byte selects P2PKH or P2SH and is checked against this chain's
/// prefixes: sending DOGE to a BTC address (or NAV to a DOGE one) would
/// otherwise silently encode the wrong scriptPubKey and lose the funds.
fn base58_recipient_script(addr: &str, params: &NetworkParams) -> Result<Vec<u8>> {
    let decoded = bs58::decode(addr)
        .with_check(None)
        .into_vec()
        .map_err(|e| Error::Codec(format!("base58 decode: {e}")))?;
    if decoded.len() != 21 {
        return Err(Error::Codec(
            "base58 address must decode to 21 bytes".into(),
        ));
    }
    let mut hash = [0u8; 20];
    hash.copy_from_slice(&decoded[1..]);
    if decoded[0] == params.p2pkh_prefix {
        Ok(p2pkh_script(&hash))
    } else if decoded[0] == params.p2sh_prefix {
        Ok(p2sh_script(&hash))
    } else {
        Err(Error::Codec(format!(
            "address version byte 0x{:02x} does not match {} (expected 0x{:02x} P2PKH or 0x{:02x} P2SH)",
            decoded[0],
            params.chain_id.display_name(),
            params.p2pkh_prefix,
            params.p2sh_prefix
        )))
    }
}

/// Build the scriptPubKey for a change output matching the given purpose.
fn purpose_script(purpose: Purpose, pubkey_hash: &[u8; 20]) -> Vec<u8> {
    match purpose {
        Purpose::Bip84 | Purpose::Bip86 => p2wpkh_script(pubkey_hash),
        Purpose::Bip44 => p2pkh_script(pubkey_hash),
        Purpose::Bip49 => {
            // Change output for P2SH-P2WPKH: hash the redeemScript.
            let redeem = p2sh_p2wpkh_redeem_script(pubkey_hash);
            let script_hash = hash160(&redeem);
            p2sh_script(&script_hash)
        }
    }
}

/// Confirmed-vs-pending balance in atoms (sats).
///
/// "Confirmed" = at least 1 block confirmation (Electrum's `confirmed` field).
/// "Pending" = mempool only (Electrum's `unconfirmed` field — can be negative
/// when an incoming unconfirmed output is subsequently spent in the mempool,
/// so we clamp to 0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceSplit {
    pub confirmed: u64,
    pub pending: u64,
}

impl BalanceSplit {
    pub fn total(self) -> u64 {
        self.confirmed.saturating_add(self.pending)
    }

    pub fn is_zero(self) -> bool {
        self.confirmed == 0 && self.pending == 0
    }
}

/// One used address discovered during a gap-limit wallet scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsedAddress {
    /// BIP-44 account index. For Bitcoin-family chains this is always the
    /// `account` passed to `scan_used_addresses_streaming` (typically 0).
    /// For EVM multi-account scans this is the HD account axis
    /// (`m/44'/60'/N'/0/0`).
    #[serde(default)]
    pub account: u32,
    pub index: u32,
    /// 0 = receive (external) chain, 1 = change (internal) chain — BIP-44 path component.
    pub change: u32,
    pub address: String,
    pub balance: BalanceSplit,
}

/// Result of a gap-limit wallet scan.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WalletScan {
    /// All addresses with history > 0 OR balance > 0, across both receive and
    /// change chains. Order: receive first (sorted by index), then change
    /// (sorted by index).
    pub used: Vec<UsedAddress>,
    /// Aggregate balance across all used addresses.
    pub total: BalanceSplit,
    /// Highest derivation index reached on each chain (how far the scan walked
    /// before hitting `gap_limit` consecutive unused). For diagnostics.
    pub highest_index_receive: u32,
    pub highest_index_change: u32,
}

/// BIP-125 RBF sequence value — signals opt-in replace-by-fee.
pub const SEQUENCE_RBF: u32 = 0xffff_fffd;

/// Non-RBF final sequence (no RBF signaling).
pub const SEQUENCE_FINAL: u32 = 0xffff_ffff;

/// Per-input derivation hint: which `(account, change, index)` path owns
/// the address that funded this input. Passed from `build_tx_multi_source`
/// to `sign_multi_source` so the signer can derive the right key per input
/// without touching the seed directly at the PSBT level.
#[derive(Clone, Debug)]
pub struct InputHint {
    pub account: u32,
    pub change: u32,
    pub index: u32,
}

/// The coins a send spends and what it pays, for the signer and for the user to
/// confirm.
#[derive(Debug)]
pub struct Selection {
    pub utxos: Vec<Utxo>,
    /// The path of each coin's address, in the order of `utxos`.
    pub hints: Vec<InputHint>,
    /// Zero for a transaction with no output for change.
    pub change_sats: u64,
    pub change_address: String,
    pub fee_sats: u64,
    /// What the fee is paid for: at most this many bytes, virtual ones.
    pub vsize: u64,
    /// What all the coins of the account hold, by the server's word.
    pub spendable_sats: u64,
}

/// Bitcoin (mainnet + testnet) chain implementation.
///
/// Default purpose is BIP-84 (native segwit P2WPKH). Change via
/// `BitcoinChain::with_purpose`.
///
/// `ElectrumClient` needs `&mut self` for every call (line-framed protocol);
/// `RefCell` provides interior mutability so `Chain` trait methods can take
/// `&self`.
pub struct BitcoinChain {
    params: NetworkParams,
    electrum: RefCell<ElectrumClient>,
    purpose: Purpose,
}

impl BitcoinChain {
    pub fn new(params: NetworkParams, electrum: ElectrumClient) -> Self {
        let purpose = Self::default_send_purpose(params.chain_id);
        Self {
            params,
            electrum: RefCell::new(electrum),
            purpose,
        }
    }

    pub fn with_purpose(mut self, purpose: Purpose) -> Self {
        self.purpose = purpose;
        self
    }

    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    /// The id of a signed transaction, from its own bytes.
    pub fn tx_id(signed: &SignedTx) -> Result<TxId> {
        txid(&signed.raw)
            .map(TxId)
            .ok_or_else(|| Error::Chain("the signed transaction cannot be read".into()))
    }

    /// Returns the default derivation purpose for this chain's send path.
    ///
    /// - Bip44 (legacy P2PKH) for DOGE and BCH — bech32/segwit not deployed
    ///   in upstream node software.
    /// - Bip84 (native segwit P2WPKH) for everything else in the BTC family,
    ///   Navio included: segwit is active from height 0 there.
    pub fn default_send_purpose(chain_id: ChainId) -> Purpose {
        match chain_id {
            ChainId::Dogecoin | ChainId::BitcoinCash => Purpose::Bip44,
            _ => Purpose::Bip84,
        }
    }

    /// Compute the Electrum scripthash for an address string.
    ///
    /// Supports bech32 P2WPKH, legacy P2PKH (base58check), and CashAddr P2PKH.
    ///
    /// Unlike `decode_address_to_script` this does not check the HRP or
    /// version byte against the chain: every caller passes an address this
    /// wallet derived itself, and a scripthash query leaks nothing and moves
    /// no funds. Do not reuse it for user-supplied addresses.
    fn scripthash_for(&self, addr: &Address) -> Result<String> {
        let s = addr.as_str();

        // Try bech32 segwit (P2WPKH, witness v0).
        if let Ok((_, witness_ver, prog)) = bech32::segwit::decode(s)
            && witness_ver == bech32::segwit::VERSION_0
            && prog.len() == 20
        {
            let h160: [u8; 20] = prog.try_into().unwrap();
            return Ok(p2wpkh_scripthash(&h160));
        }

        // Try CashAddr P2PKH (BCH): prefix is "bitcoincash:q..."
        if s.contains(':')
            && let Ok(h160) = crate::cashaddr::decode_p2pkh_cashaddr(s)
        {
            return Ok(p2pkh_scripthash(&h160));
        }

        // Try legacy base58check — may be P2PKH or P2SH.
        // Distinguish by the version byte against the chain's prefixes.
        if let Ok(decoded) = bs58::decode(s).with_check(None).into_vec()
            && decoded.len() == 21
        {
            let version = decoded[0];
            let h160: [u8; 20] = decoded[1..].try_into().unwrap();
            if version == self.params.p2sh_prefix {
                return Ok(p2sh_scripthash(&h160));
            }
            // Default: treat as P2PKH (covers p2pkh_prefix and unknown).
            return Ok(p2pkh_scripthash(&h160));
        }

        Err(Error::Chain(format!(
            "scripthash computation failed for address: {s}"
        )))
    }

    /// Fetch UTXOs for a bech32 P2WPKH address.
    fn utxos_for(&self, addr: &Address) -> Result<Vec<Utxo>> {
        let sh = self.scripthash_for(addr)?;
        self.electrum.borrow_mut().scripthash_listunspent(&sh)
    }

    /// Public: fetch UTXOs for a bech32 P2WPKH address.
    ///
    /// Exposed so the TUI send screen can fetch UTXOs without going through the
    /// private `utxos_for` helper.
    pub fn listunspent(&self, addr: &Address) -> Result<Vec<Utxo>> {
        self.utxos_for(addr)
    }

    /// Build a PSBT and collect per-input signing keys.
    ///
    /// All inputs come from one source address (account/change/index).
    /// Change is sent to the next index in the change branch (branch=1).
    ///
    /// Returns `(UnsignedTx, per-input private key bytes)`.
    pub fn build_tx_for_address(
        &self,
        seed: &[u8; 64],
        account: u32,
        change_branch: u32,
        index: u32,
        params: &SendParams,
    ) -> Result<(UnsignedTx, Vec<PrivateKeyBytes>)> {
        check_sendable(self.params.chain_id)?;
        // One input, a recipient and change, until coins are selected.
        let size =
            |inputs, outputs: usize| estimate_vsize(self.purpose, inputs, &[22, 22][..outputs]);
        let fee_sats = checked_fee(&self.params, params.fee, size(1, 2))?;

        let amount_sats = params.amount.atoms() as u64;
        let utxos = self.utxos_for(&params.from)?;
        let (selected_utxos, change_sats) = select_coins(utxos, amount_sats, fee_sats)?;

        // Re-estimate fee with actual input count.
        let n_in = selected_utxos.len();
        let n_out = if change_sats > 0 { 2 } else { 1 };
        let fee_sats = checked_fee(&self.params, params.fee, size(n_in, n_out))?;

        // Re-run selection with refined fee.
        let (selected_utxos, change_sats) =
            select_coins(self.utxos_for(&params.from)?, amount_sats, fee_sats)?;
        let n_out = if change_sats > 0 { 2 } else { 1 };
        let source = InputHint {
            account,
            change: change_branch,
            index,
        };
        self.check_coins(seed, &selected_utxos, &vec![source; selected_utxos.len()])?;

        // Source key + pubkey.
        let xprv = derive_xprv(
            seed,
            self.purpose,
            &self.params,
            account,
            change_branch,
            index,
        )?;
        let source_key_bytes = xprv.private_key().to_bytes();
        let pubkey: [u8; 33] = xprv.public_key().to_bytes();
        let pubkey_hash = hash160(&pubkey);

        // Recipient script.
        let recipient_hash = decode_p2wpkh_address(params.to.as_str(), self.params.bech32_hrp)?;
        let recipient_script = p2wpkh_script(&recipient_hash);

        // Build inputs.
        let mut tx_inputs = Vec::with_capacity(selected_utxos.len());
        for utxo in &selected_utxos {
            let outpoint = Outpoint::from_str(&utxo.tx_hash, utxo.tx_pos)?;
            tx_inputs.push(TxInput {
                outpoint,
                sequence: SEQUENCE_FINAL,
                value_sats: utxo.value,
                pubkey_hash,
                pubkey,
            });
        }

        // Build outputs.
        let mut tx_outputs = Vec::with_capacity(n_out);
        tx_outputs.push(TxOutput {
            script_pubkey: recipient_script,
            value_sats: amount_sats,
        });
        if change_sats > 0 {
            let change_xprv = derive_xprv(seed, self.purpose, &self.params, account, 1, index + 1)?;
            let change_pubkey: [u8; 33] = change_xprv.public_key().to_bytes();
            let change_hash = hash160(&change_pubkey);
            tx_outputs.push(TxOutput {
                script_pubkey: p2wpkh_script(&change_hash),
                value_sats: change_sats,
            });
        }

        let raw_psbt = build_psbt(&tx_inputs, &tx_outputs)?;
        let unsigned = UnsignedTx {
            chain: self.params.chain_id,
            raw: raw_psbt,
        };

        // Provide one key per input (all the same address here).
        let key_bytes: [u8; 32] = source_key_bytes.into();
        let keys: Vec<PrivateKeyBytes> = (0..tx_inputs.len())
            .map(|_| PrivateKeyBytes(key_bytes))
            .collect();

        Ok((unsigned, keys))
    }

    /// Scan the receive and change addresses of `account`, perform coin
    /// selection across the merged UTXO pool, and return the
    /// selected inputs together with per-input derivation hints and the
    /// computed change amount.
    ///
    /// `gap_limit` controls how many consecutive empty addresses end the scan
    /// (default 20; pass `ChainConfig::default().gap_limit` from the TUI).
    ///
    /// Change goes to `m/.../account'/1/0` (change branch, index 0). Reusing
    /// index 0 is a privacy tradeoff; fresh-index change is future work.
    ///
    /// Pass the selection's coins, hints and change into `sign_multi_source`
    /// to avoid duplicate computation. The selected coins
    /// are checked against their previous transactions here:
    /// `sign_multi_source` takes them as checked.
    ///
    /// `known` is a finished scan of this account made this session, not a
    /// cached one, if there is one: its walk is not repeated.
    pub fn build_tx_multi_source(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        rbf: bool,
        gap_limit: u32,
        known: Option<&WalletScan>,
    ) -> Result<Selection> {
        self.build_tx_multi_source_inner(seed, account, params, rbf, gap_limit, known)
    }

    /// The addresses a send draws its coins from. With no `known` scan, those of
    /// the walk of the balance scan. With one, of its addresses those that held
    /// something and the two hodl hands out itself (the first used one to
    /// receive on, and the first of change), and then what the walk finds past
    /// the last of each branch.
    fn send_addresses(
        &self,
        seed: &[u8; 64],
        account: u32,
        gap_limit: u32,
        known: Option<&WalletScan>,
    ) -> Result<Vec<UsedAddress>> {
        let key = AccountPublicKey::derive(seed, self.purpose, &self.params, account)?;
        let mut used = Vec::new();
        let mut from = [0u32; 2];
        if let Some(known) = known {
            let receiving = known.used.iter().filter(|u| u.change == 0);
            let received_on = receiving.map(|u| u.index).min();
            for address in &known.used {
                let next = &mut from[usize::from(address.change != 0)];
                *next = (*next).max(address.index.saturating_add(1));
                let handed_out = match address.change {
                    0 => Some(address.index) == received_on,
                    _ => address.index == 0,
                };
                if handed_out || !address.balance.is_zero() {
                    used.push(address.clone());
                }
            }
        }
        // Where hodl's own sends leave change, so that of a send made since the
        // scan is found, whether the address had been used then or not.
        if from[1] > 0 && !used.iter().any(|u| u.change == 1 && u.index == 0) {
            used.push(UsedAddress {
                account,
                index: 0,
                change: 1,
                address: key.address(&self.params, 1, 0)?,
                balance: BalanceSplit::default(),
            });
        }
        let walked = self.walk(
            &key,
            from,
            gap_limit,
            &mut |_, _, _| {},
            &mut |_, _, _, _| {},
        )?;
        used.extend(walked.used);
        Ok(used)
    }

    /// Inner builder — separated so the public API stays clean.
    fn build_tx_multi_source_inner(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        _rbf: bool,
        gap_limit: u32,
        known: Option<&WalletScan>,
    ) -> Result<Selection> {
        check_sendable(self.params.chain_id)?;

        // Whatever cannot be sent is refused before a server is asked.
        let recipient =
            decode_address_to_script(params.to.as_str(), self.purpose, &self.params)?.len();
        let amount_sats = u64::try_from(params.amount.atoms())
            .map_err(|_| Error::Chain("amount is too large".into()))?;
        let dust = self.params.dust_sats(recipient);
        if amount_sats < dust {
            let chain = self.params.chain_id;
            return Err(Error::Chain(format!(
                "an amount of {} is below the smallest output {} relays, {}; not sending",
                in_coins(amount_sats, chain),
                chain.display_name(),
                in_coins(dust, chain)
            )));
        }

        // The addresses of the balance scan, so that what is shown can be
        // spent: change comes back on the change branch.
        let used = self.send_addresses(seed, account, gap_limit, known)?;

        // Fetch UTXOs for each used address and track which (change, index)
        // owns each UTXO.
        let mut pool: Vec<(Utxo, InputHint)> = Vec::new();
        for address in &used {
            let addr = Address::new(address.address.clone(), self.params.chain_id);
            for utxo in self.utxos_for(&addr)? {
                pool.push((
                    utxo,
                    InputHint {
                        account,
                        change: address.change,
                        index: address.index,
                    },
                ));
            }
        }

        if pool.is_empty() {
            return Err(Error::Chain(
                "no UTXOs found across any funded address".into(),
            ));
        }

        // Sort pool largest-first for greedy selection.
        pool.sort_by_key(|(u, _)| std::cmp::Reverse(u.value));

        let change_len = purpose_script(self.purpose, &[0; 20]).len();
        let fee = |inputs, with_change: bool| {
            let outputs = [recipient, change_len];
            let outputs = &outputs[..1 + usize::from(with_change)];
            let size = estimate_vsize(self.purpose, inputs, outputs);
            checked_fee(&self.params, params.fee, size)
        };
        let (count, fee_sats, change_sats) = select_for_send(
            pool.iter().map(|(u, _)| u.value),
            amount_sats,
            self.params.dust_sats(change_len),
            fee,
            self.params.chain_id,
        )?;
        // What is too small to be change is fee on top of the rate's.
        check_total_fee(&self.params, fee_sats)?;

        let spendable_sats = pool
            .iter()
            .fold(0u64, |sum, (u, _)| sum.saturating_add(u.value));
        let outputs = [recipient, change_len];
        let outputs = &outputs[..1 + usize::from(change_sats > 0)];
        let vsize = estimate_vsize(self.purpose, count, outputs);
        let change_address = derive_address(seed, self.purpose, &self.params, account, 1, 0)?;
        let (selected_utxos, selected_hints): (Vec<Utxo>, Vec<InputHint>) =
            pool.into_iter().take(count).unzip();

        // Here rather than at signing, so that a refusal is reported before
        // anything could have been sent. The txid each coin is named by holds
        // its value from here on.
        self.check_coins(seed, &selected_utxos, &selected_hints)?;

        Ok(Selection {
            utxos: selected_utxos,
            hints: selected_hints,
            change_sats,
            change_address,
            fee_sats,
            vsize,
            spendable_sats,
        })
    }

    /// Sign every input using the per-input derivation hints produced by
    /// `build_tx_multi_source`. `change_sats` must be the value returned by
    /// that call — passing it directly avoids a redundant `select_coins` run
    /// and ensures the output set matches exactly.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_multi_source(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        rbf: bool,
        hints: &[InputHint],
        selected_utxos: &[Utxo],
        change_sats: u64,
    ) -> Result<SignedTx> {
        let amount_sats = params.amount.atoms() as u64;
        let n_out = if change_sats > 0 { 2 } else { 1 };
        let sequence = if rbf { SEQUENCE_RBF } else { SEQUENCE_FINAL };

        let mut tx_inputs: Vec<TxInput> = Vec::with_capacity(selected_utxos.len());
        let mut key_bytes_vec: Vec<[u8; 32]> = Vec::with_capacity(selected_utxos.len());

        for (utxo, hint) in selected_utxos.iter().zip(hints.iter()) {
            let xprv = derive_xprv(
                seed,
                self.purpose,
                &self.params,
                hint.account,
                hint.change,
                hint.index,
            )?;
            let pubkey: [u8; 33] = xprv.public_key().to_bytes();
            let pubkey_hash = hash160(&pubkey);
            let outpoint = Outpoint::from_str(&utxo.tx_hash, utxo.tx_pos)?;
            tx_inputs.push(TxInput {
                outpoint,
                sequence,
                value_sats: utxo.value,
                pubkey_hash,
                pubkey,
            });
            let kb: [u8; 32] = xprv.private_key().to_bytes().into();
            key_bytes_vec.push(kb);
        }

        let recipient_script =
            decode_address_to_script(params.to.as_str(), self.purpose, &self.params)?;
        let mut tx_outputs: Vec<TxOutput> = Vec::with_capacity(n_out);
        tx_outputs.push(TxOutput {
            script_pubkey: recipient_script,
            value_sats: amount_sats,
        });
        if change_sats > 0 {
            let change_xprv = derive_xprv(seed, self.purpose, &self.params, account, 1, 0)?;
            let change_pubkey: [u8; 33] = change_xprv.public_key().to_bytes();
            let change_hash = hash160(&change_pubkey);
            let change_script = purpose_script(self.purpose, &change_hash);
            tx_outputs.push(TxOutput {
                script_pubkey: change_script,
                value_sats: change_sats,
            });
        }

        let signed_bytes = match self.purpose {
            Purpose::Bip44 => sign_inputs_legacy_p2pkh(
                self.params.chain_id,
                &tx_inputs,
                &tx_outputs,
                &key_bytes_vec,
            )?,
            Purpose::Bip49 => sign_inputs_p2sh_p2wpkh(&tx_inputs, &tx_outputs, &key_bytes_vec)?,
            _ => sign_inputs(&tx_inputs, &tx_outputs, &key_bytes_vec)?,
        };
        Ok(SignedTx {
            chain: self.params.chain_id,
            raw: signed_bytes,
        })
    }

    /// Sign all inputs in a PSBT with a slice of per-input private keys.
    ///
    /// The PSBT raw bytes from `build_tx_for_address` are parsed back to
    /// reconstruct the input/output structure needed for BIP-143.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_with_keys(
        &self,
        seed: &[u8; 64],
        account: u32,
        change_branch: u32,
        index: u32,
        utxos: &[crate::electrum::Utxo],
        params: &SendParams,
        keys: &[PrivateKeyBytes],
    ) -> Result<SignedTx> {
        check_sendable(self.params.chain_id)?;
        let n_out = if utxos.len() == 1 { 1 } else { 2 };
        let size = estimate_vsize(self.purpose, utxos.len(), &[22, 22][..n_out]);
        let fee_sats = checked_fee(&self.params, params.fee, size)?;

        let amount_sats = params.amount.atoms() as u64;
        let (selected_utxos, change_sats) = select_coins(utxos.to_vec(), amount_sats, fee_sats)?;
        let source = InputHint {
            account,
            change: change_branch,
            index,
        };
        self.check_coins(seed, &selected_utxos, &vec![source; selected_utxos.len()])?;

        let xprv = derive_xprv(
            seed,
            self.purpose,
            &self.params,
            account,
            change_branch,
            index,
        )?;
        let pubkey: [u8; 33] = xprv.public_key().to_bytes();
        let pubkey_hash = hash160(&pubkey);

        let recipient_hash = decode_p2wpkh_address(params.to.as_str(), self.params.bech32_hrp)?;
        let recipient_script = p2wpkh_script(&recipient_hash);

        let mut tx_inputs = Vec::with_capacity(selected_utxos.len());
        for utxo in &selected_utxos {
            let outpoint = Outpoint::from_str(&utxo.tx_hash, utxo.tx_pos)?;
            tx_inputs.push(TxInput {
                outpoint,
                sequence: SEQUENCE_FINAL,
                value_sats: utxo.value,
                pubkey_hash,
                pubkey,
            });
        }

        let n_out = if change_sats > 0 { 2 } else { 1 };
        let mut tx_outputs = Vec::with_capacity(n_out);
        tx_outputs.push(TxOutput {
            script_pubkey: recipient_script,
            value_sats: amount_sats,
        });
        if change_sats > 0 {
            let change_xprv = derive_xprv(seed, self.purpose, &self.params, account, 1, index + 1)?;
            let change_pubkey: [u8; 33] = change_xprv.public_key().to_bytes();
            let change_hash = hash160(&change_pubkey);
            tx_outputs.push(TxOutput {
                script_pubkey: p2wpkh_script(&change_hash),
                value_sats: change_sats,
            });
        }

        let raw_key_slice: Vec<[u8; 32]> = keys.iter().map(|k| k.0).collect();
        let signed_bytes = sign_inputs(&tx_inputs, &tx_outputs, &raw_key_slice)?;
        Ok(SignedTx {
            chain: self.params.chain_id,
            raw: signed_bytes,
        })
    }

    /// Hold each coin to the transaction it comes from, before it is signed
    /// for. Its value is otherwise the server's word, and one understated is
    /// paid as fee, unseen by the ceilings. A signature that covers the value
    /// is no defence: each covers its own coin's alone, so signatures from two
    /// attempts, lied to about different coins, make one valid transaction.
    fn check_coins(&self, seed: &[u8; 64], coins: &[Utxo], hints: &[InputHint]) -> Result<()> {
        let server = self.electrum.borrow().server().to_owned();
        let chain = self.params.chain_id.display_name();
        let elsewhere = format!("list another server for {chain} in config.toml");
        let mut fetched: HashMap<&str, Vec<u8>> = HashMap::new();
        for (coin, hint) in coins.iter().zip(hints) {
            let outpoint = Outpoint::from_str(&coin.tx_hash, coin.tx_pos).map_err(|_| {
                Error::Chain(format!(
                    "server {server}: a coin's txid is not a hash; not sending: {elsewhere}"
                ))
            })?;
            let xprv = derive_xprv(
                seed,
                self.purpose,
                &self.params,
                hint.account,
                hint.change,
                hint.index,
            )?;
            let pubkey: [u8; 33] = xprv.public_key().to_bytes();
            let ours = purpose_script(self.purpose, &hash160(&pubkey));
            let not_sent = |why: &str, advice: &str| {
                Error::Chain(format!(
                    "server {server}: coin {}:{}: {why}; not sending: {advice}",
                    coin.tx_hash, coin.tx_pos
                ))
            };
            let refused = |why: &str| not_sent(why, &elsewhere);

            let raw = match fetched.entry(&coin.tx_hash) {
                Entry::Occupied(held) => held.into_mut(),
                Entry::Vacant(slot) => {
                    let answer = self.electrum.borrow_mut().transaction_get(&coin.tx_hash);
                    let hex_form = answer.map_err(|e| match e {
                        // Still retried, against whichever server comes next.
                        Error::Network(why) => Error::Network(format!(
                            "server {server}: previous transaction {}: {why}; try again, \
                             or {elsewhere}",
                            coin.tx_hash
                        )),
                        other => other,
                    })?;
                    let raw = hex::decode(hex_form)
                        .map_err(|_| refused("its previous transaction is not hex"))?;
                    slot.insert(raw)
                }
            };
            let (value, script) = output_of(raw, &outpoint).map_err(|why| {
                // A transaction with a MWEB part is laid out so that hodl can
                // read it only once it is in a block.
                if why == UNREADABLE
                    && self.params.chain_id == ChainId::Litecoin
                    && coin.height <= 0
                {
                    let why = "its previous transaction cannot be read, as an unconfirmed one \
                               with a MWEB part cannot";
                    not_sent(why, "wait until it is confirmed")
                } else {
                    refused(why)
                }
            })?;
            if value != coin.value {
                return Err(refused(&format!(
                    "the server said it holds {} sat, and it holds {value}",
                    coin.value
                )));
            }
            if script != ours {
                return Err(refused("it is not paid to this wallet's address"));
            }
        }
        Ok(())
    }

    /// Walk both receive (change=0) and change (change=1) chains, deriving
    /// each address, querying its history length and balance. For each
    /// address about to be fetched, `on_discovered(change, index, addr)` is
    /// called **before** the network round-trip. Once the fetch completes,
    /// `on_completed(change, index, addr, used)` is called where `used` is
    /// `Some(&UsedAddress)` for addresses with history, `None` for empty ones
    /// (gap-walk skips). This lets the UI maintain an "in-flight" set that
    /// populates before the balance is known and drains symmetrically.
    ///
    /// Stops walking each chain when `gap_limit` consecutive addresses with
    /// no history are seen. Same semantics as `scan_used_addresses` —
    /// callbacks are an addition, not a replacement.
    ///
    /// Use this when you want to surface partial results as the scan
    /// progresses (e.g. animated UI updates). The non-streaming
    /// `scan_used_addresses` is preserved as a thin wrapper that calls
    /// this with no-op closures.
    #[allow(clippy::type_complexity)]
    pub fn scan_used_addresses_streaming(
        &self,
        key: &AccountPublicKey,
        gap_limit: u32,
        on_discovered: &mut dyn FnMut(u32, u32, &str),
        on_completed: &mut dyn FnMut(u32, u32, &str, Option<&UsedAddress>),
    ) -> Result<WalletScan> {
        self.walk(key, [0, 0], gap_limit, on_discovered, on_completed)
    }

    /// Walk each branch from its index in `from`, receive then change, until
    /// `gap_limit` addresses in a row have no history.
    #[allow(clippy::type_complexity)]
    fn walk(
        &self,
        key: &AccountPublicKey,
        from: [u32; 2],
        gap_limit: u32,
        on_discovered: &mut dyn FnMut(u32, u32, &str),
        on_completed: &mut dyn FnMut(u32, u32, &str, Option<&UsedAddress>),
    ) -> Result<WalletScan> {
        let mut scan = WalletScan::default();

        for (change, first) in [0u32, 1u32].into_iter().zip(from) {
            let mut consecutive_unused = 0u32;
            let mut index = first;

            loop {
                let addr_str = key.address(&self.params, change, index)?;
                let addr = hodl_core::Address::new(addr_str.clone(), self.params.chain_id);
                let scripthash = self.scripthash_for(&addr)?;

                // Signal "about to fetch" before the network round-trip.
                on_discovered(change, index, &addr_str);

                let count = self.electrum.borrow_mut().get_history_count(&scripthash)?;

                if count == 0 {
                    // Empty address — drain the in-flight set without adding a row.
                    on_completed(change, index, &addr_str, None);
                    consecutive_unused += 1;
                    if consecutive_unused >= gap_limit {
                        // Record highest index reached (last checked index before break).
                        if change == 0 {
                            scan.highest_index_receive = index;
                        } else {
                            scan.highest_index_change = index;
                        }
                        break;
                    }
                } else {
                    if index >= MAX_SCAN_ADDRESSES {
                        return Err(Error::Network(format!(
                            "server {}: it says addresses past the first {MAX_SCAN_ADDRESSES} \
                             of a branch are used; list another server for {} in config.toml",
                            self.electrum.borrow().server(),
                            self.params.chain_id.display_name(),
                        )));
                    }
                    consecutive_unused = 0;

                    // Fetch balance for used address.
                    let raw = self
                        .electrum
                        .borrow_mut()
                        .scripthash_get_balance(&scripthash)?;
                    let pending = if raw.unconfirmed < 0 {
                        0u64
                    } else {
                        raw.unconfirmed as u64
                    };
                    let balance = BalanceSplit {
                        confirmed: raw.confirmed,
                        pending,
                    };

                    scan.total.confirmed = scan.total.confirmed.saturating_add(balance.confirmed);
                    scan.total.pending = scan.total.pending.saturating_add(balance.pending);

                    let used = UsedAddress {
                        account: key.account(),
                        index,
                        change,
                        address: addr_str.clone(),
                        balance,
                    };
                    on_completed(change, index, &addr_str, Some(&used));
                    scan.used.push(used);
                }

                index += 1;
            }
        }

        Ok(scan)
    }

    /// Walk both receive (change=0) and change (change=1) chains, deriving
    /// each address, querying its history length and balance. Stops walking
    /// each chain when `gap_limit` consecutive addresses with no history are
    /// seen. Returns only addresses with history > 0 OR balance > 0.
    ///
    /// Default gap_limit per BIP-44 spec = 20 (matches Electrum/Trezor/Ledger).
    /// Caller passes the value from `chain_cfg.gap_limit`.
    ///
    /// This is a blocking operation — caller should run it on a background
    /// thread.
    ///
    /// Thin wrapper over `scan_used_addresses_streaming` with no-op callbacks.
    pub fn scan_used_addresses(
        &self,
        seed: &[u8; 64],
        account: u32,
        gap_limit: u32,
    ) -> Result<WalletScan> {
        let key = AccountPublicKey::derive(seed, self.purpose, &self.params, account)?;
        self.scan_used_addresses_streaming(&key, gap_limit, &mut |_, _, _| {}, &mut |_, _, _, _| {})
    }
}

impl Chain for BitcoinChain {
    fn id(&self) -> ChainId {
        self.params.chain_id
    }

    fn slip44(&self) -> u32 {
        self.params.chain_id.slip44()
    }

    fn derive(&self, seed: &[u8; 64], account: u32, index: u32) -> Result<Address> {
        let addr_str = derive_address(seed, self.purpose, &self.params, account, 0, index)?;
        Ok(Address::new(addr_str, self.params.chain_id))
    }

    fn balance(&self, addr: &Address) -> Result<Amount> {
        let sh = self.scripthash_for(addr)?;
        let bal = self.electrum.borrow_mut().scripthash_get_balance(&sh)?;
        let atoms = (bal.confirmed as i128 + bal.unconfirmed as i128).max(0) as u128;
        Ok(Amount::from_atoms(atoms, self.params.chain_id))
    }

    fn history(&self, addr: &Address) -> Result<Vec<TxRef>> {
        let sh = self.scripthash_for(addr)?;
        let entries = self.electrum.borrow_mut().scripthash_get_history(&sh)?;
        Ok(entries
            .into_iter()
            .map(|e| TxRef {
                id: hodl_core::TxId(e.tx_hash),
                height: if e.height > 0 {
                    Some(e.height as u64)
                } else {
                    None
                },
                time: None,
            })
            .collect())
    }

    fn estimate_fee(&self, target_blocks: u32) -> Result<FeeRate> {
        let btc_per_kb = self.electrum.borrow_mut().estimate_fee(target_blocks)?;
        let sats = apply_fee_fallback(btc_per_kb, self.params.chain_id)?;
        Ok(FeeRate::SatsPerVbyte {
            sats,
            chain: self.params.chain_id,
        })
    }

    fn build_tx(&self, _params: SendParams) -> Result<UnsignedTx> {
        // The trait-level build_tx is intentionally thin; use build_tx_for_address
        // for Bitcoin which needs per-input keys and UTXO data.
        Err(Error::Chain(
            "use BitcoinChain::build_tx_for_address for Bitcoin send".into(),
        ))
    }

    fn sign(&self, _tx: UnsignedTx, _key: &PrivateKeyBytes) -> Result<SignedTx> {
        // Single-key trait path does not apply to Bitcoin multi-input; use sign_with_keys.
        Err(Error::Chain(
            "use BitcoinChain::sign_with_keys for Bitcoin send".into(),
        ))
    }

    fn broadcast(&self, tx: SignedTx) -> Result<TxId> {
        let id = Self::tx_id(&tx)?;
        let raw_hex = hex::encode(&tx.raw);
        let answer = self.electrum.borrow_mut().transaction_broadcast(&raw_hex)?;
        id.confirmed_by(&answer)
    }

    fn derive_private_key(
        &self,
        seed: &[u8; 64],
        account: u32,
        change: u32,
        index: u32,
    ) -> Result<PrivateKeyBytes> {
        let xprv = derive_xprv(seed, self.purpose, &self.params, account, change, index)?;
        let key_bytes: [u8; 32] = xprv.private_key().to_bytes().into();
        Ok(PrivateKeyBytes(key_bytes))
    }
}

/// Refuse a chain that hodl cannot send on. Navio names a spent coin by the
/// hash of its output, with no index, so a transaction built as for Bitcoin
/// cannot be valid there.
pub fn check_sendable(chain: ChainId) -> Result<()> {
    if chain == ChainId::Navio {
        return Err(Error::Chain(
            "sending NAV does not work yet; not sending".into(),
        ));
    }
    Ok(())
}

/// The fee in satoshis of a transaction of `vsize` bytes at `rate`, refused
/// above the chain's ceilings.
fn checked_fee(params: &NetworkParams, rate: FeeRate, vsize: u64) -> Result<u64> {
    let fee = match rate {
        FeeRate::SatsPerVbyte { sats, .. } => {
            let max = params.max_sats_per_vbyte;
            if sats > max {
                return Err(Error::Chain(format!(
                    "fee rate of {sats} sat/vB is above the limit of {max} sat/vB; not sending"
                )));
            }
            sats.saturating_mul(vsize)
        }
        FeeRate::Custom { value, .. } => value,
        FeeRate::Gwei { .. } => {
            return Err(Error::Chain(
                "Gwei fee rate not applicable to Bitcoin".into(),
            ));
        }
    };
    check_total_fee(params, fee)?;
    Ok(fee)
}

/// Refuse a fee above the chain's ceiling on the whole of it.
fn check_total_fee(params: &NetworkParams, fee: u64) -> Result<()> {
    let max = params.max_fee_sats;
    if fee > max {
        return Err(Error::Chain(format!(
            "fee of {fee} sat is above the limit of {max} sat; not sending"
        )));
    }
    Ok(())
}

/// Convert a raw `btc_per_kb` value from `blockchain.estimatefee` into
/// satoshis/vByte, applying a per-chain defensive fallback when the server
/// returns ≤ 0 (bug, no data, or undefined behaviour).
///
/// - **Navio**: falls back to its minimum relay fee, 1 sat/vByte
///   (`DEFAULT_MIN_RELAY_TX_FEE = 1000` sat/kB in navio-core's `policy.h`).
///   Navio's mainnet launched in 2026 and its mempool is thin enough that
///   `estimatefee` can come back with no data; a zero-fee transaction would
///   not relay, so fall back to the relay floor rather than fail the send.
/// - **All other chains**: returns `Err` rather than silently broadcasting a
///   zero-fee transaction.
fn apply_fee_fallback(btc_per_kb: f64, chain: ChainId) -> Result<u64> {
    if btc_per_kb > 0.0 {
        // Convert BTC/kB → satoshis/vByte: 1 BTC = 100_000_000 sat, 1 kB = 1000 vB.
        Ok(((btc_per_kb * 1e8) / 1000.0).ceil() as u64)
    } else {
        // Server returned ≤ 0 (bug, no data, or rejected). Per-chain
        // defensive fallback or hard error.
        match chain {
            ChainId::Navio => {
                // navio-core policy.h: 1000 sat/kB = 1 sat/vByte.
                tracing::warn!(
                    "{}: estimatefee returned {} (<= 0); falling back to 1 sat/vByte (navio-core min relay fee)",
                    chain.display_name(),
                    btc_per_kb,
                );
                Ok(1)
            }
            other => Err(Error::Chain(format!(
                "{}: estimatefee returned {} — no canonical fallback for this chain; refusing zero-fee broadcast",
                other.display_name(),
                btc_per_kb,
            ))),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod chain_tests {
    use super::*;
    use crate::electrum::Utxo;
    use crate::psbt::select_coins;

    /// Build a pool the same way `build_tx_multi_source_inner` does, then
    /// verify that hint pairing correctly associates each selected UTXO with
    /// the (account, change, index) of its source address.
    ///
    /// This exercises the core logic — coin-selection across a multi-address
    /// pool + hint pairing — without needing a live Electrum connection.
    /// The choice of extracted unit test over e2e mock is deliberate: a
    /// queue-based MockTransport for the scan's interleaved calls would be
    /// more than this needs; `tests.rs` builds whole sends against a fake
    /// server.
    #[test]
    fn hint_pairing_multi_address() {
        fn utxo(tx_hash: &str, tx_pos: u32, value: u64) -> Utxo {
            Utxo {
                tx_hash: tx_hash.to_string(),
                tx_pos,
                height: 800_000,
                value,
            }
        }

        // Simulate: addr[0] owns two UTXOs (30k, 20k), addr[1] owns one (30k).
        let mut pool: Vec<(Utxo, InputHint)> = vec![
            (
                utxo(&"aa".repeat(32), 0, 30_000),
                InputHint {
                    account: 0,
                    change: 0,
                    index: 0,
                },
            ),
            (
                utxo(&"aa".repeat(32), 1, 20_000),
                InputHint {
                    account: 0,
                    change: 0,
                    index: 0,
                },
            ),
            (
                utxo(&"bb".repeat(32), 0, 30_000),
                InputHint {
                    account: 0,
                    change: 0,
                    index: 1,
                },
            ),
        ];

        // Largest-first sort (mirrors build_tx_multi_source_inner).
        pool.sort_by_key(|(u, _)| std::cmp::Reverse(u.value));

        let amount_sats = 60_000u64;
        // Custom fee: 1_000 sats flat.
        let fee_sats = 1_000u64;

        let utxos_only: Vec<Utxo> = pool.iter().map(|(u, _)| u.clone()).collect();
        let (selected_utxos, change_sats) =
            select_coins(utxos_only, amount_sats, fee_sats).unwrap();

        // Greedy on [30k, 30k, 20k]: 30k + 30k = 60k covers 60k + 1k? No —
        // 60k < 61k.  So all three are needed: 80k total, change = 80k - 61k = 19k.
        // Actually: 30k + 30k = 60k < 61k, then add 20k = 80k >= 61k.
        assert_eq!(selected_utxos.len(), 3);
        assert_eq!(change_sats, 80_000 - 61_000);

        // Pair hints.
        let mut selected_hints: Vec<InputHint> = Vec::new();
        for sel in &selected_utxos {
            let hint = pool
                .iter()
                .find(|(u, _)| u.tx_hash == sel.tx_hash && u.tx_pos == sel.tx_pos)
                .map(|(_, h)| h.clone())
                .expect("hint must exist for every selected UTXO");
            selected_hints.push(hint);
        }

        assert_eq!(selected_hints.len(), 3);

        // The two 30k UTXOs come from indices 0 and 1; the 20k from index 0.
        // After sort the order is: (aa,0,30k), (bb,0,30k), (aa,1,20k).
        // Verify accounts and change levels are all 0 (external chain).
        for h in &selected_hints {
            assert_eq!(h.account, 0);
            assert_eq!(h.change, 0);
        }

        // The two 30k inputs come from indices 0 and 1 respectively.
        // (aa,0) → index 0, (bb,0) → index 1, (aa,1) → index 0.
        let indices: Vec<u32> = selected_hints.iter().map(|h| h.index).collect();
        assert!(indices.contains(&0), "index 0 must appear");
        assert!(indices.contains(&1), "index 1 must appear");
    }

    /// Verify `sign_multi_source` with rbf=true produces a signed tx where
    /// every input carries sequence 0xfffffffd.
    ///
    /// Uses a minimal pre-built pool (no network) by constructing the selected
    /// UTXOs and hints directly, then invoking `sign_inputs` directly with the
    /// derived keys — mirrors what sign_multi_source does internally.
    #[test]
    fn sign_multi_source_rbf_sequence() {
        use crate::derive::derive_xprv;
        use crate::network::NetworkParams;
        use crate::psbt::{
            Outpoint, TxInput, TxOutput, decode_p2wpkh_address, hash160, p2wpkh_script, sign_inputs,
        };

        // Arbitrary 64-byte seed; no mnemonic dependency needed here.
        let seed_bytes = [0x42u8; 64];
        let params = NetworkParams::BITCOIN_MAINNET;
        let purpose = crate::derive::Purpose::Bip84;

        // Derive keys for two inputs from different indices.
        let xprv0 = derive_xprv(&seed_bytes, purpose, &params, 0, 0, 0).unwrap();
        let pk0: [u8; 33] = xprv0.public_key().to_bytes();
        let ph0 = hash160(&pk0);

        let xprv1 = derive_xprv(&seed_bytes, purpose, &params, 0, 0, 1).unwrap();
        let pk1: [u8; 33] = xprv1.public_key().to_bytes();
        let ph1 = hash160(&pk1);

        let inputs = vec![
            TxInput {
                outpoint: Outpoint::from_str(&"aa".repeat(32), 0).unwrap(),
                sequence: SEQUENCE_RBF,
                value_sats: 30_000,
                pubkey_hash: ph0,
                pubkey: pk0,
            },
            TxInput {
                outpoint: Outpoint::from_str(&"bb".repeat(32), 0).unwrap(),
                sequence: SEQUENCE_RBF,
                value_sats: 30_000,
                pubkey_hash: ph1,
                pubkey: pk1,
            },
        ];

        let recipient_hash =
            decode_p2wpkh_address("bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu", "bc").unwrap();
        let outputs = vec![TxOutput {
            script_pubkey: p2wpkh_script(&recipient_hash),
            value_sats: 59_000,
        }];

        let kb0: [u8; 32] = xprv0.private_key().to_bytes().into();
        let kb1: [u8; 32] = xprv1.private_key().to_bytes().into();
        let signed = sign_inputs(&inputs, &outputs, &[kb0, kb1]).unwrap();

        // Segwit marker present.
        assert_eq!(signed[4], 0x00);
        assert_eq!(signed[5], 0x01);

        // Check first input's sequence bytes.
        // Layout after version(4) + marker/flag(2) + vin_count(1):
        //   outpoint(36) + scriptSig_varint(1) = offset 44 for sequence.
        let seq_start = 4 + 2 + 1 + 36 + 1;
        let seq = u32::from_le_bytes(signed[seq_start..seq_start + 4].try_into().unwrap());
        assert_eq!(seq, SEQUENCE_RBF, "first input must carry RBF sequence");
    }

    /// `default_send_purpose` returns the correct purpose for each chain.
    #[test]
    fn default_send_purpose_per_chain() {
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::Bitcoin),
            Purpose::Bip84
        );
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::BitcoinTestnet),
            Purpose::Bip84
        );
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::Litecoin),
            Purpose::Bip84
        );
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::Navio),
            Purpose::Bip84
        );
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::Dogecoin),
            Purpose::Bip44
        );
        assert_eq!(
            BitcoinChain::default_send_purpose(ChainId::BitcoinCash),
            Purpose::Bip44
        );
    }

    /// `decode_address_to_script` rejects a BTC legacy address when the
    /// active chain is DOGE — the version byte (0x00) doesn't match DOGE's
    /// p2pkh_prefix (0x1e). Without this check, sending DOGE to a BTC
    /// address would silently encode the wrong scriptPubKey and burn funds.
    #[test]
    fn decode_address_rejects_wrong_chain_prefix() {
        let btc_addr = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        let result =
            decode_address_to_script(btc_addr, Purpose::Bip44, &NetworkParams::DOGECOIN_MAINNET);
        assert!(
            result.is_err(),
            "BTC address must be rejected on DOGE chain"
        );
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("version byte") || msg.contains("does not match"),
            "error must mention prefix mismatch; got: {msg}"
        );
    }

    /// A Bitcoin bech32 recipient must not encode a spendable script on
    /// Navio. Both chains use segwit v0 P2WPKH, so the HRP is the only thing
    /// telling them apart -- without that check the send would go through and
    /// the NAV would be gone.
    #[test]
    fn segwit_recipient_rejects_wrong_chain_hrp() {
        let btc_addr = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        let result =
            decode_address_to_script(btc_addr, Purpose::Bip84, &NetworkParams::NAVIO_MAINNET);
        let err = result.expect_err("a bc1 address must not be spendable on Navio");
        assert!(
            err.to_string().contains("HRP"),
            "error should name the HRP mismatch; got: {err}"
        );
    }

    /// And the reverse: a Navio address must not be spendable on Bitcoin.
    #[test]
    fn segwit_recipient_rejects_navio_address_on_bitcoin() {
        let seed = [0x42u8; 64];
        let nav_addr = crate::derive::derive_address(
            &seed,
            Purpose::Bip84,
            &NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        let err =
            decode_address_to_script(&nav_addr, Purpose::Bip84, &NetworkParams::BITCOIN_MAINNET)
                .expect_err("an nv1 address must not be spendable on Bitcoin");
        assert!(
            err.to_string().contains("HRP"),
            "error should name the HRP mismatch; got: {err}"
        );
    }

    /// A legacy recipient must be payable from a segwit wallet: the
    /// recipient's script type has nothing to do with the sender's keys.
    /// Navio defaults to BIP-84, so without this an `N…` address pasted from
    /// a NavCoin-era address book would validate in the send form and then
    /// die with a bech32 parse error after the user entered an amount.
    #[test]
    fn segwit_wallet_pays_a_legacy_recipient() {
        let seed = [0x42u8; 64];
        let nav_legacy = crate::derive::derive_address(
            &seed,
            Purpose::Bip44,
            &NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        assert!(nav_legacy.starts_with('N'));
        let script =
            decode_address_to_script(&nav_legacy, Purpose::Bip84, &NetworkParams::NAVIO_MAINNET)
                .expect("a legacy NAV recipient must be payable from a BIP-84 wallet");
        // P2PKH: OP_DUP OP_HASH160 <20> … OP_EQUALVERIFY OP_CHECKSIG
        assert_eq!(script.len(), 25);
        assert_eq!(&script[..3], &[0x76, 0xa9, 0x14]);
    }

    /// The same, for the BIP-49 "b…" P2SH form.
    #[test]
    fn segwit_wallet_pays_a_p2sh_recipient() {
        let seed = [0x42u8; 64];
        let nav_p2sh = crate::derive::derive_address(
            &seed,
            Purpose::Bip49,
            &NetworkParams::NAVIO_MAINNET,
            0,
            0,
            0,
        )
        .unwrap();
        let script =
            decode_address_to_script(&nav_p2sh, Purpose::Bip84, &NetworkParams::NAVIO_MAINNET)
                .expect("a P2SH NAV recipient must be payable");
        // P2SH: OP_HASH160 <20> … OP_EQUAL
        assert_eq!(script.len(), 23);
        assert_eq!(&script[..2], &[0xa9, 0x14]);
        assert_eq!(script[22], 0x87);
    }

    /// A base58 address for another chain is still refused on the segwit
    /// path, by its version byte.
    #[test]
    fn segwit_wallet_rejects_a_foreign_legacy_recipient() {
        let btc_legacy = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        let err =
            decode_address_to_script(btc_legacy, Purpose::Bip84, &NetworkParams::NAVIO_MAINNET)
                .expect_err("a BTC legacy address must not be payable on Navio");
        assert!(
            err.to_string().contains("version byte"),
            "error should name the version byte; got: {err}"
        );
    }

    /// The matching chain still works, so the guard is not simply rejecting
    /// everything.
    #[test]
    fn segwit_recipient_accepts_matching_hrp() {
        let btc_addr = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        assert!(
            decode_address_to_script(btc_addr, Purpose::Bip84, &NetworkParams::BITCOIN_MAINNET)
                .is_ok()
        );
    }

    /// `decode_address_to_script` accepts the correct chain's address.
    #[test]
    fn decode_address_accepts_matching_chain_prefix() {
        let doge_addr = "DH5yaieqoZN36fDVciNyRueRGvGLR3mr7L";
        let result =
            decode_address_to_script(doge_addr, Purpose::Bip44, &NetworkParams::DOGECOIN_MAINNET);
        assert!(
            result.is_ok(),
            "DOGE address must be accepted on DOGE chain; got: {:?}",
            result.err()
        );
    }

    /// `decode_address_to_script` rejects a CashAddr with the wrong HRP.
    #[test]
    fn decode_address_rejects_wrong_cashaddr_hrp() {
        // ecash-prefixed CashAddr should fail when the chain expects bitcoincash:
        let ecash_addr = "ecash:qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
        let result = decode_address_to_script(
            ecash_addr,
            Purpose::Bip44,
            &NetworkParams::BITCOIN_CASH_MAINNET,
        );
        assert!(
            result.is_err(),
            "ecash:-prefixed address must be rejected on BCH chain"
        );
    }

    // ── WalletScan / BalanceSplit unit-shape tests ──────────────────────────

    /// `BalanceSplit::total` adds confirmed + pending.
    #[test]
    fn balance_split_total() {
        let b = BalanceSplit {
            confirmed: 1_000,
            pending: 500,
        };
        assert_eq!(b.total(), 1_500);
    }

    /// `BalanceSplit::is_zero` returns true only when both fields are 0.
    #[test]
    fn balance_split_is_zero() {
        assert!(BalanceSplit::default().is_zero());
        assert!(
            !BalanceSplit {
                confirmed: 1,
                pending: 0
            }
            .is_zero()
        );
        assert!(
            !BalanceSplit {
                confirmed: 0,
                pending: 1
            }
            .is_zero()
        );
        assert!(
            !BalanceSplit {
                confirmed: 1,
                pending: 1
            }
            .is_zero()
        );
    }

    /// `WalletScan::default()` is empty.
    #[test]
    fn wallet_scan_default_is_empty() {
        let scan = WalletScan::default();
        assert!(scan.used.is_empty());
        assert!(scan.total.is_zero());
        assert_eq!(scan.highest_index_receive, 0);
        assert_eq!(scan.highest_index_change, 0);
    }

    // The "streaming callback fires before push, in the same order" invariant
    // is enforced inline in `scan_used_addresses_streaming` (callback runs
    // immediately before `scan.used.push(used)`). A unit test for this would
    // need a stateful MockTransport queueing the per-address RPC responses;
    // the existing `#[ignore]` integration test below exercises the full path
    // end-to-end, so we don't carry a separate streaming-order test here.

    // ── No mock-based test for scan_used_addresses ──────────────────────────
    //
    // `ElectrumClient` does not expose a trait abstraction over the transport
    // at the level of individual RPC calls — the mock in electrum.rs operates
    // at the raw TCP stream level (queue of newline-delimited JSON lines).
    // Wiring a multi-call sequence (get_history + get_balance per address,
    // across two chains, for a realistic gap-limit walk) would require a
    // stateful queue-based MockTransport with ~200 lines of scaffolding for
    // marginal coverage gain over what the unit-shape tests above plus the
    // electrum.rs protocol tests already provide.  The integration test below
    // covers the real end-to-end path instead.

    /// Integration smoke-test: scan the standard "abandon × 11 + about"
    /// BIP-39 test seed against a live Electrum mainnet server.  The seed is
    /// well-known (published in BIP-39 / hardware-wallet docs) so its wallets
    /// are intentionally empty on mainnet.  Expected result: `used` is empty
    /// and `total.total() == 0`.
    ///
    /// Ignored by default — unignore manually to verify real-network behaviour.
    #[test]
    #[ignore = "hits real Electrum server"]
    fn scan_used_addresses_empty_seed_mainnet() {
        use crate::electrum::ElectrumClient;
        use crate::network::NetworkParams;

        // "abandon" × 11 + "about", no passphrase — standard BIP-39 test seed.
        let seed_hex = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
        let seed_bytes: Vec<u8> = hex::decode(seed_hex).unwrap();
        let seed: [u8; 64] = seed_bytes.try_into().unwrap();

        // Pass `pinned = None` → TOFU first-connect; we don't need to persist
        // the fingerprint in this integration test.
        let (electrum, _pin) =
            ElectrumClient::connect_tls("electrum.blockstream.info", 50002, None).unwrap();
        let chain = BitcoinChain::new(NetworkParams::BITCOIN_MAINNET, electrum);

        let scan = chain.scan_used_addresses(&seed, 0, 20).unwrap();

        assert!(
            scan.used.is_empty(),
            "well-known empty test seed must have no used addresses; got: {:?}",
            scan.used
        );
        assert_eq!(
            scan.total.total(),
            0,
            "well-known empty test seed must have zero total balance"
        );
    }

    // ── apply_fee_fallback unit tests ────────────────────────────────────────

    /// Navio: server returns 0.0 → defensive fallback of 1 sat/vByte.
    #[test]
    fn nav_fee_fallback_on_zero() {
        let result = apply_fee_fallback(0.0, ChainId::Navio).unwrap();
        assert_eq!(result, 1, "Navio zero-fee fallback should be 1 sat/vByte");
    }

    /// Navio: normal path. 0.0001 BTC/kB = 10,000 sat/kB = 10 sat/vByte.
    #[test]
    fn nav_fee_normal_path() {
        let result = apply_fee_fallback(0.0001, ChainId::Navio).unwrap();
        assert_eq!(result, 10, "0.0001 BTC/kB should yield 10 sat/vByte");
    }

    /// Non-Navio chains: server returns <= 0 → hard error, no zero-fee broadcast.
    #[test]
    fn non_nav_zero_returns_error() {
        let err = apply_fee_fallback(0.0, ChainId::Bitcoin).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("estimatefee returned"),
            "error should mention 'estimatefee returned'; got: {msg}"
        );
        assert!(
            msg.contains("Bitcoin"),
            "error should contain chain name 'Bitcoin'; got: {msg}"
        );
    }
}
