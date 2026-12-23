# Refactor: file sizes, seams, names and idiom

## Status

Planned on 2026-12-23, at the owner's request. Nothing is done. No slice starts
until the owner says so.

Read in full at `6245a3b`. Sizes, symbols and the slices were checked again at
`7c59621` (`v0.8.0`), after five security fixes: no slice is done. Measure again
before the first slice. Production lines are the lines outside inline test
modules; a `#[cfg(test)]` method inside an `impl` counts as production.

## Survey

The workspace has 86 `.rs` files, 16,538 production lines and 7,493 test lines,
examples counted with the tests. One file is past a limit: `send.rs`. No test
file is near 3,000 lines. The other tracked code is the CI YAML (`ci.yml`,
`smoke.yml`, `dependabot.yml`), each with one job and under 1,000 lines: leave.

| File                   | Prod. | Test | Verdict                                                                                              |
| ---------------------- | ----: | ---: | ---------------------------------------------------------------------------------------------------- |
| `hodl-tui/send.rs`     | 1,518 |  546 | Split: `send/validate.rs`, `send/worker.rs`, `send/draw.rs`, `send/contacts.rs`; state and form stay |
| `hodl-tui/account.rs`  | 1,202 |  190 | Split: `account/scan.rs`, `account/draw.rs`                                                          |
| `hodl-tui/app.rs`      | 1,142 |  103 | Cut `run`, then `app/accounts.rs`, `app/addresses.rs`, `app/startup.rs`                              |
| `…bitcoin/chain.rs`    | 1,046 |  495 | Three jobs: `chain/recipient.rs`, `chain/send.rs`, `chain/scan.rs`                                   |
| `…bitcoin/psbt.rs`     |   837 |  637 | Split: `coins.rs`, `script.rs`, `tx.rs`, `sighash.rs`, `sign.rs`                                     |
| `…bitcoin/electrum.rs` |   529 |  258 | Three jobs: `electrum/tls.rs`, `electrum/scripthash.rs`; the protocol client stays                   |
| `…tui/active_chain.rs` |   474 |  281 | Two jobs: `active_chain/connect.rs` (endpoints and pinning); the dispatch stays                      |
| `…tui/onboarding.rs`   |   682 |  147 | Leave: one screen, two forms that share their state                                                  |
| `…tui/address_book.rs` |   653 |   43 | Leave: one screen, smaller once the dead chain picker goes                                           |
| `…tui/lock.rs`         |   640 |  116 | Leave: one screen, its wallet picker included                                                        |
| `…config/config.rs`    |   477 |  586 | Leave: one format and its default server list                                                        |
| `apps/hodl/main.rs`    |   313 |  176 | Leave: the command line; the man page and completion writers are too small for a file                |

All production Rust source was read in full at `6245a3b`. Inline tests, the
integration tests and the two examples were skimmed. The other files have one
job each and need no split.

## Long functions

Lengths run from the signature to the closing brace.

Cut, at these steps:

| Function                     | Lines | Steps                                                                |
| ---------------------------- | ----: | -------------------------------------------------------------------- |
| `App::run`                   |   819 | one method per screen; one TOFU overlay and one help overlay handler |
| `lock::event_loop`           |   153 | keyring auto-unlock, poll of the pending unlock, key handling        |
| `send::event_loop`           |   130 | key handling into a `SendState` method                               |
| `broadcast_thread`           |   122 | sign once; broadcast with retry                                      |
| `run_scan_attempt`           |   113 | one function per chain family                                        |
| `AccountState::poll_scan`    |    95 | apply one `ScanEvent`; one reset of the in-flight state              |
| `SendState::start_build`     |    89 | read the form into a request; start the worker                       |
| `ActiveChain::from_chain_id` |    82 | one constructor per chain family                                     |

`electrum_tls_config` moves whole with `tls.rs`; then `TofuVerifier`, still
inside it, moves out of the function body.

`account::draw` (236 lines) and `addresses::draw` (160): cut at their steps when
next changed.

Leave: `onboarding::event_loop`, `lock::draw_locked`, `tofu_overlay::draw`,
`help::draw`, `AccountState::handle_key`, `scan_used_addresses_streaming` and
`build_tx_multi_source_inner` are each one layout, one key table or one loop.
`default_chains` is a list. `build_tx_for_address` is dead (slice 6).

### Where `App::run` skips a redraw

A `continue` ends a screen's arm before the rest of it. With one method per
screen it becomes a `return`.

- No frame is drawn first, so the next pass draws: the idle lock (before any
  screen's arm, and on a key read after the deadline), the lock screen on
  `AutoLocked` and `SwitchWallet`, and Send with no unlocked wallet.
- A frame is drawn first, and the arm's event handling and later redraw are
  skipped: the scan result, poll timeout, TOFU overlay and help overlay branches
  of Accounts and Addresses, and the poll timeout and help overlay branches of
  the address book and Receive.
- The frames are not all alike. The scan-result frame of Accounts and both TOFU
  frames leave the help overlay out. Keep each as it is.

## Names

No rename reaches users. No environment variable is hodl's own. The CLI flags
already follow the rules.

| Old                                       | New                                                      | Kind                    | Users see |
| ----------------------------------------- | -------------------------------------------------------- | ----------------------- | --------- |
| `FeeRate::Gwei { max_fee, max_priority }` | `FeeRate::Eip1559 { max_fee_wei, max_priority_fee_wei }` | type (holds wei)        | no        |
| `FeeRate::Custom { value }`               | `FeeRate::Total { atoms }`                               | type (a whole fee)      | no        |
| `scripthash_get_balance`                  | `scripthash_balance`                                     | function                | no        |
| `scripthash_get_history`                  | `scripthash_history`                                     | function                | no        |
| `get_history_count`                       | `scripthash_history_len`                                 | function                | no        |
| `hodl_tui::keys`                          | `hodl_tui::input` (not key material)                     | module                  | no        |
| `hodl_chain_bitcoin::psbt`                | gone: `coins`, `script`, `tx`, `sighash`, `sign`         | module                  | no        |
| `from_str_normalized`                     | `parse_address`                                          | function                | no        |
| `LeftBroadcasts`                          | `FollowedBroadcasts`                                     | type                    | no        |
| `total_balance_sats`                      | `total_balance_atoms` (any chain's units)                | field, parameters       | no        |
| `F_TOR`, `F_KDF`, `F_TIMEOUT`             | `FIELD_TOR`, `FIELD_KDF`, `FIELD_IDLE_TIMEOUT`           | constants               | no        |
| `KdfParams::m_cost`                       | `m_cost_kib`                                             | field (bytes unchanged) | no        |
| tests that state no property              | sentences                                                | tests                   | no        |

Test names to rewrite look like `eip55_vectors`, `btc_standard`, `decimals_evm`,
`mainnet_prefix` and `*_round_trip`.

Names fixed from outside stay: the `eth_*`, Electrum and LWS method names, the
config keys that Argon2 or BIP numbers name, and `XDG_*`.

### Names on disk

No config key, chain id, file name or format changes.

`bsc-mainnet` stays, though it is the only chain id with a network suffix: 0.8.0
tells users to write it, so a later rename would break them a second time.

For any later rename:

- 0.8.0 refuses unknown keys and chain ids: an old config stops hodl at start,
  and an old address book does not load.
- Settings writes the whole `Config`, every top-level key included. Removing or
  renaming one, `kdf` too, makes hodl refuse every saved file.
- `LEGACY_CHAIN_KEYS` is for removed chains, not renamed ones: it drops the
  block with only a log line, and the next save erases it.
- `meta.toml` (`WalletMeta`) accepts unknown keys, so an old name there is
  ignored silently.
- A renamed `WalletScan` field makes the old cache fail to load; hodl logs it
  and scans again.

## Rust idiom

- No `[workspace.lints]` and no `lints.workspace = true`
  (`git grep -nE '^\[(workspace\.)?lints' -- '*.toml'` finds nothing). What the
  shared lints report is unknown until clippy runs with them.
- 7 `#[allow(clippy::…)]` without a reason
  (`git grep -nE '#\[allow\(' -- '*.rs'`), in `chain.rs` (Bitcoin and Ethereum),
  `app.rs` and `send.rs`. The `too_many_arguments` ones on `build_thread` and
  `try_build_once` go when a request struct carries the inputs;
  `type_complexity` goes with a type alias.
- `wipe_scalar` (`hodl-chain-navio/keys.rs`) has an `unsafe` block with no
  `// SAFETY:` comment.
- `unreachable!` in production code, 13 sites. Most repeat a match already made
  (endpoint kinds in `from_chain_id`, screens in `App::run`, phases in
  onboarding and send). The others are `SendAttempt::Done` where it cannot
  happen, the network lookups for the wrong family (`btc_network_params`,
  `eth_network_params`) and the end of `build_thread`'s loop. The types should
  make each impossible.
- `unwrap()` on a lock of `known_hosts` in `electrum_connect` and
  `pin_first_use`, where `tofu_overlay::trust_new` recovers a poisoned lock
  instead. The `unwrap`s on slices after a length check become `expect` with the
  reason.
- Sentinels and look-alikes:
  - `fee_target_blocks` and `start_build` pick the fee tier by the start of its
    label: an enum.
  - `message: Option<(String, bool)>` in `OnboardingState` and `SettingsState`:
    a message enum.
  - `KnownHosts::pin(…, replace: bool)`: an enum.
  - `parse_chain` is `FromStr` for `ChainId`; `Outpoint::from_str` with two
    arguments is `Outpoint::new`.
  - `start_build` sends a placeholder `FeeRate` of 1 sat for the worker to
    overwrite: build `SendParams` in the worker.
- `CacheError` and `ErcError` write `Display` and `Error` by hand; use
  `thiserror`, as the other crates do.
- One thing written several times:
  - the TOFU mismatch triple (`host`, `pinned`, `presented`), in 36
    `TofuMismatch {` sites over 7 files
    (`git grep -o 'TofuMismatch {' -- '*.rs'`): one struct;
  - `retry::AttemptResult` and `SendAttempt<T>`: one type;
  - `keccak256` four times (two in the Ethereum crate, two in the Monero one),
    `hash160` twice, `minimal_be_bytes_*` three times, `field_text` three times,
    `mk_validator` twice, the P2WPKH, P2PKH and P2SH scripts in both
    `electrum.rs` and `psbt.rs`.
- Defaults repeated as literals: the idle timeout of 300 seconds (`LockConfig`,
  `SettingsState::read_config`, `DEFAULT_IDLE_TIMEOUT`) and the gap limit of 20
  (`default_gap_limit`, `AccountState::start_load`, `account::draw`). One
  constant each, `DEFAULT_IDLE_TIMEOUT_SECS` and `DEFAULT_GAP_LIMIT`, in
  `hodl-config`.
- Stale comments: `default_chains` (`config.rs`) places `try_endpoints` in
  `electrum.rs`, and it is in `active_chain.rs`; `cashaddr.rs` says decoding is
  out of scope and has a decoder.

## Slices, in build order

One commit per move, cut or rename, so a slice that lists several is several
commits. One source file per move slice. A slice that touches a file renames its
tests that state no property, in a commit of their own, and the test count stays
the same.

Every slice keeps the zeroize rules in `AGENTS.md`. A move carries each wipe
with its code. A cut passes secrets by reference, adds no copy or clone of one,
and leaves no exit path without its wipe.

### Before any move

1. **Stale statements.** Fix the trap in `AGENTS.md` that says a config that
   fails to parse is replaced by defaults (0.8.0 refuses it), and the two stale
   comments above. Proof: `a_config_that_does_not_load_stops_the_start`.
2. **Pin the Bitcoin family.** Tests only. Fixed keys, inputs and outputs; the
   exact hex from `sign_inputs`, `sign_inputs_p2sh_p2wpkh` and
   `sign_inputs_legacy_p2pkh` (Dogecoin, and Bitcoin Cash with its fork id), and
   from `sign_multi_source` with a fixed seed and a `Custom` fee. Add the
   sighash of the published BIP-143 P2WPKH example. Pin the results of
   `estimate_vsize`, `select_coins` and `apply_fee_fallback` too. Show each red
   by changing one input. Today the sighash tests only compare the code with
   itself.
3. **Pin Ethereum signed bytes.** Tests only. The raw bytes of a fixed
   `Eip1559Tx` signed with a fixed key, checked once against an independent
   implementation, with one case whose `r` or `s` starts with a zero byte.
   `sign_and_recover` recovers nothing today.
4. **Pin the stored formats.** Tests only. A vault blob and a cache blob as hex,
   written with a fixed salt and nonce and opened again; a `WalletScan`, a
   config with every key, an address book and a `known_hosts.toml` as 0.8.0
   writes them. These also guard the `argon2` and `chacha20poly1305` upgrades.
5. **Shared lints.** Add `[workspace.lints.clippy]`, turn it on in every member
   and fix what it finds. It goes first because `redundant_pub_crate` and
   `use_self` decide how moved items are written. Must not change behaviour:
   slices 2 to 4 stay green.
6. **Delete dead code** (three commits).
   - Bitcoin: `build_tx_for_address`, `sign_with_keys`, `listunspent`,
     `build_psbt` with its serializer and test; fold `build_tx_multi_source`
     into its inner function. Reword the `Chain` trait errors that name them.
   - The rest: the chain picker of the address book (`open_chain_picker`,
     `Mode::ChainPicker`, `pending_chain`), `run_default`, `run_with_timeout`,
     `new_unlock_with_timeout`, `sign_and_broadcast`, `TofuOrigin`,
     `eth_get_transaction_by_hash`, `eth_get_transaction_receipt`, and the
     network fields nothing reads. A test in `chain/tests.rs` calls
     `sign_with_keys`: it goes with it. Keep `DaemonRpcClient` for Monero
     sending.
   - `xtask`, whose one command does nothing, with its alias in
     `.cargo/config.toml` and its workspace entry.

### Moves

Proof for each: the line comparison and the test name list of `AGENTS.md`. The
old module re-exports every public item.

7. **`send.rs`.** `validate.rs` (the `validate_*` functions), `worker.rs`
   (`BroadcastPayload`, `SendAttempt`, `BuildOutcome`, `build_thread`,
   `try_build_once`, `start_broadcast`, `broadcast_thread`, `send_classify`),
   `draw.rs` (`draw*`), `contacts.rs` (`ContactPickerSource`, `short_address`,
   an `impl SendState` with the two book picker methods). The seed wipes in the
   workers move whole. `confirm.rs` is already apart: the quote, its keys and
   `draw_confirm`.
8. **`account.rs`.** `scan.rs` (`ScanEvent`, `ScanCtx`, `scan_thread_streaming`,
   `run_scan_attempt`, `single_address_scan`), `draw.rs` (`purpose_label`,
   `draw`, `draw_picker_overlay`, `ChainPickerSource`).
9. **Bitcoin `chain.rs`.** `chain/recipient.rs` (`decode_address_to_script`,
   `base58_recipient_script`, `purpose_script`), `chain/send.rs` (`InputHint`,
   the sequence constants, the multi-source build and sign, `check_coins`,
   `check_sendable`, `checked_fee`), `chain/scan.rs` (`BalanceSplit`,
   `UsedAddress`, `WalletScan`, the scan methods). The scan is a child of
   `chain` because it reads private fields and `scripthash_for`. The lib
   re-exports stay.
10. **`psbt.rs`.** `coins.rs` (vsize and `select_coins`), `script.rs` (script
    builders, `decode_p2wpkh_address`, `hash160`, `push_data`), `tx.rs`
    (`Outpoint`, `TxInput`, `TxOutput`, `write_varint`, `dsha256`),
    `sighash.rs`, `sign.rs` (serializers, `sign_inputs*`). `tx.rs` keeps
    `sighash.rs` and `sign.rs` from needing each other. Proven also by slice 2.
11. **`electrum.rs`.** `electrum/tls.rs` (TLS connects, `Pin`,
    `handshake_failure`, `unusable_certificate`, `TofuVerifier`,
    `cert_fingerprint_sha256`), `electrum/scripthash.rs`, beside
    `electrum/socket.rs`. `hodl_chain_bitcoin::electrum::ElectrumClient` keeps
    its path: the examples and the smoke workflow use it. A second commit lifts
    `TofuVerifier` out of `electrum_tls_config`.
12. **`active_chain.rs`.** `connect.rs` (`try_endpoints`, `endpoint_url`,
    `url_host`, `pin_first_use`, `electrum_connect`). Proven also by the pin and
    URL tests in the module.

### Cuts

Proof for each: the reviewer puts the pieces back and compares them with the old
function, plus what is named here.

13. **`App::run`** (two commits). One method per screen, then one TOFU and help
    overlay handler for Accounts and Addresses. It is cut before it moves,
    because it is one function. The tests that script its events cover the idle
    lock only, so the comparison is the proof. Each `continue`, `?` and
    `do_lock` keeps its effect (see "Where `App::run` skips a redraw"). List
    every difference between the two overlay copies and keep it.
14. **Move `app.rs`.** `app/accounts.rs`, `app/addresses.rs` (the screen
    methods) and `app/startup.rs` (`load_config`, `load_known_hosts`,
    `refuse_to_start`, `idle_timeout_from_config`). The address book and Receive
    methods stay in the parent. A move, after slice 13.
    `apps/hodl/tests/bad_files.rs` covers the start-up refusals.
15. **`broadcast_thread`.** Sign, then broadcast. The signing step owns the seed
    wipe on every path, the TOFU mismatch included, and the broadcast step never
    sees the seed. Proof: the fake node tests of `send.rs` and slices 2 and 3.
16. **`start_build`.** First a test that records the request made from a filled
    form, then the cut. The seed is still copied once into the worker.
17. **The scan worker** (two commits: `run_scan_attempt`, `poll_scan`). First a
    test against a fake Electrum node and a fake JSON-RPC node that records the
    requests sent and the events received.
18. **`from_chain_id`.** Proof: the `active_chain.rs` tests, the Tor proxy one
    included.
19. **Event loops** (two commits: `send::event_loop`, `lock::event_loop`). The
    wipes of `pending_unlock_pw` stay on every branch. Proof: the lock tests.

### Renames

20. **Internal names**, one commit each: the `FeeRate` variants (not stored on
    disk; slices 2 and 3 stay green), the Electrum method names without `get_`
    (the wire method strings stay), `keys` to `input`, the `FIELD_*` constants,
    `total_balance_atoms`, `parse_address`, `FollowedBroadcasts`, `m_cost_kib`
    (slice 4 proves the vault bytes). Also drop the `psbt` module, which holds
    only re-exports by then.

### Idiom

21. **Types passed around** (three commits): one TOFU mismatch struct; one
    attempt type; a send request struct in place of the long argument lists,
    which holds no seed and lets the worker build `SendParams`, with `expect`
    and a reason for any lint left. The mismatch overlay tests keep host, pinned
    and presented apart.
22. **Duplicates**, one commit each. Slices 2 to 4 and the address vectors prove
    the hashes and scripts.
23. **Fee tier.** A test for what each tier asks for, then an enum in place of
    the label prefixes.
24. **Panics.** `unreachable!` and `unwrap`: types that make the case
    impossible, `let … else`, or `expect` with its reason.
25. **Errors and constants**, one commit each: `thiserror` for `CacheError` and
    `ErcError`, the two default constants, the message enum, the `replace` enum,
    `FromStr` for `ChainId`, `Outpoint::new` and the `// SAFETY:` comment.

## What breaks silently here

- `the_documented_token_tables_parse` reads `config.rs` with `include_str!` and
  splits it at `pub struct TokenSpec`. If that type leaves the file, the split
  returns the whole file and the test can pass without reading the type's docs.
  No slice moves it.
- A forgotten `mod x;` drops tests while the run stays green: compare test
  names.
- `init_logging` (`apps/hodl/main.rs`) lists crate names in its filter. Moves
  inside a crate keep it working. It omits `hodl_core`, `hodl_config` and
  `hodl_chain_navio` today.
- `.github/workflows/smoke.yml` runs the example `hodl_electrum_smoke` by name
  and counts its `FAIL` lines.
- The items in `docs/backlog/` name source files and symbols; `AGENTS.md` names
  `broadcast_thread`, `lock.rs` and `send.rs`; module docs point at each other.
  Each slice greps for the old name and updates it.
- `include_str!` of `splash/art.txt` (`main.rs`, `splash.rs`) and the `#[path]`
  by which the `active_chain.rs` tests take in `electrum/test_server.rs` break
  loudly, not silently.

Nothing in CI lists tracked files or checks citations, and no filter names a
test or a source path. The plan files pass as they are. No crate is published to
a registry and the root manifest is a virtual workspace, so `AGENTS.md` ships in
no package.

## Checks

Per slice, before it lands: the commands in the project section of `AGENTS.md`
(format check, both clippy feature sets, build, `nextest`, doc tests, deny,
audit, machete, and the `--completions`, `--man` and `--man-dir` runs), plus the
proof the slice names.

Only CI proves Windows, macOS and the release builds for the five targets.
Nothing proves the `keyring` feature beyond linting, a real terminal, or a real
send on any network. After slices 15, 16 and 23, the owner should make one small
send on a test network per chain family that can send.

## Order against other work

1. 0.8.0 is tagged.
2. 0.8.1's fixes come first: the items under "Next: 0.8.1" in
   [the backlog](../backlog/README.md).
3. Then the refactor. The `r` and `s` fix is in before slice 3 pins those bytes.
4. Every other backlog bug lands before the slice that moves or cuts its
   function.
5. No other plan is open. No branch but Dependabot's holds unmerged work.
6. The open Dependabot pull requests change only the manifests and the lockfile
   today. `argon2` and `chacha20poly1305` wait for slice 4. An upgrade that
   needs code (`bip39` 3 in `mnemonic.rs`, `bls12_381` in the Navio crate) does
   not cross any move.

## Left alone

- `onboarding.rs`, `lock.rs`, `address_book.rs`, `config.rs`, `main.rs` and the
  CI YAML: one job each.
- The `String` payloads of `hodl_core::Error`: they drop the source error, but
  the crate serves only this app and changing them touches every error site.
- `UsedAddress::change` as a number: it is stored in the scan cache.
- The `bsc-mainnet` chain id: see "Names on disk".
- The `entries` table name in the address book and `known_hosts.toml`: no rule
  is broken, and a rename would break both files.

## Decisions for the owner

None.
