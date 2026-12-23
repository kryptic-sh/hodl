# No screen shows the fee before a send

2026-12-23

`SendState::poll` (`crates/hodl-tui/src/send.rs`) starts the broadcast as soon
as the build succeeds, so the user never sees the fee, as 0.8.0's Security
section says.

To do: a confirm screen with the recipient, amount and fee before signing. The
build's `BroadcastPayload` holds the seed, so the wait on that screen must be
covered by the [idle lock](idle-lock.md), and leaving it must drop the payload.
