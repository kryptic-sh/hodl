# hodl cannot spend its own change

2026-12-23

On Bitcoin, Litecoin, Dogecoin and Bitcoin Cash. `sign_multi_source`
(`crates/hodl-chain-bitcoin/src/chain.rs`) sends change to `…/1/0`, and
`build_tx_multi_source_inner` collects coins only from the receive branch:
`gap_scan` ignores its `_change` argument, since `Chain::derive` has no change
level. The balance scan walks both branches, so the change is shown but cannot
be sent.

To do: collect coins from both branches, with each `InputHint`'s `change` set.
Prove it with a test that spends a coin on the change branch. Read from the
code, not run; 0.7.1 has it, and 0.8.0 lists it under Known limitations.
