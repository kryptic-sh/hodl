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

## CI

- **Parked: clearing the red `cargo-deny` job, on branch
  `wip-deny-advisories`.** (2026-12-13.) CI on 21c9953 (run 49102549509) is red
  in `cargo-deny` only: RUSTSEC-2026-0620 (`curve25519-dalek`),
  RUSTSEC-2026-0649, 0650 and 0659 (`serde_json`), and yanked `serde_core`,
  `ecdsa`, `pin-project-lite`, `serde` and `serde_derive`. It was green on
  2026-11-28; the advisories are new, not caused by the migration. Because
  `build` needs `deny`, no release can go out, and `rehearse-release` (which
  also needs `deny`) is skipped. The branch holds a `cargo update` the coder ran
  before being stopped: unverified, no cargo-deny run, no gate, and the planned
  change dropping `deny` from `rehearse-release`'s `needs` is not made. Resume
  with a fresh coder: verify the update clears the advisories with cargo-deny
  0.22.x, run the gate, drop `deny` from `rehearse-release`'s `needs`, add a
  changelog entry; anything needing a new major goes to the owner.
- **Unverified until the next tag: the release jobs now run on the shared
  actions.** The Alpine job (`alpine`) and the release notes (`github-release`)
  call `kryptic-sh/actions` at `v0.3.0`; `rehearse-release` dry-runs the notes
  on every push to `main`. The new `preflight` job, the `needs` and `if` gating
  and the `release` environment on `aur-bin` and `brew-tap` have only been
  checked with actionlint and by running the scripts locally. Only a tag run
  proves them, and tags cannot be moved. The next release is the proof, checked
  by hand (the `.apk` is on the release, the notes are the changelog section,
  the AUR and tap pushes ran in the `release` environment) until a
  `release-verify` action exists.
- **Move the rest of the release jobs onto shared actions.** `aur-bin` and
  `brew-tap` still carry their own steps because their actions do not exist yet;
  migrate each when it is tagged in `kryptic-sh/actions`. The check jobs (`fmt`,
  `clippy`, `test`) stay as they are until shared `rust-setup` and `ci-verdict`
  actions exist; `ci.yml` has no summary job to require, which the entry above
  on scoping PR CI says it wants.
- **The `deny` job still runs `EmbarkStudios/cargo-deny-action@v2`, not the
  shared `cargo-deny` action.** The command is the same
  (`cargo deny --all-features check`), but the shared action pins cargo-deny
  `0.22.3` and installs no toolchain. CI's Embark action bundled `0.22.2` in the
  2026-11-28 run on `main`, and `deny.toml` has only been run locally with
  `0.19.7`; moving needs a run with the pinned version and a toolchain step for
  `rust-toolchain.toml`.
- **Add a cargo-audit job to CI.** (2026-11-28.) The owner wants every
  kryptic-sh repo we own to run both cargo-deny and cargo-audit in CI. This one
  runs cargo-deny (`.github/workflows/ci.yml`) but has no cargo-audit job. lyr's
  `.github/workflows/ci.yml` is the model: an `audit` job on `ubuntu-latest`
  that installs `cargo-audit` with `taiki-e/install-action@v2` and runs plain
  `cargo audit`, which fails only on vulnerabilities (unmaintained and yanked
  crates are warnings).

## Dependencies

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
  - `curve25519-dalek` 4 → 5: Monero.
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
