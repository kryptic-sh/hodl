# The idle lock works only on the Accounts screen

2026-12-23

Read from the code, not run. 0.8.0 lists it under Known limitations.

- `App::run` (`crates/hodl-tui/src/app.rs`) compares `last_activity` with
  `idle_timeout` only in the `Screen::Accounts` arm. The Addresses, Receive,
  Send and Settings screens never lock. Fix: one deadline for every unlocked
  screen, the ones with their own event loop included, with a test per screen. A
  built send waits on the confirm screen for as long as Send is open.
- The same arm resets `last_activity` while `AccountState::is_scanning`, so a
  scan that hangs while connecting ([timeouts](electrum-timeouts.md)) holds the
  lock off for good. Fix: stop counting a running scan as activity, or bound how
  long it counts.
