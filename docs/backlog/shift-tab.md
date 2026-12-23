# Shift-Tab does nothing in the forms

2026-12-22

`to_input` in `crates/hodl-tui/src/keys.rs` does not map `KeyCode::BackTab`,
which crossterm sends for Shift-Tab, so it reaches `hjkl_form` as `Key::Null`.
The form moves focus back on `Key::Tab` with `shift` set. Found by reading, not
by running it.
