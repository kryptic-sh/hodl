# `deny.toml` leaves out the shipped Windows target

2026-12-22

The comment above `[graph] targets` in `deny.toml` says the list is the targets
hodl ships and that the Windows subtree `keyring`'s `windows-native` pulls in is
never built on them. But the `build` job ships `x86_64-pc-windows-msvc`, so
`cargo deny` never checks what only Windows builds use: its advisories, licences
or bans.

Options:

- Add the Windows target. `cargo deny check` may turn red until what it then
  sees is cleared (not tried).
- Reword the comment to say Windows is deliberately unchecked.

Recommendation: add the target, because hodl ships that binary and it holds
keys.
