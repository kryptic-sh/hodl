# Ethereum and BSC have no fee tiers and no custom fee

2026-12-24

`EthereumChain::estimate_fee` (`crates/hodl-chain-ethereum/src/chain.rs`) takes
no notice of `target_blocks`, so Slow, Normal and Fast on the send form all pay
the same: the node's priority fee as the tip, and at most twice its gas price
plus the tip. The form offers no custom fee there either.

To decide: hide the tier, give the tiers different priority fees, or add a
custom fee in gwei. A whole number of gwei is too coarse for BNB Smart Chain.
