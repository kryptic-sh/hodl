# Dogecoin and Bitcoin Cash fees are too low

2026-12-23

`estimate_vsize` (`crates/hodl-chain-bitcoin/src/psbt.rs`) uses segwit sizes for
every `Purpose`, and BIP-44 inputs and outputs are larger, so these chains pay
less than the estimated rate. 0.8.0's Known limitations says how much and what
it does to a send; 0.7.1 has it too.

To do: sizes per purpose, tested against the length of a signed transaction.
Read from the code, not run.
