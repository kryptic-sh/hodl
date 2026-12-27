# Move off `keyring` 3

2026-12-28

`keyring` 3 puts `secret-service` 4 and, through it, `zbus` 4 in `Cargo.lock`,
though no build compiles them: its `crypto-rust` feature only names them, and
hodl uses libdbus. `cargo audit` reads the whole lockfile, so
`.cargo/audit.toml` ignores RUSTSEC-2026-0724, which `zbus` 4 has no fix for.
The entry goes with this item.

`keyring` 4 keeps the platform stores in crates of their own. sqeel uses those
crates directly (`zbus-secret-service-keyring-store` 2 on Linux, on `zbus` 6),
which is a pattern to follow. Not tried yet.
