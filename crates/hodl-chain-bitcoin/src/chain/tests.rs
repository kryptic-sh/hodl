//! Sends built against a fake Electrum server.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};

use super::*;

const SEED: [u8; 64] = [7; 64];

/// What the fake server says. It gives all its coins to the first script it is
/// asked about, which is that of the wallet's first address.
#[derive(Default)]
struct Server {
    coins: Vec<Value>,
    btc_per_kb: f64,
}

/// Write `reply` as one line, in one piece.
fn send(tcp: &mut TcpStream, reply: &Value) {
    tcp.write_all(format!("{reply}\n").as_bytes()).unwrap();
}

/// A chain connected to `server`.
fn connect(params: NetworkParams, server: Server) -> BitcoinChain {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let requests = BufReader::new(tcp.try_clone().unwrap());
        let mut funded = None;
        for request in requests.lines() {
            let request: Value = serde_json::from_str(&request.unwrap()).unwrap();
            let asked = request["params"][0].as_str().unwrap_or_default().to_owned();
            let mut mine = || *funded.get_or_insert_with(|| asked.clone()) == asked;
            let result = match request["method"].as_str().unwrap() {
                "blockchain.scripthash.get_balance" => {
                    json!({ "confirmed": u64::from(mine()), "unconfirmed": 0 })
                }
                "blockchain.scripthash.get_history" => json!([]),
                "blockchain.scripthash.listunspent" if mine() => json!(server.coins),
                "blockchain.estimatefee" => json!(server.btc_per_kb),
                other => panic!("unexpected {other}"),
            };
            send(&mut tcp, &json!({ "id": 1, "result": result }));
        }
    });
    BitcoinChain::new(
        params,
        ElectrumClient::connect_tcp("127.0.0.1", port).unwrap(),
    )
}

fn coin(tx_hash: &str, tx_pos: u32, value: u64) -> Value {
    json!({ "tx_hash": tx_hash, "tx_pos": tx_pos, "height": 1, "value": value })
}

/// Build a send of `amount` back to the wallet at `fee`.
fn build(chain: &BitcoinChain, amount: u64, fee: FeeRate) -> Result<(Vec<Utxo>, u64)> {
    let params = &chain.params;
    let to = derive_address(&SEED, chain.purpose, params, 0, 0, 5)?;
    let send = SendParams {
        from: Address::new(String::new(), params.chain_id),
        to: Address::new(to, params.chain_id),
        amount: Amount::from_atoms(amount.into(), params.chain_id),
        fee,
    };
    let (utxos, _, change) = chain.build_tx_multi_source(&SEED, 0, &send, false, 1)?;
    Ok((utxos, change))
}

fn rate(sats: u64) -> FeeRate {
    FeeRate::SatsPerVbyte {
        sats,
        chain: ChainId::Bitcoin,
    }
}

#[test]
fn a_fee_rate_above_the_ceiling_is_refused_whoever_set_it() {
    let params = NetworkParams::BITCOIN_MAINNET;
    let max = params.max_sats_per_vbyte;
    let server = Server {
        coins: vec![coin(&"aa".repeat(32), 0, 100_000_000)],
        btc_per_kb: 0.1,
    };
    let chain = connect(params, server);
    let quoted = chain.estimate_fee(6).unwrap();
    for fee in [quoted, rate(max + 1), rate(u64::MAX)] {
        let FeeRate::SatsPerVbyte { sats, .. } = fee else {
            panic!("{fee:?}");
        };
        let why = build(&chain, 1_000, fee).unwrap_err().to_string();
        let named = format!("rate of {sats} sat/vB is above the limit of {max} sat/vB");
        assert!(why.contains(&named), "{why}");
    }
    assert!(build(&chain, 1_000, rate(max)).is_ok());
}

#[test]
fn a_total_fee_above_the_ceiling_is_refused() {
    let params = NetworkParams::BITCOIN_MAINNET;
    let (max_rate, max) = (params.max_sats_per_vbyte, params.max_fee_sats);
    let hash = "aa".repeat(32);
    let server = Server {
        coins: (0..100).map(|i| coin(&hash, i, 1_000_000)).collect(),
        ..Server::default()
    };
    // At the highest rate, one coin's fee passes and that of eighty does not.
    let chain = connect(params, server);
    assert!(build(&chain, 1_000, rate(max_rate)).is_ok());
    let why = build(&chain, 80_000_000, rate(max_rate))
        .unwrap_err()
        .to_string();
    assert!(why.contains("fee of "), "{why}");
    let limit = format!("sat is above the limit of {max} sat;");
    assert!(why.contains(&limit), "{why}");
}
