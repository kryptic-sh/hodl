# A contact's address can panic the send screen

2026-12-23

`short_address` (`crates/hodl-tui/src/send.rs`) cuts a contact's address at
fixed byte offsets and panics when one falls inside a character. The address
book takes any non-empty text as an address
(`AddressBookState::try_save_contact`), and the picker on Send labels each
contact with it. The panic leaves the terminal in raw mode, since nothing
restores it on unwind (see [the TUI defects](tui-defects.md)).

To do: cut on character boundaries, with a test on a multi-byte address. Read
from the code, not reproduced.
