# A SOCKS5 proxy that never answers keeps a thread

2026-12-24

`dial_via_socks5` (`crates/hodl-chain-bitcoin/src/electrum/socket.rs`) gives up
on a connection after `DEADLINE`, but cannot end it. `socks` 0.3.4 opens its
socket inside `Socks5Stream::connect` and hands it out only once the handshake
is done, so no timeout can be set on it before then. A proxy that takes the
connection and says nothing keeps the helper thread, and its socket, until the
proxy closes it or hodl quits. The proxy is the user's own, and each attempt
adds a thread.

To do: either a SOCKS5 CONNECT handshake of our own over a `TcpStream` with its
timeouts set, which drops the `socks` dependency, or a crate that takes a stream
already open, which is a new dependency and the owner's call. A test with a
silent proxy would see the connection closed once hodl gives up.
