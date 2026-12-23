# Two RustCrypto generations are in the tree

2026-10-27

`k256` 0.14 and `bip32` 0.6 (moved to clear RUSTSEC-2026-0387 in `crypto-bigint`
0.5) are on `digest` 0.11 / `rand_core` 0.10, while other dependencies are still
on `digest` 0.10 / `rand_core` 0.6, so `deny.toml` skips the old generation's
crates.

- `argon2` 0.5 to 0.6 (with `password-hash` 0.6, `blake2` 0.11): the wallet
  file's KDF. Before moving, confirm 0.6 derives the same key from the same
  parameters, or existing wallets stop opening; a test that opens a wallet file
  written by 0.5 would pin it.
- `chacha20poly1305` 0.10 to 0.11 (`aead` 0.6, `cipher` 0.5): the wallet file's
  cipher. Same check: an existing file must still decrypt. It also drops the
  `chacha20` 0.9 skip, beside `rand` 0.10's `chacha20` 0.10.
- `bls12_381` 0.8 to 0.9: Navio. Moves `ff` / `group` to 0.14, but 0.9 is still
  on `digest` 0.10. It needs code changes in `hodl-chain-navio`.
- No release yet: `bs58` 0.5.1 (its latest) uses `sha2` 0.10, `ring` uses
  `getrandom` 0.2, and `hkdf` 0.12 uses `hmac` 0.12.

Dependabot has a pull request open for each of the three upgrades. Slice 4 of
the [refactor plan](../plan/01-refactor.md) pins the stored formats. Drop each
`skip` in `deny.toml` once nothing pulls that version.
