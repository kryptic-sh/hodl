# Ship OS keyring support

2026-12-22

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
