# A certificate mismatch asks only when no other server connects

2026-12-23

`try_endpoints` (`crates/hodl-tui/src/active_chain.rs`) tries a chain's servers
in random order and returns the first that connects. A `TofuMismatch` is kept
and returned only when every server fails, so a pinned server that shows another
certificate is otherwise skipped with a line in `hodl.log` and nothing on
screen. The 0.8.0 changelog describes the prompt as opening "when no other
server of the chain connects".

To do: tell the user of a mismatch when another server connects too, with a test
that has one mismatching and one good server.
