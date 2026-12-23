//! PSBT v0 (BIP-174) builder + BIP-143 segwit sighash + k256 ECDSA signing.
//!
//! Scope: segwit-v0 P2WPKH and legacy P2PKH (BIP-44) inputs and outputs.
//!
//! The size estimate for fees is [`estimate_vsize`]: it follows the kind of
//! input the purpose spends and the length of each output's script.

use hodl_core::ChainId;
use hodl_core::error::{Error, Result};
use k256::ecdsa::{Signature, SigningKey, signature::hazmat::PrehashSigner};
use sha2::{Digest, Sha256};

use crate::derive::Purpose;
use crate::electrum::Utxo;

// ── vsize constants ────────────────────────────────────────────────────────

// An input, with the longest signature that signing gives.
const P2WPKH_INPUT_VSIZE: u64 = 68;
const P2SH_P2WPKH_INPUT_VSIZE: u64 = 91;
const P2PKH_INPUT_VSIZE: u64 = 148;
/// Version, locktime, the two counts and the segwit marker and flag, the last
/// two at a quarter of their size, rounded up.
const SEGWIT_OVERHEAD_VSIZE: u64 = 11;
/// Version, locktime and the two counts.
const LEGACY_OVERHEAD_VSIZE: u64 = 10;

/// The virtual size in bytes of a transaction spending `n_inputs` coins of
/// `purpose` to outputs with scripts of `output_script_lens` bytes. The signed
/// transaction is no larger, so its fee is never under the rate asked.
pub fn estimate_vsize(purpose: Purpose, n_inputs: usize, output_script_lens: &[usize]) -> u64 {
    let (overhead, per_input) = match purpose {
        Purpose::Bip44 => (LEGACY_OVERHEAD_VSIZE, P2PKH_INPUT_VSIZE),
        Purpose::Bip49 => (SEGWIT_OVERHEAD_VSIZE, P2SH_P2WPKH_INPUT_VSIZE),
        Purpose::Bip84 | Purpose::Bip86 => (SEGWIT_OVERHEAD_VSIZE, P2WPKH_INPUT_VSIZE),
    };
    // From 253 inputs on, their count takes two bytes more.
    let long_count = if n_inputs < 0xfd { 0 } else { 2 };
    // Each output is its value, a byte of length and its script.
    let outputs: u64 = output_script_lens.iter().map(|&len| 9 + len as u64).sum();
    overhead + long_count + per_input * n_inputs as u64 + outputs
}

// ── Coin selection ─────────────────────────────────────────────────────────

/// Greedy largest-first coin selection.
///
/// Returns the selected subset of UTXOs and the change amount (may be 0).
/// Fails if total value < amount_sats + fee_sats.
pub fn select_coins(
    mut utxos: Vec<Utxo>,
    amount_sats: u64,
    fee_sats: u64,
) -> Result<(Vec<Utxo>, u64)> {
    let target = amount_sats
        .checked_add(fee_sats)
        .ok_or_else(|| Error::Chain("amount + fee overflow".into()))?;

    utxos.sort_by_key(|u: &Utxo| std::cmp::Reverse(u.value));

    let mut selected = Vec::new();
    let mut total = 0u64;

    for utxo in utxos {
        selected.push(utxo.clone());
        total = total
            .checked_add(utxo.value)
            .ok_or_else(|| Error::Chain("the coins' values overflow".into()))?;
        if total >= target {
            return Ok((selected, total - target));
        }
    }

    Err(Error::Chain("insufficient funds".into()))
}

/// Largest-first selection for a send of `amount` from coins holding `values`,
/// largest first. `fee` gives the fee of a transaction of so many inputs, with
/// or without an output for change. Returns how many of the first coins are
/// spent, the fee and the change. Change below `min_change` would not be
/// relayed: it is part of the fee instead. A refusal for lack of funds names
/// the most that can be sent, in coins of `chain`.
pub(crate) fn select_for_send(
    values: impl IntoIterator<Item = u64>,
    amount: u64,
    min_change: u64,
    fee: impl Fn(usize, bool) -> Result<u64>,
    chain: ChainId,
) -> Result<(usize, u64, u64)> {
    let mut total = 0u64;
    // A coin worth less than its own input adds to the fee more than to the
    // sum, so the most may be had without the last of them.
    let mut most = None;
    let mut inputs = 0;
    for value in values {
        inputs += 1;
        total = total
            .checked_add(value)
            .ok_or_else(|| Error::Chain("the coins' values overflow".into()))?;
        if let Ok(fee) = fee(inputs, false) {
            most = most.max(total.checked_sub(fee));
        }
        let Some(rest) = total.checked_sub(amount) else {
            continue;
        };
        let with_change = fee(inputs, true)?;
        if let Some(change) = rest.checked_sub(with_change)
            && change >= min_change
        {
            return Ok((inputs, with_change, change));
        }
        // With no output for change, all that is left over is fee.
        if rest >= fee(inputs, false)? {
            return Ok((inputs, rest, 0));
        }
    }
    Err(Error::Chain(match most {
        Some(most) => format!(
            "insufficient funds: at this fee the most to send is {}",
            in_coins(most, chain)
        ),
        None => "insufficient funds".into(),
    }))
}

/// `sats` as an amount of coins of `chain`, for a message.
pub(crate) fn in_coins(sats: u64, chain: ChainId) -> String {
    let coin = 10u64.pow(chain.decimals());
    let width = chain.decimals() as usize;
    format!("{}.{:0width$} {}", sats / coin, sats % coin, chain.ticker())
}

// ── Script helpers ─────────────────────────────────────────────────────────

/// Build a P2WPKH scriptPubKey (22 bytes): OP_0 <20-byte pubkey hash>.
pub fn p2wpkh_script(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    let mut s = Vec::with_capacity(22);
    s.push(0x00); // OP_0
    s.push(0x14); // push 20 bytes
    s.extend_from_slice(pubkey_hash);
    s
}

/// Build a P2SH-P2WPKH redeemScript (22 bytes): OP_0 <20-byte pubkey hash>.
///
/// This is the same bytes as a P2WPKH scriptPubKey — when wrapped in P2SH the
/// script-hash of this 22-byte script is what goes in the P2SH scriptPubKey.
pub fn p2sh_p2wpkh_redeem_script(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    // redeemScript = OP_0 <20-byte pubkey-hash> (same shape as P2WPKH spk)
    p2wpkh_script(pubkey_hash)
}

/// Build a P2SH scriptPubKey (23 bytes):
/// OP_HASH160 <20-byte script-hash> OP_EQUAL
pub fn p2sh_script(script_hash: &[u8; 20]) -> Vec<u8> {
    let mut s = Vec::with_capacity(23);
    s.push(0xa9); // OP_HASH160
    s.push(0x14); // push 20 bytes
    s.extend_from_slice(script_hash);
    s.push(0x87); // OP_EQUAL
    s
}

/// Decode a bech32 P2WPKH address string to its 20-byte pubkey hash.
pub fn decode_p2wpkh_address(addr: &str, expected_hrp: &str) -> Result<[u8; 20]> {
    let (hrp, witness_ver, prog) =
        bech32::segwit::decode(addr).map_err(|e| Error::Codec(format!("bech32 decode: {e}")))?;
    // The HRP is the only thing separating one chain's segwit addresses from
    // another's -- the witness program carries no chain identity. Without this
    // check a `bc1q...` recipient pasted on Navio (or an `nv1q...` on Bitcoin)
    // encodes a perfectly valid scriptPubKey and the send goes through on the
    // wrong chain. The legacy base58 path has always checked its version byte
    // for exactly this reason.
    if !hrp.as_str().eq_ignore_ascii_case(expected_hrp) {
        return Err(Error::Codec(format!(
            "address HRP '{}' does not match this chain (expected '{expected_hrp}')",
            hrp.as_str()
        )));
    }
    if witness_ver != bech32::segwit::VERSION_0 || prog.len() != 20 {
        return Err(Error::Codec(
            "address is not a P2WPKH bech32 (witness v0, 20-byte program)".into(),
        ));
    }
    let mut out = [0u8; 20];
    out.copy_from_slice(&prog);
    Ok(out)
}

/// Hash160 = RIPEMD160(SHA256(data)).
pub fn hash160(data: &[u8]) -> [u8; 20] {
    use ripemd::Ripemd160;
    let sha = Sha256::digest(data);
    let rmd = Ripemd160::digest(sha);
    rmd.into()
}

// ── Raw transaction serialization ──────────────────────────────────────────

fn write_varint(buf: &mut Vec<u8>, v: u64) {
    if v < 0xfd {
        buf.push(v as u8);
    } else if v <= 0xffff {
        buf.push(0xfd);
        buf.extend_from_slice(&(v as u16).to_le_bytes());
    } else if v <= 0xffff_ffff {
        buf.push(0xfe);
        buf.extend_from_slice(&(v as u32).to_le_bytes());
    } else {
        buf.push(0xff);
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

/// A parsed txid + vout reference (for outpoint).
pub struct Outpoint {
    pub txid_bytes: [u8; 32], // reversed (little-endian wire format)
    pub vout: u32,
}

impl Outpoint {
    /// Parse a hex txid (big-endian display) + vout into wire outpoint.
    pub fn from_str(txid_hex: &str, vout: u32) -> Result<Self> {
        let mut txid_bytes = hex::decode(txid_hex)
            .map_err(|e| Error::Codec(format!("txid hex: {e}")))?
            .try_into()
            .map_err(|_| Error::Codec("txid must be 32 bytes".into()))?;
        // Bitcoin txids are displayed big-endian but serialized little-endian.
        let arr: &mut [u8; 32] = &mut txid_bytes;
        arr.reverse();
        Ok(Self {
            txid_bytes: *arr,
            vout,
        })
    }
}

// ── BIP-143 segwit sighash (hand-rolled) ──────────────────────────────────
//
// Reference: https://github.com/bitcoin/bips/blob/master/bip-0143.mediawiki
//
// Double-SHA256 of the serialization below:
//   nVersion (4LE)
//   hashPrevouts (dsha256 of all outpoints)
//   hashSequence (dsha256 of all sequences)
//   outpoint (32+4)
//   scriptCode (varint-len prefixed)
//   value (8LE)
//   nSequence (4LE)
//   hashOutputs (dsha256 of all outputs)
//   nLocktime (4LE)
//   sighash type (4LE)

pub(crate) fn dsha256(data: &[u8]) -> [u8; 32] {
    let first: [u8; 32] = Sha256::digest(data).into();
    Sha256::digest(first).into()
}

pub struct TxInput {
    pub outpoint: Outpoint,
    pub sequence: u32,
    pub value_sats: u64,
    pub pubkey_hash: [u8; 20],
    pub pubkey: [u8; 33],
}

pub struct TxOutput {
    pub script_pubkey: Vec<u8>,
    pub value_sats: u64,
}

/// Compute the BIP-143 sighash (SIGHASH_ALL) for a single segwit-v0 P2WPKH input.
pub fn bip143_sighash(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    input_index: usize,
    version: u32,
    locktime: u32,
) -> [u8; 32] {
    // hashPrevouts
    let mut prev_buf = Vec::new();
    for inp in inputs {
        prev_buf.extend_from_slice(&inp.outpoint.txid_bytes);
        prev_buf.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
    }
    let hash_prevouts = dsha256(&prev_buf);

    // hashSequence
    let mut seq_buf = Vec::new();
    for inp in inputs {
        seq_buf.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    let hash_sequence = dsha256(&seq_buf);

    // hashOutputs
    let mut out_buf = Vec::new();
    for out in outputs {
        out_buf.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut out_buf, out.script_pubkey.len() as u64);
        out_buf.extend_from_slice(&out.script_pubkey);
    }
    let hash_outputs = dsha256(&out_buf);

    let inp = &inputs[input_index];

    // scriptCode for P2WPKH: OP_DUP OP_HASH160 <20> OP_EQUALVERIFY OP_CHECKSIG
    let mut script_code = Vec::with_capacity(25);
    script_code.push(0x19); // varint length 25
    script_code.push(0x76); // OP_DUP
    script_code.push(0xa9); // OP_HASH160
    script_code.push(0x14); // push 20 bytes
    script_code.extend_from_slice(&inp.pubkey_hash);
    script_code.push(0x88); // OP_EQUALVERIFY
    script_code.push(0xac); // OP_CHECKSIG

    let sighash_type: u32 = 1; // SIGHASH_ALL

    let mut preimage = Vec::new();
    preimage.extend_from_slice(&version.to_le_bytes());
    preimage.extend_from_slice(&hash_prevouts);
    preimage.extend_from_slice(&hash_sequence);
    preimage.extend_from_slice(&inp.outpoint.txid_bytes);
    preimage.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
    preimage.extend_from_slice(&script_code);
    preimage.extend_from_slice(&inp.value_sats.to_le_bytes());
    preimage.extend_from_slice(&inp.sequence.to_le_bytes());
    preimage.extend_from_slice(&hash_outputs);
    preimage.extend_from_slice(&locktime.to_le_bytes());
    preimage.extend_from_slice(&sighash_type.to_le_bytes());

    dsha256(&preimage)
}

// ── P2PKH script builder ───────────────────────────────────────────────────

/// Build a P2PKH scriptPubKey (25 bytes):
/// OP_DUP OP_HASH160 <20> <hash> OP_EQUALVERIFY OP_CHECKSIG
pub fn p2pkh_script(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    let mut s = Vec::with_capacity(25);
    s.push(0x76); // OP_DUP
    s.push(0xa9); // OP_HASH160
    s.push(0x14); // push 20 bytes
    s.extend_from_slice(pubkey_hash);
    s.push(0x88); // OP_EQUALVERIFY
    s.push(0xac); // OP_CHECKSIG
    s
}

/// Build a P2PKH scriptSig: `<DER sig + sighash byte> <compressed pubkey>`.
///
/// Uses OP_PUSHBYTES_N for N ≤ 75, OP_PUSHDATA1 for 76–255.
pub fn p2pkh_script_sig(sig_der: &[u8], sighash_byte: u8, pubkey: &[u8; 33]) -> Vec<u8> {
    let mut sig_with_type = sig_der.to_vec();
    sig_with_type.push(sighash_byte);

    let mut out = Vec::new();
    push_data(&mut out, &sig_with_type);
    push_data(&mut out, pubkey);
    out
}

fn push_data(buf: &mut Vec<u8>, data: &[u8]) {
    let n = data.len();
    if n <= 75 {
        buf.push(n as u8); // OP_PUSHBYTES_N
    } else {
        buf.push(0x4c); // OP_PUSHDATA1
        buf.push(n as u8);
    }
    buf.extend_from_slice(data);
}

// ── Legacy pre-segwit sighash ──────────────────────────────────────────────

/// Pre-segwit sighash (BIP-16 era) for P2PKH inputs.
///
/// For input `input_index`, substitutes that input's prevout scriptPubKey
/// (P2PKH script from `pubkey_hash`) into the scriptSig field and empties
/// all other scriptSigs, serializes the modified tx, appends 4-byte LE
/// sighash type, then double-SHA256s the result.
pub fn legacy_p2pkh_sighash(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    input_index: usize,
    sighash_type: u32,
    version: u32,
    locktime: u32,
) -> [u8; 32] {
    let mut tx = Vec::new();
    tx.extend_from_slice(&version.to_le_bytes());
    write_varint(&mut tx, inputs.len() as u64);
    for (i, inp) in inputs.iter().enumerate() {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        if i == input_index {
            let script = p2pkh_script(&inp.pubkey_hash);
            write_varint(&mut tx, script.len() as u64);
            tx.extend_from_slice(&script);
        } else {
            tx.push(0x00); // empty scriptSig
        }
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    tx.extend_from_slice(&locktime.to_le_bytes());
    tx.extend_from_slice(&sighash_type.to_le_bytes());
    dsha256(&tx)
}

/// BCH replay-protected sighash (BIP-143-shaped, SIGHASH_ALL | SIGHASH_FORKID = 0x41).
///
/// Uses the same hashPrevouts / hashSequence / hashOutputs preimage structure
/// as BIP-143 segwit but with sighash_type = 0x41 and the BCH FORKID baked in.
pub fn bch_sighash(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    input_index: usize,
    version: u32,
    locktime: u32,
) -> [u8; 32] {
    let sighash_type: u32 = 0x41; // SIGHASH_ALL | SIGHASH_FORKID

    let mut prev_buf = Vec::new();
    for inp in inputs {
        prev_buf.extend_from_slice(&inp.outpoint.txid_bytes);
        prev_buf.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
    }
    let hash_prevouts = dsha256(&prev_buf);

    let mut seq_buf = Vec::new();
    for inp in inputs {
        seq_buf.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    let hash_sequence = dsha256(&seq_buf);

    let mut out_buf = Vec::new();
    for out in outputs {
        out_buf.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut out_buf, out.script_pubkey.len() as u64);
        out_buf.extend_from_slice(&out.script_pubkey);
    }
    let hash_outputs = dsha256(&out_buf);

    let inp = &inputs[input_index];

    // scriptCode for P2PKH: OP_DUP OP_HASH160 <20> OP_EQUALVERIFY OP_CHECKSIG
    let mut script_code = Vec::with_capacity(26);
    script_code.push(0x19); // varint length 25
    script_code.push(0x76); // OP_DUP
    script_code.push(0xa9); // OP_HASH160
    script_code.push(0x14); // push 20 bytes
    script_code.extend_from_slice(&inp.pubkey_hash);
    script_code.push(0x88); // OP_EQUALVERIFY
    script_code.push(0xac); // OP_CHECKSIG

    let mut preimage = Vec::new();
    preimage.extend_from_slice(&version.to_le_bytes());
    preimage.extend_from_slice(&hash_prevouts);
    preimage.extend_from_slice(&hash_sequence);
    preimage.extend_from_slice(&inp.outpoint.txid_bytes);
    preimage.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
    preimage.extend_from_slice(&script_code);
    preimage.extend_from_slice(&inp.value_sats.to_le_bytes());
    preimage.extend_from_slice(&inp.sequence.to_le_bytes());
    preimage.extend_from_slice(&hash_outputs);
    preimage.extend_from_slice(&locktime.to_le_bytes());
    preimage.extend_from_slice(&sighash_type.to_le_bytes());

    dsha256(&preimage)
}

/// Compute the right sighash for the chain + input shape.
///
/// Returns `(sighash_bytes, sighash_type_byte)`.
///
/// - Bip84 / Bip86 / Bip49 → BIP-143 segwit sighash, byte = 0x01.
/// - Bip44 + BCH → BCH FORKID sighash, byte = 0x41.
/// - Bip44 (other) → legacy P2PKH sighash, byte = 0x01.
pub fn compute_sighash(
    chain: ChainId,
    purpose: Purpose,
    inputs: &[TxInput],
    outputs: &[TxOutput],
    input_index: usize,
    version: u32,
    locktime: u32,
) -> Result<([u8; 32], u8)> {
    match purpose {
        Purpose::Bip84 | Purpose::Bip86 | Purpose::Bip49 => {
            // BIP-49 uses BIP-143 sighash — scriptCode is P2PKH-shaped over
            // the pubkey hash, identical to native segwit P2WPKH signing.
            let hash = bip143_sighash(inputs, outputs, input_index, version, locktime);
            Ok((hash, 0x01))
        }
        Purpose::Bip44 => {
            if matches!(chain, ChainId::BitcoinCash) {
                let hash = bch_sighash(inputs, outputs, input_index, version, locktime);
                Ok((hash, 0x41))
            } else {
                let hash =
                    legacy_p2pkh_sighash(inputs, outputs, input_index, 0x01, version, locktime);
                Ok((hash, 0x01))
            }
        }
    }
}

// ── Legacy tx serialization ────────────────────────────────────────────────

/// Serialize an unsigned legacy (non-segwit) transaction.
///
/// No marker/flag bytes. Each input has an empty scriptSig (0x00 varint).
pub fn serialize_unsigned_tx_legacy(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    version: u32,
    locktime: u32,
) -> Vec<u8> {
    let mut tx = Vec::new();
    tx.extend_from_slice(&version.to_le_bytes());
    write_varint(&mut tx, inputs.len() as u64);
    for inp in inputs {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        tx.push(0x00); // empty scriptSig
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    tx.extend_from_slice(&locktime.to_le_bytes());
    tx
}

/// Serialize a fully-signed legacy (non-segwit) transaction.
///
/// No marker/flag bytes. No witness section. Each input carries its scriptSig.
pub fn serialize_signed_tx_legacy(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    script_sigs: &[Vec<u8>],
    version: u32,
    locktime: u32,
) -> Vec<u8> {
    let mut tx = Vec::new();
    tx.extend_from_slice(&version.to_le_bytes());
    write_varint(&mut tx, inputs.len() as u64);
    for (inp, script_sig) in inputs.iter().zip(script_sigs.iter()) {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        write_varint(&mut tx, script_sig.len() as u64);
        tx.extend_from_slice(script_sig);
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    tx.extend_from_slice(&locktime.to_le_bytes());
    tx
}

// ── Legacy signing ─────────────────────────────────────────────────────────

/// Sign all inputs using legacy P2PKH (or BCH FORKID) and serialize as a
/// non-segwit transaction (no marker/flag, scriptSig per input).
pub fn sign_inputs_legacy_p2pkh(
    chain: ChainId,
    inputs: &[TxInput],
    outputs: &[TxOutput],
    keys: &[[u8; 32]],
) -> Result<Vec<u8>> {
    if keys.len() != inputs.len() {
        return Err(Error::Chain(format!(
            "key count {} != input count {}",
            keys.len(),
            inputs.len()
        )));
    }

    let version = 1u32; // legacy tx version 1
    let locktime = 0u32;
    let purpose = Purpose::Bip44;

    let mut script_sigs: Vec<Vec<u8>> = Vec::with_capacity(inputs.len());
    for (i, key_bytes) in keys.iter().enumerate() {
        let (sighash, sighash_byte) =
            compute_sighash(chain, purpose, inputs, outputs, i, version, locktime)?;

        let signing_key = SigningKey::from_bytes(key_bytes.into())
            .map_err(|e| Error::Chain(format!("invalid signing key: {e}")))?;

        let (sig, _recid): (Signature, _) = signing_key
            .sign_prehash(sighash.as_ref())
            .map_err(|e| Error::Chain(format!("ecdsa sign: {e}")))?;

        let der = sig.to_der().to_bytes().to_vec();
        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes: [u8; 33] = pubkey.as_bytes().try_into().unwrap();

        script_sigs.push(p2pkh_script_sig(&der, sighash_byte, &pubkey_bytes));
    }

    Ok(serialize_signed_tx_legacy(
        inputs,
        outputs,
        &script_sigs,
        version,
        locktime,
    ))
}

// ── P2SH-P2WPKH signing (BIP-49) ──────────────────────────────────────────

/// Sign all inputs using P2SH-P2WPKH (BIP-49) and serialize a segwit
/// transaction.
///
/// For each input:
/// - `scriptSig` = single push of redeemScript (OP_0 <20-byte pubkey-hash>)
/// - `witness`   = [<DER sig || sighash byte>, <compressed pubkey>]
/// - sighash via BIP-143 (same scriptCode as native P2WPKH)
///
/// The resulting transaction has the segwit marker/flag bytes and a non-empty
/// scriptSig per input (the 23-byte push of the 22-byte redeemScript), plus
/// a 2-item witness stack per input.
pub fn sign_inputs_p2sh_p2wpkh(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    keys: &[[u8; 32]],
) -> Result<Vec<u8>> {
    if keys.len() != inputs.len() {
        return Err(Error::Chain(format!(
            "key count {} != input count {}",
            keys.len(),
            inputs.len()
        )));
    }

    let version = 2u32;
    let locktime = 0u32;

    let mut script_sigs: Vec<Vec<u8>> = Vec::with_capacity(inputs.len());
    let mut witnesses: Vec<Vec<Vec<u8>>> = Vec::with_capacity(inputs.len());

    for (i, key_bytes) in keys.iter().enumerate() {
        let sighash = bip143_sighash(inputs, outputs, i, version, locktime);

        let signing_key = SigningKey::from_bytes(key_bytes.into())
            .map_err(|e| Error::Chain(format!("invalid signing key: {e}")))?;

        let (sig, _recid): (Signature, _) = signing_key
            .sign_prehash(sighash.as_ref())
            .map_err(|e| Error::Chain(format!("ecdsa sign: {e}")))?;

        // DER-encode + append SIGHASH_ALL byte.
        let mut der = sig.to_der().to_bytes().to_vec();
        der.push(0x01); // SIGHASH_ALL

        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes: Vec<u8> = pubkey.as_bytes().to_vec();

        // redeemScript = OP_0 <20-byte pubkey-hash> (22 bytes).
        let redeem = p2sh_p2wpkh_redeem_script(&inputs[i].pubkey_hash);

        // scriptSig = single pushdata of redeemScript.
        // redeemScript is 22 bytes → OP_PUSHBYTES_22 (0x16).
        let mut script_sig = Vec::with_capacity(23);
        push_data(&mut script_sig, &redeem);
        script_sigs.push(script_sig);

        witnesses.push(vec![der, pubkey_bytes]);
    }

    Ok(serialize_signed_tx_p2sh_p2wpkh(
        inputs,
        outputs,
        &script_sigs,
        &witnesses,
        version,
        locktime,
    ))
}

/// Serialize a P2SH-P2WPKH transaction: segwit marker/flag, non-empty
/// scriptSig per input, and a witness stack per input.
fn serialize_signed_tx_p2sh_p2wpkh(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    script_sigs: &[Vec<u8>],
    witnesses: &[Vec<Vec<u8>>],
    version: u32,
    locktime: u32,
) -> Vec<u8> {
    let mut tx = Vec::new();
    tx.extend_from_slice(&version.to_le_bytes());
    // Segwit marker + flag
    tx.push(0x00);
    tx.push(0x01);
    // vin
    write_varint(&mut tx, inputs.len() as u64);
    for (inp, script_sig) in inputs.iter().zip(script_sigs.iter()) {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        write_varint(&mut tx, script_sig.len() as u64);
        tx.extend_from_slice(script_sig);
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    // vout
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    // witness data (one stack per input)
    for wit in witnesses {
        write_varint(&mut tx, wit.len() as u64);
        for item in wit {
            write_varint(&mut tx, item.len() as u64);
            tx.extend_from_slice(item);
        }
    }
    tx.extend_from_slice(&locktime.to_le_bytes());
    tx
}

// ── PSBT v0 serialization ──────────────────────────────────────────────────
//
// BIP-174 PSBT v0 binary format, minimal subset for signing:
//   magic: 0x70736274 + 0xff
//   global: unsigned tx (key 0x00)
//   per-input: witness utxo (key 0x01), bip32 derivation (omitted for brevity)
//   per-output: (empty for now)
//   separator 0x00 at end of each map

/// Build a PSBT v0 binary for a set of segwit-v0 P2WPKH inputs/outputs.
///
/// Returns raw PSBT bytes + the BIP-143 sighash for each input (so the caller
/// can sign without re-parsing).
pub fn build_psbt(inputs: &[TxInput], outputs: &[TxOutput]) -> Result<Vec<u8>> {
    let mut psbt = Vec::new();

    // Magic + separator
    psbt.extend_from_slice(b"psbt");
    psbt.push(0xff);

    // ── Global map ────────────────────────────────────────────────────────
    // Key 0x00 = unsigned tx (version 2 segwit, empty scriptSigs, no witnesses)
    let unsigned_tx = serialize_unsigned_tx(inputs, outputs);
    // key = varint(1) + 0x00
    psbt.push(0x01);
    psbt.push(0x00);
    // value = varint(len) + bytes
    write_varint(&mut psbt, unsigned_tx.len() as u64);
    psbt.extend_from_slice(&unsigned_tx);
    // map separator
    psbt.push(0x00);

    // ── Per-input maps ────────────────────────────────────────────────────
    for inp in inputs {
        // Key 0x01 = witness UTXO (the output being spent, as a segwit UTXO)
        // key: varint(1) + 0x01
        psbt.push(0x01);
        psbt.push(0x01);
        // value: 8-byte value + varint-len scriptPubKey
        let script = p2wpkh_script(&inp.pubkey_hash);
        let mut utxo_val = Vec::new();
        utxo_val.extend_from_slice(&inp.value_sats.to_le_bytes());
        write_varint(&mut utxo_val, script.len() as u64);
        utxo_val.extend_from_slice(&script);
        write_varint(&mut psbt, utxo_val.len() as u64);
        psbt.extend_from_slice(&utxo_val);
        // separator
        psbt.push(0x00);
    }

    // ── Per-output maps (empty — no extra data needed) ────────────────────
    // Each output map is just a separator byte.
    psbt.extend(std::iter::repeat_n(0x00u8, outputs.len()));

    Ok(psbt)
}

/// Serialize the unsigned transaction (no scriptSigs, no witnesses).
fn serialize_unsigned_tx(inputs: &[TxInput], outputs: &[TxOutput]) -> Vec<u8> {
    let mut tx = Vec::new();
    // version
    tx.extend_from_slice(&2u32.to_le_bytes());
    // vin count
    write_varint(&mut tx, inputs.len() as u64);
    for inp in inputs {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        tx.push(0x00); // empty scriptSig (varint 0)
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    // vout count
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    // locktime
    tx.extend_from_slice(&0u32.to_le_bytes());
    tx
}

// ── Signing ────────────────────────────────────────────────────────────────

/// Sign all inputs in the PSBT and serialize a final segwit transaction.
///
/// `keys[i]` signs `inputs[i]`. For single-address wallets all keys are the
/// same; caller constructs the slice accordingly.
pub fn sign_inputs(inputs: &[TxInput], outputs: &[TxOutput], keys: &[[u8; 32]]) -> Result<Vec<u8>> {
    if keys.len() != inputs.len() {
        return Err(Error::Chain(format!(
            "key count {} != input count {}",
            keys.len(),
            inputs.len()
        )));
    }

    let version = 2u32;
    let locktime = 0u32;

    let mut witnesses: Vec<Vec<Vec<u8>>> = Vec::with_capacity(inputs.len());
    for (i, key_bytes) in keys.iter().enumerate() {
        let sighash = bip143_sighash(inputs, outputs, i, version, locktime);

        let signing_key = SigningKey::from_bytes(key_bytes.into())
            .map_err(|e| Error::Chain(format!("invalid signing key: {e}")))?;

        let (sig, _recid): (Signature, _) = signing_key
            .sign_prehash(sighash.as_ref())
            .map_err(|e| Error::Chain(format!("ecdsa sign: {e}")))?;

        // DER-encode + append SIGHASH_ALL byte.
        let mut der = sig.to_der().to_bytes().to_vec();
        der.push(0x01); // SIGHASH_ALL

        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes = pubkey.as_bytes().to_vec();

        witnesses.push(vec![der, pubkey_bytes]);
    }

    Ok(serialize_signed_tx(
        inputs, outputs, &witnesses, version, locktime,
    ))
}

/// Serialize the fully-signed segwit transaction.
fn serialize_signed_tx(
    inputs: &[TxInput],
    outputs: &[TxOutput],
    witnesses: &[Vec<Vec<u8>>],
    version: u32,
    locktime: u32,
) -> Vec<u8> {
    let mut tx = Vec::new();
    tx.extend_from_slice(&version.to_le_bytes());
    // Segwit marker + flag
    tx.push(0x00);
    tx.push(0x01);
    // vin
    write_varint(&mut tx, inputs.len() as u64);
    for inp in inputs {
        tx.extend_from_slice(&inp.outpoint.txid_bytes);
        tx.extend_from_slice(&inp.outpoint.vout.to_le_bytes());
        tx.push(0x00); // empty scriptSig
        tx.extend_from_slice(&inp.sequence.to_le_bytes());
    }
    // vout
    write_varint(&mut tx, outputs.len() as u64);
    for out in outputs {
        tx.extend_from_slice(&out.value_sats.to_le_bytes());
        write_varint(&mut tx, out.script_pubkey.len() as u64);
        tx.extend_from_slice(&out.script_pubkey);
    }
    // witness data (one stack per input)
    for wit in witnesses {
        write_varint(&mut tx, wit.len() as u64);
        for item in wit {
            write_varint(&mut tx, item.len() as u64);
            tx.extend_from_slice(item);
        }
    }
    tx.extend_from_slice(&locktime.to_le_bytes());
    tx
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_utxo(value: u64) -> Utxo {
        crate::electrum::Utxo {
            tx_hash: "a".repeat(64),
            tx_pos: 0,
            height: 800_000,
            value,
        }
    }

    #[test]
    fn coin_selection_greedy_picks_largest_first() {
        let utxos = vec![dummy_utxo(10_000), dummy_utxo(50_000), dummy_utxo(5_000)];
        let (selected, change) = select_coins(utxos, 40_000, 1_000).unwrap();
        // Largest (50k) alone covers 41k; change = 9k.
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].value, 50_000);
        assert_eq!(change, 9_000);
    }

    #[test]
    fn coin_selection_insufficient_funds() {
        let utxos = vec![dummy_utxo(1_000)];
        let err = select_coins(utxos, 5_000, 500).unwrap_err().to_string();
        assert!(err.contains("insufficient funds"), "got: {err}");
    }

    #[test]
    fn coins_too_large_to_add_up_are_refused() {
        let utxos = vec![dummy_utxo(u64::MAX - 1), dummy_utxo(u64::MAX - 1)];
        let err = select_coins(utxos, u64::MAX, 0).unwrap_err().to_string();
        assert!(err.contains("overflow"), "got: {err}");
    }

    #[test]
    fn coin_selection_multiple_inputs() {
        let utxos = vec![dummy_utxo(3_000), dummy_utxo(3_000), dummy_utxo(3_000)];
        let (selected, change) = select_coins(utxos, 7_000, 500).unwrap();
        assert!(selected.len() >= 3);
        let total: u64 = selected.iter().map(|u| u.value).sum();
        assert_eq!(change, total - 7_500);
    }

    #[test]
    fn vsize_estimate_single_in_two_out() {
        // The well-known size of one P2WPKH input and two outputs.
        assert_eq!(estimate_vsize(Purpose::Bip84, 1, &[22, 22]), 141);
    }

    #[test]
    fn a_segwit_estimate_covers_the_signed_transaction() {
        for count in [1usize, 2, 10, 200] {
            let (inputs, keys): (Vec<TxInput>, Vec<[u8; 32]>) = (0..count)
                .map(|_| {
                    let (key, input) = make_legacy_input(0x52);
                    (input, key)
                })
                .unzip();
            let outputs: Vec<TxOutput> = (0..2)
                .map(|_| TxOutput {
                    script_pubkey: p2wpkh_script(&[9; 20]),
                    value_sats: 1,
                })
                .collect();
            let signed = sign_inputs(&inputs, &outputs, &keys).unwrap();
            // Weight: the bytes outside the witness four times, the rest once.
            // Outside are version, locktime, the counts, the inputs with empty
            // scripts and the outputs.
            let stripped = 10 + 41 * count + 31 * outputs.len();
            let actual = (3 * stripped + signed.len()).div_ceil(4) as u64;
            let estimate = estimate_vsize(Purpose::Bip84, count, &[22, 22]);
            assert!(actual <= estimate, "{count}: {actual} > {estimate}");
            assert!(estimate - actual <= count as u64, "{count}: {actual}");
        }
    }

    #[test]
    fn the_most_to_send_leaves_out_a_coin_not_worth_spending() {
        // At 50 sat/vB an input costs more than the 500 sat of the second coin.
        let fee = |inputs, with_change: bool| {
            let outputs = [22, 22];
            let outputs = &outputs[..1 + usize::from(with_change)];
            Ok(50 * estimate_vsize(Purpose::Bip84, inputs, outputs))
        };
        let select = |amount| select_for_send([100_000, 500], amount, 294, fee, ChainId::Bitcoin);
        assert_eq!(select(94_500).unwrap(), (1, 5_500, 0));
        let why = select(94_501).unwrap_err().to_string();
        assert!(why.ends_with("the most to send is 0.00094500 BTC"), "{why}");
    }

    #[test]
    fn a_legacy_estimate_covers_the_signed_transaction() {
        // The well-known size of one P2PKH input and two outputs.
        assert_eq!(estimate_vsize(Purpose::Bip44, 1, &[25, 25]), 226);
        for count in [1usize, 2, 10, 300] {
            let (inputs, keys): (Vec<TxInput>, Vec<[u8; 32]>) = (0..count)
                .map(|_| {
                    let (key, input) = make_legacy_input(0x52);
                    (input, key)
                })
                .unzip();
            let outputs: Vec<TxOutput> = (0..2)
                .map(|_| TxOutput {
                    script_pubkey: p2pkh_script(&[9; 20]),
                    value_sats: 1,
                })
                .collect();
            let signed =
                sign_inputs_legacy_p2pkh(ChainId::Dogecoin, &inputs, &outputs, &keys).unwrap();
            let estimate = estimate_vsize(Purpose::Bip44, count, &[25, 25]);
            let actual = signed.len() as u64;
            // A signature can be a byte or two short of the longest.
            assert!(actual <= estimate, "{count}: {actual} > {estimate}");
            assert!(estimate - actual <= 3 * count as u64, "{count}: {actual}");
        }
    }

    #[test]
    fn decode_p2wpkh_mainnet() {
        // BIP-84 test vector address
        let addr = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
        let hash = decode_p2wpkh_address(addr, "bc").unwrap();
        assert_eq!(hash.len(), 20);
    }

    #[test]
    fn decode_p2wpkh_rejects_non_segwit() {
        let err = decode_p2wpkh_address("1A1zP1eP5QGefi2DMPTfTL5SLmv7Divf Xx", "bc").unwrap_err();
        assert!(err.to_string().contains("bech32"));
    }

    #[test]
    fn sign_inputs_produces_valid_witness() {
        // Build a minimal transaction + sign it; verify the witness stack shape.
        let key_bytes = [1u8; 32];
        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes: [u8; 33] = pubkey.as_bytes().try_into().unwrap();
        let pubkey_hash = hash160(&pubkey_bytes);

        let inp = TxInput {
            outpoint: Outpoint::from_str(&"aa".repeat(32), 0).unwrap(),
            sequence: 0xffff_fffe,
            value_sats: 100_000,
            pubkey_hash,
            pubkey: pubkey_bytes,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&pubkey_hash),
            value_sats: 99_000,
        };

        let signed = sign_inputs(&[inp], &[out], &[key_bytes]).unwrap();
        // Segwit tx: starts with version (4 bytes), then 0x00 0x01 marker.
        assert_eq!(signed[4], 0x00);
        assert_eq!(signed[5], 0x01);
    }

    #[test]
    fn bip143_sighash_is_deterministic() {
        let key_bytes = [2u8; 32];
        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes: [u8; 33] = pubkey.as_bytes().try_into().unwrap();
        let pubkey_hash = hash160(&pubkey_bytes);

        let inp = TxInput {
            outpoint: Outpoint::from_str(&"bb".repeat(32), 1).unwrap(),
            sequence: 0xffff_ffff,
            value_sats: 200_000,
            pubkey_hash,
            pubkey: pubkey_bytes,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&pubkey_hash),
            value_sats: 199_000,
        };

        let h1 = bip143_sighash(&[inp], &[out], 0, 2, 0);

        let inp2 = TxInput {
            outpoint: Outpoint::from_str(&"bb".repeat(32), 1).unwrap(),
            sequence: 0xffff_ffff,
            value_sats: 200_000,
            pubkey_hash,
            pubkey: pubkey_bytes,
        };
        let out2 = TxOutput {
            script_pubkey: p2wpkh_script(&pubkey_hash),
            value_sats: 199_000,
        };
        let h2 = bip143_sighash(&[inp2], &[out2], 0, 2, 0);

        assert_eq!(h1, h2, "sighash must be deterministic");
    }

    // ── RBF / sequence tests ───────────────────────────────────────────────

    fn key_and_hash(seed_byte: u8) -> ([u8; 33], [u8; 20]) {
        let signing_key = SigningKey::from_bytes(&[seed_byte; 32].into()).unwrap();
        let pubkey_bytes: [u8; 33] = signing_key
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap();
        let pubkey_hash = hash160(&pubkey_bytes);
        (pubkey_bytes, pubkey_hash)
    }

    /// Coin selection across 3 UTXOs from 2 different pubkey_hashes selects
    /// the right greedy subset (largest-first).
    #[test]
    fn coin_selection_multi_address_picks_largest_first() {
        let (pk1, _) = key_and_hash(0x01);
        let (pk2, _) = key_and_hash(0x02);

        // 3 UTXOs: addr-A owns 60k and 5k, addr-B owns 20k.
        let utxos = vec![
            dummy_utxo(60_000), // largest → selected first
            dummy_utxo(5_000),
            dummy_utxo(20_000),
        ];

        // Greedy: 60k covers 50k + 1k fee → only one input needed.
        let (selected, change) = select_coins(utxos, 50_000, 1_000).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].value, 60_000);
        assert_eq!(change, 9_000);

        // The pubkeys are different per-address; both still derive P2WPKH.
        let h1 = hash160(&pk1);
        let h2 = hash160(&pk2);
        assert_ne!(h1, h2, "different keys must produce different hashes");
    }

    /// With rbf=true, every input's sequence must be 0xfffffffd (BIP-125).
    #[test]
    fn rbf_sequence_on_inputs() {
        let (pk, ph) = key_and_hash(0x10);
        let inp = TxInput {
            outpoint: Outpoint::from_str(&"ab".repeat(32), 0).unwrap(),
            sequence: 0xffff_fffd, // SEQUENCE_RBF
            value_sats: 100_000,
            pubkey_hash: ph,
            pubkey: pk,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&ph),
            value_sats: 99_000,
        };
        let signed = sign_inputs(&[inp], &[out], &[[0x10u8; 32]]).unwrap();
        // Sequence bytes at: version(4) + segwit-marker/flag(2) + vin_count(1)
        // + outpoint(36) + scriptSig_varint(1) = bytes 44..48.
        let seq_start = 4 + 2 + 1 + 36 + 1;
        let seq_bytes = &signed[seq_start..seq_start + 4];
        let seq = u32::from_le_bytes(seq_bytes.try_into().unwrap());
        assert_eq!(seq, 0xffff_fffd, "RBF sequence must be 0xfffffffd");
    }

    /// With rbf=false, every input's sequence must be 0xffffffff (final, non-RBF).
    #[test]
    fn non_rbf_sequence_on_inputs() {
        let (pk, ph) = key_and_hash(0x20);
        let inp = TxInput {
            outpoint: Outpoint::from_str(&"cd".repeat(32), 0).unwrap(),
            sequence: 0xffff_ffff, // SEQUENCE_FINAL
            value_sats: 100_000,
            pubkey_hash: ph,
            pubkey: pk,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&ph),
            value_sats: 99_000,
        };
        let signed = sign_inputs(&[inp], &[out], &[[0x20u8; 32]]).unwrap();
        let seq_start = 4 + 2 + 1 + 36 + 1;
        let seq_bytes = &signed[seq_start..seq_start + 4];
        let seq = u32::from_le_bytes(seq_bytes.try_into().unwrap());
        assert_eq!(seq, 0xffff_ffff, "non-RBF sequence must be 0xffffffff");
    }

    /// Sign round-trip with mixed inputs from two different keys.
    #[test]
    fn sign_round_trip_mixed_keys() {
        let (pk1, ph1) = key_and_hash(0x30);
        let (pk2, ph2) = key_and_hash(0x31);

        let inp1 = TxInput {
            outpoint: Outpoint::from_str(&"11".repeat(32), 0).unwrap(),
            sequence: 0xffff_fffd,
            value_sats: 80_000,
            pubkey_hash: ph1,
            pubkey: pk1,
        };
        let inp2 = TxInput {
            outpoint: Outpoint::from_str(&"22".repeat(32), 1).unwrap(),
            sequence: 0xffff_fffd,
            value_sats: 40_000,
            pubkey_hash: ph2,
            pubkey: pk2,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&ph1),
            value_sats: 119_000,
        };

        // Two different keys, one per input.
        let signed = sign_inputs(&[inp1, inp2], &[out], &[[0x30u8; 32], [0x31u8; 32]]).unwrap();

        // Segwit marker/flag present.
        assert_eq!(signed[4], 0x00);
        assert_eq!(signed[5], 0x01);
    }

    #[test]
    fn psbt_build_has_magic() {
        let key_bytes = [3u8; 32];
        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let pubkey = signing_key.verifying_key().to_sec1_point(true);
        let pubkey_bytes: [u8; 33] = pubkey.as_bytes().try_into().unwrap();
        let pubkey_hash = hash160(&pubkey_bytes);

        let inp = TxInput {
            outpoint: Outpoint::from_str(&"cc".repeat(32), 0).unwrap(),
            sequence: 0xffff_fffe,
            value_sats: 50_000,
            pubkey_hash,
            pubkey: pubkey_bytes,
        };
        let out = TxOutput {
            script_pubkey: p2wpkh_script(&pubkey_hash),
            value_sats: 49_000,
        };
        let psbt = build_psbt(&[inp], &[out]).unwrap();
        // PSBT magic: "psbt" + 0xff
        assert_eq!(&psbt[..5], b"psbt\xff");
    }

    // ── Legacy P2PKH sighash tests ────────────────────────────────────────────

    fn make_legacy_input(key_byte: u8) -> ([u8; 32], TxInput) {
        let key_bytes = [key_byte; 32];
        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let pubkey: [u8; 33] = signing_key
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap();
        let pubkey_hash = hash160(&pubkey);
        let inp = TxInput {
            outpoint: Outpoint::from_str(&"aa".repeat(32), 0).unwrap(),
            sequence: 0xffff_ffff,
            value_sats: 100_000,
            pubkey_hash,
            pubkey,
        };
        (key_bytes, inp)
    }

    /// Self-consistency: sign legacy sighash + verify with k256 verifier.
    #[test]
    fn legacy_p2pkh_sighash_sign_and_verify() {
        use k256::ecdsa::{VerifyingKey, signature::hazmat::PrehashVerifier};

        let (key_bytes, inp) = make_legacy_input(0x50);
        let out = TxOutput {
            script_pubkey: p2pkh_script(&inp.pubkey_hash),
            value_sats: 99_000,
        };

        let sighash = legacy_p2pkh_sighash(&[inp], &[out], 0, 0x01, 1, 0);

        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let (sig, _): (Signature, _) = signing_key.sign_prehash(&sighash).unwrap();

        let verifying_key = VerifyingKey::from(&signing_key);
        verifying_key
            .verify_prehash(&sighash, &sig)
            .expect("legacy P2PKH sighash verification must succeed");
    }

    /// BCH FORKID sighash self-consistency: sign + verify.
    #[test]
    fn bch_sighash_sign_and_verify() {
        use k256::ecdsa::{VerifyingKey, signature::hazmat::PrehashVerifier};

        let (key_bytes, inp) = make_legacy_input(0x51);
        let out = TxOutput {
            script_pubkey: p2pkh_script(&inp.pubkey_hash),
            value_sats: 99_000,
        };

        let sighash = bch_sighash(&[inp], &[out], 0, 1, 0);

        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let (sig, _): (Signature, _) = signing_key.sign_prehash(&sighash).unwrap();

        let verifying_key = VerifyingKey::from(&signing_key);
        verifying_key
            .verify_prehash(&sighash, &sig)
            .expect("BCH FORKID sighash verification must succeed");
    }

    /// p2pkh_script_sig produces correct push opcodes for a typical 71-byte DER sig.
    #[test]
    fn p2pkh_script_sig_push_opcodes() {
        let sig_der = vec![0u8; 71]; // typical DER sig length
        let sighash_byte = 0x01u8;
        let pubkey = [0x02u8; 33]; // compressed pubkey

        let script = p2pkh_script_sig(&sig_der, sighash_byte, &pubkey);

        // First byte: push length of (71 + 1 = 72) → OP_PUSHBYTES_72 = 0x48
        assert_eq!(script[0], 72, "first push opcode must be 0x48 (72)");
        // Then 72 bytes of sig+sighash, then push 33 bytes for pubkey.
        assert_eq!(script[1 + 72], 33, "pubkey push opcode must be 0x21 (33)");
        assert_eq!(script.len(), 1 + 72 + 1 + 33);
    }

    /// sign_inputs_legacy_p2pkh produces a tx with no segwit marker bytes.
    #[test]
    fn sign_inputs_legacy_no_segwit_marker() {
        let (key_bytes, inp) = make_legacy_input(0x52);
        let out = TxOutput {
            script_pubkey: p2pkh_script(&inp.pubkey_hash),
            value_sats: 99_000,
        };

        let signed =
            sign_inputs_legacy_p2pkh(ChainId::Bitcoin, &[inp], &[out], &[key_bytes]).unwrap();

        // Legacy tx: bytes 4-5 are the first byte of vin count (should be 0x01),
        // NOT 0x00 0x01 (segwit marker/flag). vin count = 1 → 0x01 at offset 4.
        assert_eq!(signed[4], 0x01, "no segwit marker — offset 4 is vin count");
        // Confirm byte 5 is NOT the segwit flag.
        assert_ne!(
            (signed[4], signed[5]),
            (0x00, 0x01),
            "segwit marker must not be present in legacy tx"
        );
    }

    /// DOGE full round-trip: derive keys, build inputs/outputs, sign legacy,
    /// verify no segwit marker and each input has a non-empty scriptSig.
    #[test]
    fn doge_sign_round_trip() {
        use crate::derive::{Purpose, derive_xprv};
        use crate::network::NetworkParams;

        let seed = [0x77u8; 64];
        let params = NetworkParams::DOGECOIN_MAINNET;
        let purpose = Purpose::Bip44;

        let xprv0 = derive_xprv(&seed, purpose, &params, 0, 0, 0).unwrap();
        let pk0: [u8; 33] = xprv0.public_key().to_bytes();
        let ph0 = hash160(&pk0);
        let kb0: [u8; 32] = xprv0.private_key().to_bytes().into();

        let xprv1 = derive_xprv(&seed, purpose, &params, 0, 0, 1).unwrap();
        let pk1: [u8; 33] = xprv1.public_key().to_bytes();
        let ph1 = hash160(&pk1);
        let kb1: [u8; 32] = xprv1.private_key().to_bytes().into();

        let inputs = vec![
            TxInput {
                outpoint: Outpoint::from_str(&"dd".repeat(32), 0).unwrap(),
                sequence: 0xffff_ffff,
                value_sats: 50_000_000,
                pubkey_hash: ph0,
                pubkey: pk0,
            },
            TxInput {
                outpoint: Outpoint::from_str(&"ee".repeat(32), 1).unwrap(),
                sequence: 0xffff_ffff,
                value_sats: 30_000_000,
                pubkey_hash: ph1,
                pubkey: pk1,
            },
        ];

        let out = TxOutput {
            script_pubkey: p2pkh_script(&ph0),
            value_sats: 79_000_000,
        };

        let signed =
            sign_inputs_legacy_p2pkh(ChainId::Dogecoin, &inputs, &[out], &[kb0, kb1]).unwrap();

        // No segwit marker: version(4 bytes) then vin_count.
        assert_eq!(signed[4], 0x02, "vin count must be 2 for 2 inputs");
        assert_ne!(
            (signed[4], signed[5]),
            (0x00, 0x01),
            "no segwit marker in legacy DOGE tx"
        );

        // Verify scriptSigs are non-empty (check the varint at input offset).
        // After version(4) + vin_count(1) + outpoint(36) = offset 41.
        let script_sig_len_offset = 4 + 1 + 36;
        let ss_len = signed[script_sig_len_offset] as usize;
        assert!(ss_len > 0, "first input scriptSig must be non-empty");
    }

    // ── P2SH-P2WPKH (BIP-49) tests ────────────────────────────────────────

    fn make_bip49_input(key_byte: u8) -> ([u8; 32], TxInput) {
        let key_bytes = [key_byte; 32];
        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let pubkey: [u8; 33] = signing_key
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap();
        let pubkey_hash = hash160(&pubkey);
        let inp = TxInput {
            outpoint: Outpoint::from_str(&"ff".repeat(32), 0).unwrap(),
            sequence: 0xffff_ffff,
            value_sats: 100_000,
            pubkey_hash,
            pubkey,
        };
        (key_bytes, inp)
    }

    /// scriptSig for P2SH-P2WPKH: 23-byte push of the 22-byte redeemScript.
    /// Wire layout: varint(23) + [0x16, 0x00, 0x14, <20 bytes>]
    #[test]
    fn p2sh_p2wpkh_scriptsig_shape() {
        let (key_bytes, inp) = make_bip49_input(0x70);
        let pubkey_hash = inp.pubkey_hash;
        let out = TxOutput {
            script_pubkey: {
                let redeem = p2sh_p2wpkh_redeem_script(&pubkey_hash);
                let sh = hash160(&redeem);
                p2sh_script(&sh)
            },
            value_sats: 99_000,
        };

        let signed = sign_inputs_p2sh_p2wpkh(&[inp], &[out], &[key_bytes]).unwrap();

        // Segwit marker/flag present.
        assert_eq!(signed[4], 0x00, "segwit marker byte must be 0x00");
        assert_eq!(signed[5], 0x01, "segwit flag byte must be 0x01");

        // vin count = 1 at offset 6.
        assert_eq!(signed[6], 0x01, "vin count must be 1");

        // Input layout after vin_count(1):
        //   outpoint: txid(32) + vout(4) = 36 bytes at offset 7
        //   scriptSig varint at offset 7+36 = 43
        let ss_varint_offset = 7 + 36;
        let ss_len = signed[ss_varint_offset] as usize;
        // scriptSig = push-opcode(1 byte) + redeemScript(22 bytes) = 23 bytes.
        assert_eq!(ss_len, 23, "scriptSig must be 23 bytes");

        // First byte of scriptSig: OP_PUSHBYTES_22 = 0x16.
        let ss_start = ss_varint_offset + 1;
        assert_eq!(
            signed[ss_start], 0x16,
            "first scriptSig byte must be 0x16 (push 22)"
        );

        // redeemScript: OP_0 (0x00) + push-20 (0x14) + pubkey_hash (20 bytes).
        assert_eq!(
            signed[ss_start + 1],
            0x00,
            "redeemScript must start with OP_0"
        );
        assert_eq!(
            signed[ss_start + 2],
            0x14,
            "redeemScript second byte must be 0x14"
        );
        let embedded_hash = &signed[ss_start + 3..ss_start + 23];
        assert_eq!(
            embedded_hash,
            pubkey_hash.as_ref(),
            "embedded hash must match pubkey_hash"
        );
    }

    /// Witness for P2SH-P2WPKH must have exactly 2 stack items (sig, pubkey).
    #[test]
    fn p2sh_p2wpkh_witness_two_items() {
        let (key_bytes, inp) = make_bip49_input(0x71);
        let pubkey_hash = inp.pubkey_hash;
        let out = TxOutput {
            script_pubkey: {
                let redeem = p2sh_p2wpkh_redeem_script(&pubkey_hash);
                let sh = hash160(&redeem);
                p2sh_script(&sh)
            },
            value_sats: 99_000,
        };

        let signed = sign_inputs_p2sh_p2wpkh(&[inp], &[out], &[key_bytes]).unwrap();

        // Parse the witness section.
        // Layout: version(4) + marker(1) + flag(1) + vin_count(1) + input + vout_count(1) + output + witness + locktime(4)
        // We need to skip to the witness.  Rather than full parsing, check
        // that byte at (ss_varint_offset + 1 + ss_len + 4) is 0x01 for
        // vout_count.  Instead, locate the witness stack count byte for input 0.
        //
        // Simpler: re-parse by counting bytes from the known structure.
        let ss_varint_offset = 7 + 36;
        let ss_len = signed[ss_varint_offset] as usize;
        // After scriptSig: sequence(4 bytes).
        let sequence_start = ss_varint_offset + 1 + ss_len;
        // vout_count varint at sequence_start + 4.
        let vout_count_offset = sequence_start + 4;
        let vout_count = signed[vout_count_offset] as usize;
        assert_eq!(vout_count, 1, "should have 1 output");

        // Skip over the single output: value(8) + scriptPubKey varint + scriptPubKey.
        let output_start = vout_count_offset + 1;
        let spk_varint_offset = output_start + 8;
        let spk_len = signed[spk_varint_offset] as usize;
        let witness_section_start = spk_varint_offset + 1 + spk_len;

        // Witness for input 0: stack item count.
        let stack_count = signed[witness_section_start] as usize;
        assert_eq!(
            stack_count, 2,
            "witness must have 2 stack items (sig, pubkey)"
        );
    }

    /// Round-trip: sign a P2SH-P2WPKH input and verify the sighash with k256.
    #[test]
    fn p2sh_p2wpkh_sighash_sign_and_verify() {
        use k256::ecdsa::{VerifyingKey, signature::hazmat::PrehashVerifier};

        let (key_bytes, inp) = make_bip49_input(0x72);
        let pubkey_hash = inp.pubkey_hash;
        let out = TxOutput {
            script_pubkey: {
                let redeem = p2sh_p2wpkh_redeem_script(&pubkey_hash);
                let sh = hash160(&redeem);
                p2sh_script(&sh)
            },
            value_sats: 99_000,
        };

        // BIP-49 uses BIP-143 sighash — same as native P2WPKH.
        let sighash = bip143_sighash(&[inp], &[out], 0, 2, 0);

        let signing_key = SigningKey::from_bytes((&key_bytes).into()).unwrap();
        let (sig, _): (Signature, _) = signing_key.sign_prehash(&sighash).unwrap();
        let verifying_key = VerifyingKey::from(&signing_key);
        verifying_key
            .verify_prehash(&sighash, &sig)
            .expect("P2SH-P2WPKH sighash verification must succeed");
    }

    /// BIP-49 sighash must be deterministic (same as bip143_sighash for same input).
    #[test]
    fn p2sh_p2wpkh_sighash_deterministic() {
        let (_, inp) = make_bip49_input(0x73);
        let pubkey_hash = inp.pubkey_hash;
        let out = TxOutput {
            script_pubkey: {
                let redeem = p2sh_p2wpkh_redeem_script(&pubkey_hash);
                let sh = hash160(&redeem);
                p2sh_script(&sh)
            },
            value_sats: 99_000,
        };

        let inp2 = TxInput {
            outpoint: Outpoint::from_str(&"ff".repeat(32), 0).unwrap(),
            sequence: 0xffff_ffff,
            value_sats: 100_000,
            pubkey_hash,
            pubkey: inp.pubkey,
        };
        let out2 = TxOutput {
            script_pubkey: out.script_pubkey.clone(),
            value_sats: 99_000,
        };

        let h1 = bip143_sighash(&[inp], &[out], 0, 2, 0);
        let h2 = bip143_sighash(&[inp2], &[out2], 0, 2, 0);
        assert_eq!(h1, h2, "BIP-49 sighash must be deterministic");
    }

    /// p2sh_script produces the correct 23-byte OP_HASH160 <20> OP_EQUAL script.
    #[test]
    fn p2sh_script_shape() {
        let sh = [0xabu8; 20];
        let script = p2sh_script(&sh);
        assert_eq!(script.len(), 23);
        assert_eq!(script[0], 0xa9, "must start with OP_HASH160");
        assert_eq!(script[1], 0x14, "must have 20-byte push opcode");
        assert_eq!(&script[2..22], sh.as_ref());
        assert_eq!(script[22], 0x87, "must end with OP_EQUAL");
    }

    /// p2sh_p2wpkh_redeem_script is identical to p2wpkh_script for the same hash.
    #[test]
    fn redeem_script_equals_p2wpkh_script() {
        let h = [0x55u8; 20];
        assert_eq!(p2sh_p2wpkh_redeem_script(&h), p2wpkh_script(&h));
    }
}
