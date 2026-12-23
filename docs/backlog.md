# Backlog

## Write a refactor plan: file sizes, seams and names (asked by the owner, 2026-12-23)

`AGENTS.md` now carries the org-wide rules on file size, seams, splitting and
naming. Write the plan that brings this repo in line with them, as
`docs/plan/NN-file-splits.md`, listed in `docs/plan/00-index.md` (neither exists
yet). No split starts before the plan is reviewed.

No file is past the limits (1,500 production or 3,000 test lines) at `19efd89`,
so the plan may turn out to be a short list, or to find nothing to do.

Between 1,000 and 1,500 production lines, to check for a second responsibility:
`crates/hodl-tui/src/send.rs` (1,445), `crates/hodl-tui/src/account.rs` (1,151),
`crates/hodl-tui/src/app.rs` (1,081).

The plan needs:

- **Seams.** Read each file whole and list its responsibilities; name each new
  module for what it owns. The line counts say where to look, not where to cut.
- **Long functions** that need cutting at their steps, whatever their file's
  size (not measured yet).
- **Names** that break the naming rules, listed from a read of the config keys,
  environment variables, CLI flags, constants, tests and modules (not checked
  yet). Existing names that break the rules are renamed too, each in a commit of
  its own.
- **Order:** one slice per file. No other plan is open; `release/v0.8.0` changes
  `send.rs`, so its split waits for that branch to land or is a script that can
  be rerun after it.
- **Secrets.** All three files hold `zeroize()` wipe sites or own what is wiped
  on drop. The plan must say that every slice keeps the zeroize rules in
  `AGENTS.md`: a move carries each wipe with its code, and a cut adds no
  by-value copy of a secret and no exit path that skips a wipe.

## Scope PR CI runs to the jobs a change needs (asked by the owner, 2026-11-28)

A pull request runs every CI job, whatever files it touches. Run only the jobs
whose inputs changed, judged from the PR's changed files. Not started.

- **What exists:** pull requests run `ci.yml` in full; no workflow filters by
  path.
- **How, without a new dependency:** a first job lists the PR's changed files
  against its base (`git diff --name-only`) and maps them to the jobs that need
  them, and the other jobs read its outputs in their `if:`. Changes to
  `.github/`, the lockfile or the toolchain pin select everything; in a Cargo
  workspace a changed crate selects its reverse dependencies too. A path-filter
  action such as `dorny/paths-filter` would be a new dependency, which is the
  owner's call.
- **Keep:** pushes to the default branch, tags and scheduled runs still run
  everything. A skipped job says why in the run summary rather than passing
  silently, and since a job skipped by `if:` reports as skipped, required checks
  and any release job's `needs` must tolerate it; one summary job to require is
  the usual answer.

## Ship OS keyring support

The owner decided on 2026-12-22 not to ship it yet and to hide the option. It is
behind the `keyring` feature of `hodl`, `hodl-tui` and `hodl-wallet`, which no
default or release build turns on: without it there are no `--keyring` flags, no
`hodl keyring` subcommand and no onboarding checkbox. To ship it:

- Enable the feature by default in `apps/hodl/Cargo.toml`.
- Check that the `vendored` libdbus of the `keyring` dependency builds in the
  musl and cross (`cargo zigbuild`) release builds of the `build` job.
- Test storing, auto-unlock and `hodl keyring remove` on each OS. Nothing has
  exercised them: CI tests run without the feature, and only the Linux job lints
  the code behind it.
- Decide what happens when no keyring service runs. `load_password` in
  `crates/hodl-wallet/src/keyring.rs` turns that into `Ok(None)`, and a failed
  `store_password` is only logged, so the user is not told.
- Decide what to do about old meta files. Earlier releases wrote
  `keyring = true` when the checkbox was ticked, though nothing was stored, so a
  build with the feature would store the password at the next manual unlock (the
  self-recovery path in `event_loop`, `crates/hodl-tui/src/lock.rs`).
- Document the option in the README and announce it in the changelog, and drop
  the "without the `keyring` feature" notes and tests.

## Sending on the UTXO chains (found at the 0.8.0 cut, 2026-12-23)

Read from the code, not run; 0.7.1 has all of them. The 0.8.0 changelog lists
them under Known limitations, so a fix also removes its entry there while 0.8.0
is unreleased.

- **hodl cannot spend its own change.** `sign_multi_source`
  (`crates/hodl-chain-bitcoin/src/chain.rs`) sends change to `…/1/0`, and
  `build_tx_multi_source_inner` collects coins only from the receive branch:
  `gap_scan` ignores its `_change` argument, since `Chain::derive` has no change
  level. The balance scan walks both branches, so the change is shown but can't
  be sent. Fix: collect coins from both branches, with each `InputHint`'s
  `change` set. Prove it with a test that spends a coin on the change branch.
- **Dogecoin and Bitcoin Cash fees are too low.** `estimate_vsize`
  (`crates/hodl-chain-bitcoin/src/psbt.rs`) uses segwit sizes for every
  `Purpose`; BIP-44 inputs and outputs are larger. It needs sizes per purpose,
  tested against a signed transaction's length.
- **P2SH recipients pass the form and fail at signing** on Dogecoin and Bitcoin
  Cash (`bitcoincash:p…`): `validate_base58_for_chain` in
  `crates/hodl-tui/src/send.rs` accepts what `decode_address_to_script` refuses.
  Support them in the latter, or refuse them in the form.
- **The Custom fee tier is ignored except on Bitcoin and its testnet.** The form
  offers it on every chain, `start_build` drops the typed rate, and the send
  pays the Normal estimate without a word.

## Sends on Ethereum and BSC fail (found at the 0.8.0 review, 2026-12-23)

Read from the code, not run; 0.7.1 has it too. The 0.8.0 changelog lists it
under Known limitations, so the fix, meant for 0.8.1, also updates that list.

- `SendState::start_build` (`crates/hodl-tui/src/send.rs`) leaves
  `SendParams::from` empty, and `EthereumChain::build_tx`
  (`crates/hodl-chain-ethereum/src/chain.rs`) passes it to
  `eth_getTransactionCount` and `eth_estimateGas`. A node refuses `""`, so every
  attempt fails before signing. Fix: set `from` to the account's address
  (`ActiveChain::derive(seed, account, 0)`) in `try_build_once`, with a test
  against a fake node that checks which sender it is asked about. No send gets
  past that call today, so prove the whole send on a test network too.

## The idle lock works only on the Accounts screen (found at the 0.8.0 review, 2026-12-23)

Read from the code, not run. The 0.8.0 changelog lists it under Known
limitations, so a fix also removes its entry there while 0.8.0 is unreleased.

- `App::run` (`crates/hodl-tui/src/app.rs`) compares `last_activity` with
  `idle_timeout` only in the `Screen::Accounts` arm. The Addresses, Receive,
  Send and Settings screens never lock. Fix: one check for every unlocked
  screen, the ones with their own event loop included, with a test per screen.
- The same arm resets `last_activity` while `AccountState::is_scanning`, so a
  scan that hangs while connecting (next entry) holds the lock off for good.
  Fix: stop counting a running scan as activity, or bound how long it counts.

## Electrum connects have no timeout, and a reply no deadline (found at the 0.8.0 review, 2026-12-23)

Read from the code, not run, in `crates/hodl-chain-bitcoin/src/electrum.rs`.
Both leave a worker blocked, `Cancel` being checked only between requests, and a
broadcast thread stuck while connecting to sign keeps its copy of the seed, past
a lock too, until the process ends.

- The TCP connect and the SOCKS5 handshake are not bounded. Fix: bound both,
  tested with a peer that never replies.
- `REPLY_TIMEOUT` bounds each read, not a handshake or a reply: a server or an
  interceptor sending a byte just inside it holds the worker for as long as it
  likes, the seed with it during a build. `MAX_REPLY_LEN` bounds only the
  memory. Fix: a deadline for the whole of each, tested with a peer that
  trickles.

## Sending on Navio does not work (found at the 0.8.0 review, 2026-12-23)

Read from the sources of `nav-io/navio-core`, `nav-io/electrumx` and
`nav-io/navio-electrum`, not tried on the network. The 0.8.0 changelog lists it
under Known limitations.

- `COutPoint` in navio-core is the output's hash alone (`Outid`), with no index.
  `build_tx_multi_source` and `sign_multi_source`
  (`crates/hodl-chain-bitcoin/src/chain.rs`) write a txid and an index.
- An output carrying confidential data is serialized differently too, and a
  BLSCT transaction has a signature after its lock time, so `output_of`
  (`crates/hodl-chain-bitcoin/src/prevtx.rs`) cannot read what a coin comes
  from. `check_sendable` (`chain.rs`) turns every send down until both are done.
- nav-io's electrumx reports every output's `tx_pos` as 0.

## Shift-Tab does nothing in the forms

`to_input` in `crates/hodl-tui/src/keys.rs` does not map `KeyCode::BackTab`,
which crossterm sends for Shift-Tab, so it reaches `hjkl_form` as `Key::Null`.
The form moves focus back on `Key::Tab` with `shift` set. Found by reading
(2026-12-22), not by running it.

## The scan-cache key is copied by value and not wiped

Found by reading (2026-12-23), against the zeroize rules in `AGENTS.md`. Other
copies of the key were not audited.

- `ScanCache::open` (`crates/hodl-tui/src/scan_cache.rs`) takes the cache key,
  derived from the seed, as `[u8; KEY_LEN]` by value, and the caller's `key`
  local in `crates/hodl-tui/src/app.rs` is never zeroized. Only the copy the
  `ScanCache` owns is wiped on drop.
- `encrypt_with` (`crates/hodl-wallet/src/cache.rs`) returns on an encryption
  error before it wipes `key_copy`.

## The "KDF strength" setting does nothing

Found by reading (2026-12-23). Settings saves `Config::kdf`, but
`crates/hodl-tui/src/onboarding.rs` always creates and restores wallets with
`KdfParams::default()`, and nothing else turns a `KdfPreset` into parameters.

## The Monero LWS client ignores the Tor proxy

Found by reading (2026-12-23). `ActiveChain::from_chain_id`
(`crates/hodl-tui/src/active_chain.rs`) builds the client with
`LwsClient::new(url)`, not `with_socks5`. No traffic goes out today:
`MoneroChain::balance` and `history` return an error before any request. Fix it
before wiring either up.

## CI

- **Unverified until the next tag: the release jobs run on the shared actions.**
  The Alpine job (`alpine`), the release notes (`github-release`), `aur-bin` and
  `brew-tap` call `kryptic-sh/actions`, pinned by commit to `v0.9.0`. `alpine`,
  `aur-bin` and `brew-tap` take the package's description, license, homepage and
  binaries from the `hodl` crate's `Cargo.toml` (`cargo metadata`), and `alpine`
  and `aur-bin` its maintainer (the first of `authors`) too. Those three also
  run the binary for the completions and man pages they install;
  `github-release` reads none of them. The `build` matrix runs as a dry run on
  every non-PR push, and on a tag its archives go to `github-release` as
  artifacts, which creates the release from them (the handoff is new and only a
  tag run exercises it). `rehearse-release` dry-runs the notes and the Alpine
  package on every push to `main`, and the AUR and Homebrew channels whenever
  the current version's release exists (the bump commit's own run, before its
  tag, skips them). The `preflight` job, the `needs` and `if` gating, the
  `release` environment, the SSH keys and the first real push through `aur-bin`
  and `brew-tap` have only been checked by dry runs and static checks. Only a
  tag run proves them, and tags cannot be moved. The next release is the proof,
  checked by hand (the `.apk` is on the release, the notes are the changelog
  section, the AUR and tap pushes ran in the `release` environment) until a
  `release-verify` action exists.

## Dependencies

- **`deny.toml` `targets` leaves out the shipped Windows target.** (2026-12-22.)
  The comment above `[graph] targets` says the list is the targets hodl ships
  and that the Windows subtree `keyring`'s `windows-native` pulls in is never
  built on them. But `build` ships `x86_64-pc-windows-msvc`, so `cargo deny`
  never checks that subtree's advisories, licenses or bans. Owner's call: add
  the Windows target (may turn `cargo deny check` red until the subtree is
  cleared) or reword the comment to say Windows is deliberately unchecked. Found
  while dropping the Intel macOS target; not changed then, since it predates
  that change.

- **No external known vector for the Monero (Ledger scheme) derivation.**
  (2026-12-13.) `derive_keys` (`m/44'/128'/0'/0/0`, keccak256, `sc_reduce32`
  chain) is only pinned by `abandon_seed_matches_pre_dalek5_derivation`, a
  regression value recorded from hodl on `curve25519-dalek` 4.1.3, and by
  structural tests; `standard_address_shape` keeps its TODO. Searches found no
  published vector. Candidate sources, none checked: the `LedgerHQ/app-monero`
  tests and docs, Cake Wallet and Monerujo test fixtures, or a Ledger device or
  Speculos run on a known seed (a real-implementation derivation, not a
  published vector). bip-utils is not a source: its Monero support uses BIP-44
  plus SLIP-0010, a different scheme that does not match the official wallets.
- **The next `cargo update` or cut must handle `ureq` 3.6's `aws-lc-rs`
  default.** (2026-12-13.) `ureq` 3.6.0 defaults `rustls` to the `aws-lc-rs`
  provider (and adds `aws-lc-sys`, a C build, on every target), while
  `hodl-chain-bitcoin` enables `rustls/ring`. With both providers built,
  `ClientConfig::builder()` in `electrum_tls_config`
  (`crates/hodl-chain-bitcoin/src/electrum.rs`) cannot pick a process default
  and panics on the first Electrum TLS connect (traced in source, not run).
  `Cargo.lock` stays on `ureq` 3.5.2 for now. Moving needs either `ureq` with
  `default-features = false` and `rustls-no-provider` plus an explicitly
  installed provider, or moving hodl to `aws-lc-rs` on purpose. `rustls` stays
  on 0.23.47 for the same reason: 0.23.48 deprecates the ring provider and
  `ClientConfig::builder()`. `openssl` stays on 0.10.80, and
  `dbus-secret-service` with it: the next one pulls a newer vendored OpenSSL.
- **Two RustCrypto generations are in the tree.** `k256` 0.14 and `bip32` 0.6
  (moved on 2026-10-27 to clear RUSTSEC-2026-0387 in `crypto-bigint` 0.5) are on
  `digest` 0.11 / `rand_core` 0.10, while other dependencies are still on
  `digest` 0.10 / `rand_core` 0.6, so `deny.toml` skips the old generation's
  crates. Each has a release on the new generation except where noted:
  - `argon2` 0.5 → 0.6 (with `password-hash` 0.6, `blake2` 0.11): the wallet
    file's KDF. Before moving, confirm 0.6 derives the same key from the same
    parameters, or existing wallets stop opening; a test that opens a wallet
    file written by 0.5 would pin it.
  - `chacha20poly1305` 0.10 → 0.11 (`aead` 0.6, `cipher` 0.5): the wallet file's
    cipher. Same check: an existing file must still decrypt. It also drops the
    `chacha20` 0.9 skip, beside `rand` 0.10's `chacha20` 0.10.
  - `bls12_381` 0.8 → 0.9: Navio. Moves `ff` / `group` to 0.14, but 0.9 is still
    on `digest` 0.10.
  - No release yet: `bs58` 0.5.1 (its latest) uses `sha2` 0.10, `ring` uses
    `getrandom` 0.2, and `hkdf` 0.12 uses `hmac` 0.12.

  Drop each `skip` in `deny.toml` once nothing pulls that version.

- **hodl reads the terminal through crossterm; hjkl 0.46 uses ttyr.** The
  `hodl_tui::keys` module converts crossterm keys to hjkl's `Input` and drives
  pickers itself, mirroring what `hjkl-engine-tui` and `hjkl-picker-tui` did in
  0.43. Moving hodl's event loop and backend to ttyr would let it use hjkl's
  `ttyr_to_input` and `hjkl_picker_tui::handle_key` again and drop the
  `signal-hook@0.3` skip in `deny.toml`, but adds `ttyr` as a direct dependency:
  the owner's call.

## Upstream

- **hjkl-form text fields wrap at `textwidth` under hjkl's default
  `formatoptions`.** Since hjkl 0.45 the default is `"tro"`, and
  `TextFieldEditor` builds its editor with `Options::default()`, so typing past
  column 79 with a space breaks the line; a single-line field's `text()` then
  returns only the first line. Verified with hjkl 0.46.0 by typing 145
  characters into a one-row field: 79 came back. `hodl_tui::keys::form_key` pins
  `FIELD_FORMATOPTIONS` to `"ro"` before every key (it must, because `set_text`
  rebuilds the editor). Fixing it in hjkl-form would let that go.
