# Read the terminal through ttyr or keep crossterm

2026-11-17

hodl reads the terminal through crossterm; the hjkl 0.46 `-tui` crates use ttyr.
`hodl_tui::keys` converts crossterm keys to hjkl's `Input` and drives the
pickers itself, mirroring what `hjkl-engine-tui` and `hjkl-picker-tui` did in
hjkl 0.43.

Options:

- Move hodl's event loop and backend to ttyr. It can then use hjkl's
  `ttyr_to_input` and `hjkl_picker_tui::handle_key` again and drop the
  `signal-hook@0.3` skip in `deny.toml`. It adds `ttyr` as a direct dependency.
- Keep crossterm, the conversion module and the skip.

Recommendation: keep crossterm for now, because the conversion is one small
module and the move rewrites the event loops that the refactor plan
([01](../plan/01-refactor.md)) cuts.
