use std::sync::Arc;
use std::sync::atomic::{
    AtomicU64,
    Ordering,
};

use hodl_core::Cancel;
use hodl_core::error::{
    Error,
    Result,
    server_text,
};
use hodl_core::http::url_host;
use serde_json::{
    Value,
    json,
};

/// Swappable transport — lets tests inject a mock without touching ureq.
pub trait JsonRpcTransport: Send + Sync {
    fn call(&self, body: &str) -> Result<String>;
}

/// ureq-backed transport.
struct UreqTransport {
    agent: ureq::Agent,
    url: String,
}

impl JsonRpcTransport for UreqTransport {
    fn call(&self, body: &str) -> Result<String> {
        let resp = self
            .agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .send(body)
            .map_err(|e| {
                let why = hodl_core::http::error_without_url(e);
                Error::Network(format!("ureq send: {why}"))
            })?;
        resp.into_body().read_to_string().map_err(|e| {
            let why = hodl_core::http::error_without_url(e);
            Error::Network(format!("ureq read: {why}"))
        })
    }
}

/// JSON-RPC 2.0 client for Ethereum nodes (Infura, Alchemy, Ankr, …).
///
/// Build with `EthRpcClient::new` for plain HTTP, or `EthRpcClient::with_socks5`
/// for Tor / SOCKS5 proxy passthrough.
pub struct EthRpcClient {
    transport: Arc<dyn JsonRpcTransport>,
    seq: Arc<AtomicU64>,
    cancel: Cancel,
    /// `host[:port]`, for messages that lay something at a server's door.
    server: String,
}

impl EthRpcClient {
    pub fn new(url: String) -> Self {
        let agent = hodl_core::http::agent(None);
        let server = url_host(&url).to_owned();
        Self {
            transport: Arc::new(UreqTransport { agent, url }),
            seq: Arc::new(AtomicU64::new(1)),
            cancel: Cancel::default(),
            server,
        }
    }

    /// Build with a SOCKS5 proxy (e.g., Tor: `socks5://127.0.0.1:9050`).
    pub fn with_socks5(url: String, proxy: &str) -> Result<Self> {
        let agent = hodl_core::http::agent(Some(hodl_core::http::socks_proxy(proxy)?));
        let server = url_host(&url).to_owned();
        Ok(Self {
            transport: Arc::new(UreqTransport { agent, url }),
            seq: Arc::new(AtomicU64::new(1)),
            cancel: Cancel::default(),
            server,
        })
    }

    /// Build with a custom transport (for tests).
    pub fn with_transport(transport: Arc<dyn JsonRpcTransport>) -> Self {
        Self {
            transport,
            seq: Arc::new(AtomicU64::new(1)),
            cancel: Cancel::default(),
            server: "(unnamed)".into(),
        }
    }

    /// The `host[:port]` this client asks.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Send no request once `cancel` is cancelled.
    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    fn next_id(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.cancel.check()?;
        let id = self.next_id();
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let body_str = serde_json::to_string(&body)
            .map_err(|e| Error::Chain(format!("serialize request: {e}")))?;
        let resp_str = self.transport.call(&body_str)?;
        let resp: Value = serde_json::from_str(&resp_str)
            .map_err(|e| Error::Network(format!("parse response: {e}")))?;

        if let Some(err) = resp.get("error") {
            let err = server_text(&err.to_string());
            return Err(Error::Network(format!("json-rpc error: {err}")));
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| Error::Network("missing result field".into()))
    }

    fn hex_string(v: &Value) -> Result<&str> {
        v.as_str().ok_or_else(|| {
            let got = server_text(&v.to_string());
            Error::Network(format!("expected hex string, got {got}"))
        })
    }

    fn parse_hex_u64(v: &Value) -> Result<u64> {
        let s = Self::hex_string(v)?;
        let stripped = s.strip_prefix("0x").unwrap_or(s);
        u64::from_str_radix(stripped, 16)
            .map_err(|e| Error::Network(format!("parse hex u64 '{}': {e}", server_text(s))))
    }

    fn parse_hex_u128(v: &Value) -> Result<u128> {
        let s = Self::hex_string(v)?;
        let stripped = s.strip_prefix("0x").unwrap_or(s);
        u128::from_str_radix(stripped, 16)
            .map_err(|e| Error::Network(format!("parse hex u128 '{}': {e}", server_text(s))))
    }

    /// `eth_chainId` — sanity check against expected chain id.
    pub fn eth_chain_id(&self) -> Result<u64> {
        let v = self.call("eth_chainId", json!([]))?;
        Self::parse_hex_u64(&v)
    }

    /// `eth_getBalance(address, "latest")` → balance in wei (u128).
    pub fn eth_get_balance(&self, address: &str) -> Result<u128> {
        let v = self.call("eth_getBalance", json!([address, "latest"]))?;
        Self::parse_hex_u128(&v)
    }

    /// `eth_getTransactionCount(address, "pending")` → nonce.
    pub fn eth_get_transaction_count(&self, address: &str) -> Result<u64> {
        let v = self.call("eth_getTransactionCount", json!([address, "pending"]))?;
        Self::parse_hex_u64(&v)
    }

    /// `eth_gasPrice` → gas price in wei.
    pub fn eth_gas_price(&self) -> Result<u64> {
        let v = self.call("eth_gasPrice", json!([]))?;
        Self::parse_hex_u64(&v)
    }

    /// `eth_maxPriorityFeePerGas` → tip in wei (EIP-1559).
    pub fn eth_max_priority_fee_per_gas(&self) -> Result<u64> {
        let v = self.call("eth_maxPriorityFeePerGas", json!([]))?;
        Self::parse_hex_u64(&v)
    }

    /// `eth_estimateGas` → estimated gas units.
    pub fn eth_estimate_gas(
        &self,
        from: &str,
        to: &str,
        value_hex: &str,
        data_hex: &str,
    ) -> Result<u64> {
        let v = self.call(
            "eth_estimateGas",
            json!([{
                "from": from,
                "to": to,
                "value": value_hex,
                "data": data_hex,
            }]),
        )?;
        Self::parse_hex_u64(&v)
    }

    /// `eth_sendRawTransaction(hex_tx)` → transaction hash.
    pub fn eth_send_raw_transaction(&self, raw_hex: &str) -> Result<String> {
        let v = self.call("eth_sendRawTransaction", json!([raw_hex]))?;
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Network("expected string tx hash".into()))
    }

    /// `eth_getTransactionByHash` → raw JSON object (or null if not found).
    pub fn eth_get_transaction_by_hash(&self, hash: &str) -> Result<Value> {
        self.call("eth_getTransactionByHash", json!([hash]))
    }

    /// `eth_getTransactionReceipt` → raw JSON object (or null if pending).
    pub fn eth_get_transaction_receipt(&self, hash: &str) -> Result<Value> {
        self.call("eth_getTransactionReceipt", json!([hash]))
    }

    /// Generic `eth_call` to a contract.
    ///
    /// `to` is the `0x…` contract address; `data` is the hex-encoded calldata
    /// (with or without the `0x` prefix — both are accepted and normalised).
    /// Block tag is hardcoded to `"latest"`. Returns the raw response payload
    /// decoded from the `0x…` hex string returned by the node.
    pub fn eth_call(&self, to: &str, data: &str) -> Result<Vec<u8>> {
        let data_hex = if data.starts_with("0x") || data.starts_with("0X") {
            data.to_string()
        } else {
            format!("0x{data}")
        };
        let v = self.call(
            "eth_call",
            json!([{ "to": to, "data": data_hex }, "latest"]),
        )?;
        let s = Self::hex_string(&v)?;
        let stripped = s.strip_prefix("0x").unwrap_or(s);
        hex::decode(stripped)
            .map_err(|e| Error::Network(format!("eth_call: hex decode failed: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockTransport {
        response: String,
    }

    impl JsonRpcTransport for MockTransport {
        fn call(&self, _body: &str) -> Result<String> {
            Ok(self.response.clone())
        }
    }

    fn mock_client(response: &str) -> EthRpcClient {
        EthRpcClient::with_transport(Arc::new(MockTransport {
            response: response.to_owned(),
        }))
    }

    #[test]
    fn a_value_that_is_not_a_number_is_repeated_cut_and_escaped() {
        let long = format!("\\u001b[2J{}", "zz ".repeat(200));
        for result in [format!("\"{long}\""), format!("[\"{long}\"]")] {
            let client = mock_client(&format!(r#"{{"id":1,"result":{result}}}"#));
            let failures = [
                client.eth_gas_price().err(),
                client.eth_get_balance("0x0").err(),
            ];
            for why in failures {
                let why = why.expect("refused").to_string();
                assert!(!why.contains('\u{1b}'), "{why}");
                assert!(why.len() < 400, "{why}");
            }
        }
    }

    #[test]
    fn eth_chain_id_round_trip() {
        let client = mock_client(r#"{"jsonrpc":"2.0","id":1,"result":"0x1"}"#);
        assert_eq!(client.eth_chain_id().unwrap(), 1u64);
    }

    #[test]
    fn a_server_is_named_without_the_key_in_its_url() {
        let client = EthRpcClient::new("https://me:KEY@node.example/v3/KEY".into());
        assert_eq!(client.server(), "node.example");
    }

    #[test]
    fn a_cancelled_client_sends_nothing() {
        struct Unreachable;
        impl JsonRpcTransport for Unreachable {
            fn call(&self, _body: &str) -> Result<String> {
                panic!("a request after cancel")
            }
        }
        let cancel = Cancel::default();
        let client =
            EthRpcClient::with_transport(Arc::new(Unreachable)).with_cancel(cancel.clone());
        cancel.cancel();
        assert!(client.eth_chain_id().is_err());
    }

    #[test]
    fn eth_get_balance_round_trip() {
        // 1 ETH = 1_000_000_000_000_000_000 wei = 0xde0b6b3a7640000
        let client = mock_client(r#"{"jsonrpc":"2.0","id":1,"result":"0xde0b6b3a7640000"}"#);
        assert_eq!(
            client.eth_get_balance("0x0").unwrap(),
            1_000_000_000_000_000_000u128
        );
    }

    #[test]
    fn eth_send_raw_transaction_round_trip() {
        let hash = "0xabc123def456";
        let resp = format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{hash}"}}"#);
        let client = mock_client(&resp);
        assert_eq!(client.eth_send_raw_transaction("0xdeadbeef").unwrap(), hash);
    }

    #[test]
    fn eth_call_decodes_hex_response() {
        // Simulate a balanceOf response: 0x000…000001 (= 1 token unit)
        let padded = format!("0x{:0>64}", "1");
        let resp = format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{padded}"}}"#);
        let client = mock_client(&resp);
        let bytes = client.eth_call("0xcontract", "0x70a08231deadbeef").unwrap();
        assert_eq!(bytes.len(), 32);
        // Last byte should be 1.
        assert_eq!(bytes[31], 1u8);
    }

    #[test]
    fn eth_call_accepts_data_without_0x_prefix() {
        let padded = format!("0x{:0>64}", "ff");
        let resp = format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{padded}"}}"#);
        let client = mock_client(&resp);
        // data supplied without 0x prefix — must not error.
        let bytes = client.eth_call("0xcontract", "70a08231deadbeef").unwrap();
        assert_eq!(bytes[31], 0xffu8);
    }
}
