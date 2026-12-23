# Sends on Ethereum and BSC fail

2026-12-23

Read from the code, not run. 0.7.1 has the empty sender too, and 0.8.0 lists it
under Known limitations.

- `SendState::start_build` (`crates/hodl-tui/src/send.rs`) leaves
  `SendParams::from` empty, and `EthereumChain::build_tx`
  (`crates/hodl-chain-ethereum/src/chain.rs`) passes it to
  `eth_getTransactionCount` and `eth_estimateGas`. A node refuses `""`, so every
  attempt fails before signing. Fix: set `from` to the account's address
  (`ActiveChain::derive(seed, account, 0)`) in `try_build_once`, with a test
  against a fake node that checks which sender it is asked about.
- `sign` (`crates/hodl-chain-ethereum/src/tx.rs`) RLP-encodes `r` and `s` as 32
  bytes, leading zeros kept. An RLP integer has none, so nodes reject a
  signature whose `r` or `s` starts with a zero byte, roughly one in 85. Fix it
  with the sender, tested with such a signature.

No send gets past the first today, so prove the whole send on a test network
too. Amounts are also inexact in wei: [amounts](amounts-through-f64.md).
