# The Custom fee tier is ignored outside Bitcoin

2026-12-23

The send form offers the Custom tier on every chain, but
`SendState::start_build` (`crates/hodl-tui/src/send.rs`) reads the typed rate
only for Bitcoin and Bitcoin testnet. Elsewhere it drops it and the send pays
the Normal estimate without a word.

To do: use the typed rate on the other chains that take a sat/vB rate, and do
not offer the tier where it cannot apply. Read from the code, not run. 0.8.0
lists it under Known limitations.
