# AGENTS.md

Project conventions for LLM coding agents working on hodl. Consult before making
changes; flag deviations in the PR description.

## Security

### Zeroize every in-memory secret copy, on every exit path

Every byte of an in-memory secret — vault passwords, BIP-39 seeds, raw private
keys, mnemonic strings — must be zeroized on every exit path of every scope that
holds it. Stack memory isn't scrubbed by Rust on drop; a bare `[u8; 32]` left to
fall out of scope persists in the stack slot until something else overwrites it,
exposing the bytes to a future stack-leak or coredump.

**Rules**

- **Worker functions take `&[u8]` (or `&[u8; N]`), not `[u8; N]` by value.** A
  by-value `Copy` array makes a separate stack copy in the callee that the
  caller can't reach to wipe.
- **One owned copy per scope, mutable, zeroized once on the way out.** Pattern
  for thread workers:
  ```rust
  std::thread::spawn(move || {
      let mut seed = seed;            // mutable rebinding of captured array
      let result = worker(&seed);     // pass by ref
      seed.zeroize();                 // one wipe covers the only copy
      let _ = tx.send(result);
  });
  ```
- **Every exit path zeroizes.** `?` propagation traps secrets in error paths —
  either capture the result first then zeroize then match, or zeroize before
  each early return.
- **Don't return a struct that owns a secret** unless the receiving scope is
  explicit about wiping it. `BroadcastPayload { seed, ... }` is OK because
  `broadcast_thread` is the explicit wipe site.
- **Never `let _ = secret;`** to "drop" — `_` doesn't zeroize.
- Test/dev shortcuts (e.g. `KdfParams::testing()`) follow the same rule; don't
  relax it because params are weaker.

### Anti-patterns (caught in past audits)

```rust
// BAD: rebind-then-zeroize. The closure-captured `seed` and the
// worker fn's by-value parameter are SEPARATE copies and stay live.
std::thread::spawn(move || {
    let result = worker(seed);            // by-value: another copy
    let mut seed_copy = seed;             // third copy
    seed_copy.zeroize();                  // only wipes the third
});

// BAD: only the success path zeroizes. Err leaks the seed.
let txid = active.sign_and_broadcast(...)?;
payload.seed.zeroize();
return Ok(txid.0);
```

## UI / TUI

### Blocking ops must show an animated spinner

Any operation that makes the user wait >~200ms (KDF, Electrum query, RPC call,
broadcast, multi-address gap-scan) must render an animated spinner, not a static
"loading…" string. Static placeholders are indistinguishable from a hung
process.

**Rules**

- Off-thread the work (`std::thread::spawn` + `mpsc::channel`) so the event loop
  keeps redrawing.
- Use `hjkl_editor_tui::spinner::frame()` — wall-clock derived, caller-cadence-
  independent. No local frame counters, no manual tick-on-empty.
- `pending_*: Option<Receiver<…>>` on the screen state; drop the event-poll
  timeout to ~80ms while pending so redraws keep up with the spinner.
- Redraw every loop iteration (not only on phase changes / event timeouts) so
  form input echoes immediately. See `lock.rs` / `send.rs` for the pattern.
- Block user input that depends on the in-flight result (or queue it explicitly)
  so the user can't double-submit.
- When transitioning to a new screen that will immediately do blocking work,
  paint the new screen's spinner state BEFORE starting the work — otherwise the
  previous screen's last frame sticks until the new screen first renders.

### Any operation that makes a user wait, full stop

Even non-network waits (file I/O on slow disks, large form rebuilds) get a
spinner if they cross the 200ms threshold. The rule is about UX predictability,
not about what's blocking.

## Style

- `cargo fmt --all` + `cargo clippy --workspace --all-targets -- -D warnings` +
  `cargo test --workspace` + `cargo deny check` clean before commit.
- No emojis in code or commits unless the user explicitly asks.
- Default to writing no comments. Reserve them for non-obvious invariants (the
  WHY), not narration of WHAT the code does.

<!-- org-rules:start -->
<!-- This block comes from kryptic-sh/template: edit it there, not here. -->

## Organisation rules

These rules are for everyone who changes a kryptic-sh repository, people and
agents alike. Text outside the two `org-rules` markers adds to them; where it
says otherwise, it wins for that repository. Where a rule names a Rust
construct, other languages use their equivalent.

### File size

- Keep one responsibility per file. Size is the signal to look for a second one;
  the seam, not the line count, decides the split.
- Count production and test lines apart: inline tests can double a file.
- Production code: comfortable under about 500 lines, fine up to about 1,000
  with one responsibility. From there, look for a second one; past about 1,500,
  split it. At any size, split once you can name a second responsibility.
- Tests: split a test file past about 3,000 lines by feature area into a
  directory of modules, with the shared harness in its own module.
- A split-out test file defaults to `<module>/tests.rs`
  (`#[cfg(test)] mod tests;`). A repository already using `<module>_tests.rs`
  keeps that. One style per repository.
- Split a long function at its steps, whatever the size of its file.
- Exempt: lookup tables, an enum that must stay whole, purely declarative lists.
- Put new code in the module it belongs to. A change that would push production
  code past about 1,500 lines or a test file past about 3,000, or give a file a
  second responsibility, puts the new code in its own module; the reviewer sends
  it back like any other nit.

### Finding a seam

- Read the whole file and list its responsibilities first.
- Good seams: one format, protocol, backend, OS, screen or command; a type with
  its `impl`; a piece of state with its methods; the phases of a function.
- Name a module for what it owns, in one or two words, and give it a short `//!`
  doc. A name like "part 2", "misc" or "utils", or a doc that needs "and also",
  means it is not a seam.
- Keep a big struct in the parent module and give each child module its own
  `impl` block for it.
- Cut at a step with few inputs and one result. Keep together only code that has
  no such cut.

### Splitting is a move

- One move or one cut per commit. A move changes no behaviour, renames nothing,
  reorders nothing and fixes no wording beyond the references it makes wrong.
- Move by script or by line range; never retype code.
- Re-export from the old path, and widen visibility no further than the crate:
  `pub(super)`, `pub(crate)`, or `pub` in a private module, as
  `redundant_pub_crate` asks.
- A refactor that a move needs lands before it, on its own. A long function
  moves whole and is cut afterwards, in a commit of its own.
- A refactor already planned in `docs/plan/` goes before new work in its area,
  so nothing is tested twice.
- Plan a split of several files in `docs/plan/` first, with one source file per
  slice. A single split needs no plan file.
- Agree with whoever has open work in the file: they land it, or park it, or the
  split is a script that can be rerun after them, driven by item names and
  stopping at any item it does not know.

Prove that it is only a move:

- Compare old and new lines. Only these may differ: `mod` and `use` lines,
  module docs, `impl` headers and the attributes copied to a split `impl`,
  visibility, braces, formatter wraps, and the references that the move makes
  wrong (listed below).
- List the tests before and after: the same function names, duplicates counted,
  since a forgotten `mod x;` drops tests and the run stays green. Leave module
  paths out, as a move can change them, and update every exact-name filter.
- The reviewer repeats the line comparison with a script, shown first to catch a
  planted change.

A cut is not a move and has its own proof: the reviewer puts the pieces back in
place and compares them with the old function.

Check what a move breaks silently:

- `include_str!` and `#[path]`, which resolve relative to the file;
- `module_path!`, `file!`, log targets and profiler sites, which follow the
  code;
- `cfg` attributes and comments left on the wrong item;
- tests and CI filters that read source or test names by path;
- docs that name the old file, and comments that say "above" or "below".

Lint each step on every OS the moved code is gated for, where the machine can;
where it cannot, say it is unchecked and let CI decide before it lands. Run the
full build, lint and tests on the final tree before any of it reaches the
default branch, with splits that are in flight together combined on one branch
first. Tests that need special hardware may follow the landing when the owner
says so.

### Rust

Rust code is always idiomatic.

- Write code that rustfmt and clippy leave alone, and follow the Rust API
  Guidelines. Use the newest stable edition the MSRV allows.
- The shared clippy lints go in `[workspace.lints.clippy]`, with
  `lints.workspace = true` in each member (`[lints.clippy]` for a single crate),
  beside any the repository adds: `deny` for `or_fun_call` and
  `unused_peekable`; `warn` for `assigning_clones`, `format_push_string`,
  `manual_let_else`, `map_unwrap_or`, `use_self` and `redundant_pub_crate`. An
  existing repository turns them on in a refactor of its own that fixes what
  they find.
- Silence a lint only on the smallest item, with
  `#[expect(lint, reason = "…")]`. Use `#[allow]`, with a reason, only where the
  lint fires in some builds and not others (a platform, a feature, tests).
- A library meant for other projects returns a typed error that implements
  `Error` and keeps its `source`, with the derive the project already uses. A
  binary, and a crate that exists only for its own app, may use `anyhow`.
- Propagate with `?`, adding context. Discard a `Result` only where it cannot
  fail (`write!` into a `String`) or nothing can act on the failure (cleanup in
  `Drop`, a send to a receiver that is gone), and say why where it isn't
  obvious.
- No `unwrap`, `expect`, `panic!` or panicking index on anything that comes from
  input, files, the network or the OS. `expect("why this cannot fail")` is for
  invariants. Tests and build scripts may unwrap.
- Types carry the rules: an enum instead of several `bool`s or a magic value, a
  newtype for an ID or a unit, `Option` instead of a sentinel. Leave `_` out of
  a match on your own enum where a new variant needs a decision.
- Borrow in parameters (`&str`, `&[T]`, `&Path`) unless the function keeps the
  value, and don't clone to quiet the borrow checker.
- Paths, and environment values that hold one, are `Path` and `OsStr`, not
  `String`.
- Implement standard traits instead of home-made methods (`From`, `TryFrom`,
  `FromStr`, `Display`, `Default`, `Iterator`). Conversions are `as_`, `to_` or
  `into_`, and getters have no `get_`.
- Clean up in `Drop`, which neither fails nor panics; a close that can fail is
  also a method.
- Use `let … else`, `matches!` and iterator chains where they read more simply,
  and a plain loop where they don't.
- Where `std` is available, use `LazyLock` and `OnceLock` rather than a crate.
  No `static mut`.
- `unsafe` goes in the smallest block, with a `// SAFETY:` comment, behind a
  safe function that enforces its conditions. Where none can, an `unsafe fn`
  documents them under `# Safety`.
- Hold no blocking lock across `.await`, and make no blocking call in async
  code.
- Items in a library's public API have `///` docs, with `# Errors`, `# Panics`
  and `# Safety` where they apply.
- One module file style per repository: `x.rs` or `x/mod.rs`, except shared
  helpers under `tests/`, which need `mod.rs`.
- Existing code that breaks these rules is fixed where a change touches it, and
  otherwise by a refactor plan, never mixed into a move.

### Naming

Name new things the way the code and config around them already are. A name
fixed from outside, by another tool, a format or a protocol, keeps its spelling
(`HOME`, `CARGO_*`, the flags of a tool being matched). Where the surrounding
names and these rules differ, these rules win, unless the repository's own
section says otherwise. These rules, and the shader names below, bind existing
names too: before 1.0, one that breaks them is renamed, by a refactor plan or
when its area is worked on. From 1.0 on, an existing public name changes only in
a breaking release.

- Rust: `snake_case` functions and modules, `CamelCase` types,
  `SCREAMING_SNAKE_CASE` constants.
- A test is a sentence stating the property, so a failure reads as the broken
  claim (`a_short_table_is_refused`), never `test_…`. A runner that needs the
  prefix (Python's `unittest`) gets it, and vendored or forked code keeps its
  upstream names.
- A bare number that holds a duration or size names its unit (`_secs`,
  `_bytes`); a typed value such as `Duration` needs none.
- Constants: `DEFAULT_<KEY>` for a key's default, `*_MAX_BYTES`,
  `*_RETRY_DELAY`, `*_CAPACITY`. No bare `CAP` or `LIMIT` for something with a
  unit.
- Config keys: flat `snake_case`, grouped by a family prefix (`retention_*`),
  with a table for a structured or repeatable value. A repository with dotted
  keys keeps them. A ceiling is `max_*`, but a family prefix wins
  (`retention_keep_recent` is a count without it). A boolean states the
  positive; the negation lives in the CLI (`--no-…`).
- Environment variables: every variable the project defines carries its prefix,
  without exception, test knobs, probes and scripts included.
- CLI flags: a flag for a config key is that key in kebab-case. A repeatable
  flag is singular, even where its key is plural.
- Docs: `docs/<kebab-topic>.md`. A plan is `docs/plan/NN-kebab-name.md`,
  numbered in build order.
- A branch handed between machines is `<machine>/<slice>`.
- A rename gets its own commit and, where users can see it, a `Breaking` entry
  with the old and the new name. Before 1.0 it keeps no alias.

### Shaders

For repositories that have them.

- Name a shader for its operation or purpose first, then its variant suffixes,
  with one spelling for each variant across a family.
- An experimental variant puts `exp_` in front of that name and is off by
  default.
- Name an include for its topic.
- Where the language has no namespaces, a helper function carries its domain as
  a prefix (`rope_sincos`).
- Variants share one body, built with defines or the language's own mechanism,
  not copied files. Where the build needs each artifact to be one self-contained
  source, a copy is allowed only with a test that fails when it drifts from its
  original.
- A change aimed at one variant shows that the others compile to the same
  output, or pass their own checks.
- The line limits under "File size" do not apply to a shader body. Split one
  only when one build can no longer be followed through its conditionals.

### Docs

- `docs/backlog.md` holds open work, open decisions, and what was settled or
  declined with the reason. Delete an entry when it ships, name symbols rather
  than line numbers, and state the evidence.
- Plans live in `docs/plan/`, listed in `docs/plan/00-index.md`. Delete a plan
  when it ships: leftovers go to the backlog, what it established to the doc
  that owns the topic, and its index line is marked done.
- Update every doc that describes what a change touched, in the same commit.
- A move changes no wording beyond the references it makes wrong, and lands
  apart from content edits.
- Never cite a file that is not in the repository, such as a log, script or
  capture on one machine: put what it showed in the doc. A path the software
  itself uses and a public upstream source are fine.
- Run markdown through prettier.

### Changes

- One person or agent writes a change and another reviews it, until there are no
  blockers and no nits. One independent review is the minimum; a repository may
  ask for two.
- History stays linear: land by rebase, squash or fast-forward, with no merge
  commits, and delete the branch once it is in. A fork may merge its upstream.
- A fix comes with a test that has been seen to fail without it.
- Fix every site with the same defect: search for the pattern before committing.
- Comments say why. Measurements and history go in commit messages and the
  changelog.
- Conventional Commits: `type(scope): subject`, aiming for 50 characters and
  never over 72, then a blank line and a body wrapped at 72 columns saying what
  changed and why.
- In a repository that keeps a changelog, a change users would notice adds its
  `CHANGELOG.md` entry under `[Unreleased]` in the same change, naming what
  changed. A changed public API goes under `Breaking`.
- A new dependency is the owner's decision. Check first what the project already
  provides.

<!-- org-rules:end -->

## This project

hodl is a multi-chain light crypto wallet for the terminal. Open work is in
[docs/backlog.md](docs/backlog.md); the crate layout is in
[README.md](README.md#layout).

CI uses the latest stable toolchain, not the `rust-toolchain.toml` pin, with
`RUSTFLAGS="-D warnings"`. The Linux job runs:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --all-features -- -D warnings
cargo build --workspace --locked
cargo nextest run --workspace --locked --no-fail-fast
cargo test --doc --workspace --locked
cargo deny --all-features check
cargo audit
cargo machete
```

It then runs `hodl --completions` for each shell, `--man` and `--man-dir`.
Windows and macOS run the default-features clippy, the build, the tests, the doc
tests and those flags.

### Traps

- `default-members` is `apps/hodl` alone: pass `--workspace` to cargo.
- No code is gated by OS. The `keyring` feature (`hodl`, `hodl-tui`,
  `hodl-wallet`) is off in every default and release build: CI lints it on Linux
  only and never tests it. See the backlog before touching it.
- `rustfmt.toml` names edition 2021 while the workspace is on 2024: format with
  `cargo fmt`, or pass `--edition 2024` to `rustfmt`.
- `--completions`, `--man` and `--man-dir` are run by packaging jobs and must
  not create or read the data directory.
- hodl defines no environment variables of its own.
- Config keys are `snake_case`; chain ids and enum values are kebab-case
  (`bsc-mainnet`). A config that fails to parse is replaced by the defaults
  without a message, so a new field needs `#[serde(default)]`.
