# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Navio (NAV) support, replacing NavCoin. New `hodl-chain-navio` crate
  implementing the BLSCT identity layer against nav-io/navio-core: EIP-2333
  BLS12-381 key derivation, the Navio key tree
  (`master → child(130) → transaction → view/spend`), stealth sub-address
  derivation, and the modified-bech32 codec `nav1…` confidential addresses use.
  Pinned by navio-core's own golden vectors — the ten mainnet addresses in
  `blsct/wallet/keyman_tests.cpp` are reproduced byte for byte — plus the
  published EIP-2333 test vectors.
- `hodl --completions <SHELL>` prints a completion script (bash, zsh, fish,
  powershell or elvish), `hodl --man` the man page, and `hodl --man-dir <DIR>`
  writes `hodl.1` and a page for each subcommand (`hodl-init.1` and the rest)
  into an existing directory. None of them touches the data directory.

### Fixed

- **The Homebrew formula loads on Homebrew 7.** Homebrew now loads every formula
  in a tap for each OS and architecture when it taps it, and this one only had
  its URLs under `on_macos`, so `brew tap kryptic-sh/tap` failed with "invalid
  syntax in tap" and no kryptic-sh tool could be installed. The URLs moved out
  of `on_macos` and `depends_on :macos` keeps the formula macOS-only.
- Recipient addresses are now checked for chain identity on every path.
  `decode_p2wpkh_address` discarded the bech32 HRP, so a `bc1q…` pasted into the
  Navio send form (or an `nv1q…` into Bitcoin's) encoded a valid scriptPubKey
  and the send went out on the wrong chain. The send screen only checked the
  base58 shape, never the version byte, so a `1…` or `D…` passed there too. Both
  are now checked at the front door and again at signing time. This also closes
  the same holes between BTC, LTC and DOGE.
- A segwit wallet can pay a legacy recipient again. `decode_address_to_script`
  keyed the recipient's script type off the _wallet's_ purpose, so a BIP-84
  wallet — which is now Navio's default, and already was Bitcoin's and
  Litecoin's — rejected every base58 address with a bech32 parse error after the
  user had entered an amount, even though the send form accepted it. The
  recipient's script type has nothing to do with the sender's keys.
- An address book containing a contact on a retired chain no longer loads as
  empty. `AddressBook::load` is consumed with `unwrap_or_default()` and the
  address-book screen writes the whole struct back, so one `chain = "nav-coin"`
  entry would have blanked the book on open and destroyed every other contact on
  the next edit. The stale entry is dropped, the rest kept, and a book that
  genuinely fails to parse no longer opens at all — it can't be overwritten by
  an edit.
- The Alpine `.apk` release package is built by the shared `alpine-apk` action
  in a pinned Alpine image instead of an unpinned `alpine:latest`, whose abuild
  3.18 moved its signing keys and would have failed the next `.apk`. Beside
  `/usr/bin/hodl`, the licence and the README, it now installs the man pages and
  completions listed under Changed. A prerelease tag (`v1.2.3-rc1`) does not
  build an `.apk`, as an Alpine package version cannot hold a hyphen.
- A `workflow_dispatch` run from a branch builds the release matrix and goes
  green without uploading anything. It used to fail at the upload step, which
  needs a tag; the upload steps now run only on a `v*` ref.
- The certificate mismatch prompt now opens. A server showing another
  certificate than the pinned one, a renewed one included, was reported as a
  network error, and the way on was to edit `known_hosts.toml`. When no other
  server of the chain connects, hodl now shows both fingerprints and asks.

### Security

- **Electrum TLS connections check that the server holds the key of its
  certificate.** Any handshake signature was accepted, so someone who could
  intercept your connection passed the pin, or a first connection, with the
  server's certificate, which is public. They could show false balances and
  history, see which addresses you asked about, and hold back or read what you
  sent. TLS through Tor was open to the exit node in the same way.
- **Breaking: an Electrum certificate hodl cannot check is refused:** an X.509
  v1 certificate, or one whose key is not RSA of 2048 to 8192 bits, P-256, P-384
  or Ed25519. If your own server has such a certificate, reissue it as v3 with
  one of those keys, and trust the new one when hodl asks. The default testnet
  servers `testnet.qtornado.com` and `v22019051929289916.bestsrv.de` have v1
  certificates and are no longer defaults; a `config.toml` saved from Settings
  still lists them, so remove them there.
- **A send above a fee ceiling is refused.** hodl used whatever fee rate the
  server quoted, so a hostile or broken server could turn all your change into
  fee. A rate or a total fee above these is now refused, a typed custom rate
  included, with a message naming the fee and the limit. hodl still does not
  show the fee before you send.

  | Chain               | Rate            | Total fee |
  | ------------------- | --------------- | --------- |
  | Bitcoin and testnet | 5,000 sat/vB    | 0.25 BTC  |
  | Litecoin            | 5,000 sat/vB    | 1 LTC     |
  | Dogecoin            | 500,000 sat/vB  | 100 DOGE  |
  | Bitcoin Cash        | 1,000 sat/vB    | 0.1 BCH   |
  | Navio               | 10,000 sat/vB   | 10 NAV    |
  | Ethereum            | 10,000 gwei/gas | 0.5 ETH   |
  | BNB Smart Chain     | 1,000 gwei/gas  | 0.1 BNB   |

- **Sends on Bitcoin, Litecoin, Dogecoin and Bitcoin Cash check what each coin
  is worth.** hodl took the server's word for it, and an understated coin has
  the difference paid as fee, past any ceiling. On Dogecoin, whose signatures do
  not cover the value, one lie was enough. On the other chains a signature
  covers its own coin's value only, so a server could lie about a different coin
  in each of two attempts, as when you send again after a failure, and join the
  signatures into one valid transaction. hodl now fetches the transaction each
  coin comes from, checks it against the coin's txid, and refuses the send,
  naming the server, if the value or the address differs or the transaction
  cannot be had. An unconfirmed Litecoin coin from a transaction with a MWEB
  part cannot be checked: the send is refused until it is confirmed. Until you
  upgrade, send only through a server you trust, and do not retry a failed send
  through one you do not.
- **A server that stops answering is given up on.** hodl waited without end for
  one that fell silent in a TLS handshake or over a reply; it now drops it after
  30 seconds, and refuses a reply longer than 16 MiB.
- **Breaking: an Electrum URL with an unknown scheme, or a `tls` value that
  disagrees with it, stops hodl at start.** Anything but `ssl://` and `tls://`,
  `SSL://` and typos included, connected in plain text, and `tls` was never
  read, so your addresses and transactions could cross the network unencrypted.
  Write `ssl://` or `tls://` with `tls = true`, or `tcp://` with `tls = false`.
- Dependencies updated to clear the advisories that turned `cargo-deny` red:
  RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659 in `serde_json`
  (1.0.154 → 1.0.157), and the yanked `serde`, `serde_core` and `serde_derive`
  (1.0.229 → 1.0.230), `ecdsa` (0.17.0 → 0.17.1) and `pin-project-lite` (0.2.17
  → 0.2.19). `curve25519-dalek` 4.1.3 → 5.1.0 (with `fiat-crypto` 0.2.9 →
  0.3.0), which clears RUSTSEC-2026-0620, an AVX-512 scalar multiplication bug.
  hodl's default build was never exposed: 4.1.3 only built the AVX-512 backend
  on a nightly rustc, and 5.x builds it on stable only with AVX-512 target
  features. The workspace now enables `precomputed-tables`, without which 5.1
  fails to compile for such targets (`-C target-cpu=native` on an AVX-512 IFMA
  CPU). Monero key derivation is pinned by a regression test recorded on 4.1.3.

### Changed

- The AUR, Alpine and Homebrew packages install the man pages and the bash, zsh
  and fish completions.
- The AUR (`hodl-bin`) and Homebrew publishes run on the shared `aur-bin` and
  `brew-tap` actions of `kryptic-sh/actions` (`v0.9.0`), which generate the
  PKGBUILD, `.SRCINFO` and formula from the release's `.sha256` assets and check
  them (the AUR in an Arch container, the formula with `brew style`) before the
  push. `pkg/aur/PKGBUILD-bin.in` and `pkg/homebrew/hodl.rb.in` are gone. A
  prerelease tag no longer publishes to either channel.
- The AUR, Homebrew and Alpine packages take their metadata from the `hodl`
  crate's `Cargo.toml`, which now has a description. All three describe hodl as
  "Light crypto wallet for the terminal" (the AUR adds "(binary release)"),
  replacing "Light crypto wallet for the terminal — multi-chain TUI built on
  ratatui", and link to `https://www.kryptic.sh/projects/hodl/`, replacing
  `https://hodl.kryptic.sh/`. The AUR package's maintainer is now
  `mxaddict <mxaddict@kryptic.sh>`, replacing
  `kryptic.sh <hello at kryptic dot sh>`, and the `LICENSE` in the AUR
  repository is the 0BSD license that covers the package sources (the PKGBUILD)
  under Arch's RFC 40, replacing a copy of hodl's MIT license; hodl itself stays
  MIT. `hodl --help` gives the same description.
- Updated the `hjkl-*` crates to 0.46.0 together (`hjkl-config` and
  `hjkl-splash` from 0.27, `hjkl-form` and `hjkl-picker` from 0.3,
  `hjkl-clipboard` from 0.4), which brings hjkl's vim-compatibility fixes to
  every form field. `hjkl-ratatui` is replaced by `hjkl-editor-tui`, its
  successor. hjkl's `-tui` crates now take ttyr's key events, so hodl, which
  still reads the terminal through crossterm, converts its keys for forms and
  pickers itself and no longer depends on `hjkl-engine-tui` or
  `hjkl-picker-tui`. Form fields keep hjkl's old `formatoptions` of `ro`: hjkl
  0.45's new default wraps typed text at `textwidth`, which would have cut a
  single-line field such as a password at column 79 once it held a space.
  `hjkl-engine` now pulls in `hjkl-bonsai` and tree-sitter (through
  `hjkl-lang`).
- Bumped `rand` 0.8 → 0.10. Mnemonic entropy, the vault's salt and nonce and the
  cache's nonce still come from the thread-local generator (`rand::rng()`,
  formerly `thread_rng()`), which is still ChaCha12 seeded from the operating
  system. `bip39` no longer enables its `rand` feature, which hodl never called
  and which kept `rand` 0.8 in the build.
- Bumped `ureq` 2 → 3 for the Ethereum and Monero RPC clients. The clients share
  one agent setup in `hodl_core::http`, which keeps ureq 2's behaviour: no proxy
  from the environment, a 30-second connect timeout, at most five redirects, and
  a 10 MiB cap on a response body. A `socks5://` proxy still resolves host names
  on the proxy, so Tor users leak no DNS lookups: ureq 3 resolves them locally
  unless the URL says `socks5h://`, and hodl now asks for that itself.
- Bumped `k256` 0.13 → 0.14 and `bip32` 0.5 → 0.6 (with `sha2` 0.11, `ripemd`
  0.2 and `hmac` 0.13), which moves `crypto-bigint` 0.5.5 → 0.7.10 for
  RUSTSEC-2026-0387: subtraction, division and Montgomery multiplication meant
  to be constant-time could branch on secret values. `crypto-bigint` sits under
  `k256` (through `elliptic-curve`), which derives the BIP-32 keys and signs
  Bitcoin-family and Ethereum transactions.
- Bumped `rustls-webpki` 0.103.15 → 0.103.16 for RUSTSEC-2026-0382 and
  `webpki-roots` 1.0.7 → 1.0.11 for RUSTSEC-2026-0381, which stop trusting
  certificate paths through distrusted emSign intermediates and drop the emSign
  ECC Root CA - G3. `webpki-roots` is the root store `ureq` uses for the
  Ethereum and Monero RPC clients.
- Bumped `rustls` 0.23.40 → 0.23.46 (with `rustls-webpki` 0.103.15) for
  RUSTSEC-2026-0285, RUSTSEC-2026-0346, RUSTSEC-2026-0348 and RUSTSEC-2026-0349:
  TLS 1.3 handshake messages accepted across encryption levels, `Debug` output
  exposing TLS secrets, 1 GiB Brotli certificate decompression before
  authentication, and a ServerHello downgrade to classical key exchange. It
  carries the Bitcoin Electrum connection and the Ethereum and Monero RPC calls.
- **Breaking:** `ChainId::NavCoin` is now `ChainId::Navio`. The config key
  changes from `[chains.nav-coin]` to `[chains.navio]`. A config carrying the
  old key now loads with that one block dropped and a warning, instead of
  failing to parse — which, since `hodl` loads its config with
  `unwrap_or_default()`, would have silently discarded every other setting in
  the file. Navio then picks up its curated default. A chain key that is neither
  current nor a known legacy name is still a hard error.
- Navio transparent addresses use verbytes `0x35` / `0x55` and the `nv` segwit
  HRP, following nav-io/electrumx and nav-io/navio-electrum. navio-core's
  `chainparams.cpp` still carries Bitcoin's inherited `0` / `5` / `"bc"`, which
  would make Navio addresses indistinguishable from Bitcoin's.
- Navio derives BIP-44/49/84/86, defaulting to BIP-84 native segwit. Segwit is
  active from height 0 and taproot is `ALWAYS_ACTIVE` on Navio, so the BIP-44
  restriction NavCoin needed no longer applies.
- Navio's `estimatefee` fallback is 1 sat/vByte, navio-core's minimum relay fee,
  replacing NavCoin's 100 sat/vByte navcoin-js default.
- Default Navio endpoint is `electrum.nav.io:50002` — the single mainnet server
  nav-io/navio-electrum ships — replacing the `*.nav.community` list.
- Pinned `mlugg/setup-zig` to zig 0.15.1 to skip `build.zig.zon` lookup and fix
  post-step CI noise.
- Bumped `crossbeam-epoch` 0.9.18 → 0.9.20 for RUSTSEC-2026-0204.
- Navio's scan cache moved to its own `navio.cache` filename. A `nav.cache`
  written by an older NavCoin install holds a different chain's addresses and
  balances, so it is now ignored rather than hydrated as Navio.
- The GitHub release notes are the changelog's section for the tag, replacing
  GitHub's generated notes. The release jobs now wait for every check job (one
  each for Linux, Windows and macOS), and a `preflight` job checks the tag
  against the workspace version and the changelog's section before the build
  makes anything public. The AUR, Homebrew and Alpine jobs run only after the
  release notes succeed, and the AUR and Homebrew jobs run in the `release`
  environment.

### Removed

- **The OS keyring option.** `hodl init --keyring`, `hodl restore --keyring`,
  the onboarding checkbox "store password in OS keyring" and
  `hodl keyring remove` never stored, read or deleted anything in the OS
  keyring: no build turned the `keyring` feature on, and the stand-ins used
  without it reported success. The flags and the subcommand are now rejected as
  unknown. A wallet whose meta file says `keyring = true` opens with the
  password prompt, as it already did. A build with `--features keyring` still
  has the option, untested on every OS.
- Intel macOS (`x86_64-apple-darwin`) release archives and Homebrew support.
  From the next release hodl ships macOS builds for Apple Silicon only: the
  release has no `hodl-<tag>-x86_64-apple-darwin.tar.gz` and the Homebrew
  formula installs on Apple Silicon only (`depends_on arch: :arm64`).

### Known limitations

- **Sending NAV does not work.** navio-core names a coin being spent by the hash
  of its output, where hodl writes a transaction id and an index, as Bitcoin
  does. hodl refuses a NAV send before asking the server for anything. What you
  receive at a hodl address shows in the balance and cannot be spent from hodl.
- Navio support covers the **transparent** side only: balance, history and
  receive operate on Navio's script outputs (sending does not work: see above).
  Sending to a BLSCT (`nav1…`) recipient is rejected with an explanatory error;
  building a confidential transaction needs Bulletproofs+ range proving,
  set-membership proofs and BLS aggregate signing, none of which are
  implemented.
- **hodl does not yet display a BLSCT receive address.** The derivation is
  implemented and verified, but hodl can neither scan nor spend BLSCT outputs,
  and its vault stores only the stretched 64-byte BIP-39 seed — so it derives
  via navio-core's mnemonic-_with_-passphrase path, while navio-core and
  navio-electrum use the raw 32-byte entropy when the passphrase is empty (the
  default). Funds sent to an address hodl derived that way would be recoverable
  by no shipping wallet, so the address is not surfaced. Lighting it up needs
  either the vault to carry BIP-39 entropy (`BlsctKeys::from_bip39_entropy` is
  ready for it) or BLSCT scanning to land.
- Navio's transparent addresses derive at `m/84'/130'/0'`. navio-electrum uses
  coin type 0, so recovering hodl-derived NAV there needs a custom derivation
  path added. See `crates/hodl-chain-navio/README.md`.
- **Monero shows a receive address only.** hodl reads no Monero balance or
  history and sends none, and the accounts screen shows an error for the chain.
  The address is on the Receive screen (`r`), and only with an `lws` endpoint
  listed under `[chains.monero]`, though hodl asks it nothing for the address.
- **The idle lock works only on the Accounts screen.** On the Addresses,
  Receive, Send and Settings screens an unlocked wallet stays unlocked, and on
  the Accounts screen it does not lock while a scan runs, so a scan stuck
  connecting to a server keeps it open. Lock or quit before you leave hodl
  unattended.

## [0.7.1] - 2026-05-06

### Added

- `hodl keyring remove [name]` now prompts `[y/N]` before deleting the OS
  keyring entry; pass `-y` / `--yes` to skip. EOF on stdin (piped) is treated as
  abort. Closes #21.
- Lock screen renders an "auto-lock in NmNNs" hint below the keybind line. Color
  shifts to yellow in the final 30 s. Closes #22.
- Lock screen `1`–`9` keys (Normal mode) jump straight to the Nth wallet in the
  alphabetical list — same wallets the `w` picker shows, no overlay.
  Out-of-range slots surface a "no wallet at slot N" hint. Closes #29.

## [0.7.0] - 2026-05-06

### Added

- Splash screen animation at TUI launch via `hjkl-splash`. The cursor traces the
  H, O, D, L letterforms over the figlet "ANSI Regular" art block, then
  transitions to the lock / onboarding screen. Total animation runs ≤1.5 s; any
  keypress aborts immediately. Disable with `[ui] splash = false` in
  `~/.config/hodl/config.toml` (default `true`; existing configs without a
  `[ui]` block get the splash automatically). Art block moves from
  `apps/hodl/src/art.txt` to `crates/hodl-tui/src/splash/art.txt` as the single
  source of truth shared between the splash module and the `--help` banner.
  Closes #20.
- Keyring opt-in checkbox in the create + restore onboarding forms. Closes the
  deferred TUI-toggle item from #17 — first-run users no longer need to remember
  the `--keyring` CLI flag. The checkbox is the source of truth at submit time;
  passing `--keyring` pre-ticks it.

### Changed

- `hjkl-splash` 0.1 → 0.2. The new release made `Splash` own its time source:
  `Splash::new` anchors a wall-clock origin, `cells()` reads the current tick
  internally, and `advance()` is gone. The splash run loop now redraws at a
  fixed cadence and caps the total animation by elapsed wall-clock time instead
  of by manual tick count.

### CI

- `deny.toml` `[graph] targets` pinned to the actual ship platforms (Linux
  glibc/musl + macOS x86_64/aarch64). `keyring`'s `windows-native` feature pulls
  the entire Windows transitive subtree into `Cargo.lock`; without a `targets`
  filter, cargo-deny saw 4 versions of `windows-sys`, 2 of `windows-targets`,
  and the full leaf-crate matrix as ban violations. Those crates are gated on
  `cfg(windows)` and never built on the platforms we ship to, so dropping them
  from the analysed graph is the correct fix.

## [0.6.0] - 2026-05-05

### Added

- Opt-in OS keyring backend for vault password storage. New `keyring` Cargo
  feature on `hodl-wallet` wraps Secret Service / macOS Keychain / Windows
  Credential Manager via `keyring` v3 with the per-platform feature flags
  matched verbatim to the inbx 0.3.2 set (avoids the mock-backend silent-failure
  trap). Threat model: stores the typed vault password as a bearer credential
  keyed by wallet name; Argon2id + ChaCha20-Poly1305 seed-at-rest crypto is
  unchanged. Wired through `hodl init --keyring` / `hodl restore --keyring` for
  opt-in on creation, and a new `hodl keyring remove [name]` subcommand for
  opt-out. Lock screen tries a keyring auto-unlock before showing the password
  prompt and self-recovers by re-storing after a manual unlock if the entry was
  wiped out-of-band. Per-wallet sidecar `<name>.meta.toml` carries the
  `keyring: bool` flag — missing file returns default, so pre-feature wallets
  keep working unchanged. Zeroize discipline preserved on every exit path.
  Closes #17.
- Per-row spinner in the Addresses sub-view. Rows whose balance is still being
  fetched render with `hjkl_ratatui::spinner::frame()` in the confirmed/pending
  columns and a dimmed style; rows backed by a completed fetch show the final
  number. Live in-flight set is driven by new `ScanEvent::AddressDiscovered` /
  `ScanEvent::AddressCompleted` events emitted from the streaming scan worker.
  Closes #5.

### Fixed

- Electrum smoke CI workflow: `cargo run --example` now passes
  `-p hodl-chain-bitcoin` so the example resolves outside the default-run
  package, and the issue title uses `wc -l` instead of `grep -c | echo 0` to
  avoid embedding a stray newline (`Electrum smoke: 0\n0 endpoint(s) down`).
  Defensive fallback issue title surfaces when the smoke binary itself fails to
  produce FAIL lines.

### Docs

- Endpoint retention policy documented in `default_chains()`
  (`crates/hodl-config/src/config.rs`) — defaults stay in even when smoke flags
  them down; `try_endpoints` handles failover. See #19 for the full policy.

## [0.5.0] - 2026-05-05

### Fixed

- NAV send no longer attempts a zero-fee broadcast when `blockchain.estimatefee`
  returns ≤ 0. Defensive fallback to navcoin-js's default of 100 sat/vByte
  (100,000 sat/kB), with a warn-level trace recording the upstream value. Other
  Bitcoin-family chains have no canonical fallback and now hard-error rather
  than silently attempting a zero-fee tx. Closes #4.

### Added

- EVM (Ethereum + BSC) multi-account scan. Walks `m/44'/60'/N'/0/0` from N=0
  until `gap_limit` consecutive empty accounts (matches the BTC family
  convention, adapted for the EVM single-address-per-account model). Account 0
  is always reported. Per-account ERC-20 token balances are fetched and rendered
  under each non-empty account. Closes #7.

- ERC-20 token balance reads on Ethereum + BSC summary cards. Configure via
  `[chains.ethereum.tokens]` (or `[chains.bsc_mainnet.tokens]`) in
  `~/.config/hodl/config.toml`:

      [[chains.ethereum.tokens]]
      address = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
      symbol = "USDC"
      decimals = 6

  Each tagged token's `balanceOf(holder)` is read via `eth_call` against the
  configured RPC and rendered as an additional row under the native balance.
  Per-token failures surface inline rather than aborting the whole scan. Closes
  #9.

## [0.4.0] - 2026-05-05

### Added

- Daily Electrum endpoint smoke CI (`.github/workflows/smoke.yml`) probes every
  curated default endpoint with a TLS connect + `server.version` call. Files a
  GitHub issue (label: `smoke`) when any endpoint fails; the issue is updated in
  place on subsequent failures rather than spamming new issues. Closes #10.
- Alpine .apk packaging pipeline (release CI builds .apk in `alpine:latest` and
  uploads it as a release asset; install with
  `apk add --allow-untrusted hodl-*.apk`).
- Homebrew tap auto-publish for `hodl` on tag push. New
  `pkg/homebrew/hodl.rb.in` template + `brew-tap` job in `release.yml` renders
  the formula with the just-uploaded macOS sha256s and pushes it to
  `kryptic-sh/homebrew-tap`. Install with `brew install kryptic-sh/tap/hodl`.
- TUI overlay for TOFU fingerprint mismatch — review pinned vs presented and
  choose Trust new / Stay pinned / Abort without leaving the app. Defaults to
  fail-closed (Abort is the default-selected button; Enter does not silently
  trust). Triggered from Accounts/Addresses scan and from Send build/broadcast
  retries. Closes #6.

## [0.3.1] - 2026-05-05

### Fixed

- **Send screen redraws on every loop iteration.** Form input felt laggy because
  the Send event loop only redrew on phase changes or event-poll timeouts;
  keystrokes handled by the form fell through without triggering a redraw, so
  echo lagged up to ~250 ms (the idle event-poll wait). The draw call is now
  hoisted to the top of every iteration — single unconditional render covers
  both spinner animation and post-event echo paths uniformly, matching the
  `lock.rs` loop structure.

### Changed

- **Spinner refactor: drop local `Spinner` widget for
  `hjkl_ratatui::spinner::frame()`.** The local braille `Spinner` in
  `hodl-tui::spinner` (per-instance frame counter + manual `tick()` calls) is
  removed in favour of the wall-clock-derived `frame()` from `hjkl-ratatui`.
  Caller cadence no longer affects animation rate by construction — eliminates
  the class of bug where event-loop bursts (mouse moves, fast key repeat) sped
  the spinner up. Drops ~165 lines of state plumbing across `lock.rs` /
  `account.rs` / `send.rs`; shrinks `Phase::Building` and `Phase::Broadcasting`
  tuples in `send.rs` by one element each.

- **TOFU cert pinning for Electrum TLS connections.** The previous
  `AcceptAnyServerCert` verifier (which accepted any TLS cert silently) is
  replaced with trust-on-first-use (TOFU) pinning, matching the default
  behaviour of Electrum desktop and Sparrow. On the first TLS connection to a
  given `host:port`, the SHA-256 fingerprint of the server's leaf certificate is
  recorded in `<data_root>/known_hosts.toml`. Subsequent connections to the same
  endpoint verify the fingerprint matches the saved value. A mismatch is treated
  as a **fatal, non-retryable security signal** (`Error::TofuMismatch`): the
  scan fails immediately with a message naming both the pinned and presented
  fingerprints, and the status line shows
  `scan failed: <chain>: connect: TOFU mismatch for <host:port> …`. The retry
  loop in the scan worker does **not** attempt a different endpoint on a TOFU
  mismatch — that would silently hide a potential MitM. CA bundle validation is
  intentionally omitted: Electrum servers overwhelmingly use self-signed certs
  that would be rejected by any CA bundle. TOFU provides the correct wallet
  trust model. New `hodl-config::KnownHosts` type manages the persistent pin
  store with atomic (temp-file + rename) saves. The `known_hosts.toml` file is
  never written on first load if it does not exist — it is created only when a
  new pin is established. `connect_tls` and `connect_tls_via_socks5` now return
  `(ElectrumClient, Option<String>)` — `Some(fp)` signals a new pin was
  established (caller must save). The `known_hosts` store is loaded once at
  `App::new_*` and shared via `Arc<Mutex<KnownHosts>>` across all scan threads
  and the send pipeline.

  **Recovering from a mismatch:** verify whether the server operator rotated
  their TLS certificate intentionally (e.g. cert renewal). If the rotation is
  legitimate, remove the stale entry from `known_hosts.toml` and reconnect — the
  new fingerprint will be pinned automatically. If you did not expect a cert
  change, investigate before reconnecting (potential MitM).

- **Send build/broadcast retry on transient network failures.** Both the build
  phase (`estimate_fee` + `build_send`) and the broadcast phase now retry up to
  3 times on transient network errors (`Network` / `Io` / `Endpoint`). Each
  retry calls `ActiveChain::from_chain_id` again, which re-shuffles the endpoint
  list via `try_endpoints`, so successive attempts contact different servers.
  `Codec` / `Chain` / `Config` errors and `TofuMismatch` remain fatal and do not
  retry.

  Broadcast is now structured as **sign-once-then-retry-broadcast**:
  `ActiveChain::sign_and_broadcast` is split into `sign_only` (local, no network
  — runs once, seed is zeroized immediately after) and `broadcast_only` (network
  — runs in the retry loop with the cached `SignedTx` cloned per attempt). This
  means a transient broadcast failure (peer drops mid-write, TLS reset, etc.)
  actually re-broadcasts the same signed bytes against a fresh endpoint instead
  of giving up after the first network blip — which is the dominant transient
  failure mode for sends.

  The status spinner during building and broadcasting gains an `(attempt N/3)`
  suffix on the second and third attempts, matching the existing scan UX (worker
  publishes the current attempt via `Arc<AtomicU32>`). After all attempts are
  exhausted the error reads `all 3 endpoints failed — last: <reason>`.

  Shared retry primitives (`AttemptResult`, `classify`, `MAX_ATTEMPTS`) are
  extracted from `account.rs` into a new `hodl-tui::retry` module consumed by
  both `account.rs` and `send.rs`. Zeroize discipline is preserved: the seed
  reference stays live across build retries (no extra copies per attempt), and
  `broadcast_thread` zeroizes `payload.seed` immediately after `sign_only`
  returns — so the broadcast retry loop never holds a live seed.

- **Streaming wallet scan with live summary updates.** The Accounts summary card
  now updates incrementally as each used address is discovered, instead of
  showing only a spinner for the full scan duration.
  `BitcoinChain::scan_used_addresses_streaming` adds a
  `&mut dyn FnMut(&UsedAddress)` callback fired on every used address before
  continuing the gap walk; `scan_used_addresses` becomes a thin no-op wrapper.
  The TUI background worker sends `ScanEvent::Used` per discovery and
  `ScanEvent::Done` on completion; `AccountState` accumulates a `partial_scan`
  from `Used` events so the card shows live confirmed/pending/total balances and
  running used-address count (with the spinner frame inline) throughout the
  scan. The status line reads `<chain> · scanning N used so far ⠋` during the
  walk. The Addresses sub-view (`d`) remains gated on scan completion — it opens
  a post-scan snapshot, not the partial accumulator.

### Added

- **AUR auto-publish for `hodl-bin` on tag push.** Mirrors the working hjkl-bin
  pipeline. New `pkg/aur/PKGBUILD-bin.in` template (no `depends=` — hodl is pure
  terminal), shipped to the AUR repo alongside `LICENSE` and a `.gitignore` that
  keeps the AUR working tree clean. Release matrix gains
  `aarch64-unknown-linux-gnu` (zigbuild glibc 2.28) so the PKGBUILD can declare
  both arches. New `aur-bin` job runs after the build matrix in
  `archlinux:latest`, fetches the just-uploaded sha256 sidecars off the release,
  renders the PKGBUILD, generates `.SRCINFO` via `makepkg` as a non-root builder
  user, and pushes to `ssh://aur@aur.archlinux.org/hodl-bin.git`. No-op if the
  AUR head already matches.

- **Per-chain decimal precision.** New `ChainId::decimals() -> u32` method in
  `hodl-core` returns the chain's atomic-unit decimal count (8 for BTC family,
  18 for ETH/BSC, 12 for Monero). Replaces hardcoded `1e8` / `100_000_000`
  scales in the TUI: amount-formatting helpers (`account.rs::format_sats` and
  `addresses.rs::format_atoms`) are consolidated into a new
  `hodl_tui::format::format_amount(atoms: u64, chain: ChainId)` that picks
  decimal width per chain, and `send.rs::chain_amount_atoms` uses
  `chain.decimals()` instead of a hand-rolled match. Foundation for multi-row
  EVM/Monero scan displays — at the cost of a u64 ceiling on amounts (ETH wei
  needs u128, deferred alongside `BalanceSplit` widening).

- **Send-screen address-book picker.** While focused on the recipient field in
  Normal mode, **Ctrl+B** opens a centred picker overlay listing saved contacts
  whose `chain` matches the active send chain (other chains' contacts are
  filtered out — an ETH contact will not appear in a BTC send). Selecting a
  contact writes its address into the recipient field and closes the overlay;
  `Esc` cancels with no change. If no contacts match the active chain a yellow
  flash on the form footer reads `no contacts for <Chain>`. Picker reuses the
  same `hjkl-picker` overlay style as the chain switcher and wallet switcher;
  the new `ContactPickerSource` shows `<label> — <short address>` per row
  (middle-truncated for addresses >16 chars) and matches against the full
  address for fuzzy search.

- **Streaming Addresses sub-view.** Pressing `d` on the Accounts screen now
  opens the Addresses table immediately as soon as **any** used address has been
  discovered — either from a completed scan or from the in-flight partial
  accumulator — instead of being gated on scan completion. The background scan
  worker keeps running while the sub-view is open: the Addresses screen polls
  the same `ScanEvent` channel as the Accounts screen, so each new used address
  appears in the table within ~80 ms of being discovered. Architecture change:
  `Screen::Addresses` is now a struct variant holding both the `AddressesState`
  (data-less — just chain identity, BIP-44 purpose, SLIP-44 coin, and table
  cursor) and the live `Box<AccountState>`. The previous `accounts_stash` field
  on `App` is gone — `AccountState` now moves directly between
  `Screen::Accounts` and `Screen::Addresses` and back. `addresses::draw` takes
  the live `&WalletScan` per call and re-derives path strings from
  `(chain, change, index)` on the fly. Selection is clamped on each draw so
  streaming inserts can't leave the cursor past the end. Title shows
  `Addresses — <chain>  (live)` with cyan border while scanning; switches to
  green border once the scan completes. Footer reads `… • streaming live` during
  scan. Completed scans are still persisted to the on-disk cache from the
  Addresses branch (same logic as the Accounts branch).

- **Encrypted on-disk scan cache + `R` resync keybind.** Scan results
  (`WalletScan`) are now persisted per-wallet, per-chain at
  `<data_root>/cache/<wallet_name>/<ticker>.cache`. Each file is a
  ChaCha20-Poly1305 blob whose key is derived as
  `SHA-256("hodl-cache-v1\0" || seed)` — the seed is already 512 bits of
  high-entropy material from BIP-39 PBKDF2-HMAC-SHA512, so no Argon2 cost is
  paid (the unlock step paid it once for the seed). New `hodl_wallet::cache`
  module ships generic `encrypt` / `decrypt` / `derive_cache_key` helpers;
  `UnlockedWallet::cache_key()` wraps the derivation. New
  `hodl_tui::scan_cache::ScanCache` manages an in-memory
  `HashMap<ChainId, Arc<WalletScan>>` hydrated from disk on unlock and
  zeroized + dropped on lock (cache key included). Lookups are O(1) on the UI
  thread; writes go through atomic temp-file + rename. On unlock the Accounts
  summary card is now primed instantly from the cached snapshot while a
  background resync runs transparently — the status line reads
  `<chain> · refreshing  ⠋` instead of the cold-scan
  `<chain> · scanning N used so far`. New `R` (Shift+r) keybind on the Accounts
  screen forces a full from-scratch scan ignoring the cache; the freshly
  completed scan overwrites the on-disk blob via `ScanCache::put` after
  `ScanEvent::Done`. `BalanceSplit`, `UsedAddress`, and `WalletScan` now derive
  `Serialize` / `Deserialize` so they can be round-tripped through TOML inside
  the encrypted blob.
- **Persistent debug log at `<data_root>/hodl.log`.** All `tracing` events are
  appended to a sync-written, no-ANSI log file under the data directory so
  post-crash review is possible even after the alt-screen tears down. Default
  filter is `info,hodl*=debug` (override with `RUST_LOG`). When stdout is
  **not** a TTY (piped/CI), events are also tee'd to stderr; when stdout is a
  TTY the TUI owns the terminal and the file is the only sink (extra stderr
  writes would corrupt the alt-screen frame). Log file is opened for append, so
  logs accumulate across runs.
- **Addresses sub-view (`d` from Accounts screen).** Pressing `d` on the
  Accounts screen (once a scan is complete and at least one used address exists)
  opens a new read-only `Addresses` screen backed by the cached `WalletScan` —
  no network round-trip. The table shows every used address with its derivation
  path, type (`recv` / `chg`), confirmed balance, and pending balance. `j`/`k`
  navigate the list; `g`/`G` jump to first/last; `q`/`Esc` returns to the
  Accounts screen restoring the cached scan; `?` opens the help overlay. Mouse
  scroll moves the selection one row per event. The `AccountState` is stashed on
  `App` while the Addresses screen is open and restored on close so no re-scan
  is triggered. `ActiveChain::path_with_change(account, change, index)` added to
  produce change-aware BIP-44 path strings; the existing `derivation_path` now
  delegates to it with `change=0`.

- **`hodl-chain-bitcoin`: wallet-scan data layer with BIP-44 gap-limit walker.**
  New public API in `hodl-chain-bitcoin`:
  - `BalanceSplit` — confirmed/pending balance pair in sats with `total()` and
    `is_zero()` helpers.
  - `UsedAddress` — a single address discovered during a gap-limit scan (index,
    change chain, address string, `BalanceSplit`).
  - `WalletScan` — result of a full two-chain scan: `used: Vec<UsedAddress>`,
    `total: BalanceSplit`, and per-chain highest-index diagnostics.
  - `BitcoinChain::scan_used_addresses(seed, account, gap_limit)` — walks both
    the receive (change=0) and change (change=1) chains, querying Electrum for
    history count and balance at each derived address, stopping each chain after
    `gap_limit` consecutive unused addresses. Returns `WalletScan`.
  - `ElectrumClient::get_history_count(scripthash)` — thin wrapper over
    `scripthash_get_history` returning just the entry count; used by the scanner
    to avoid allocating the full history vector per address.
  - `ElectrumClient::new_unconnected()` — panicking null-transport client for
    derivation-only use-cases (no Electrum dial).

### Changed

- **Accounts screen redesigned as a per-chain summary card.** The previous 5-row
  address table is replaced by a centred summary card showing confirmed balance,
  pending balance, total balance, used-address count, and gap limit for the
  selected chain. While the background scan runs, the card body shows
  `scanning… ⠋` in cyan and the status line reads `<chain> · scanning…`. After
  the scan completes the status shows `<chain> · synced N/N used` in green; on
  failure it shows `<chain> · scan failed: <err>` in red. The `d` keybind now
  triggers `OpenAddresses` (routing wired in Step C). Mouse-scroll on the
  accounts table removed (no table). `j`/`k` keybinds removed. `S` (settings) is
  no longer blocked while scanning. Receive address is picked as the first used
  receive-chain address from the scan, falling back to derived index 0.

- **Endpoint selection is randomised with automatic fail-over.**
  `ActiveChain::from_chain_id` now shuffles the configured endpoint list per
  `ChainId` and tries each candidate in turn until one connects. Failed servers
  are skipped for the remainder of that connection attempt so a dead endpoint
  can't block a working one further down the list. Applies to Electrum (BTC
  family), JsonRpc (EVM), and LWS (Monero).

- **Spinner extracted into reusable `Spinner` widget** (`hodl-tui::spinner`) —
  `SPINNER_FRAMES`, `tick()`, `current()`, and `draw()` are now shared across
  all screens. `lock.rs` migrated from inline `spinner_frame: usize` + literal
  frame array to `Spinner`; behaviour is identical.

- **Account loading is now off-thread** — `start_load` spawns a background
  thread that opens the Electrum/RPC connection, derives 5 addresses, and
  queries balances. The event loop polls `pending_load.try_recv()` at 80 ms
  intervals while loading; the animated `loading accounts… ⠋` spinner replaces
  the former static placeholder. Navigation keys that require loaded rows
  (`r`/`s`/`b`/`S`/`p`) are suppressed during load; `q` and Ctrl-C/D always
  work. Seed bytes are zeroized in the thread before exit. Chain-switch and
  screen-return paths (`ChainSwitched`, address book, receive, send, settings)
  all call `start_load` instead of the old synchronous `load_accounts`.

- **Send build + broadcast are now off-thread** — submitting the Send form
  transitions to `Phase::Building` (spawns a thread for `estimate_fee` +
  `build_send`), then `Phase::Broadcasting` (spawns a thread for
  `sign_and_broadcast`). Each phase shows an animated `building… ⠋` /
  `broadcasting… ⠋` spinner at 80 ms cadence. Tab/Enter are blocked during both
  phases to prevent double-submit; Ctrl-C/D still quits. Seed bytes are zeroized
  in both threads before exit.

### Fixed

- **NavCoin generates legacy P2PKH (`N…`) addresses, not bech32.** The previous
  default of Bip84 produced `nav1q…` addresses that were unspendable:
  navcoin-core (verified against 7.0.3 and master 2026-05-04) has no
  `Bech32HRP()` method on `CChainParams` and no `bech32_hrp` field —
  bech32/segwit is unimplemented in upstream. `default_send_purpose(NavCoin)`
  now returns `Bip44`; `validate_purpose` rejects Bip49/84/86 for NAV; the TUI
  recipient validator accepts only legacy P2PKH base58check (`N…`) for NavCoin;
  placeholder text changed from `nav1q…` to `N…`. Existing wallets that derived
  `nav1q…` addresses should re-derive — no funds were ever spendable to those
  addresses.

- **Vault unlock no longer freezes the TUI** — argon2id KDF runs on a background
  thread; the lock screen shows a `decrypting… ⠋` spinner during the ~1–2 s wait
  instead of hanging with no feedback.
- **Mouse wheel now scrolls one row per tick** on the accounts table and address
  book list — previously mouse capture was disabled, so the terminal emulator
  translated wheel ticks into repeated arrow-key sequences whose speed varied
  across terminals and could jump multiple rows per click. Mouse capture is now
  enabled (`EnableMouseCapture` / `DisableMouseCapture`) and each
  `ScrollUp`/`ScrollDown` event maps to exactly one `move_selection(±1)` call.

### Added

- **Contextual help overlay (`?` / `F1`) per screen** — every TUI screen now
  exposes a `help_lines() -> Vec<(String, String)>` method listing its actual
  keybindings. Pressing `?` (or `F1` on form-input screens where `?` can be
  typed) opens a centred, scrollable two-column overlay (`key | description`)
  drawn on top of the active screen. `Esc`, `q`, or `?` closes it; `j`/`k` /
  `↓`/`↑` scroll; `g`/`Home` jumps to top; `G`/`End` to bottom. Implemented in
  new module `hodl-tui::help` (`HelpOverlay`, `HelpAction`). Lock, Accounts,
  AddressBook, and Receive screens use `?`; Send and Onboarding use `F1` so `?`
  remains typeable in form fields. Help lines are modal-aware: Send returns
  form-edit binds in Insert mode and navigation binds otherwise; Onboarding
  returns Confirm-pane binds during the mnemonic-confirmation gate.

- **`cargo-deny` in CI** — strict gate on advisories, licenses, bans
  (multiple-versions, wildcards), and sources. Workspace `toml` bumped from
  `0.8` to `1` to match `hjkl-config` and collapse the
  `winnow`/`toml_datetime`/`serde_spanned` duplicate-dep cluster.
  Intra-workspace path deps now carry an explicit `version = "0.3"` so they no
  longer trigger the wildcard-deny rule.

- **Bip49 (P2SH-P2WPKH) signing for LTC/NAV wrapped-segwit addresses** in
  `hodl-chain-bitcoin`. New helpers: `p2sh_p2wpkh_redeem_script`, `p2sh_script`,
  `sign_inputs_p2sh_p2wpkh`, `p2sh_scripthash`. Each input gets
  `scriptSig = pushdata(redeemScript)` and a 2-item witness stack
  `[sig||hashtype, pubkey]`. `sign_multi_source` dispatches to the new signer
  for `Purpose::Bip49`; `decode_address_to_script` decodes P2SH base58check
  addresses and validates the `p2sh_prefix` version byte; `scripthash_for`
  distinguishes P2SH from P2PKH by version byte. `compute_sighash` no longer
  errors on `Bip49` — uses BIP-143 sighash (same scriptCode as native P2WPKH).

- **Legacy P2PKH signing** in `hodl-chain-bitcoin`: pre-segwit sighash for
  BTC-family chains (DOGE, NAV-via-Bip44, LTC-via-Bip44) plus BCH's
  BIP-143-shaped FORKID sighash (SIGHASH_ALL | SIGHASH_FORKID = 0x41). New
  helpers: `legacy_p2pkh_sighash`, `bch_sighash`, `compute_sighash` dispatcher,
  `p2pkh_script_sig`, `p2pkh_script`, legacy tx serialization
  (`serialize_unsigned_tx_legacy`, `serialize_signed_tx_legacy`) with no segwit
  marker/flag and a scriptSig per input. `sign_inputs_legacy_p2pkh` orchestrates
  per-input signing into a final non-segwit transaction.
- `BitcoinChain::default_send_purpose(chain_id)` picks the right derivation
  purpose per chain: `Bip44` for DOGE and BCH (segwit not deployed); `Bip84` for
  everything else in the BTC family.
- `cashaddr::decode_p2pkh_cashaddr` — decode a CashAddr P2PKH address to its
  20-byte pubkey hash (with checksum verification). Needed for BCH UTXO lookup
  and recipient script construction.
- `electrum::p2pkh_scripthash` — Electrum scripthash for a P2PKH scriptPubKey.
  Enables UTXO queries for legacy (base58check and CashAddr) addresses.
- `BitcoinChain::scripthash_for` now handles bech32 P2WPKH, CashAddr P2PKH, and
  legacy base58check P2PKH — all three address families used across the
  BTC-chain family.
- LTC / DOGE / BCH / NAV send dispatch in `active_chain.rs` is no longer gated —
  every BTC-family chain has a working `build_send` / `sign_multi_source` path.

### Fixed

- **Wrong-chain address protection in `decode_address_to_script`** — the signer
  now validates legacy P2PKH addresses against the active chain's `p2pkh_prefix`
  byte (and CashAddr against the chain's HRP). Previously, sending DOGE to a BTC
  `1…` address would silently encode the wrong scriptPubKey and burn the funds.
  Now returns `Error::Codec` naming the expected chain.
- **TUI recipient validator accepts legacy + CashAddr addresses** for the chains
  that need them. Bitcoin / LTC / NAV / BTC-testnet accept bech32 segwit-v0
  (preferred) or legacy P2PKH base58check; DOGE accepts only legacy P2PKH; BCH
  accepts only CashAddr. The previous validator demanded bech32 for the entire
  BTC family, which silently blocked send for DOGE/BCH/legacy-BTC even though
  the chain crate supported them.
- **Multi-source UTXO**: Bitcoin send now aggregates UTXOs across every funded
  address in the gap-scan, coin-selecting across the merged pool. Closes the
  v0.2.0 deferred item where wallets with funds spread over multiple derived
  addresses hit "insufficient funds" with enough total balance. New API:
  `BitcoinChain::build_tx_multi_source` + `sign_multi_source` with `InputHint`
  per input.
- **RBF (BIP-125)**: opt-in checkbox on the send screen. When enabled, every
  input's sequence is `0xfffffffd` (RBF-signaling); otherwise `0xffffffff`
  (final). Default is off — explicit user choice.
- **Chain-aware TUI dispatch**: new `hodl_tui::active_chain::ActiveChain` enum
  (Bitcoin / Ethereum / Monero) wraps the per-chain crates with a uniform
  `derive` / `balance` / `build_send` / `sign_and_broadcast` surface. Factory
  `from_chain_id(id, config)` picks the right `NetworkParams` + endpoint type
  based on the user's config and Tor toggle. Account screen now re-derives rows
  when the chain picker flips selection — the picker is no longer decorative.
- ETH send wired end-to-end through the TUI. Recipient validator switches to
  EIP-55 for Ethereum / BSC.

### Changed

- `BitcoinChain::new` defaults `purpose` per-chain via `default_send_purpose`
  instead of always `Bip84`. Override via `with_purpose` if you need a
  non-default path (e.g. Bip44 on LTC for legacy addresses).
- Send TUI passes `(account, total_balance)` to the chain instead of a single
  `(address, index)` pair. Account screen rebinds Send accordingly.
- `account::AccountAction::OpenSend` carries `chain: ChainId` so the Send screen
  builds the right chain. `send.rs` no longer hardcodes `BITCOIN_MAINNET`. The
  3× `BitcoinChain::new` reconnect dance in `try_submit` is gone — `ActiveChain`
  owns the connection.
- Recipient validation is per-chain (`validate_recipient(s, chain_id)`). Bitcoin
  family: bech32 segwit v0. Ethereum / BSC: EIP-55 hex. Monero: gated "not
  implemented".

## [0.3.0] - 2026-05-04

Chain enum reshape + curated default Electrum endpoints. Two breaking changes
(`ChainId::Navio` → `NavCoin`, drop BSV + XEC) plus the first shipped server
list — wallet now works out of the box for the BTC family without a hand-written
`config.toml`.

### Changed

- **BREAKING:** rename `ChainId::Navio` → `ChainId::NavCoin` (ticker `NAV`,
  display "NavCoin"). What v0.2.0 shipped as "Navio" was actually NavCoin
  network params (P2PKH prefix 0x35 → "N", SLIP-44 130). Bech32 HRP corrected
  from `"navio"` to `"nav"`. Default Electrum ports moved to 40001 / 40002 to
  match upstream electrumx-NAV. `NetworkParams::NAVIO_MAINNET` →
  `NAVCOIN_MAINNET`. The newer **Navio** chain (Navio-project, distinct fork) is
  deferred to a future release as a sibling `NetworkParams` record.

### Added

- Curated default Electrum endpoint list ships in `Config::default()` for every
  BTC-family chain (BTC mainnet + testnet, BCH, LTC, DOGE, NAV). Five TLS-only
  servers per chain. Sourced from the `1209k.com/bitcoin-eye` reliability
  monitor on 2026-05-04 (NavCoin servers from upstream). The wallet still does
  not phone home on its own — endpoints are only contacted when the user opens
  accounts / receive / send. EVM (ETH/BSC) and Monero remain endpoint-empty by
  default: EVM needs a per-user API key and Monero LWS leaks the view key to the
  operator (privacy-conservative default = self-host).
- `Config::load` now merges user `[chains.X]` overrides **per chain key** over
  the curated defaults: writing your own `[chains.bitcoin]` only replaces BTC,
  every other chain keeps its default endpoint list. Closes a footgun where a
  bare-bones user config silently dropped every default it didn't restate.

### Removed

- **BREAKING:** dropped Bitcoin SV (BSV) and eCash (XEC). Both sit deep outside
  the CMC top-100 (BSV #113, ~$320M; XEC #167, ~$145M) with little active
  development; carrying their constants + tests was buying nothing. Removed:
  `ChainId::BitcoinSv`, `ChainId::ECash`, `NetworkParams::BITCOIN_SV_MAINNET`,
  `NetworkParams::ECASH_MAINNET`, the per-chain branches in `address.rs` and
  `derive.rs::validate_purpose`, the address-book aliases, and the related
  tests. CashAddr encoder stays for BCH. If demand returns, re-add as
  `NetworkParams` records — the abstraction makes it cheap.

## [0.2.0] - 2026-05-04

End-to-end M2 → M8 release. Ships read + send for Bitcoin and Ethereum, read for
Monero, read paths for the BTC-derivative family (LTC, DOGE, BCH, BSV, XEC,
Navio) and BSC, plus the modal-form TUI past the lock screen and Tor passthrough
across every backend.

### Added

#### Chain support

- New crate `hodl-chain-bitcoin`: Electrum 1.4 client (TCP + TLS via rustls +
  webpki-roots), BIP-44 / 49 / 84 / 86 address derivation (P2PKH, P2SH-P2WPKH,
  P2WPKH bech32, P2TR bech32m with BIP-341 key-path tweak via `k256`), gap-limit
  scan, balance + history read path. Hand-rolled BIP-143 segwit sighash, PSBT v0
  build (segwit-v0 P2WPKH only), greedy coin selection, k256 ECDSA sign,
  broadcast via Electrum. `NetworkParams` records cover Bitcoin mainnet/testnet,
  Litecoin, Dogecoin, Bitcoin Cash, Bitcoin SV, eCash, Navio. CashAddr encoder
  (hand-rolled BCH polymod) for BCH + XEC.
- New crate `hodl-chain-ethereum`: ureq JSON-RPC 2.0 client with a swappable
  `JsonRpcTransport` trait, hand-rolled RLP encoder, EIP-1559 (type-0x02) tx
  build + EIP-155 sign + broadcast. EIP-55 address checksum encode + parse.
  BIP-44 `m/44'/60'/account'/0/index`. `NetworkParams::ETHEREUM_MAINNET` and
  `BSC_MAINNET` (eip155 chain id 56) — BSC reuses the same crate via BEP-44.
- New crate `hodl-chain-monero`: Ledger-compatible BIP-39 → spend/view
  derivation per PLAN
  (`spend = sc_reduce32(keccak256(bip32_at(m/44'/128'/0'/0/0)))`,
  `view = sc_reduce32(keccak256(spend))`) — matches Cake Wallet, Monerujo
  (Ledger seed), Ledger Live; does NOT match monero-wallet-cli / GUI / MyMonero.
  LWS (open-monero-server) client for view-key sync, daemon JSON-RPC for
  `sendrawtransaction`.

#### Core types + config

- `hodl-core` types: `ChainId`, `Address`, `Amount`, `FeeRate`, `TxId`, `TxRef`,
  `SendParams`, `UnsignedTx`, `SignedTx`, `PrivateKeyBytes` (Zeroize), and the
  `Chain` trait per `PLAN.md`. `Chain::derive_private_key` defaults to `Err`;
  chain crates that need it (Bitcoin) override.
- `hodl-config` endpoint registry: per-chain `endpoints` (Electrum / JSON-RPC /
  LWS), `tor`, `lock.idle_timeout_secs`, `kdf` preset. Loader returns in-memory
  defaults on missing file — never auto-writes.
- `hodl-config` address book: separate `address_book.toml`, `AddressBook` /
  `Contact { label, address, chain, note }`, explicit-save semantics,
  missing-file → default.
- `hodl-core::proxy::parse_socks5_url` helper.

#### TUI surfaces

- M2 surfaces in `hodl-tui`: onboarding (create + restore), accounts table with
  chain switcher, receive (terminal QR via `qrcode` half- block encoder + OSC-52
  clipboard yank via `hjkl-clipboard`), settings (endpoint / Tor / KDF /
  lock-timeout). All driven by `hjkl-form` (Form-Normal / Form-Insert modal
  grammar inside every field) and `hjkl-picker` overlays.
- M3 send screen: recipient (bech32 P2WPKH validator) / amount / fee tier
  (Slow=12 / Normal=6 / Fast=2 blocks / Custom sat/vB) / submit. Result pane
  shows the broadcast TxId.
- M8 address book screen: `hjkl-picker` list, `a` add (four-field form), `d` Y/N
  delete confirm. `b` from Accounts opens it.
- M8 multi-wallet switcher: `w` on the lock screen opens an `hjkl-picker` over
  discovered vaults; selecting a wallet always re-locks before opening the new
  one.

#### Transport + Tor

- New Electrum methods: `blockchain.scripthash.listunspent`,
  `blockchain.transaction.broadcast`, `blockchain.transaction.get`.
- Tor SOCKS5 passthrough on every backend. Enabled via `tor.enabled = true` +
  `tor.socks5 = "socks5://127.0.0.1:9050"` in config. Wired in Electrum (TCP +
  TLS via `socks = "0.3"`), ETH/BSC JSON-RPC and Monero LWS + daemon RPC (via
  ureq's `socks-proxy` feature).
- `hodl-wallet::storage::list_wallets` enumerates `.vault` stems for the
  multi-wallet picker.

#### CLI

- `hodl init` now drops into the modal-form onboarding TUI instead of the
  line-prompted flow. New `hodl restore` subcommand fires the restore flow
  directly.

#### Workspace deps

- `hjkl-form = "0.3"` (with `crossterm` feature), `hjkl-ratatui = "0.3"`,
  `hjkl-picker = "0.3"`, `hjkl-clipboard = "0.4"`, `qrcode = "0.14"`,
  `bech32 = "0.11"`, `bs58 = "0.5"` (with `check`), `rustls = "0.23"`,
  `webpki-roots = "0.26"`, `k256 = "0.13"`, `tiny-keccak = "2"`,
  `curve25519-dalek = "4"`, `base58-monero = "2"`, `socks = "0.3"`. `ratatui`
  bumped 0.28 → 0.30 and `crossterm` 0.28 → 0.29 to align with `hjkl-ratatui`.

### Changed

- `hodl-tui::lock` now uses `hjkl-form` for password entry — same Form-Normal /
  Form-Insert grammar as the rest of the TUI. Password is masked on render and
  zeroized on every unlock attempt.
- `hodl_tui::lock::Outcome` gains `Unlocked(UnlockedWallet)` so the lock screen
  hands the unlocked wallet up to the app loop instead of rendering an M1
  placeholder. The placeholder unlocked screen and manual `l` lock toggle are
  gone.
- Lock auto-timeout reads `Config.lock.idle_timeout_secs` at startup;
  `DEFAULT_IDLE_TIMEOUT` (5 min) is now a fallback only used when config load
  fails or the value is 0.
- Account screen: `s` opens Send for the focused address; settings rebinds to
  `S`; `b` opens the address book.
- `Chain` trait gains `derive_private_key(seed, account, change, index)` with
  default `Err` impl. `BitcoinChain` overrides.

### Deferred (post-v1 / future work)

- Legacy P2PKH and wrapped-segwit (P2SH-P2WPKH) input signing.
- BCH / XEC send (sighash variants not implemented).
- RBF / fee bumping.
- Multi-source-address UTXO aggregation (send uses one source address).
- Monero ring signatures, bulletproofs, stealth addresses, subaddresses, native
  25-word seed import. xNAV blsCT shielded spends for Navio.
- ETH ERC-20 / BEP-20 token support, history (needs an external indexer).
- Real-network integration tests (all transport is mocked).
- Send-screen address-book picker integration.
- Price feed, packaging (deb / brew / scoop).

## [0.1.2] - 2026-05-03

### Fixed

- Release workflow now adds the matrix target std explicitly via
  `rustup target add` after the `dtolnay/rust-toolchain` step. The action's
  `targets:` input was not actually adding `x86_64-apple-darwin` std on the
  arm64 macOS runner — `rustup toolchain install` saw the toolchain as
  already-installed and skipped the target. The Intel-mac binary failed to build
  in 0.1.0 and 0.1.1 as a result.

## [0.1.1] - 2026-05-03

### Fixed

- Release workflow now skips the `cargo fmt --check` and `cargo clippy` steps in
  the build matrix — those run in CI on every push to main. The redundant Clippy
  step was failing on `x86_64-apple-darwin` (target std issue), which prevented
  the Intel-mac binary from being published in 0.1.0. Aligns with the canonical
  sqeel / hjkl release.yml pattern (build-only).

## [0.1.0] - 2026-05-03

### Changed

- `hodl --help` now shows ASCII-art branding plus the package version inline in
  the long-form help. `--version` continues to print the version on its own.
  Mirrors the cross-project CLI standardization.
- **Vault path resolution migrated to `hjkl-config` 0.2 (XDG-everywhere).**
  `hodl_wallet::storage::default_data_dir()` now routes through
  `hjkl_config::data_dir("hodl")` instead of
  `directories::ProjectDirs::from("sh", "kryptic", "hodl")`. macOS users move
  from `~/Library/Application Support/sh.kryptic.hodl/wallets/` to
  `~/.local/share/hodl/wallets/`. Windows users move from
  `%APPDATA%\kryptic\hodl\data\wallets\` to `~/.local/share/hodl/wallets/`.
  Linux paths unchanged. Replaced `directories` workspace dep with
  `hjkl-config = "0.2"`.

### Added

- CLI smoke tests: `--version` returns `CARGO_PKG_VERSION`, long-form help
  contains the ASCII art and the version.

## [0.0.2] - 2026-04-26

### Added — M1 wallet core

- BIP-39 mnemonic generation (12 / 24 words, English wordlist) and parsing with
  strict word-count validation.
- BIP-39 seed derivation (PBKDF2-HMAC-SHA512, 2048 iters, optional passphrase).
- BIP-32 hierarchical deterministic key derivation via the `bip32` crate; master
  key from 64-byte seed, hardened + non-hardened child derivation, BIP-44 path
  helper (`m/44'/coin'/account'/change/index`).
- Encrypted vault file format
  `magic("HODLVLT\0") | version(2) | argon2_params(16) | salt(16) | nonce(12) | ciphertext | tag(16)`.
  Argon2id KDF (default `m=64 MiB, t=3, p=1`), ChaCha20-Poly1305 AEAD with the
  full header bound as associated data.
- `hodl_wallet::Wallet` / `UnlockedWallet` API: vault create / open / unlock,
  derivation through to `XPrv`, `Zeroize` / `ZeroizeOnDrop` discipline on all
  seed-bearing types.
- Vault storage under `$XDG_DATA_HOME/hodl/wallets/<name>.vault` via
  `directories::ProjectDirs`.
- Ratatui lock screen (`hodl-tui`) with masked password entry, error feedback,
  manual lock, and idle auto-lock (default 5 minutes).
- `hodl init` and `hodl unlock` CLI subcommands (binary crate `hodl`).

### Tests

- BIP-39 Trezor vectors (5 entries, 12-word + 24-word, with `TREZOR` passphrase)
  — round-trip mnemonic and 64-byte seed.
- BIP-32 vectors 1 and 2 (master + interior derivation paths) against canonical
  `xprv` strings.
- Vault round-trip, wrong-password rejection, ciphertext tamper rejection,
  header (AAD) tamper rejection, deterministic encrypt with fixed salt + nonce,
  magic-byte rejection, KDF-params byte round-trip.
- Wallet create / open / unlock round-trip and overwrite / missing-vault guards.
  All disk activity uses `tempfile::TempDir`.

### Notes

- `hjkl` integration is intentionally deferred; the workspace
  `[patch.crates-io]` block is staged but unused. Lock-screen input goes through
  plain `crossterm` + `ratatui` for M1.

## [0.0.1] - earlier

- Workspace scaffold (M0): crates, CI lint/build/test on Linux.

[Unreleased]: https://github.com/kryptic-sh/hodl/compare/v0.7.1...HEAD
[0.7.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.7.1
[0.7.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.7.0
[0.6.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.6.0
[0.5.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.5.0
[0.4.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.4.0
[0.3.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.3.1
[0.3.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.3.0
[0.2.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.2.0
[0.1.2]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.2
[0.1.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.1
[0.1.0]: https://github.com/kryptic-sh/hodl/releases/tag/v0.1.0
[0.0.2]: https://github.com/kryptic-sh/hodl/releases/tag/v0.0.2
[0.0.1]: https://github.com/kryptic-sh/hodl/releases/tag/v0.0.1
