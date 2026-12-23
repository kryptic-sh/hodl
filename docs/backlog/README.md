# Backlog

Open work only, one line per item: its title, linked to its file in this
directory, and its issue number if it has one. The commit that closes an item
deletes its file and its line.

## Waiting on the owner

- [`deny.toml` leaves out the shipped Windows target](deny-targets-windows.md)
- [Read the terminal through ttyr or keep crossterm](terminal-crossterm-or-ttyr.md)

## Next: 0.8.1

- [A certificate mismatch asks only when no other server connects](cert-mismatch-prompt.md)
- [A contact's address can panic the send screen](contact-address-panic.md)
- [The Custom fee tier is ignored outside Bitcoin](custom-fee-ignored.md)
- [Dogecoin and Bitcoin Cash fees are too low](doge-bch-fees.md)
- [Electrum connects have no timeout, and a reply no deadline](electrum-timeouts.md)
- [A default Electrum server no longer resolves](electrum3-cipig-gone.md) (#19)
- [Sends on Ethereum and BSC fail](eth-bsc-sends-fail.md)
- [The idle lock works only on the Accounts screen](idle-lock.md)
- [hodl cannot spend its own change](own-change-unspendable.md)
- [No screen shows the fee before a send](send-confirm-screen.md)
- [The scan-cache key is copied by value and not wiped](scan-cache-key-not-wiped.md)

## Chains and sending

- [Amounts go through `f64`](amounts-through-f64.md)
- [Ethereum and BSC balances are capped at 64 bits](evm-balance-cap.md)
- [Sending on Navio does not work](navio-send.md)
- [P2SH recipients fail at signing on Dogecoin and Bitcoin Cash](p2sh-recipients.md)

## Keys and wallet

- [The "KDF strength" setting does nothing](kdf-strength-does-nothing.md)
- [Ship OS keyring support](keyring-support.md)
- [No external known vector for the Monero derivation](monero-derivation-vector.md)

## TUI

- [hjkl-form text fields wrap at `textwidth`](form-fields-wrap.md)
- [Shift-Tab does nothing in the forms](shift-tab.md)
- [Smaller TUI defects](tui-defects.md)

## CI and release

- [Scope PR CI runs to the jobs a change needs](pr-ci-changed-jobs.md)
- [The release jobs on the shared actions are unverified](release-jobs-unverified.md)

## Dependencies

- [Two RustCrypto generations are in the tree](rustcrypto-generations.md)
- [Moving past `ureq` 3.5 needs a rustls crypto provider choice](ureq-aws-lc-rs.md)
