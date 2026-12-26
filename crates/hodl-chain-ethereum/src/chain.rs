use hodl_config::TokenSpec;
use hodl_core::error::{
    Error,
    Result,
};
use hodl_core::{
    Address,
    Amount,
    Chain,
    ChainId,
    FeeRate,
    PrivateKeyBytes,
    SendParams,
    SignedTx,
    TxId,
    TxRef,
    UnsignedTx,
};
use tracing::debug;

use crate::address as eth_address;
use crate::derive;
use crate::erc20;
use crate::network::NetworkParams;
use crate::rpc::EthRpcClient;
use crate::tx::{
    Eip1559Tx,
    keccak256,
    sign,
};

/// No account holding anything is taken at this index or past it, far above
/// what a wallet comes to: a server that reports a balance for every address
/// would otherwise have the scan walk on for ever. Small in the tests that reach
/// it.
const MAX_SCAN_ACCOUNTS: u32 = if cfg!(test) { 10 } else { 1_000 };

/// Ethereum chain implementation (mainnet; BSC reuses this in M5).
pub struct EthereumChain {
    params: NetworkParams,
    rpc: EthRpcClient,
}

impl EthereumChain {
    pub fn new(params: NetworkParams, rpc: EthRpcClient) -> Self {
        Self { params, rpc }
    }

    /// The hash of a signed transaction, from its own bytes.
    pub fn tx_id(signed: &SignedTx) -> TxId {
        TxId(format!("0x{}", hex::encode(keccak256(&signed.raw))))
    }

    /// The addresses a scan can come to ask about, from account 0 on. Account
    /// keys are hardened, so they are derived before the scan starts, which then
    /// needs no seed.
    pub fn scan_addresses(seed: &[u8; 64], gap_limit: u32) -> Result<Vec<String>> {
        // As far as a used account may lie, and the empty ones looked at past it.
        let count = MAX_SCAN_ACCOUNTS + gap_limit.min(MAX_SCAN_ACCOUNTS) + 1;
        derive::account_addresses(seed, count)
    }

    /// Walk the account axis at `m/44'/60'/N'/0/0` from N=0 until `gap_limit`
    /// consecutive empty accounts. Calls `on_account` for each non-empty account
    /// (and unconditionally for account 0). "Empty" = native balance == 0;
    /// token balances are advisory and do not influence the gap walk.
    ///
    /// Account 0 is always reported even if empty — the user should always see
    /// their primary account rather than a confusing "no accounts found" state.
    ///
    /// Serial — one `eth_getBalance` + N `eth_call` per account. No parallelism.
    ///
    /// On a per-account RPC failure the error propagates immediately (the caller
    /// can surface it and stop), as it does on a balance past the first
    /// `MAX_SCAN_ACCOUNTS` accounts, which only a wrong server reports.
    /// Per-token errors are non-fatal (returned as `Err(…)` in the per-token
    /// result vec) consistent with `token_balances`.
    ///
    /// `addresses` are those of [`scan_addresses`](Self::scan_addresses).
    #[allow(clippy::type_complexity)]
    pub fn scan_accounts_streaming(
        &self,
        addresses: &[String],
        gap_limit: u32,
        tokens: &[TokenSpec],
        on_account: &mut dyn FnMut(u32, String, u128, Vec<(TokenSpec, Result<u128>)>),
    ) -> Result<()> {
        let mut empty_run = 0u32;

        for (account, addr_str) in (0u32..).zip(addresses) {
            debug!("eth scan account={account}");

            let native = self.rpc.eth_get_balance(addr_str)?;

            let is_empty = native == 0;
            if !is_empty && account >= MAX_SCAN_ACCOUNTS {
                return Err(Error::Network(format!(
                    "server {}: it says accounts past the first {MAX_SCAN_ACCOUNTS} hold {}; \
                     list another server for {} in config.toml",
                    self.rpc.server(),
                    self.params.chain_id.ticker(),
                    self.params.chain_id.display_name(),
                )));
            }

            if is_empty {
                // Account 0 is always reported regardless.
                if account == 0 {
                    let token_results = if tokens.is_empty() {
                        Vec::new()
                    } else {
                        let holder = Address::new(addr_str.clone(), self.params.chain_id);
                        self.token_balances(&holder, tokens)
                    };
                    on_account(account, addr_str.clone(), native, token_results);
                }

                empty_run += 1;
                if empty_run >= gap_limit {
                    break;
                }
            } else {
                empty_run = 0;
                let holder = Address::new(addr_str.clone(), self.params.chain_id);
                let token_results = if tokens.is_empty() {
                    Vec::new()
                } else {
                    self.token_balances(&holder, tokens)
                };
                on_account(account, addr_str.clone(), native, token_results);
            }
        }

        Ok(())
    }

    /// Read ERC-20 `balanceOf` for `holder` against each supplied token contract.
    ///
    /// Serial — one RPC call per token. RPC providers (Infura free tier, etc.)
    /// commonly throttle parallel calls; serial keeps failure modes predictable.
    ///
    /// Per-token errors are returned as `Err(...)` for that entry but do not
    /// abort the batch. Callers decide whether to skip / display / retry.
    pub fn token_balances(
        &self,
        holder: &Address,
        tokens: &[TokenSpec],
    ) -> Vec<(TokenSpec, Result<u128>)> {
        tokens
            .iter()
            .map(|token| {
                let result = erc20::encode_balance_of(holder.as_str())
                    .map_err(|e| Error::Chain(format!("encode balanceOf: {e}")))
                    .and_then(|calldata| self.rpc.eth_call(&token.address, &calldata))
                    .and_then(|bytes| {
                        erc20::decode_uint256_to_u128(&bytes)
                            .map_err(|e| Error::Chain(format!("decode balanceOf: {e}")))
                    });
                (token.clone(), result)
            })
            .collect()
    }
}

/// The fields of a transaction [`Chain::build_tx`] made, as they will be signed.
pub fn unsigned_fields(tx: &UnsignedTx) -> Result<Eip1559Tx> {
    serde_json::from_slice(&tx.raw).map_err(|e| Error::Chain(format!("deserialize tx: {e}")))
}

/// Refuse a transaction that could pay more in fees than the chain's ceilings.
fn check_fee(params: &NetworkParams, max_fee_per_gas: u64, gas_limit: u64) -> Result<()> {
    let max = params.max_wei_per_gas;
    if max_fee_per_gas > max {
        return Err(Error::Chain(format!(
            "gas price of {max_fee_per_gas} wei is above the limit of {max} wei; not sending"
        )));
    }
    let fee = u128::from(max_fee_per_gas) * u128::from(gas_limit);
    let max = u128::from(params.max_fee_wei);
    if fee > max {
        return Err(Error::Chain(format!(
            "fee of up to {fee} wei is above the limit of {max} wei; not sending"
        )));
    }
    Ok(())
}

impl Chain for EthereumChain {
    fn id(&self) -> ChainId {
        self.params.chain_id
    }

    fn slip44(&self) -> u32 {
        self.params.chain_id.slip44()
    }

    fn derive(&self, seed: &[u8; 64], account: u32, index: u32) -> Result<Address> {
        let addr_str = derive::derive_address(seed, account, index)?;
        Ok(Address::new(addr_str, self.params.chain_id))
    }

    fn balance(&self, addr: &Address) -> Result<Amount> {
        let wei = self.rpc.eth_get_balance(addr.as_str())?;
        Ok(Amount::from_atoms(wei, self.params.chain_id))
    }

    fn history(&self, _addr: &Address) -> Result<Vec<TxRef>> {
        // Ethereum has no native address-indexed tx history in the JSON-RPC
        // surface — an external indexer (Alchemy, Etherscan, etc.) is required.
        tracing::debug!("eth history not implemented; needs an external indexer");
        Ok(Vec::new())
    }

    fn estimate_fee(&self, _target_blocks: u32) -> Result<FeeRate> {
        let base = self.rpc.eth_gas_price()?;
        let tip = self.rpc.eth_max_priority_fee_per_gas()?;
        // Room for the base fee to rise while the send waits to be mined. What
        // is not needed is not paid.
        let max_fee = base.saturating_mul(2).saturating_add(tip);
        Ok(FeeRate::Gwei {
            max_fee,
            max_priority: tip,
            chain: self.params.chain_id,
        })
    }

    fn build_tx(&self, params: SendParams) -> Result<UnsignedTx> {
        let FeeRate::Gwei {
            max_fee,
            max_priority,
            ..
        } = params.fee
        else {
            return Err(Error::Chain(
                "only a fee per gas applies to this chain; not sending".into(),
            ));
        };
        let from_str = params.from.as_str();
        let to_bytes = eth_address::from_str_normalized(params.to.as_str())?;

        let nonce = self.rpc.eth_get_transaction_count(from_str)?;

        let value_wei = params.amount.atoms();
        let value_hex = format!("0x{:x}", value_wei);

        let gas_limit =
            self.rpc
                .eth_estimate_gas(from_str, params.to.as_str(), &value_hex, "0x")?;

        check_fee(&self.params, max_fee, gas_limit)?;

        let tx = Eip1559Tx {
            chain_id: self.params.eip155_chain_id,
            nonce,
            max_priority_fee_per_gas: max_priority,
            max_fee_per_gas: max_fee,
            gas_limit,
            to: to_bytes,
            value_wei,
            data: vec![],
            access_list: vec![],
        };

        let raw =
            serde_json::to_vec(&tx).map_err(|e| Error::Chain(format!("serialize tx: {e}")))?;
        Ok(UnsignedTx {
            chain: self.params.chain_id,
            raw,
        })
    }

    fn sign(&self, tx: UnsignedTx, key: &PrivateKeyBytes) -> Result<SignedTx> {
        let eip_tx = unsigned_fields(&tx)?;
        let signed_bytes = sign(&eip_tx, &key.0)?;
        Ok(SignedTx {
            chain: self.params.chain_id,
            raw: signed_bytes,
        })
    }

    fn broadcast(&self, tx: SignedTx) -> Result<TxId> {
        let id = Self::tx_id(&tx);
        let raw_hex = format!("0x{}", hex::encode(&tx.raw));
        let answer = self.rpc.eth_send_raw_transaction(&raw_hex)?;
        id.confirmed_by(&answer)
    }

    fn derive_private_key(
        &self,
        seed: &[u8; 64],
        account: u32,
        _change: u32,
        index: u32,
    ) -> Result<PrivateKeyBytes> {
        let key = derive::derive_secret_key(seed, account, index)?;
        Ok(PrivateKeyBytes(*key))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{
        AtomicU32,
        Ordering,
    };

    use super::*;
    use crate::rpc::JsonRpcTransport;

    /// A node that quotes `gas` for any transfer.
    struct Node {
        gas: u64,
    }

    impl JsonRpcTransport for Node {
        fn call(&self, body: &str) -> Result<String> {
            let request: serde_json::Value = serde_json::from_str(body).unwrap();
            let result = match request["method"].as_str().unwrap() {
                "eth_getTransactionCount" => 0,
                "eth_estimateGas" => self.gas,
                other => panic!("unexpected {other}"),
            };
            Ok(format!(r#"{{"id":1,"result":"0x{result:x}"}}"#))
        }
    }

    fn build(params: NetworkParams, gas_price: u64, gas: u64) -> Result<UnsignedTx> {
        let fee = FeeRate::Gwei {
            max_fee: gas_price,
            max_priority: 0,
            chain: params.chain_id,
        };
        build_at(params, fee, gas)
    }

    fn build_at(params: NetworkParams, fee: FeeRate, gas: u64) -> Result<UnsignedTx> {
        let chain_id = params.chain_id;
        let node = Node { gas };
        let rpc = EthRpcClient::with_transport(Arc::new(node));
        let address = format!("0x{}", "11".repeat(20));
        EthereumChain::new(params, rpc).build_tx(SendParams {
            from: Address::new(address.clone(), chain_id),
            to: Address::new(address, chain_id),
            amount: Amount::from_atoms(1, chain_id),
            fee,
        })
    }

    #[test]
    fn a_scan_ends_when_every_account_is_said_to_hold_something() {
        /// A node that does run out of them in the end, so that a scan with no
        /// bound ends too.
        struct Rich(AtomicU32);
        impl JsonRpcTransport for Rich {
            fn call(&self, _body: &str) -> Result<String> {
                let asked = self.0.fetch_add(1, Ordering::Relaxed);
                let wei = u32::from(asked < 4 * MAX_SCAN_ACCOUNTS);
                Ok(format!(r#"{{"id":1,"result":"0x{wei:x}"}}"#))
            }
        }
        let rpc = EthRpcClient::with_transport(Arc::new(Rich(AtomicU32::new(0))));
        let chain = EthereumChain::new(NetworkParams::ETHEREUM_MAINNET, rpc);
        let addresses = EthereumChain::scan_addresses(&[7; 64], 1).unwrap();
        let scanned = chain.scan_accounts_streaming(&addresses, 1, &[], &mut |_, _, _, _| {});
        let why = scanned.unwrap_err().to_string();
        assert!(why.contains("server (unnamed): "), "{why}");
    }

    #[test]
    fn the_max_fee_leaves_room_for_the_gas_price_to_double() {
        struct Quotes;
        impl JsonRpcTransport for Quotes {
            fn call(&self, body: &str) -> Result<String> {
                let price = if body.contains("eth_maxPriorityFeePerGas") {
                    "0x2"
                } else {
                    "0x7"
                };
                Ok(serde_json::json!({ "id": 1, "result": price }).to_string())
            }
        }
        let rpc = EthRpcClient::with_transport(Arc::new(Quotes));
        let quoted = EthereumChain::new(NetworkParams::ETHEREUM_MAINNET, rpc).estimate_fee(6);
        let FeeRate::Gwei {
            max_fee,
            max_priority,
            ..
        } = quoted.unwrap()
        else {
            panic!("not a fee per gas");
        };
        assert_eq!((max_fee, max_priority), (2 * 7 + 2, 2));
    }

    #[test]
    fn a_broadcast_is_named_by_the_hash_of_what_was_signed() {
        struct Answers(String);
        impl JsonRpcTransport for Answers {
            fn call(&self, _body: &str) -> Result<String> {
                Ok(serde_json::json!({ "id": 1, "result": self.0 }).to_string())
            }
        }
        // The signed example of EIP-155, and its hash.
        let raw = hex::decode(
            "f86c098504a817c800825208943535353535353535353535353535353535353535880de0b6b3a76400\
             008025a028ef61340bd939bc2195fe537567866003e1a15d3c71ff63e1590620aa636276a067cbe9d8\
             997f761aecb703304b3800ccf555c9f3dc64214b297fb1966a3b6d83",
        )
        .unwrap();
        let id = "0x33469b22e9f636356c4160a87eb19df52b7412e8eac32a4a55ffe88ea8350788";
        let broadcast = |answer: &str| {
            let rpc = EthRpcClient::with_transport(Arc::new(Answers(answer.into())));
            EthereumChain::new(NetworkParams::ETHEREUM_MAINNET, rpc).broadcast(SignedTx {
                chain: ChainId::Ethereum,
                raw: raw.clone(),
            })
        };
        assert_eq!(broadcast(id).unwrap().0, id);
        for answer in ["0xabc", "", "\u{1b}[2J"] {
            let why = broadcast(answer).unwrap_err().to_string();
            assert!(why.contains("another id"), "{why}");
        }
    }

    #[test]
    fn a_rate_that_is_not_per_gas_is_refused() {
        let chain = ChainId::Ethereum;
        for fee in [
            FeeRate::SatsPerVbyte { sats: 5, chain },
            FeeRate::Custom { value: 5, chain },
        ] {
            let built = build_at(NetworkParams::ETHEREUM_MAINNET, fee, 21_000);
            let why = built.unwrap_err().to_string();
            assert!(why.contains("only a fee per gas"), "{why}");
        }
    }

    #[test]
    fn a_gas_price_or_fee_above_the_ceiling_is_refused() {
        const TRANSFER_GAS: u64 = 21_000;
        for params in [NetworkParams::ETHEREUM_MAINNET, NetworkParams::BSC_MAINNET] {
            let price = params.max_wei_per_gas;
            let total = params.max_fee_wei;
            assert!(build(params.clone(), price, TRANSFER_GAS).is_ok());

            let why = build(params.clone(), price + 1, TRANSFER_GAS)
                .unwrap_err()
                .to_string();
            let named = format!("{} wei is above the limit of {price} wei", price + 1);
            assert!(why.contains(&named), "{why}");

            let gas = total / price + 1;
            let why = build(params, price, gas).unwrap_err().to_string();
            let named = format!(
                "fee of up to {} wei is above the limit of {total} wei",
                u128::from(price) * u128::from(gas)
            );
            assert!(why.contains(&named), "{why}");
        }
    }
}
