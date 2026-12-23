use hodl_core::ChainId;

// Fee ceilings. The rate comes from whichever server answered, or from what the
// user typed, and the whole fee comes out of the change, so a send above a
// ceiling is refused. Each stands well above what its chain has asked for at its
// busiest.

/// Atoms in one coin of the Bitcoin family.
const COIN: u64 = 100_000_000;

/// Bitcoin's busiest blocks, around the 2024 halving, asked for a couple of
/// thousand sat/vB. Testnet shares it: the server is as free to make one up.
const BITCOIN_MAX_SATS_PER_VBYTE: u64 = 5_000;
/// Room for a send of over a hundred coins at those rates.
const BITCOIN_MAX_FEE_SATS: u64 = COIN / 4;

/// Litecoin has not been near Bitcoin's rates, and takes its ceiling.
const LITECOIN_MAX_SATS_PER_VBYTE: u64 = BITCOIN_MAX_SATS_PER_VBYTE;
const LITECOIN_MAX_FEE_SATS: u64 = COIN;

/// Dogecoin's default fee was once 1 DOGE per kB, far above what it asks now,
/// and this is several times that.
const DOGECOIN_MAX_SATS_PER_VBYTE: u64 = 500_000;
/// The largest standard transaction at that old default.
const DOGECOIN_MAX_FEE_SATS: u64 = 100 * COIN;

/// Bitcoin Cash blocks have room to spare, and fees of a few sat/byte at most.
const BITCOIN_CASH_MAX_SATS_PER_VBYTE: u64 = 1_000;
const BITCOIN_CASH_MAX_FEE_SATS: u64 = COIN / 10;

/// Navio relays from 1 sat/vB, and NavCoin's wallets paid 100 by default.
const NAVIO_MAX_SATS_PER_VBYTE: u64 = 10_000;
const NAVIO_MAX_FEE_SATS: u64 = 10 * COIN;

/// Per-network constants that parameterize the Bitcoin-family implementation.
///
/// Adding a new Bitcoin-derivative chain (LTC, DOGE, etc.) requires only a new
/// `NetworkParams` constant — no code changes to the address encoders or chain
/// logic.
#[derive(Clone, Debug)]
pub struct NetworkParams {
    pub chain_id: ChainId,
    /// Bech32 human-readable part: "bc" for mainnet, "tb" for testnet.
    pub bech32_hrp: &'static str,
    /// Version byte prepended before the key hash in P2PKH base58check.
    /// 0x00 on mainnet, 0x6f on testnet.
    pub p2pkh_prefix: u8,
    /// Version byte for P2SH base58check.
    /// 0x05 on mainnet, 0xc4 on testnet.
    pub p2sh_prefix: u8,
    pub default_electrum_port: u16,
    pub default_electrum_tls_port: u16,
    /// The highest fee rate a send may use.
    pub max_sats_per_vbyte: u64,
    /// The most a send may pay in fees, in all.
    pub max_fee_sats: u64,
}

impl NetworkParams {
    pub const BITCOIN_MAINNET: Self = Self {
        chain_id: ChainId::Bitcoin,
        bech32_hrp: "bc",
        p2pkh_prefix: 0x00,
        p2sh_prefix: 0x05,
        default_electrum_port: 50001,
        default_electrum_tls_port: 50002,
        max_sats_per_vbyte: BITCOIN_MAX_SATS_PER_VBYTE,
        max_fee_sats: BITCOIN_MAX_FEE_SATS,
    };

    pub const BITCOIN_TESTNET: Self = Self {
        chain_id: ChainId::BitcoinTestnet,
        bech32_hrp: "tb",
        p2pkh_prefix: 0x6f,
        p2sh_prefix: 0xc4,
        default_electrum_port: 60001,
        default_electrum_tls_port: 60002,
        max_sats_per_vbyte: BITCOIN_MAX_SATS_PER_VBYTE,
        max_fee_sats: BITCOIN_MAX_FEE_SATS,
    };

    /// Litecoin mainnet. Supports BIP-44/49/84 (MWEB is post-v1, omitted here).
    pub const LITECOIN_MAINNET: Self = Self {
        chain_id: ChainId::Litecoin,
        bech32_hrp: "ltc",
        p2pkh_prefix: 0x30, // "L" addresses
        p2sh_prefix: 0x32,  // "M" addresses (post-soft-fork standard)
        default_electrum_port: 50001,
        default_electrum_tls_port: 50002,
        max_sats_per_vbyte: LITECOIN_MAX_SATS_PER_VBYTE,
        max_fee_sats: LITECOIN_MAX_FEE_SATS,
    };

    /// Dogecoin mainnet.
    ///
    /// **Note:** bech32 / segwit is **not deployed** on the DOGE network. The
    /// `bech32_hrp` field is present for record symmetry only. `Purpose::Bip44`
    /// (legacy P2PKH) is the only valid derivation path for DOGE.
    pub const DOGECOIN_MAINNET: Self = Self {
        chain_id: ChainId::Dogecoin,
        bech32_hrp: "doge", // not deployed — field for symmetry only
        p2pkh_prefix: 0x1e, // "D" addresses
        p2sh_prefix: 0x16,  // "9" / "A" addresses
        default_electrum_port: 50001,
        default_electrum_tls_port: 50002,
        max_sats_per_vbyte: DOGECOIN_MAX_SATS_PER_VBYTE,
        max_fee_sats: DOGECOIN_MAX_FEE_SATS,
    };

    /// Bitcoin Cash mainnet. Uses CashAddr encoding (not legacy base58check).
    ///
    /// The `bech32_hrp` field holds the CashAddr HRP (`"bitcoincash"`). The
    /// address codec (see `cashaddr` module) uses this HRP rather than the
    /// standard bech32 segwit encoder. BIP-49/84/86 are not deployed on BCH.
    pub const BITCOIN_CASH_MAINNET: Self = Self {
        chain_id: ChainId::BitcoinCash,
        bech32_hrp: "bitcoincash", // CashAddr HRP
        p2pkh_prefix: 0x00,        // legacy-compatible (rarely used)
        p2sh_prefix: 0x05,         // legacy-compatible
        default_electrum_port: 50001,
        default_electrum_tls_port: 50002,
        max_sats_per_vbyte: BITCOIN_CASH_MAX_SATS_PER_VBYTE,
        max_fee_sats: BITCOIN_CASH_MAX_FEE_SATS,
    };

    /// Navio (NAV) mainnet — the chain that succeeded NavCoin.
    ///
    /// Navio is a fresh Bitcoin-derivative launched in 2026 (genesis
    /// `0af3c23a…`, `kernel/chainparams.cpp`) with BIP-141/143/147 segwit
    /// active from height 0 and taproot `ALWAYS_ACTIVE`, so unlike NavCoin the
    /// whole BIP-44/49/84/86 range is valid on the transparent side.
    ///
    /// **Address encoding follows the light-wallet stack, not
    /// `navio-core`'s `chainparams.cpp`.** Upstream's `CMainParams` still
    /// carries Bitcoin's inherited values (`PUBKEY_ADDRESS = 0`,
    /// `SCRIPT_ADDRESS = 5`, `bech32_hrp = "bc"`), which would make Navio
    /// addresses indistinguishable from Bitcoin's. The servers and wallets
    /// hodl actually talks to agree on a distinct set instead:
    /// nav-io/electrumx's `Navio` coin class (`P2PKH_VERBYTE = 0x35`,
    /// `P2SH_VERBYTES = 0x55`) and nav-io/navio-electrum's `BitcoinMainnet`
    /// (the same two, plus `SEGWIT_HRP = "nv"`) — and navio-core's own
    /// `delegation_tests.cpp` uses an `nv1…` placeholder. We follow those.
    ///
    /// Endpoints: Navio ElectrumX. The ports below are the documented
    /// defaults (and navio-electrum's `DEFAULT_PORTS`), but the one public
    /// mainnet server its `servers.json` lists answers on 50002 -- which is
    /// what the curated config endpoint uses. These two fields have no
    /// readers today; endpoints carry explicit ports.
    ///
    /// Note this covers Navio's *transparent* outputs only. Confidential
    /// (BLSCT) addresses are a different encoding entirely and live in
    /// `hodl-chain-navio`.
    pub const NAVIO_MAINNET: Self = Self {
        chain_id: ChainId::Navio,
        bech32_hrp: "nv",
        p2pkh_prefix: 0x35, // "N" addresses
        p2sh_prefix: 0x55,  // "b" addresses
        default_electrum_port: 40001,
        default_electrum_tls_port: 40002,
        max_sats_per_vbyte: NAVIO_MAX_SATS_PER_VBYTE,
        max_fee_sats: NAVIO_MAX_FEE_SATS,
    };
}
