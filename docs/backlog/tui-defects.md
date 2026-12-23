# Smaller TUI defects

2026-12-23

All in `crates/hodl-tui/src`, found by reading; none reproduced by running hodl.

- `draw_result` (`send.rs`) shows a `mempool.space` link for every chain's
  transaction.
- The send form's fee tier starts on Slow, the first of `FEE_TIERS` (`send.rs`),
  while `fee_target_blocks` falls back to Normal.
- `draw_add_form` (`address_book.rs`) draws the hint in the same row as the
  flash message, so why a contact was refused cannot be read.
- `AccountState::pick_receive` (`account.rs`) connects to a server on the UI
  thread, with no spinner, and does nothing at all when that fails.
- On the Send screen `Ctrl+C` goes back to Accounts instead of quitting, though
  its help says "Quit" (the `SendAction` match in `app.rs`).
- `format_token` (`format.rs`) computes `10u128.pow(decimals)`: a configured
  token with 39 or more decimals shows a wrong amount or panics.
- `SettingsState::read_config` (`settings.rs`) saves 300 for an idle timeout
  that is not a number, without a word.
- `with_terminal` (`lib.rs`) leaves the terminal in raw mode on a panic, or when
  the splash screen returns an error.
