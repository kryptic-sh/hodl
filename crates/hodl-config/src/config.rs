//! Config structs and TOML loader.

use std::collections::HashMap;
use std::fmt;
use std::path::{
    Path,
    PathBuf,
};

use serde::de::value::MapAccessDeserializer;
use serde::de::{
    Error as _,
    MapAccess,
    Visitor,
};
use serde::{
    Deserialize,
    Serialize,
};

use hodl_core::ChainId;
use hodl_core::proxy::parse_socks5_url;

use crate::error::ConfigError;
use crate::file::load_toml;

/// Endpoint variant for a chain backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Endpoint {
    Electrum { url: String, tls: bool },
    JsonRpc { url: String },
    Lws { url: String },
}

/// Whether an Electrum URL of this scheme is for TLS: `None` for a scheme hodl
/// does not know, which must not be taken for plain text.
pub fn electrum_url_tls(url: &str) -> Option<bool> {
    match url.split_once("://")?.0 {
        "ssl" | "tls" => Some(true),
        "tcp" => Some(false),
        _ => None,
    }
}

/// An endpoint table as written. A derived, internally tagged [`Endpoint`]
/// would buffer it, and an error would lose the line of the key at fault.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEndpoint {
    kind: EndpointKind,
    url: String,
    tls: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum EndpointKind {
    Electrum,
    JsonRpc,
    Lws,
}

impl<'de> Deserialize<'de> for Endpoint {
    fn deserialize<D>(de: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        de.deserialize_map(EndpointVisitor)
    }
}

/// The checks across keys run inside `visit_map`, where `toml` still knows
/// which table failed them.
struct EndpointVisitor;

impl<'de> Visitor<'de> for EndpointVisitor {
    type Value = Endpoint;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an endpoint table")
    }

    fn visit_map<A>(self, map: A) -> Result<Endpoint, A::Error>
    where
        A: MapAccess<'de>,
    {
        let raw = RawEndpoint::deserialize(MapAccessDeserializer::new(map))?;
        let url = raw.url;
        match (raw.kind, raw.tls) {
            (EndpointKind::Electrum, Some(tls)) => match electrum_url_tls(&url) {
                Some(of_url) if of_url == tls => Ok(Endpoint::Electrum { url, tls }),
                Some(_) => Err(A::Error::custom(format!(
                    "`tls = {tls}` does not agree with the url: `ssl://` and `tls://` use TLS, \
                     `tcp://` does not"
                ))),
                None => Err(A::Error::custom(
                    "an electrum url starts with `ssl://` or `tls://` (TLS) or `tcp://` \
                     (plain text), in lower case",
                )),
            },
            (EndpointKind::Electrum, None) => Err(A::Error::missing_field("tls")),
            (EndpointKind::JsonRpc, None) => Ok(Endpoint::JsonRpc { url }),
            (EndpointKind::Lws, None) => Ok(Endpoint::Lws { url }),
            (_, Some(_)) => Err(A::Error::custom(
                "unknown field `tls`: only an electrum endpoint takes it",
            )),
        }
    }
}

/// ERC-20 / BEP-20 token specification for per-chain balance reads.
///
/// Configure under `[[chains.ethereum.tokens]]` or
/// `[[chains.bsc-mainnet.tokens]]` in `~/.config/hodl/config.toml`.
///
/// ```toml
/// [[chains.ethereum.tokens]]
/// address  = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
/// symbol   = "USDC"
/// decimals = 6
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenSpec {
    /// Lower-case `0x…` 40-hex-char contract address.
    pub address: String,
    /// Display symbol (e.g. "USDC", "USDT", "DAI").
    pub symbol: String,
    /// Decimal places (USDC=6, DAI=18, etc.).
    pub decimals: u8,
}

/// Per-chain configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainConfig {
    #[serde(default)]
    pub endpoints: Vec<Endpoint>,
    #[serde(default = "default_gap_limit")]
    pub gap_limit: u32,
    /// ERC-20 / BEP-20 token contracts to track. Defaults to empty (no tokens).
    /// Absent key in TOML deserialises as empty vec — existing configs are unaffected.
    #[serde(default)]
    pub tokens: Vec<TokenSpec>,
}

impl Default for ChainConfig {
    fn default() -> Self {
        ChainConfig {
            endpoints: Vec::new(),
            gap_limit: default_gap_limit(),
            tokens: Vec::new(),
        }
    }
}

fn default_gap_limit() -> u32 {
    20
}

/// Tor proxy config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTor")]
pub struct TorConfig {
    pub enabled: bool,
    pub socks5: String,
}

/// A `[tor]` table as written, before the check across its keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTor {
    enabled: bool,
    #[serde(default = "default_socks5", deserialize_with = "deserialize_socks5")]
    socks5: String,
}

impl TryFrom<RawTor> for TorConfig {
    type Error = hodl_core::Error;

    fn try_from(RawTor { enabled, socks5 }: RawTor) -> Result<Self, Self::Error> {
        if enabled {
            parse_socks5_url(&socks5)?;
        }
        Ok(TorConfig { enabled, socks5 })
    }
}

/// Refuse a proxy hodl cannot use: a file that names one stops the start
/// instead of every connection failing later. An empty value names none, and
/// [`TorConfig`] refuses it when Tor is on.
fn deserialize_socks5<'de, D>(de: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let url = String::deserialize(de)?;
    if !url.is_empty() {
        parse_socks5_url(&url).map_err(D::Error::custom)?;
    }
    Ok(url)
}

/// Tor's own SOCKS port.
fn default_socks5() -> String {
    "socks5://127.0.0.1:9050".to_string()
}

impl Default for TorConfig {
    fn default() -> Self {
        TorConfig {
            enabled: false,
            socks5: default_socks5(),
        }
    }
}

/// Idle auto-lock config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockConfig {
    pub idle_timeout_secs: u64,
}

impl Default for LockConfig {
    fn default() -> Self {
        LockConfig {
            idle_timeout_secs: 300,
        }
    }
}

/// UI behaviour config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    /// Show the splash animation at TUI launch. Default: true.
    pub splash: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig { splash: true }
    }
}

/// Argon2id parameter preset.
///
/// | Preset   | m (MiB) | t | p |
/// |----------|---------|---|---|
/// | Default  | 64      | 3 | 1 |
/// | Hardened | 256     | 4 | 1 |
/// | Paranoid | 1024    | 6 | 1 |
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KdfPreset {
    #[default]
    Default,
    Hardened,
    Paranoid,
}

/// Top-level hodl config.
///
/// `Config::default()` populates `chains` with curated public Electrum
/// endpoints for the BTC family (BTC mainnet + testnet, BCH, LTC, DOGE,
/// Navio). The wallet still does not phone home on its own — it only contacts
/// these servers when the user opens the accounts / receive / send screens.
/// EVM (ETH/BSC) and Monero have no built-in defaults: EVM JSON-RPC needs
/// per-user API keys (Infura/Alchemy/etc.), and Monero LWS leaks the view
/// key to the operator so the privacy-conservative default is "self-host".
///
/// ## Override semantics
///
/// User overrides are **per-chain key**, not per-endpoint. If the user's
/// `config.toml` is missing a `[chains.X]` block for some chain `X`, the
/// curated default endpoint list for `X` is used. If the user provides a
/// `[chains.X]` block — even an empty one — it fully replaces the default
/// for that chain. Other chains keep their defaults independently.
///
/// Example: writing only `[chains.bitcoin] endpoints = [...]` keeps DOGE,
/// LTC, BCH, Navio, and BTC-testnet on their defaults; only BTC is replaced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, deserialize_with = "deserialize_chains")]
    pub chains: HashMap<ChainId, ChainConfig>,
    #[serde(default)]
    pub tor: TorConfig,
    #[serde(default)]
    pub lock: LockConfig,
    #[serde(default)]
    pub kdf: KdfPreset,
    #[serde(default)]
    pub ui: UiConfig,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            chains: default_chains(),
            tor: TorConfig::default(),
            lock: LockConfig::default(),
            kdf: KdfPreset::default(),
            ui: UiConfig::default(),
        }
    }
}

/// Curated public-Electrum endpoint defaults. All TLS. Sourced from
/// `1209k.com/bitcoin-eye` reliability monitor on 2026-05-04.
///
/// Policy: do not curate down endpoints out on first smoke alert.
/// `try_endpoints` (electrum.rs) handles failover; defaults stay until
/// sustained downtime + curated replacement. See hodl#19.
fn default_chains() -> HashMap<ChainId, ChainConfig> {
    use Endpoint::Electrum;

    fn cc(endpoints: Vec<Endpoint>) -> ChainConfig {
        ChainConfig {
            endpoints,
            gap_limit: default_gap_limit(),
            tokens: Vec::new(),
        }
    }
    fn ssl(host: &str, port: u16) -> Endpoint {
        Electrum {
            url: format!("ssl://{host}:{port}"),
            tls: true,
        }
    }

    let mut m = HashMap::new();
    m.insert(
        ChainId::Bitcoin,
        cc(vec![
            ssl("electrum.blockstream.info", 50002),
            ssl("electrum.bullbitcoin.com", 50002),
            ssl("electrum.acinq.co", 50002),
            ssl("electrum.bitaroo.net", 50002),
            ssl("electrum.emzy.de", 50002),
        ]),
    );
    m.insert(
        ChainId::BitcoinTestnet,
        cc(vec![
            ssl("testnet.aranguren.org", 51002),
            ssl("electrum.blockstream.info", 60002),
            ssl("ax101.blockeng.ch", 60002),
        ]),
    );
    m.insert(
        ChainId::Litecoin,
        cc(vec![
            ssl("electrum1.cipig.net", 20063),
            ssl("electrum2.cipig.net", 20063),
            ssl("backup.electrum-ltc.org", 50002),
            ssl("litecoin.stackwallet.com", 20063),
        ]),
    );
    m.insert(
        ChainId::BitcoinCash,
        cc(vec![
            ssl("bch.soul-dev.com", 50002),
            ssl("electrum.imaginary.cash", 50002),
            ssl("fulcrum.aglauck.com", 50002),
            ssl("electroncash.dk", 50002),
            ssl("bch0.kister.net", 50002),
        ]),
    );
    m.insert(
        ChainId::Dogecoin,
        cc(vec![
            ssl("dogecoin.stackwallet.com", 50022),
            ssl("electrum1.cipig.net", 20060),
            ssl("electrum2.cipig.net", 20060),
            ssl("doge.aftrek.org", 50002),
        ]),
    );
    // Navio ElectrumX. nav-io/navio-electrum ships exactly one mainnet
    // server (electrum/chains/mainnet/servers.json), which lists 50002 for
    // TLS rather than the 40002 its DEFAULT_PORTS names.
    m.insert(ChainId::Navio, cc(vec![ssl("electrum.nav.io", 50002)]));
    m
}

impl Config {
    /// Resolve the default config file path via `hjkl-config`.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        hjkl_config::config_dir("hodl")
            .map(|d| d.join("config.toml"))
            .map_err(|e| ConfigError::Other(e.to_string()))
    }

    /// Load config from `path`. Returns `Config::default()` if the file does
    /// not exist, and an error if it is there and does not load. Never writes
    /// to disk.
    ///
    /// User overrides merge **per chain key** over the curated defaults: any
    /// `[chains.X]` block the user provides fully replaces the default for
    /// that chain, but other chains keep their defaults. Top-level fields
    /// (`tor`, `lock`, `kdf`) work normally — present overrides default,
    /// absent uses the default value.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let mut user: Config = load_toml(path)?;
        // Per-chain merge: any chain the user did NOT override gets its
        // curated default. Chains the user did override keep the user's
        // value, untouched.
        for (chain, default_cc) in default_chains() {
            user.chains.entry(chain).or_insert(default_cc);
        }
        Ok(user)
    }
}

/// Chain keys that named a chain hodl used to support.
///
/// A key here is dropped with a warning instead of failing the load, so a file
/// an earlier release accepted still starts hodl after the chain is gone.
/// Any key that is neither current nor listed here is still an error, so a
/// typo'd chain name is reported rather than quietly ignored.
pub(crate) const LEGACY_CHAIN_KEYS: &[&str] = &[
    // Removed in favour of `navio`. Its endpoints were NavCoin Electrum
    // servers, which do not serve the Navio chain, so the block is dropped
    // rather than carried over; `load`'s per-chain merge then supplies the
    // curated Navio default.
    "nav-coin",
    // Accepted by 0.2.0 only.
    "bitcoin-sv",
    "e-cash",
];

/// A `[chains.*]` table key: either a live chain or a retired name.
///
/// Deserializing the key through this type — rather than collecting
/// `HashMap<String, _>` and converting afterwards — is what keeps the error
/// span pointing at the offending key. `toml` attributes a failure to the
/// span it is deserializing at the time, so converting later reports whichever
/// key happened to be visited first instead of the bad one.
///
/// `Legacy` carries the name so two retired keys cannot collide in the map.
#[derive(PartialEq, Eq, Hash)]
enum ChainKey {
    Live(ChainId),
    Legacy(String),
}

impl<'de> Deserialize<'de> for ChainKey {
    fn deserialize<D>(de: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::IntoDeserializer;

        let name = String::deserialize(de)?;
        let parsed: Result<ChainId, serde::de::value::Error> =
            ChainId::deserialize(name.as_str().into_deserializer());
        match parsed {
            Ok(id) => Ok(ChainKey::Live(id)),
            Err(_) if LEGACY_CHAIN_KEYS.contains(&name.as_str()) => Ok(ChainKey::Legacy(name)),
            Err(e) => Err(D::Error::custom(e)),
        }
    }
}

/// Deserialize `[chains.*]`, dropping [`LEGACY_CHAIN_KEYS`].
fn deserialize_chains<'de, D>(de: D) -> Result<HashMap<ChainId, ChainConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: HashMap<ChainKey, ChainConfig> = HashMap::deserialize(de)?;
    let mut out = HashMap::with_capacity(raw.len());
    for (key, cc) in raw {
        match key {
            ChainKey::Live(id) => {
                out.insert(id, cc);
            }
            ChainKey::Legacy(name) => tracing::warn!(
                "config: [chains.{name}] names a chain hodl no longer supports; ignoring it"
            ),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_round_trip() {
        let cfg = Config::default();
        let toml_str = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&toml_str).expect("deserialize");
        assert_eq!(cfg, back);
    }

    #[test]
    fn defaults_populate_btc_family() {
        let cfg = Config::default();
        for chain in [
            ChainId::Bitcoin,
            ChainId::BitcoinTestnet,
            ChainId::Litecoin,
            ChainId::BitcoinCash,
            ChainId::Dogecoin,
            ChainId::Navio,
        ] {
            let cc = cfg.chains.get(&chain).expect("chain in defaults");
            assert!(
                !cc.endpoints.is_empty(),
                "{chain:?} should have at least one default endpoint"
            );
            for ep in &cc.endpoints {
                match ep {
                    Endpoint::Electrum { tls, url } => {
                        assert!(*tls, "{chain:?} default endpoint must be TLS: {url}");
                        assert!(
                            url.starts_with("ssl://"),
                            "{chain:?} url must start with ssl://: {url}"
                        );
                    }
                    other => panic!("{chain:?} default must be Electrum, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn no_default_is_a_server_whose_name_is_gone() {
        for chain in Config::default().chains.values() {
            for endpoint in &chain.endpoints {
                let listed = format!("{endpoint:?}");
                assert!(!listed.contains("electrum3.cipig.net"), "{listed}");
            }
        }
    }

    #[test]
    fn defaults_skip_evm_and_monero() {
        let cfg = Config::default();
        assert!(
            !cfg.chains.contains_key(&ChainId::Ethereum),
            "ETH must not have a default RPC (needs user API key)"
        );
        assert!(
            !cfg.chains.contains_key(&ChainId::BscMainnet),
            "BSC must not have a default RPC"
        );
        assert!(
            !cfg.chains.contains_key(&ChainId::Monero),
            "Monero must not have a default LWS endpoint (privacy)"
        );
    }

    #[test]
    fn user_override_merges_per_chain() {
        // User overrides only Bitcoin. All other BTC-family defaults must
        // survive the merge intact.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[chains.bitcoin]
gap_limit = 50

[[chains.bitcoin.endpoints]]
kind = "electrum"
url = "ssl://my-private-electrum.example:50002"
tls = true
"#,
        )
        .unwrap();

        let cfg = Config::load(&path).expect("load");

        // Bitcoin: user's value wins entirely.
        let btc = cfg.chains.get(&ChainId::Bitcoin).expect("btc");
        assert_eq!(btc.gap_limit, 50);
        assert_eq!(btc.endpoints.len(), 1);
        match &btc.endpoints[0] {
            Endpoint::Electrum { url, .. } => {
                assert!(url.contains("my-private-electrum.example"));
            }
            other => panic!("expected user's electrum endpoint, got {other:?}"),
        }

        // Other BTC-family chains: defaults preserved.
        for chain in [
            ChainId::BitcoinTestnet,
            ChainId::Litecoin,
            ChainId::BitcoinCash,
            ChainId::Dogecoin,
            ChainId::Navio,
        ] {
            let cc = cfg.chains.get(&chain).expect("default preserved");
            assert!(
                !cc.endpoints.is_empty(),
                "{chain:?} default endpoints lost during merge"
            );
        }
    }

    /// A config written before the NavCoin → Navio rename must not take the
    /// user's other settings down with it.
    #[test]
    fn legacy_chain_key_is_dropped_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[tor]
enabled = true
socks5 = "socks5://127.0.0.1:9050"

[chains.nav-coin]
gap_limit = 7

[[chains.nav-coin.endpoints]]
kind = "electrum"
url = "ssl://electrum.nav.community:40002"
tls = true

[chains.bitcoin]
gap_limit = 50

[[chains.bitcoin.endpoints]]
kind = "electrum"
url = "ssl://my-private-electrum.example:50002"
tls = true
"#,
        )
        .unwrap();

        let cfg = Config::load(&path).expect("legacy chain key must not fail the load");

        // Unrelated settings survive.
        assert!(cfg.tor.enabled, "tor setting lost to the stale chain key");
        let btc = cfg.chains.get(&ChainId::Bitcoin).expect("btc");
        assert_eq!(btc.gap_limit, 50);

        // Navio falls back to its curated default rather than inheriting the
        // dead NavCoin endpoints.
        let navio = cfg.chains.get(&ChainId::Navio).expect("navio default");
        assert_eq!(navio.gap_limit, ChainConfig::default().gap_limit);
        for ep in &navio.endpoints {
            match ep {
                Endpoint::Electrum { url, .. } => assert!(
                    !url.contains("nav.community"),
                    "Navio must not inherit NavCoin endpoints: {url}"
                ),
                other => panic!("expected Electrum endpoint, got {other:?}"),
            }
        }
    }

    #[test]
    fn sample_toml_parses() {
        let src = r#"
[chains.bitcoin-testnet]
gap_limit = 30

[[chains.bitcoin-testnet.endpoints]]
kind = "electrum"
url = "ssl://electrum.blockstream.info:60002"
tls = true
"#;
        let cfg: Config = toml::from_str(src).expect("parse");
        let chain = cfg.chains.get(&ChainId::BitcoinTestnet).expect("chain");
        assert_eq!(chain.gap_limit, 30);
        assert_eq!(chain.endpoints.len(), 1);
        assert!(matches!(
            &chain.endpoints[0],
            Endpoint::Electrum { tls: true, .. }
        ));
    }

    #[test]
    fn explicit_empty_endpoints_overrides_defaults() {
        // User writing `[chains.bitcoin] endpoints = []` is an explicit
        // "no servers for this chain" signal — the merge must NOT fall
        // back to the defaults for that chain.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[chains.bitcoin]
endpoints = []
"#,
        )
        .unwrap();
        let cfg = Config::load(&path).expect("load");
        let btc = cfg.chains.get(&ChainId::Bitcoin).expect("btc present");
        assert!(
            btc.endpoints.is_empty(),
            "explicit empty list must defeat defaults; got {:?}",
            btc.endpoints
        );
        // Other BTC-family chains keep their defaults via per-key merge.
        let doge = cfg.chains.get(&ChainId::Dogecoin).expect("doge default");
        assert!(!doge.endpoints.is_empty(), "DOGE default lost");
    }

    #[test]
    fn missing_file_returns_default() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let cfg = Config::load(&path).expect("load");
        assert_eq!(cfg, Config::default());
    }

    /// The reported line must be the bad key's own, not some other stanza's.
    ///
    /// `Config::load` turns the serde span into `ConfigError::Parse { line,
    /// col }`, so a lost span points the user at valid config. Collecting the
    /// table as `HashMap<String, _>` and converting keys afterwards does exactly
    /// that, which is why the key type carries its own `Deserialize`.
    #[test]
    fn unknown_chain_key_error_points_at_the_bad_key() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let src = "\n[tor]\nenabled = true\nsocks5 = \"socks5://127.0.0.1:9050\"\n\n[chains.bitcoin]\ngap_limit = 3\n\n[chains.not-a-real-chain]\ngap_limit = 10\n";
        std::fs::write(&path, src).unwrap();

        match Config::load(&path).expect_err("unknown chain key must fail") {
            ConfigError::Parse { line, .. } => {
                assert_eq!(line, 9, "the line must be the offending key's");
            }
            other => panic!("expected a Parse error, got {other:?}"),
        }
    }

    /// A key that is neither current nor a known legacy name is still an
    /// error — a typo must not be silently ignored.
    #[test]
    fn unknown_chain_key_errors() {
        let src = r#"
[chains.not-a-real-chain]
gap_limit = 10
"#;
        let result = toml::from_str::<Config>(src);
        assert!(
            result.is_err(),
            "expected error for unknown chain key, got Ok"
        );
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("not-a-real-chain") || msg.contains("unknown"),
            "error message should mention the bad key: {msg}"
        );
    }

    #[test]
    fn an_unknown_key_or_table_is_refused_where_it_stands() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for (src, bad_line) in [
            ("kfd = \"paranoid\"\n", 1),
            ("[torr]\nenabled = true\n", 1),
            ("[tor]\nenabled = true\nsock5 = \"x\"\n", 3),
            ("[lock]\nidle_timeout_secs = 60\nidle_timout = 1\n", 3),
            ("[ui]\nsplash = true\nsplsh = false\n", 3),
            ("[chains.bitcoin]\ngap_limt = 5\n", 2),
            // A mistake in a second endpoint.
            (
                "[[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"ssl://a:1\"\ntls = true\n\
                 [[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"ssl://b:1\"\ntls = true\nsocks = 1\n",
                9,
            ),
            // A missing `tls`: the table's header is named.
            (
                "[[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"ssl://a:1\"\ntls = true\n\
                 [[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"ssl://b:1\"\n",
                5,
            ),
            // An unknown kind: its own line.
            (
                "[[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"ssl://a:1\"\ntls = true\n\
                 [[chains.bitcoin.endpoints]]\nkind = \"electrm\"\n\
                 url = \"ssl://b:1\"\n",
                6,
            ),
            // `tls` belongs to electrum: the table's header is named.
            (
                "[[chains.ethereum.endpoints]]\nkind = \"json-rpc\"\n\
                 url = \"http://a\"\n\
                 [[chains.ethereum.endpoints]]\nkind = \"json-rpc\"\n\
                 url = \"http://b\"\ntls = true\n",
                4,
            ),
            (
                "[[chains.ethereum.tokens]]\naddress = \"0x0\"\n\
                 symbol = \"X\"\ndecimals = 6\ndecimal = 6\n",
                5,
            ),
        ] {
            std::fs::write(&path, src).unwrap();
            match Config::load(&path) {
                Err(ConfigError::Parse { line, .. }) => {
                    assert_eq!(line, bad_line, "{src:?}");
                }
                other => panic!("{src:?} must be refused, got {other:?}"),
            }
        }
    }

    #[test]
    fn an_electrum_url_and_its_tls_key_must_agree() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let load = |url: &str, tls: bool| {
            let src = format!(
                "[[chains.bitcoin.endpoints]]\nkind = \"electrum\"\n\
                 url = \"{url}\"\ntls = {tls}\n"
            );
            std::fs::write(&path, src).unwrap();
            Config::load(&path)
        };
        for (url, tls) in [
            ("ssl://h:1", true),
            ("tls://h:1", true),
            ("tcp://h:1", false),
        ] {
            assert!(load(url, tls).is_ok(), "{url} {tls}");
        }
        for (url, tls, why) in [
            ("ssl://h:1", false, "does not agree"),
            ("tls://h:1", false, "does not agree"),
            ("tcp://h:1", true, "does not agree"),
            ("SSL://h:1", true, "in lower case"),
            ("sll://h:1", true, "in lower case"),
            ("https://h:1", false, "in lower case"),
            ("h:1", false, "in lower case"),
        ] {
            match load(url, tls) {
                Err(ConfigError::Parse { line, message, .. }) => {
                    assert_eq!(line, 1, "{url}");
                    assert!(message.contains(why), "{url}: {message}");
                }
                other => panic!("{url} {tls} must be refused, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_proxy_that_is_not_socks5_is_refused_without_its_password() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for url in [
            "socks4://user:SECRET@127.0.0.1:9050",
            "http://user:SECRET@127.0.0.1:9050",
            "127.0.0.1:9050",
            "socks5://user:SECRET@127.0.0.1",
        ] {
            std::fs::write(
                &path,
                format!("[tor]\nenabled = true\nsocks5 = \"{url}\"\n"),
            )
            .unwrap();
            match Config::load(&path) {
                Err(ConfigError::Parse { line, message, .. }) => {
                    assert_eq!(line, 3, "{url}");
                    assert!(message.contains("socks5://"), "{message}");
                    assert!(!message.contains("SECRET"), "{message}");
                }
                other => panic!("{url} must be refused, got {other:?}"),
            }
        }
        std::fs::write(
            &path,
            "[tor]\nenabled = true\nsocks5 = \"socks5h://[::1]:9050\"\n",
        )
        .unwrap();
        assert!(Config::load(&path).is_ok());
    }

    #[test]
    fn every_endpoint_kind_survives_a_round_trip() {
        let mut cfg = Config::default();
        let url = || "http://a:1".to_string();
        cfg.chains.insert(
            ChainId::Ethereum,
            ChainConfig {
                endpoints: vec![
                    Endpoint::Electrum {
                        url: "ssl://a:1".to_string(),
                        tls: true,
                    },
                    Endpoint::JsonRpc { url: url() },
                    Endpoint::Lws { url: url() },
                ],
                ..ChainConfig::default()
            },
        );
        let written = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&written).expect("deserialize");
        assert_eq!(cfg, back);
    }

    /// A wrong value can be a URL with an API key in it, or an address.
    #[test]
    fn a_wrong_value_is_not_repeated_in_the_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for src in [
            "kdf = \"SECRET\"\n",
            "[chains.SECRET]\n",
            "[[chains.bitcoin.endpoints]]\nkind = \"SECRET\"\nurl = \"x\"\n",
            "[lock]\nidle_timeout_secs = \"SECRET\"\n",
        ] {
            std::fs::write(&path, src).unwrap();
            let message = Config::load(&path).expect_err(src).to_string();
            assert!(!message.contains("SECRET"), "{message}");
        }
    }

    #[test]
    fn an_empty_proxy_is_accepted_only_while_tor_is_off() {
        let off: Config = toml::from_str("[tor]\nenabled = false\nsocks5 = \"\"\n").expect("off");
        assert_eq!(off.tor.socks5, "");
        let on = toml::from_str::<Config>("[tor]\nenabled = true\nsocks5 = \"\"\n");
        assert!(on.expect_err("on").to_string().contains("tor.socks5"));
    }

    #[test]
    fn tor_with_only_enabled_uses_the_default_proxy() {
        let cfg: Config = toml::from_str("[tor]\nenabled = true\n").expect("parse");
        assert!(cfg.tor.enabled);
        assert_eq!(cfg.tor.socks5, TorConfig::default().socks5);
    }

    /// A proxy address alone must not load as "Tor off".
    #[test]
    fn tor_without_enabled_is_refused() {
        let src = "[tor]\nsocks5 = \"socks5://127.0.0.1:9050\"\n";
        assert!(toml::from_str::<Config>(src).is_err());
    }

    #[test]
    fn chain_keys_of_earlier_releases_still_load() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            "[chains.bitcoin-sv]\ngap_limit = 3\n\n[chains.e-cash]\n\n[tor]\nenabled = true\n",
        )
        .unwrap();
        let cfg = Config::load(&path).expect("load");
        assert!(cfg.tor.enabled);
        assert_eq!(cfg.chains, Config::default().chains);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_not_a_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::os::unix::fs::symlink(tmp.path().join("gone.toml"), &path).unwrap();
        assert!(matches!(Config::load(&path), Err(ConfigError::Io { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_above_the_file_is_not_a_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hodl");
        std::os::unix::fs::symlink(tmp.path().join("unmounted"), &dir).unwrap();
        let path = dir.join("config.toml");
        assert!(matches!(Config::load(&path), Err(ConfigError::Io { .. })));
    }

    /// Every table header the `TokenSpec` docs name must load.
    #[test]
    fn the_documented_token_tables_parse() {
        let docs = include_str!("config.rs")
            .split("pub struct TokenSpec")
            .next()
            .unwrap();
        let headers: Vec<&str> = docs
            .split('`')
            .filter(|s| s.starts_with("[[chains.") && s.ends_with(".tokens]]"))
            .collect();
        assert!(!headers.is_empty(), "the docs name no token table");
        for header in headers {
            let src = format!("{header}\naddress = \"0x0\"\nsymbol = \"X\"\ndecimals = 6\n");
            toml::from_str::<Config>(&src).unwrap_or_else(|e| panic!("{header}: {e}"));
        }
    }

    #[test]
    fn token_spec_round_trips_with_tokens_array() {
        let src = r#"
[chains.ethereum]

[[chains.ethereum.tokens]]
address  = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
symbol   = "USDC"
decimals = 6

[[chains.ethereum.tokens]]
address  = "0x6b175474e89094c44da98b954eedeac495271d0f"
symbol   = "DAI"
decimals = 18
"#;
        let cfg: Config = toml::from_str(src).expect("parse");
        let eth = cfg.chains.get(&ChainId::Ethereum).expect("ethereum chain");
        assert_eq!(eth.tokens.len(), 2);
        assert_eq!(eth.tokens[0].symbol, "USDC");
        assert_eq!(eth.tokens[0].decimals, 6);
        assert_eq!(
            eth.tokens[0].address,
            "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
        );
        assert_eq!(eth.tokens[1].symbol, "DAI");
        assert_eq!(eth.tokens[1].decimals, 18);

        // Round-trip: serialize then deserialize must be equal.
        let serialized = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&serialized).expect("deserialize");
        assert_eq!(cfg, back);
    }

    #[test]
    fn token_spec_defaults_to_empty_when_absent() {
        // Configs with no tokens key must deserialize with an empty tokens vec.
        let src = r#"
[chains.ethereum]
"#;
        let cfg: Config = toml::from_str(src).expect("parse");
        let eth = cfg.chains.get(&ChainId::Ethereum).expect("ethereum chain");
        assert!(
            eth.tokens.is_empty(),
            "tokens should default to empty when not present in TOML"
        );
    }

    #[test]
    fn ui_splash_defaults_to_true() {
        // A config with no [ui] block must still get splash = true.
        let src = r#""#;
        let cfg: Config = toml::from_str(src).expect("parse");
        assert!(cfg.ui.splash, "splash should default to true");
    }

    #[test]
    fn ui_splash_false_round_trips() {
        let src = r#"
[ui]
splash = false
"#;
        let cfg: Config = toml::from_str(src).expect("parse");
        assert!(!cfg.ui.splash, "splash should be false when set to false");

        // Round-trip: serialize then deserialize must preserve false.
        let serialized = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&serialized).expect("deserialize");
        assert!(!back.ui.splash, "splash false must survive round-trip");
    }

    #[test]
    fn ui_splash_true_round_trips() {
        let src = r#"
[ui]
splash = true
"#;
        let cfg: Config = toml::from_str(src).expect("parse");
        assert!(cfg.ui.splash, "splash should be true when set to true");

        let serialized = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&serialized).expect("deserialize");
        assert!(back.ui.splash, "splash true must survive round-trip");
    }
}
