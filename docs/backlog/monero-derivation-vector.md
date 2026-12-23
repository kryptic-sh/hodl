# No external known vector for the Monero derivation

2026-12-13

`derive_keys` (`crates/hodl-chain-monero/src/derive.rs`, the Ledger scheme:
`m/44'/128'/0'/0/0`, keccak256, `sc_reduce32` chain) is pinned only by
`abandon_seed_matches_pre_dalek5_derivation`, a regression value recorded from
hodl on `curve25519-dalek` 4.1.3, and by structural tests;
`standard_address_shape` keeps its TODO. Searches found no published vector.

Candidate sources, none checked: the `LedgerHQ/app-monero` tests and docs, Cake
Wallet and Monerujo test fixtures, or a Ledger device or Speculos run on a known
seed (a real-implementation derivation, not a published vector). bip-utils is
not a source: its Monero support uses BIP-44 plus SLIP-0010, a different scheme
that does not match the official wallets.
