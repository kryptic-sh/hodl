# Backlog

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

## Shift-Tab does nothing in the forms

`to_input` in `crates/hodl-tui/src/keys.rs` does not map `KeyCode::BackTab`,
which crossterm sends for Shift-Tab, so it reaches `hjkl_form` as `Key::Null`.
The form moves focus back on `Key::Tab` with `shift` set. Found by reading
(2026-12-22), not by running it.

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
- **Turn on cargo-audit in CI.** (Asked 2026-11-28, checked 2026-12-22.) The
  owner wants every kryptic-sh repo we own to run both cargo-deny and
  cargo-audit in CI. This one runs only cargo-deny, in the `linux` job of
  `.github/workflows/ci.yml`; `audit: "true"` on that job's `rust-checks` step
  adds the other. It would fail today: `cargo audit` reads all of `Cargo.lock`,
  which lists optional dependencies no build turns on (so cargo-deny passes),
  and comparing it with the advisory database found RUSTSEC-2026-0594 (`cookie`
  0.18.2, fixed in 0.18.3), RUSTSEC-2026-0477 (`openssl` 0.10.79, fixed in
  0.10.80) and RUSTSEC-2026-0592 (`url` 2.5.8, fixed in 2.5.9). Update those
  three in the lockfile first, then turn it on. `cargo audit` itself has not
  been run.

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
  installed provider, or moving hodl to `aws-lc-rs` on purpose.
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
