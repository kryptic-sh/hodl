use hodl_core::ChainId;

// Fee ceilings. The gas price and limit come from whichever server answered, so
// a send above a ceiling is refused. Each stands well above what its chain has
// asked for at its busiest.

/// Wei in one gwei.
const GWEI: u64 = 1_000_000_000;
/// Wei in one coin.
const COIN: u64 = 1_000_000_000 * GWEI;

/// Mainnet gas has reached some thousands of gwei during token launches.
const ETHEREUM_MAX_WEI_PER_GAS: u64 = 10_000 * GWEI;
/// A plain transfer at well over such a price.
const ETHEREUM_MAX_FEE_WEI: u64 = COIN / 2;

/// BNB Smart Chain gas is a few gwei in ordinary times.
const BSC_MAX_WEI_PER_GAS: u64 = 1_000 * GWEI;
/// Several plain transfers at that price.
const BSC_MAX_FEE_WEI: u64 = COIN / 10;

/// Per-network constants for Ethereum-family chains.
///
/// BNB Smart Chain (chain_id 56) will add its constant here in M5.
#[derive(Clone, Debug)]
pub struct NetworkParams {
    pub chain_id: ChainId,
    /// EIP-155 chain id used in transaction signing.
    pub eip155_chain_id: u64,
    pub display_name: &'static str,
    /// The highest `max_fee_per_gas` a send may use.
    pub max_wei_per_gas: u64,
    /// The most a send may pay in fees, in all.
    pub max_fee_wei: u64,
}

impl NetworkParams {
    pub const ETHEREUM_MAINNET: Self = Self {
        chain_id: ChainId::Ethereum,
        eip155_chain_id: 1,
        display_name: "Ethereum",
        max_wei_per_gas: ETHEREUM_MAX_WEI_PER_GAS,
        max_fee_wei: ETHEREUM_MAX_FEE_WEI,
    };

    /// BNB Smart Chain mainnet (EIP-155 chain id 56).
    ///
    /// Reuses the BIP-44 coin_type 60 (`m/44'/60'/account'/0/index`) per
    /// BEP-44 convention — identical key + address derivation as Ethereum.
    /// No default RPC endpoints: configure via `Config.chains`.
    pub const BSC_MAINNET: Self = Self {
        chain_id: ChainId::BscMainnet,
        eip155_chain_id: 56,
        display_name: "BNB Smart Chain",
        max_wei_per_gas: BSC_MAX_WEI_PER_GAS,
        max_fee_wei: BSC_MAX_FEE_WEI,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsc_mainnet_chain_id() {
        assert_eq!(NetworkParams::BSC_MAINNET.chain_id, ChainId::BscMainnet);
    }

    #[test]
    fn bsc_mainnet_eip155_chain_id() {
        assert_eq!(NetworkParams::BSC_MAINNET.eip155_chain_id, 56);
    }

    #[test]
    fn bsc_mainnet_slip44_is_60() {
        // BEP-44: BSC reuses ETH coin_type 60.
        assert_eq!(NetworkParams::BSC_MAINNET.chain_id.slip44(), 60);
    }
}
