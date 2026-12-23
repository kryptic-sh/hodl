# Sending on Navio does not work

2026-12-23

Read from the sources of `nav-io/navio-core`, `nav-io/electrumx` and
`nav-io/navio-electrum`, not tried on the network. 0.8.0 lists it under Known
limitations.

- `COutPoint` in navio-core is the output's hash alone (`Outid`), with no index.
  `build_tx_multi_source` and `sign_multi_source`
  (`crates/hodl-chain-bitcoin/src/chain.rs`) write a txid and an index.
- An output carrying confidential data is serialized differently too, and a
  BLSCT transaction has a signature after its lock time, so `output_of`
  (`crates/hodl-chain-bitcoin/src/prevtx.rs`) cannot read what a coin comes
  from. `check_sendable` (`chain.rs`) turns every send down until both are done.
- nav-io's electrumx reports every output's `tx_pos` as 0.
