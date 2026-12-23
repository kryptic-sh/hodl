# No Ethereum or BSC send has been made on a network

2026-12-24

Sends are tested against a fake node, and signed bytes against an implementation
apart from hodl (`a_signature_is_encoded_without_leading_zeros`). No node has
accepted one.

To do: send a small amount on each chain. hodl has no test network for them: the
chain ids are fixed in `NetworkParams`
(`crates/hodl-chain-ethereum/src/network.rs`), so use a local node run with
chain id 1 or 56, or a real send.
