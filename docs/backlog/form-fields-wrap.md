# hjkl-form text fields wrap at `textwidth`

2026-11-17

Since hjkl 0.45 the default `formatoptions` is `"tro"`, and hjkl-form's
`TextFieldEditor` builds its editor with `Options::default()`, so typing past
column 79 with a space breaks the line; a single-line field's `text()` then
returns only the first line. Verified with hjkl 0.46.0 by typing 145 characters
into a one-row field: 79 came back.

`hodl_tui::keys::form_key` pins `FIELD_FORMATOPTIONS` to `"ro"` before every key
(it must, because `set_text` rebuilds the editor). Fixing it in hjkl-form would
let that go; hjkl's main still builds the field with `Options::default()`.
