# Moving past `ureq` 3.5 needs a rustls crypto provider choice

2026-12-13

The next `cargo update` or cut must handle this. `ureq` 3.6.0 defaults `rustls`
to the `aws-lc-rs` provider (and adds `aws-lc-sys`, a C build, on every target),
while `hodl-chain-bitcoin` enables `rustls/ring`. With both providers built,
`ClientConfig::builder()` in `electrum_tls_config`
(`crates/hodl-chain-bitcoin/src/electrum.rs`) cannot pick a process default and
panics on the first Electrum TLS connect (traced in source, not run).

`Cargo.lock` stays on `ureq` 3.5.2 for now. Moving needs either `ureq` with
`default-features = false` and `rustls-no-provider` plus an explicitly installed
provider, or moving hodl to `aws-lc-rs` on purpose.

`rustls` stays on 0.23.47 for the same reason: 0.23.48 deprecates the ring
provider and `ClientConfig::builder()`, which fails CI's `-D warnings` (seen on
Dependabot's 0.23.49 pull request). `openssl` stays on 0.10.80, and
`dbus-secret-service` with it: the next one pulls a newer vendored OpenSSL.
