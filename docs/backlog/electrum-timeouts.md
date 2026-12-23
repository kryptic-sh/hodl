# Electrum connects have no timeout, and a reply no deadline

2026-12-23

In `crates/hodl-chain-bitcoin/src/electrum.rs`. Both gaps leave a worker
blocked, `Cancel` being checked only between requests, and a broadcast thread
stuck while connecting to sign keeps its copy of the seed, past a lock too,
until the process ends.

- The TCP connect and the SOCKS5 handshake are not bounded. Fix: bound both,
  tested with a peer that never replies.
- `REPLY_TIMEOUT` bounds each read, not a handshake or a reply: a server or an
  interceptor sending a byte just inside it holds the worker for as long as it
  likes, the seed with it during a build. `MAX_REPLY_LEN` bounds only the
  memory. Fix: a deadline for the whole of each, tested with a peer that
  trickles.

Read from the code, not run.
