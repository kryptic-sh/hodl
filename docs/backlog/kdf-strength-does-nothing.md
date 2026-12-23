# The "KDF strength" setting does nothing

2026-12-23

Settings saves `Config::kdf`, but `crates/hodl-tui/src/onboarding.rs` always
creates and restores wallets with `KdfParams::default()`, and nothing else turns
a `KdfPreset` into parameters. Found by reading.

To do: make it work, for new wallets only.
