# Ethereum and BSC balances are capped at 64 bits

2026-12-23

`run_scan_attempt` (`crates/hodl-tui/src/account.rs`) clamps wei to `u64::MAX`,
about 18.4 coins. 0.8.0 lists it under Known limitations. `format_amount` marks
a balance or a total at that limit "at least", since what is held may be more.

To do: `u128` in `BalanceSplit` and in `SendState`'s balance, which also changes
the scan cache.
