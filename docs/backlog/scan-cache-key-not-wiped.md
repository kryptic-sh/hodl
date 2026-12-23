# The scan-cache key is copied by value and not wiped

2026-12-23

Found by reading, against the zeroize rules in `AGENTS.md`. Other copies of the
key were not audited.

- `ScanCache::open` (`crates/hodl-tui/src/scan_cache.rs`) takes the cache key,
  derived from the seed, as `[u8; KEY_LEN]` by value, and the caller's `key`
  local in `crates/hodl-tui/src/app.rs` is never zeroized. Only the copy the
  `ScanCache` owns is wiped on drop.
- `encrypt_with` (`crates/hodl-wallet/src/cache.rs`) returns on an encryption
  error before it wipes `key_copy`.
