//! Per-chain dispatch enum. Picks the right concrete chain crate based on
//! `ChainId` and the user's config (endpoint type + URL + Tor toggle).

use std::path::Path;
use std::sync::{
    Arc,
    Mutex,
    PoisonError,
};

use hodl_chain_bitcoin::electrum::{
    ElectrumClient,
    Pin,
    Utxo,
};
use hodl_chain_bitcoin::{
    AccountPublicKey,
    BitcoinChain,
    InputHint,
    NetworkParams as BtcNetworkParams,
    WalletScan,
};
use hodl_chain_ethereum::{
    EthRpcClient,
    EthereumChain,
    NetworkParams as EthNetworkParams,
    unsigned_fields,
};
use hodl_chain_monero::{
    LwsClient,
    MoneroChain,
    NetworkParams as XmrNetworkParams,
};
use hodl_config::{
    Config,
    Endpoint,
    KnownHosts,
    TokenSpec,
    electrum_url_tls,
};
use hodl_core::error::{
    Error,
    Result,
};
use hodl_core::http::url_host;
use hodl_core::{
    Address,
    Amount,
    Cancel,
    Chain,
    ChainId,
    FeeRate,
    SendParams,
    SignedTx,
    TxId,
    UnsignedTx,
};
use rand::seq::SliceRandom;

use crate::format::format_token;

pub enum ActiveChain {
    Bitcoin(BitcoinChain),
    /// EVM chain (Ethereum or BSC). Carries the chain impl and the per-chain
    /// token list read from config so `token_balances` needs no extra args.
    Ethereum(EthereumChain, Vec<TokenSpec>),
    Monero(MoneroChain),
}

/// Pre-built send pipeline payload.
pub enum PreparedSend {
    Bitcoin {
        utxos: Vec<Utxo>,
        hints: Vec<InputHint>,
        change_sats: u64,
        rbf: bool,
    },
    Ethereum {
        unsigned: UnsignedTx,
    },
}

/// What a built send will do, for the user to confirm.
pub struct Summary {
    /// In the chain's smallest unit, as are `fee` and `left`.
    pub amount: u128,
    pub fee: u128,
    /// The transaction can pay less than `fee`, never more.
    pub fee_is_ceiling: bool,
    /// What the account holds after the send.
    pub left: u128,
    pub rate: String,
    /// What else there is to check: a label and its text.
    pub notes: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SendOpts {
    pub rbf: bool,
    pub gap_limit: u32,
}

impl ActiveChain {
    /// Build an `ActiveChain` for `id` using `config`.
    ///
    /// For Bitcoin-family chains the function connects to an Electrum server
    /// with TOFU cert pinning. `known_hosts` carries the persistent pin store;
    /// `data_root` is the directory where `known_hosts.toml` is written when a
    /// new pin is recorded. `cancel` is checked before every connection
    /// attempt, and by a returned Electrum or JSON-RPC client before every
    /// request. The Monero client is not given it.
    pub fn from_chain_id(
        id: ChainId,
        config: &Config,
        known_hosts: &Arc<Mutex<KnownHosts>>,
        data_root: &Path,
        cancel: &Cancel,
    ) -> Result<Self> {
        let proxy = if config.tor.enabled {
            Some(config.tor.socks5.as_str())
        } else {
            None
        };

        match id {
            ChainId::Bitcoin
            | ChainId::BitcoinTestnet
            | ChainId::Litecoin
            | ChainId::Dogecoin
            | ChainId::BitcoinCash
            | ChainId::Navio => {
                let params = btc_network_params(id);
                let chain_cfg = config.chains.get(&id).cloned().unwrap_or_default();
                let endpoints: Vec<&Endpoint> = chain_cfg
                    .endpoints
                    .iter()
                    .filter(|ep| matches!(ep, Endpoint::Electrum { .. }))
                    .collect();
                let electrum = try_endpoints("Electrum", id, &endpoints, cancel, |ep| {
                    electrum_connect(ep, proxy, known_hosts, data_root, cancel).inspect_err(|e| {
                        // Kept even when another server connects and the
                        // error is dropped.
                        if let Error::TofuMismatch { host, .. } = e {
                            known_hosts.lock().unwrap().note_mismatch(host.as_str());
                        }
                    })
                })?;
                Ok(ActiveChain::Bitcoin(BitcoinChain::new(params, electrum)))
            }
            ChainId::Ethereum | ChainId::BscMainnet => {
                let params = eth_network_params(id);
                let chain_cfg = config.chains.get(&id).cloned().unwrap_or_default();
                let tokens = chain_cfg.tokens.clone();
                let endpoints: Vec<&Endpoint> = chain_cfg
                    .endpoints
                    .iter()
                    .filter(|ep| matches!(ep, Endpoint::JsonRpc { .. }))
                    .collect();
                let rpc = try_endpoints("JsonRpc", id, &endpoints, cancel, |ep| {
                    let url = match ep {
                        Endpoint::JsonRpc { url } => url.clone(),
                        _ => unreachable!(),
                    };
                    let client = match proxy {
                        Some(p) => EthRpcClient::with_socks5(url, p)?,
                        None => EthRpcClient::new(url),
                    };
                    Ok(client.with_cancel(cancel.clone()))
                })?;
                Ok(ActiveChain::Ethereum(
                    EthereumChain::new(params, rpc),
                    tokens,
                ))
            }
            ChainId::Monero => {
                let chain_cfg = config.chains.get(&id).cloned().unwrap_or_default();
                let endpoints: Vec<&Endpoint> = chain_cfg
                    .endpoints
                    .iter()
                    .filter(|ep| matches!(ep, Endpoint::Lws { .. }))
                    .collect();
                let lws = try_endpoints("Lws", id, &endpoints, cancel, |ep| {
                    let url = match ep {
                        Endpoint::Lws { url } => url.clone(),
                        _ => unreachable!(),
                    };
                    match proxy {
                        Some(p) => LwsClient::with_socks5(url, p),
                        None => Ok(LwsClient::new(url)),
                    }
                })?;
                Ok(ActiveChain::Monero(MoneroChain::new(
                    XmrNetworkParams::MAINNET,
                    Some(lws),
                    None,
                )))
            }
        }
    }

    pub fn chain_id(&self) -> ChainId {
        match self {
            ActiveChain::Bitcoin(c) => c.id(),
            ActiveChain::Ethereum(c, _) => c.id(),
            ActiveChain::Monero(c) => c.id(),
        }
    }

    pub fn derive(&self, seed: &[u8; 64], account: u32, index: u32) -> Result<Address> {
        match self {
            ActiveChain::Bitcoin(c) => c.derive(seed, account, index),
            ActiveChain::Ethereum(c, _) => c.derive(seed, account, index),
            ActiveChain::Monero(c) => c.derive(seed, account, index),
        }
    }

    pub fn balance(&self, addr: &Address) -> Result<Amount> {
        match self {
            ActiveChain::Bitcoin(c) => c.balance(addr),
            ActiveChain::Ethereum(c, _) => c.balance(addr),
            ActiveChain::Monero(c) => c.balance(addr),
        }
    }

    /// Read ERC-20/BEP-20 token balances for the given address using the
    /// token list from the chain's config. Serial RPC calls — no parallelism.
    /// Returns an empty vec for non-EVM chains.
    pub fn token_balances(&self, addr: &Address) -> Vec<(TokenSpec, Result<u128>)> {
        match self {
            ActiveChain::Ethereum(c, tokens) => c.token_balances(addr, tokens),
            ActiveChain::Bitcoin(_) | ActiveChain::Monero(_) => Vec::new(),
        }
    }

    pub fn estimate_fee(&self, target_blocks: u32) -> Result<FeeRate> {
        match self {
            ActiveChain::Bitcoin(c) => c.estimate_fee(target_blocks),
            ActiveChain::Ethereum(c, _) => c.estimate_fee(target_blocks),
            ActiveChain::Monero(c) => c.estimate_fee(target_blocks),
        }
    }

    pub fn build_send(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        opts: SendOpts,
        known: Option<&WalletScan>,
    ) -> Result<(PreparedSend, Summary)> {
        let chain = self.chain_id();
        match self {
            ActiveChain::Bitcoin(c) => {
                let built = c.build_tx_multi_source(
                    seed,
                    account,
                    params,
                    opts.rbf,
                    opts.gap_limit,
                    known,
                )?;
                let amount = params.amount.atoms();
                let fee = u128::from(built.fee_sats);
                let tenths = fee * 10 / u128::from(built.vsize.max(1));

                let unconfirmed = built.utxos.iter().filter(|u| u.height <= 0).count();
                let mut coins = format!("{} spent", built.utxos.len());
                if unconfirmed > 0 {
                    coins.push_str(&format!(", {unconfirmed} of them unconfirmed"));
                }
                let change = if built.change_sats > 0 {
                    let change = coin_amount(built.change_sats.into(), chain);
                    format!("{change} back to {}", built.change_address)
                } else {
                    "none".into()
                };
                let mut notes = vec![("Coins", coins), ("Change", change)];
                if opts.rbf {
                    notes.push(("RBF", "replaceable".into()));
                }

                let summary = Summary {
                    amount,
                    fee,
                    fee_is_ceiling: false,
                    left: u128::from(built.spendable_sats)
                        .saturating_sub(amount)
                        .saturating_sub(fee),
                    rate: format!(
                        "{}.{} sat/vB, about {} vB",
                        tenths / 10,
                        tenths % 10,
                        built.vsize
                    ),
                    notes,
                };
                let prepared = PreparedSend::Bitcoin {
                    utxos: built.utxos,
                    hints: built.hints,
                    change_sats: built.change_sats,
                    rbf: opts.rbf,
                };
                Ok((prepared, summary))
            }
            ActiveChain::Ethereum(c, _) => {
                let unsigned = c.build_tx(params.clone())?;
                let tx = unsigned_fields(&unsigned)?;
                let balance = c.balance(&params.from)?.atoms();
                let fee = u128::from(tx.max_fee_per_gas) * u128::from(tx.gas_limit);
                let left = balance
                    .checked_sub(tx.value_wei)
                    .and_then(|rest| rest.checked_sub(fee))
                    .ok_or_else(|| {
                        Error::Chain(format!(
                            "account {account} holds {}, too little for the amount and a fee \
                             of up to {}; not sending",
                            coin_amount(balance, chain),
                            coin_amount(fee, chain)
                        ))
                    })?;
                let gwei = |wei: u64| format_token(wei.into(), 9, "gwei");
                let from = format!("{} (account {account})", params.from.as_str());
                let summary = Summary {
                    amount: tx.value_wei,
                    fee,
                    fee_is_ceiling: true,
                    left,
                    rate: format!(
                        "at most {} per gas, priority {}",
                        gwei(tx.max_fee_per_gas),
                        gwei(tx.max_priority_fee_per_gas)
                    ),
                    notes: vec![
                        ("From", from),
                        ("Gas limit", tx.gas_limit.to_string()),
                        ("Nonce", tx.nonce.to_string()),
                    ],
                };
                Ok((PreparedSend::Ethereum { unsigned }, summary))
            }
            ActiveChain::Monero(_) => {
                Err(Error::Chain("Monero send not implemented (post-v1)".into()))
            }
        }
    }

    pub fn sign_and_broadcast(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        prepared: PreparedSend,
    ) -> Result<TxId> {
        let signed = self.sign_only(seed, account, params, prepared)?;
        self.broadcast_only(signed)
    }

    /// Sign the prepared transaction **without** broadcasting. Pure-local
    /// (no network); intended to be paired with one or more
    /// [`broadcast_only`](Self::broadcast_only) calls so a failed broadcast
    /// can be retried against a different endpoint without re-signing.
    pub fn sign_only(
        &self,
        seed: &[u8; 64],
        account: u32,
        params: &SendParams,
        prepared: PreparedSend,
    ) -> Result<SignedTx> {
        match (self, prepared) {
            (
                ActiveChain::Bitcoin(c),
                PreparedSend::Bitcoin {
                    utxos,
                    hints,
                    change_sats,
                    rbf,
                },
            ) => c.sign_multi_source(seed, account, params, rbf, &hints, &utxos, change_sats),
            (ActiveChain::Ethereum(c, _), PreparedSend::Ethereum { unsigned }) => {
                let key = c.derive_private_key(seed, account, 0, 0)?;
                c.sign(unsigned, &key)
            }
            _ => Err(Error::Chain("send-prepared/chain mismatch".into())),
        }
    }

    /// The id of a signed transaction, from its own bytes.
    pub fn tx_id(&self, signed: &SignedTx) -> Result<TxId> {
        match self {
            ActiveChain::Bitcoin(_) => BitcoinChain::tx_id(signed),
            ActiveChain::Ethereum(_, _) => Ok(EthereumChain::tx_id(signed)),
            ActiveChain::Monero(_) => Err(Error::Chain("Monero send not implemented".into())),
        }
    }

    /// Broadcast a previously-signed transaction. Independent from
    /// [`sign_only`](Self::sign_only) so a transient network failure here
    /// can be retried against a different endpoint with the same signed
    /// bytes (no re-signing needed; the transaction is final once signed).
    pub fn broadcast_only(&self, signed: SignedTx) -> Result<TxId> {
        match self {
            ActiveChain::Bitcoin(c) => c.broadcast(signed),
            ActiveChain::Ethereum(c, _) => c.broadcast(signed),
            ActiveChain::Monero(_) => Err(Error::Chain(
                "broadcast not implemented for Monero (LWS path)".into(),
            )),
        }
    }
}

/// `atoms` of `chain`'s smallest unit in whole coins, with every decimal.
pub(crate) fn coin_amount(atoms: u128, chain: ChainId) -> String {
    // No chain has more decimals than fit.
    format_token(atoms, chain.decimals() as u8, chain.ticker())
}

/// BIP-44-style derivation path for `(account, index)` on the external chain
/// (change=0). Bitcoin family uses the chain's send purpose; EVM and Monero are
/// pinned at BIP-44.
pub fn derivation_path(id: ChainId, account: u32, index: u32) -> String {
    let purpose = match id {
        ChainId::Ethereum | ChainId::BscMainnet | ChainId::Monero => 44,
        _ => BitcoinChain::default_send_purpose(id).number(),
    };
    format!("m/{purpose}'/{}'/{account}'/0/{index}", id.slip44())
}

/// What a scan is given of the wallet: public keys and addresses alone. It runs
/// on past a lock, so nothing here can spend, and no seed or private key goes to
/// its thread.
pub(crate) enum ScanKeys {
    /// The Bitcoin family: the account's public key.
    Bitcoin(AccountPublicKey),
    /// Ethereum and BNB Smart Chain: the addresses of the accounts.
    Ethereum(Vec<String>),
    Monero(Address),
}

impl ScanKeys {
    /// The keys for a scan of `id`, of the account hodl sends from.
    pub(crate) fn derive(id: ChainId, seed: &[u8; 64], gap_limit: u32) -> Result<Self> {
        Ok(match id {
            ChainId::Ethereum | ChainId::BscMainnet => {
                Self::Ethereum(EthereumChain::scan_addresses(seed, gap_limit)?)
            }
            ChainId::Monero => Self::Monero(first_address(id, seed)?),
            _ => {
                let purpose = BitcoinChain::default_send_purpose(id);
                let params = btc_network_params(id);
                Self::Bitcoin(AccountPublicKey::derive(seed, purpose, &params, 0)?)
            }
        })
    }
}

/// The first receive address of `id`'s first account. No server is asked.
pub fn first_address(id: ChainId, seed: &[u8; 64]) -> Result<Address> {
    let address = match id {
        ChainId::Ethereum | ChainId::BscMainnet => {
            hodl_chain_ethereum::derive::derive_address(seed, 0, 0)?
        }
        ChainId::Monero => {
            return MoneroChain::new(XmrNetworkParams::MAINNET, None, None).derive(seed, 0, 0);
        }
        _ => {
            let purpose = BitcoinChain::default_send_purpose(id);
            let params = btc_network_params(id);
            hodl_chain_bitcoin::derive::derive_address(seed, purpose, &params, 0, 0, 0)?
        }
    };
    Ok(Address::new(address, id))
}

fn btc_network_params(id: ChainId) -> BtcNetworkParams {
    match id {
        ChainId::Bitcoin => BtcNetworkParams::BITCOIN_MAINNET,
        ChainId::BitcoinTestnet => BtcNetworkParams::BITCOIN_TESTNET,
        ChainId::Litecoin => BtcNetworkParams::LITECOIN_MAINNET,
        ChainId::Dogecoin => BtcNetworkParams::DOGECOIN_MAINNET,
        ChainId::BitcoinCash => BtcNetworkParams::BITCOIN_CASH_MAINNET,
        ChainId::Navio => BtcNetworkParams::NAVIO_MAINNET,
        _ => unreachable!("non-Bitcoin chain passed to btc_network_params"),
    }
}

fn eth_network_params(id: ChainId) -> EthNetworkParams {
    match id {
        ChainId::Ethereum => EthNetworkParams::ETHEREUM_MAINNET,
        ChainId::BscMainnet => EthNetworkParams::BSC_MAINNET,
        _ => unreachable!("non-Ethereum chain passed to eth_network_params"),
    }
}

/// Try a list of endpoints in random order, returning the first successful
/// connection. Each endpoint is tried at most once per call; tracks failures
/// implicitly by removing tried endpoints from the rotation. Returns the last
/// error if every endpoint failed, or an empty-list error if `endpoints` is
/// empty.
///
/// Random order distributes load across the curated server list and avoids
/// thundering-herd against the first endpoint after a config reload.
///
/// A certificate mismatch is returned over any other error: it is the one the
/// user is asked about.
fn try_endpoints<T, F>(
    kind: &'static str,
    chain: ChainId,
    endpoints: &[&Endpoint],
    cancel: &Cancel,
    mut connect: F,
) -> Result<T>
where
    F: FnMut(&Endpoint) -> Result<T>,
{
    if endpoints.is_empty() {
        return Err(Error::Endpoint(format!(
            "no {kind} endpoint configured for {}",
            chain.display_name()
        )));
    }

    let mut order: Vec<usize> = (0..endpoints.len()).collect();
    order.shuffle(&mut rand::rng());

    let mut last_err: Option<Error> = None;
    for i in order {
        let ep = endpoints[i];
        cancel.check()?;
        match connect(ep) {
            Ok(client) => return Ok(client),
            Err(e) => {
                let host = url_host(endpoint_url(ep));
                tracing::warn!("{kind} connect failed for {host}: {e}");
                if !matches!(last_err, Some(Error::TofuMismatch { .. })) {
                    last_err = Some(e);
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        Error::Endpoint(format!(
            "all {kind} endpoints failed for {}",
            chain.display_name()
        ))
    }))
}

fn endpoint_url(endpoint: &Endpoint) -> &str {
    match endpoint {
        Endpoint::Electrum { url, .. } | Endpoint::JsonRpc { url } | Endpoint::Lws { url } => url,
    }
}

/// Keep what a handshake showed: pin a first certificate, and drop the warning
/// of a server that shows its pinned one again.
fn record_pin(
    known_hosts: &Mutex<KnownHosts>,
    data_root: &Path,
    host_port: String,
    pin: Pin,
) -> Result<()> {
    match pin {
        Pin::FirstUse(presented) => pin_first_use(known_hosts, data_root, host_port, presented),
        Pin::Matched => {
            let mut known_hosts = known_hosts.lock().unwrap_or_else(PoisonError::into_inner);
            known_hosts.clear_mismatch(&host_port);
            Ok(())
        }
    }
}

/// Pin the certificate a first connection was shown. If another one is pinned
/// for the server by now, the connection must not be used.
fn pin_first_use(
    known_hosts: &Mutex<KnownHosts>,
    data_root: &Path,
    host_port: String,
    presented: String,
) -> Result<()> {
    let mut pins = known_hosts.lock().unwrap();
    if let Err(e) = pins.pin(data_root, &host_port, &presented, false) {
        tracing::warn!("failed to save known_hosts.toml: {e}");
    }
    match pins.get(&host_port) {
        Some(pinned) if pinned != presented => Err(Error::TofuMismatch {
            pinned: pinned.to_string(),
            host: host_port,
            presented,
        }),
        _ => Ok(()),
    }
}

/// Connect to an Electrum server from a URL like `ssl://host:60002` (or
/// `tls://`) or `tcp://host:50001`; any other scheme is refused. Routes through
/// SOCKS5 if `proxy` is `Some("socks5://…")`.
///
/// For TLS connections, TOFU cert pinning is enforced via `known_hosts`. On a
/// fresh first-connect the server's leaf cert fingerprint is recorded in
/// `known_hosts` and persisted to `<data_root>/known_hosts.toml`. On
/// subsequent connects the fingerprint must match the pinned value or the
/// connection is refused with `Error::TofuMismatch`.
pub fn electrum_connect(
    endpoint: &Endpoint,
    proxy: Option<&str>,
    known_hosts: &Arc<Mutex<KnownHosts>>,
    data_root: &Path,
    cancel: &Cancel,
) -> Result<ElectrumClient> {
    let url = match endpoint {
        Endpoint::Electrum { url, .. } => url.as_str(),
        _ => return Err(Error::Endpoint("expected an Electrum endpoint".into())),
    };
    let shown = url_host(url);

    let (_, rest) = url
        .split_once("://")
        .ok_or_else(|| Error::Network(format!("invalid Electrum URL (missing scheme): {shown}")))?;
    // What precedes an `@` would be taken for the host, and printed with it.
    // The URL is not quoted: it holds a password.
    if rest.contains('@') {
        return Err(Error::Network(
            "invalid Electrum URL: it cannot carry a user name or password".into(),
        ));
    }
    let (host, port_str) = rest
        .rsplit_once(':')
        .ok_or_else(|| Error::Network(format!("invalid Electrum URL (missing port): {shown}")))?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| Error::Network(format!("invalid port in Electrum URL: {shown}")))?;

    let tls = electrum_url_tls(url)
        .ok_or_else(|| Error::Network(format!("unknown scheme in Electrum URL: {shown}")))?;

    let mut client = match (tls, proxy) {
        (true, Some(p)) => {
            let host_port = format!("{host}:{port}");
            let pinned = known_hosts
                .lock()
                .unwrap()
                .get(&host_port)
                .map(str::to_owned);
            let (client, pin) = ElectrumClient::connect_tls_via_socks5(host, port, p, pinned)?;
            record_pin(known_hosts, data_root, host_port, pin)?;
            client
        }
        (true, None) => {
            let host_port = format!("{host}:{port}");
            let pinned = known_hosts
                .lock()
                .unwrap()
                .get(&host_port)
                .map(str::to_owned);
            let (client, pin) = ElectrumClient::connect_tls(host, port, pinned)?;
            record_pin(known_hosts, data_root, host_port, pin)?;
            client
        }
        (false, Some(p)) => ElectrumClient::connect_tcp_via_socks5(host, port, p)?,
        (false, None) => ElectrumClient::connect_tcp(host, port)?,
    }
    .with_cancel(cancel.clone());

    // Negotiate protocol 1.4 explicitly. Without this the nav-io electrumx
    // fork defaults to ambient (1.5-style) responses that don't match our
    // flat-array deserialisation for blockchain.scripthash.get_history.
    // nav-io/navio-electrum pins "1.4" for its own mainnet server too.
    let (server_id, _proto) = client.server_version("hodl", "1.4")?;
    tracing::debug!("electrum connected: {shown} → {server_id}");

    Ok(client)
}

/// The TLS server the Bitcoin crate tests its pinning against.
#[cfg(test)]
#[path = "../../hodl-chain-bitcoin/src/electrum/test_server.rs"]
mod tls_server;

#[cfg(test)]
mod tests {
    use super::*;
    use hodl_config::{
        ChainConfig,
        Config,
        Endpoint,
        KnownHosts,
        LockConfig,
        TorConfig,
    };
    use std::collections::HashMap;
    use std::io::{
        BufRead,
        Write,
    };

    fn config_with_endpoint(chain: ChainId, endpoint: Endpoint) -> Config {
        let mut chains = HashMap::new();
        chains.insert(
            chain,
            ChainConfig {
                endpoints: vec![endpoint],
                gap_limit: 20,
                tokens: Vec::new(),
            },
        );
        Config {
            chains,
            tor: TorConfig::default(),
            lock: LockConfig::default(),
            kdf: Default::default(),
            ui: Default::default(),
        }
    }

    fn empty_known_hosts() -> Arc<Mutex<KnownHosts>> {
        Arc::new(Mutex::new(KnownHosts::default()))
    }

    #[test]
    fn from_chain_id_picks_btc_for_bitcoin() {
        // A real Electrum connect would fail — we're testing the factory
        // dispatch logic only. Since `from_chain_id` connects eagerly, we
        // verify it attempts the right path by checking the error message
        // comes from the network stack (not from "no endpoint configured").
        let cfg = config_with_endpoint(
            ChainId::Bitcoin,
            Endpoint::Electrum {
                url: "tcp://127.0.0.1:19999".into(),
                tls: false,
            },
        );
        let kh = empty_known_hosts();
        let tmp = tempfile::tempdir().unwrap();
        let result =
            ActiveChain::from_chain_id(ChainId::Bitcoin, &cfg, &kh, tmp.path(), &Cancel::default());
        // Either succeeds (unlikely in test env) or fails with a network
        // error — not an "endpoint" config error. That proves dispatch ran.
        match &result {
            Ok(ac) => assert!(matches!(ac, ActiveChain::Bitcoin(_))),
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    !msg.contains("no Electrum endpoint"),
                    "factory should not fail on missing endpoint; got: {msg}"
                );
            }
        }
    }

    #[test]
    fn from_chain_id_picks_eth_for_ethereum() {
        // JsonRpc connects lazily (no actual TCP dial in constructor), so this
        // succeeds and we can assert the variant.
        let cfg = config_with_endpoint(
            ChainId::Ethereum,
            Endpoint::JsonRpc {
                url: "http://127.0.0.1:18545".into(),
            },
        );
        let kh = empty_known_hosts();
        let tmp = tempfile::tempdir().unwrap();
        let result = ActiveChain::from_chain_id(
            ChainId::Ethereum,
            &cfg,
            &kh,
            tmp.path(),
            &Cancel::default(),
        );
        assert!(
            matches!(result, Ok(ActiveChain::Ethereum(_, _))),
            "expected Ok(Ethereum)"
        );
    }

    /// A plain Electrum server for any number of connections, answering the
    /// handshake of each, and its port.
    fn good_electrum_server() -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let mut tcp = tcp.unwrap();
                let mut request = String::new();
                std::io::BufReader::new(&tcp)
                    .read_line(&mut request)
                    .unwrap();
                tcp.write_all(b"{\"id\":1,\"result\":[\"good\",\"1.4\"]}\n")
                    .unwrap();
            }
        });
        port
    }

    #[test]
    fn a_mismatch_is_shown_when_another_server_connects() {
        let tmp = tempfile::tempdir().unwrap();
        let cert = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a-v3.cert.pem");
        let key = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a.key.pem");
        let renewed = format!(
            "127.0.0.1:{}",
            tls_server::serve(cert, key, &rustls::version::TLS13)
        );
        let good = format!("tcp://127.0.0.1:{}", good_electrum_server());
        let mut config = config_with_endpoint(
            ChainId::Bitcoin,
            Endpoint::Electrum {
                url: format!("ssl://{renewed}"),
                tls: true,
            },
        );
        let chain = config.chains.get_mut(&ChainId::Bitcoin).unwrap();
        chain.endpoints.push(Endpoint::Electrum {
            url: good,
            tls: false,
        });
        let known_hosts = empty_known_hosts();
        known_hosts.lock().unwrap().insert(renewed.as_str(), "aa");

        // The order of the servers is random: connect until the one with
        // another certificate has been tried.
        for _ in 0..64 {
            let cancel = Cancel::default();
            let connected = ActiveChain::from_chain_id(
                ChainId::Bitcoin,
                &config,
                &known_hosts,
                tmp.path(),
                &cancel,
            );
            assert!(connected.is_ok(), "the good server connects");
            if known_hosts.lock().unwrap().mismatched().count() > 0 {
                break;
            }
        }

        let mut state = crate::account::AccountState::new(
            tmp.path().to_path_buf(),
            config,
            Arc::clone(&known_hosts),
        );
        let backend = ratatui::backend::TestBackend::new(200, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::account::draw(f, area, &mut state);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let shown: String = buffer.content().iter().map(|c| c.symbol()).collect();
        let warning = format!("Certificate changed, so not used: {renewed}");
        assert!(shown.contains(&warning), "{shown}");
    }

    #[test]
    fn a_server_that_shows_its_pinned_certificate_again_is_not_warned_of() {
        let tmp = tempfile::tempdir().unwrap();
        let key = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a.key.pem");
        // A first server, to learn the fingerprint of the test certificate.
        let (first, known_hosts, _) = connect_to_test_server(key, None, tmp.path());
        let pinned = known_hosts.lock().unwrap().get(&first).unwrap().to_owned();

        let cert = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a-v3.cert.pem");
        let port = tls_server::serve(cert, key, &rustls::version::TLS13);
        let host_port = format!("127.0.0.1:{port}");
        let known_hosts = empty_known_hosts();
        {
            let mut held = known_hosts.lock().unwrap();
            held.insert(host_port.as_str(), pinned);
            held.note_mismatch(host_port.as_str());
        }
        let endpoint = Endpoint::Electrum {
            url: format!("ssl://{host_port}"),
            tls: true,
        };
        // The server says nothing after the handshake, so the connect fails.
        let _ = electrum_connect(
            &endpoint,
            None,
            &known_hosts,
            tmp.path(),
            &Cancel::default(),
        );
        assert_eq!(known_hosts.lock().unwrap().mismatched().count(), 0);
    }

    #[test]
    fn a_later_network_error_does_not_replace_a_mismatch() {
        let endpoint = Endpoint::Electrum {
            url: "ssl://h:1".into(),
            tls: true,
        };
        let mut tried = 0;
        let failed: Result<()> = try_endpoints(
            "Electrum",
            ChainId::Bitcoin,
            &[&endpoint, &endpoint],
            &Cancel::default(),
            |_| {
                tried += 1;
                Err(if tried == 1 {
                    Error::TofuMismatch {
                        host: "h:1".into(),
                        pinned: "aa".into(),
                        presented: "bb".into(),
                    }
                } else {
                    Error::Network("down".into())
                })
            },
        );
        assert_eq!(tried, 2);
        assert!(
            matches!(failed, Err(Error::TofuMismatch { .. })),
            "{failed:?}"
        );
    }

    #[test]
    fn a_server_that_differs_from_the_pin_in_the_file_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let mut other = KnownHosts::default();
        other.insert("h:1", "aa");
        other.save(tmp.path()).unwrap();
        let kh = empty_known_hosts();
        let refused = pin_first_use(&kh, tmp.path(), "h:1".into(), "bb".into());
        assert!(
            matches!(&refused, Err(Error::TofuMismatch { pinned, .. }) if pinned == "aa"),
            "{refused:?}"
        );
        assert!(pin_first_use(&kh, tmp.path(), "h:1".into(), "aa".into()).is_ok());
        assert!(pin_first_use(&kh, tmp.path(), "i:1".into(), "bb".into()).is_ok());
    }

    /// What `electrum_connect` says of a server signing with `key`.
    fn connect_to_test_server(
        key: &[u8],
        pinned: Option<&str>,
        data_root: &Path,
    ) -> (String, Arc<Mutex<KnownHosts>>, Error) {
        let cert = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a-v3.cert.pem");
        let port = tls_server::serve(cert, key, &rustls::version::TLS13);
        let host_port = format!("127.0.0.1:{port}");
        let known_hosts = empty_known_hosts();
        if let Some(pin) = pinned {
            known_hosts.lock().unwrap().insert(host_port.as_str(), pin);
        }
        let endpoint = Endpoint::Electrum {
            url: format!("ssl://{host_port}"),
            tls: true,
        };
        let connected =
            electrum_connect(&endpoint, None, &known_hosts, data_root, &Cancel::default());
        (host_port, known_hosts, connected.err().expect("refused"))
    }

    #[test]
    fn a_server_that_fails_the_handshake_is_not_pinned() {
        let tmp = tempfile::tempdir().unwrap();
        let other_key = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-b.key.pem");
        let (host_port, known_hosts, refused) = connect_to_test_server(other_key, None, tmp.path());
        assert!(refused.to_string().contains("BadSignature"), "{refused}");
        assert_eq!(known_hosts.lock().unwrap().get(&host_port), None);
        assert!(!KnownHosts::default_path(tmp.path()).exists());
    }

    #[test]
    fn a_renewed_certificate_reaches_the_prompt_as_a_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let key = include_bytes!("../../hodl-chain-bitcoin/testdata/test-only-a.key.pem");
        let (_, _, refused) = connect_to_test_server(key, Some("aa"), tmp.path());
        let classified = crate::retry::classify(ChainId::Bitcoin, "connect", refused);
        assert!(matches!(
            classified,
            crate::retry::AttemptResult::TofuMismatch { .. }
        ));
    }

    #[test]
    fn an_electrum_url_with_a_password_is_refused_without_showing_it() {
        let tmp = tempfile::tempdir().unwrap();
        for url in [
            "ssl://user:SECRET@127.0.0.1:1",
            "tcp://user:SE/CRET@127.0.0.1:1",
        ] {
            let endpoint = Endpoint::Electrum {
                url: url.into(),
                tls: false,
            };
            let refused = electrum_connect(
                &endpoint,
                None,
                &empty_known_hosts(),
                tmp.path(),
                &Cancel::default(),
            );
            let message = refused.err().expect(url).to_string();
            assert!(message.contains("user name or password"), "{message}");
            assert!(!message.contains("CRET"), "{message}");
        }
    }

    #[test]
    fn an_unknown_scheme_is_not_taken_for_plain_text() {
        let tmp = tempfile::tempdir().unwrap();
        for url in ["SSL://127.0.0.1:1", "sll://127.0.0.1:1"] {
            let endpoint = Endpoint::Electrum {
                url: url.into(),
                tls: true,
            };
            let refused = electrum_connect(
                &endpoint,
                None,
                &empty_known_hosts(),
                tmp.path(),
                &Cancel::default(),
            );
            let message = refused.err().expect(url).to_string();
            assert!(message.contains("unknown scheme"), "{message}");
        }
    }

    #[test]
    fn a_url_is_shown_as_its_host_alone() {
        for (url, host) in [
            ("https://mainnet.example/v3/KEY", "mainnet.example"),
            ("http://user:KEY@node:8545?apikey=KEY", "node:8545"),
            ("ssl://electrum.example:50002", "electrum.example:50002"),
            ("node.example/KEY", "node.example"),
        ] {
            assert_eq!(url_host(url), host);
        }
    }

    #[test]
    fn monero_is_built_with_the_tor_proxy() {
        let mut cfg = config_with_endpoint(
            ChainId::Monero,
            Endpoint::Lws {
                url: "http://127.0.0.1:1".into(),
            },
        );
        cfg.tor = TorConfig {
            enabled: true,
            socks5: "socks4://127.0.0.1:9050".into(),
        };
        let tmp = tempfile::tempdir().unwrap();
        let kh = empty_known_hosts();
        let built =
            ActiveChain::from_chain_id(ChainId::Monero, &cfg, &kh, tmp.path(), &Cancel::default());
        assert!(built.is_err(), "the proxy was not looked at");
    }

    #[test]
    fn from_chain_id_errors_when_no_endpoint() {
        // Empty config for Bitcoin: should error with the chain name.
        let cfg = config_with_endpoint(
            ChainId::Ethereum,
            Endpoint::JsonRpc {
                url: "http://127.0.0.1:18545".into(),
            },
        );
        // Ask for Bitcoin which has no endpoint in this config.
        let kh = empty_known_hosts();
        let tmp = tempfile::tempdir().unwrap();
        let result =
            ActiveChain::from_chain_id(ChainId::Bitcoin, &cfg, &kh, tmp.path(), &Cancel::default());
        assert!(
            result.is_err(),
            "expected error for missing Bitcoin endpoint"
        );
        let err = match result {
            Err(e) => e,
            Ok(_) => panic!("expected error"),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("Bitcoin") || msg.contains("Electrum"),
            "error should mention chain or endpoint type: {msg}"
        );
    }
}
