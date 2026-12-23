# P2SH recipients pass the form and are refused later

2026-12-23

The send form accepts them on Dogecoin and Bitcoin Cash (`bitcoincash:p…`,
Dogecoin `9…` and `A…`): `validate_base58_for_chain` and the CashAddr prefix
check in `crates/hodl-tui/src/send.rs` pass what `decode_address_to_script`
(`crates/hodl-chain-bitcoin/src/chain.rs`) refuses for BIP-44. The build refuses
them before the confirm screen; no funds move.

To do: support them in the latter, or refuse them in the form. Read from the
code, not run; 0.8.0 lists it under Known limitations.
