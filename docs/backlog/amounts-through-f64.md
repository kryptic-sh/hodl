# Amounts go through `f64`

2026-12-23

`SendState::start_build` (`crates/hodl-tui/src/send.rs`) parses the amount as
`f64`, and `chain_amount_atoms` multiplies it by 10 to the chain's decimals.
With 18 decimals the result is not what was typed: 1.1 becomes
1100000000000000128 wei (computed with the same IEEE double arithmetic, not run
in hodl). The "greater than zero" checks (`validate_amount`, `start_build`) run
on the `f64` too: 0.000000001 BTC passes, rounds to 0 satoshis and builds a
zero-value output.

To do: parse the decimal string into an integer. No ETH send gets far enough to
sign it until [the sender fix](eth-bsc-sends-fail.md).
