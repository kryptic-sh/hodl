# A default Electrum server no longer resolves

2026-12-23

`electrum3.cipig.net` is in the Litecoin and Dogecoin lists of `default_chains`
(`crates/hodl-config/src/config.rs`), and its name no longer resolves: smoke run
51347123997 (2026-12-23) failed both with "Name or service not known", the only
failures of that run.

To do: remove it from both lists, which keep four other servers each. A
`config.toml` saved from Settings still lists it, so the changelog entry says to
remove it there.

The keep-defaults policy (the comment on `default_chains`, issue #19) rides out
downtime until a replacement is curated. This one goes without a replacement
because its name is gone, which is not downtime: smoke runs sampled from
2026-10-01 had the connection refused, and from 2026-11-15 the name did not
resolve.
