# Ethereum and BSC send from the first account only

2026-12-24

The scan lists accounts `m/44'/60'/N'/0/0`, but `AccountState::handle_key`
(`crates/hodl-tui/src/account.rs`) opens Send with `account: 0`. Funds on a
higher account show in the total and cannot be sent.

To decide: choose the account on Send, or from the selected row of the list.
