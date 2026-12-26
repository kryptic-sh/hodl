//! Sends built against a fake Electrum server.

use std::collections::HashMap;
use std::io::{
    BufRead,
    BufReader,
    Write,
};
use std::net::{
    TcpListener,
    TcpStream,
};
use std::sync::Arc;
use std::sync::atomic::{
    AtomicUsize,
    Ordering,
};

use serde_json::{
    Value,
    json,
};

use super::*;
use crate::electrum::REPLY_TIMEOUT;
use crate::prevtx::tests::{
    BIP_143,
    BLOCK_170,
};
use crate::psbt::{
    bip143_sighash,
    dsha256,
    serialize_unsigned_tx_legacy,
};

const SEED: [u8; 64] = [7; 64];

/// What the fake server says. It gives all its coins to the first script it is
/// asked about, which is that of the wallet's first address, and
/// `change_coins` to the script of the first change address.
#[derive(Default)]
struct Server {
    coins: Vec<Value>,
    /// The scripthash of the first change address, and its coins.
    change_coins: Option<(String, Vec<Value>)>,
    btc_per_kb: f64,
    /// What it answers a broadcast with.
    broadcast_answer: String,
    /// Previous transactions in hex, by the txid they are asked for under.
    /// Each is served once, so asking twice for one fails.
    previous: HashMap<String, String>,
    /// Hold the connection without answering for a previous transaction.
    silent: bool,
    /// How many histories it says are used, whatever address is asked about.
    used_histories: u32,
    /// What it says each funded address holds, 1 sat if nothing.
    holds: Option<u64>,
    /// How many requests it has read.
    asked: Arc<AtomicUsize>,
}

/// Write `reply` as one line, in one piece.
fn send(tcp: &mut TcpStream, reply: &Value) {
    tcp.write_all(format!("{reply}\n").as_bytes()).unwrap();
}

/// A chain connected to `server`.
fn connect(params: NetworkParams, mut server: Server) -> BitcoinChain {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let requests = BufReader::new(tcp.try_clone().unwrap());
        let mut funded = None;
        for request in requests.lines() {
            let request: Value = serde_json::from_str(&request.unwrap()).unwrap();
            server.asked.fetch_add(1, Ordering::Relaxed);
            let asked = request["params"][0].as_str().unwrap_or_default().to_owned();
            let mut mine = || *funded.get_or_insert_with(|| asked.clone()) == asked;
            let change = server
                .change_coins
                .as_ref()
                .filter(|(scripthash, _)| *scripthash == asked)
                .map(|(_, coins)| coins);
            let history = json!([{ "tx_hash": "00".repeat(32), "height": 1 }]);
            let result = match request["method"].as_str().unwrap() {
                "blockchain.transaction.get" if server.silent => {
                    std::thread::sleep(REPLY_TIMEOUT * 3);
                    return;
                }
                "blockchain.transaction.get" => match server.previous.remove(&asked) {
                    Some(raw) => json!(raw),
                    None => {
                        let error = json!({ "message": "no such transaction" });
                        send(&mut tcp, &json!({ "id": 1, "error": error }));
                        continue;
                    }
                },
                "blockchain.scripthash.get_balance" => {
                    let funded = mine() || change.is_some();
                    let held = server.holds.unwrap_or(1);
                    json!({ "confirmed": if funded { held } else { 0 }, "unconfirmed": 0 })
                }
                "blockchain.scripthash.get_history" if server.used_histories > 0 => {
                    server.used_histories -= 1;
                    history
                }
                "blockchain.scripthash.get_history" => match (mine(), change) {
                    (false, None) => json!([]),
                    _ => history,
                },
                "blockchain.scripthash.listunspent" => match change {
                    Some(coins) => json!(coins),
                    None if mine() => json!(server.coins),
                    None => json!([]),
                },
                "blockchain.estimatefee" => json!(server.btc_per_kb),
                "blockchain.transaction.broadcast" => json!(server.broadcast_answer),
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
    let built = build_on(chain, None, amount, fee)?;
    Ok((built.utxos, built.change_sats))
}

/// [`build`], with what a finished scan found.
fn build_on(
    chain: &BitcoinChain,
    known: Option<&WalletScan>,
    amount: u64,
    fee: FeeRate,
) -> Result<Selection> {
    let params = &chain.params;
    let to = derive_address(&SEED, chain.purpose, params, 0, 0, 5)?;
    let send = SendParams {
        from: Address::new(String::new(), params.chain_id),
        to: Address::new(to, params.chain_id),
        amount: Amount::from_atoms(amount.into(), params.chain_id),
        fee,
    };
    chain.build_tx_multi_source(&SEED, 0, &send, false, 1, known)
}

/// An address of the first account as a scan reports it.
fn found(params: &NetworkParams, change: u32, index: u32, confirmed: u64) -> UsedAddress {
    UsedAddress {
        account: 0,
        index,
        change,
        address: derive_address(&SEED, Purpose::Bip84, params, 0, change, index).unwrap(),
        balance: BalanceSplit {
            confirmed,
            pending: 0,
        },
    }
}

fn scan_of(used: Vec<UsedAddress>) -> WalletScan {
    WalletScan {
        used,
        ..WalletScan::default()
    }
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
    let script = own_script(&params, Purpose::Bip84);
    let (txid, raw) = previous(&script, 100_000_000, 1);
    let server = Server {
        coins: vec![coin(&txid, 0, 100_000_000)],
        btc_per_kb: 0.1,
        previous: HashMap::from([(txid, raw)]),
        ..Server::default()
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
    let script = own_script(&params, Purpose::Bip84);
    let (txid, raw) = previous(&script, 1_000_000, 100);
    let server = Server {
        coins: (0..100).map(|i| coin(&txid, i, 1_000_000)).collect(),
        previous: HashMap::from([(txid, raw)]),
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

/// The script that pays the wallet's first address.
fn own_script(params: &NetworkParams, purpose: Purpose) -> Vec<u8> {
    let xprv = derive_xprv(&SEED, purpose, params, 0, 0, 0).unwrap();
    purpose_script(purpose, &hash160(&xprv.public_key().to_bytes()))
}

/// A transaction with `outputs` outputs of `value` to `script`: its txid and
/// its bytes in hex.
fn previous(script: &[u8], value: u64, outputs: usize) -> (String, String) {
    let input = TxInput {
        outpoint: Outpoint::from_str(&"cc".repeat(32), 0).unwrap(),
        sequence: SEQUENCE_FINAL,
        value_sats: 0,
        pubkey_hash: [0; 20],
        pubkey: [2; 33],
    };
    let outputs: Vec<TxOutput> = (0..outputs)
        .map(|_| TxOutput {
            script_pubkey: script.to_vec(),
            value_sats: value,
        })
        .collect();
    let raw = serialize_unsigned_tx_legacy(&[input], &outputs, 1, 0);
    let mut txid = dsha256(&raw);
    txid.reverse();
    (hex::encode(txid), hex::encode(raw))
}

/// What the previous transaction of the coin in [`refusal`] holds.
const HELD: u64 = 500_000_000;

/// Why a Dogecoin send of a coin is refused, when the server says it holds
/// `claimed` and answers for its previous transaction with `raw`. The refusal
/// has to name the server.
fn refusal(txid: &str, claimed: u64, raw: Option<String>) -> String {
    let params = NetworkParams::DOGECOIN_MAINNET;
    let server = Server {
        coins: vec![coin(txid, 0, claimed)],
        previous: raw.map(|raw| (txid.to_owned(), raw)).into_iter().collect(),
        ..Server::default()
    };
    let chain = connect(params, server);
    let why = build(&chain, 100_000_000, rate(1_000))
        .unwrap_err()
        .to_string();
    let named = format!("server {}: ", chain.electrum.borrow().server());
    assert!(named.starts_with("server 127.0.0.1:"), "{named}");
    assert!(why.contains(&named), "{why}");
    why
}

#[test]
fn a_coin_said_to_hold_more_or_less_than_it_does_is_refused() {
    let script = own_script(&NetworkParams::DOGECOIN_MAINNET, Purpose::Bip44);
    let (txid, raw) = previous(&script, HELD, 1);
    for claimed in [HELD - 300_000_000, HELD + 400_000_000] {
        let why = refusal(&txid, claimed, Some(raw.clone()));
        let said = format!("said it holds {claimed} sat, and it holds {HELD}");
        assert!(why.contains(&said), "{why}");
    }
}

#[test]
fn a_coin_whose_previous_transaction_does_not_bear_it_out_is_refused() {
    let params = NetworkParams::DOGECOIN_MAINNET;
    let script = own_script(&params, Purpose::Bip44);
    let (txid, _) = previous(&script, HELD, 1);
    // Another transaction, which gives the coin the value the server claims.
    let (_, other) = previous(&script, HELD / 2, 1);
    let why = refusal(&txid, HELD / 2, Some(other));
    assert!(why.contains("another transaction"), "{why}");

    for garbage in ["zz", "00112233"] {
        let why = refusal(&txid, HELD, Some(garbage.into()));
        assert!(why.contains("its previous transaction"), "{why}");
    }

    let why = refusal(&txid, HELD, None);
    assert!(why.contains("no such transaction"), "{why}");

    let (elsewhere, raw) = previous(&p2pkh_script(&[9; 20]), HELD, 1);
    let why = refusal(&elsewhere, HELD, Some(raw));
    assert!(why.contains("not paid to this wallet"), "{why}");
}

#[test]
fn a_coin_borne_out_by_its_previous_transaction_is_spent_on_each_legacy_chain() {
    for (params, purpose) in [
        (NetworkParams::DOGECOIN_MAINNET, Purpose::Bip44),
        (NetworkParams::BITCOIN_MAINNET, Purpose::Bip44),
        (NetworkParams::BITCOIN_TESTNET, Purpose::Bip44),
        (NetworkParams::LITECOIN_MAINNET, Purpose::Bip44),
    ] {
        // Large enough that its count of outputs takes the longer form.
        const OUTPUTS: u32 = 3_000;
        let (txid, raw) = previous(&own_script(&params, purpose), HELD, OUTPUTS as usize);
        let server = Server {
            coins: vec![coin(&txid, OUTPUTS - 1, HELD)],
            previous: HashMap::from([(txid.clone(), raw)]),
            ..Server::default()
        };
        let chain_id = params.chain_id;
        let chain = connect(params, server).with_purpose(purpose);
        let built = build(&chain, 100_000_000, rate(10));
        let (coins, change) = built.unwrap_or_else(|e| panic!("{chain_id:?}: {e}"));
        assert_eq!(coins.len(), 1);
        // One P2PKH input and two outputs take 226 bytes.
        assert_eq!(change, HELD - 100_000_000 - 10 * 226);
    }
}

/// The same transaction carrying a witness, as one of hodl's own segwit sends
/// does: the txid does not change.
fn witnessed(raw: &str) -> String {
    let raw = hex::decode(raw).unwrap();
    let (version, rest) = raw.split_at(4);
    let (body, locktime) = rest.split_at(rest.len() - 4);
    // One input, and so one stack: a signature and a key.
    let stack = [&[2, 71][..], &[1; 71], &[33], &[2; 33]].concat();
    hex::encode([version, &[0, 1], body, &stack, locktime].concat())
}

#[test]
fn a_lie_about_one_coin_of_two_is_refused_where_signatures_cover_values() {
    for params in [
        NetworkParams::BITCOIN_MAINNET,
        NetworkParams::BITCOIN_CASH_MAINNET,
    ] {
        let chain_id = params.chain_id;
        let purpose = BitcoinChain::default_send_purpose(chain_id);
        let script = own_script(&params, purpose);
        let as_sent = |raw: String| match purpose {
            Purpose::Bip84 => witnessed(&raw),
            _ => raw,
        };
        let (first, first_raw) = previous(&script, HELD, 1);
        let (second, second_raw) = previous(&script, HELD / 2, 1);
        let serve = |claimed| Server {
            coins: vec![coin(&first, 0, HELD), coin(&second, 0, claimed)],
            previous: HashMap::from([
                (first.clone(), as_sent(first_raw.clone())),
                (second.clone(), as_sent(second_raw.clone())),
            ]),
            ..Server::default()
        };
        let amount = HELD + HELD / 4;

        let chain = connect(params.clone(), serve(HELD / 2));
        let built = build(&chain, amount, rate(10));
        let (coins, _) = built.unwrap_or_else(|e| panic!("{chain_id:?}: {e}"));
        assert_eq!(coins.len(), 2);

        let chain = connect(params.clone(), serve(HELD / 2 - 1_000_000));
        let why = build(&chain, amount, rate(10)).unwrap_err().to_string();
        assert!(why.contains(&format!("coin {second}:0: ")), "{why}");
        assert!(why.contains(&format!("and it holds {}", HELD / 2)), "{why}");

        // Two coins of one transaction, which is served once.
        let (txid, raw) = previous(&script, HELD, 2);
        let server = Server {
            coins: vec![coin(&txid, 0, HELD), coin(&txid, 1, HELD)],
            previous: HashMap::from([(txid.clone(), as_sent(raw))]),
            ..Server::default()
        };
        let built = build(&connect(params, server), amount, rate(10));
        let (coins, _) = built.unwrap_or_else(|e| panic!("{chain_id:?}: {e}"));
        assert_eq!(coins.len(), 2);
    }
}

#[test]
fn a_server_that_goes_silent_over_a_previous_transaction_is_named() {
    let params = NetworkParams::DOGECOIN_MAINNET;
    let server = Server {
        coins: vec![coin(&"aa".repeat(32), 0, HELD)],
        silent: true,
        ..Server::default()
    };
    let chain = connect(params, server);
    let why = build(&chain, 100_000_000, rate(1_000))
        .unwrap_err()
        .to_string();
    let named = format!("server {}: ", chain.electrum.borrow().server());
    assert!(why.contains(&named), "{why}");
    assert!(why.contains("no reply within"), "{why}");
    let advice = "try again, or list another server for Dogecoin in config.toml";
    assert!(why.contains(advice), "{why}");
}

#[test]
fn a_scan_ends_when_every_address_is_said_to_be_used() {
    let server = Server {
        // It does stop in the end, so that a scan with no bound ends too.
        used_histories: 4 * MAX_SCAN_ADDRESSES,
        ..Server::default()
    };
    let chain = connect(NetworkParams::BITCOIN_MAINNET, server);
    let why = chain
        .scan_used_addresses(&SEED, 0, 1)
        .unwrap_err()
        .to_string();
    let named = format!("server {}: ", chain.electrum.borrow().server());
    assert!(why.contains(&named), "{why}");
}

#[test]
fn balances_too_large_to_add_up_do_not_wrap() {
    let params = NetworkParams::BITCOIN_MAINNET;
    let purpose = BitcoinChain::default_send_purpose(params.chain_id);
    let (change, ..) = first_change(&params, purpose);
    let server = Server {
        change_coins: Some((change, Vec::new())),
        holds: Some(u64::MAX),
        ..Server::default()
    };
    let chain = connect(params, server);
    let scan = chain.scan_used_addresses(&SEED, 0, 1).unwrap();
    assert_eq!(scan.used.len(), 2);
    assert_eq!(scan.total.confirmed, u64::MAX);
    let both = BalanceSplit {
        confirmed: u64::MAX,
        pending: 1,
    };
    assert_eq!(both.total(), u64::MAX);
}

/// Navio names a spent coin by the hash of its output, with no index after it.
#[test]
fn a_navio_send_is_refused_before_any_request() {
    // Nothing to read, so that a request would fail with another message.
    let unused = Box::new(std::io::Cursor::new(Vec::new()));
    let chain = BitcoinChain::new(
        NetworkParams::NAVIO_MAINNET,
        ElectrumClient::from_transport(unused),
    );
    let why = build(&chain, 100_000_000, rate(10))
        .unwrap_err()
        .to_string();
    assert!(why.contains("sending NAV does not work yet"), "{why}");
}

#[test]
fn an_unconfirmed_litecoin_coin_with_a_mweb_part_is_to_be_waited_for() {
    let params = NetworkParams::LITECOIN_MAINNET;
    let (txid, raw) = previous(&own_script(&params, Purpose::Bip84), HELD, 1);
    let raw = hex::decode(raw).unwrap();
    let (version, rest) = raw.split_at(4);
    let (body, locktime) = rest.split_at(rest.len() - 4);
    // The flag after the version, and a part that is there before the end.
    let raw = [version, &[0, 8], body, &[1, 0xee], locktime].concat();
    let unconfirmed = json!({ "tx_hash": txid, "tx_pos": 0, "height": 0, "value": HELD });
    let server = Server {
        coins: vec![unconfirmed],
        previous: HashMap::from([(txid, hex::encode(raw))]),
        ..Server::default()
    };
    let why = build(&connect(params, server), 100_000_000, rate(10))
        .unwrap_err()
        .to_string();
    assert!(why.contains("wait until it is confirmed"), "{why}");
    assert!(!why.contains("another server"), "{why}");
}

/// The scripthash a server is asked about for the first change address, and
/// that address's script and public key.
fn first_change(params: &NetworkParams, purpose: Purpose) -> (String, Vec<u8>, [u8; 33]) {
    let pubkey = derive_xprv(&SEED, purpose, params, 0, 1, 0)
        .unwrap()
        .public_key()
        .to_bytes();
    let hash = hash160(&pubkey);
    let scripthash = match purpose {
        Purpose::Bip84 => p2wpkh_scripthash(&hash),
        _ => p2pkh_scripthash(&hash),
    };
    (scripthash, purpose_script(purpose, &hash), pubkey)
}

#[test]
fn a_send_on_a_finished_scan_does_not_walk_it_again() {
    let params = NetworkParams::BITCOIN_MAINNET;
    // A coin past a run of unused addresses, which no walk would get to.
    let pubkey = derive_xprv(&SEED, Purpose::Bip84, &params, 0, 1, 7)
        .unwrap()
        .public_key()
        .to_bytes();
    let hash = hash160(&pubkey);
    let (txid, raw) = previous(&purpose_script(Purpose::Bip84, &hash), HELD, 1);
    let server = Server {
        change_coins: Some((p2wpkh_scripthash(&hash), vec![coin(&txid, 0, HELD)])),
        previous: HashMap::from([(txid, raw)]),
        ..Server::default()
    };
    let asked = Arc::clone(&server.asked);
    // Receive addresses since emptied, and the change address with the coin.
    let mut used: Vec<_> = (0..30).map(|index| found(&params, 0, index, 0)).collect();
    used.push(found(&params, 1, 7, HELD));
    let known = scan_of(used);

    let chain = connect(params, server);
    let built = build_on(&chain, Some(&known), 100_000_000, rate(10)).unwrap();
    assert_eq!((built.hints[0].change, built.hints[0].index), (1, 7));
    let asked = asked.load(Ordering::Relaxed);
    assert!(asked < known.used.len(), "{asked} requests");
}

/// A send since the scan leaves its change on the first change address, though
/// the scan may have seen only later ones used.
#[test]
fn a_send_on_a_finished_scan_finds_change_left_since() {
    let params = NetworkParams::BITCOIN_MAINNET;
    let (scripthash, script, _) = first_change(&params, Purpose::Bip84);
    let (txid, raw) = previous(&script, HELD, 1);
    let server = Server {
        change_coins: Some((scripthash, vec![coin(&txid, 0, HELD)])),
        previous: HashMap::from([(txid, raw)]),
        ..Server::default()
    };
    let known = scan_of(vec![found(&params, 1, 3, 0)]);

    let chain = connect(params, server);
    let built = build_on(&chain, Some(&known), 100_000_000, rate(10)).unwrap();
    assert_eq!((built.hints[0].change, built.hints[0].index), (1, 0));
}

#[test]
fn a_coin_on_the_change_branch_is_spent() {
    for params in [
        NetworkParams::BITCOIN_MAINNET,
        NetworkParams::LITECOIN_MAINNET,
        NetworkParams::DOGECOIN_MAINNET,
        NetworkParams::BITCOIN_CASH_MAINNET,
    ] {
        let chain_id = params.chain_id;
        let purpose = BitcoinChain::default_send_purpose(chain_id);
        let (scripthash, script, pubkey) = first_change(&params, purpose);
        let (txid, raw) = previous(&script, HELD, 1);
        let server = Server {
            change_coins: Some((scripthash, vec![coin(&txid, 0, HELD)])),
            previous: HashMap::from([(txid, raw)]),
            ..Server::default()
        };
        let to = derive_address(&SEED, purpose, &params, 0, 0, 5).unwrap();
        let send = SendParams {
            from: Address::new(String::new(), chain_id),
            to: Address::new(to, chain_id),
            amount: Amount::from_atoms(100_000_000, chain_id),
            fee: rate(10),
        };
        let chain = connect(params, server);
        let built = chain.build_tx_multi_source(&SEED, 0, &send, false, 1, None);
        let built = built.unwrap_or_else(|e| panic!("{chain_id:?}: {e}"));
        let hints = &built.hints;
        assert_eq!((hints.len(), hints[0].change, hints[0].index), (1, 1, 0));
        let signed = chain
            .sign_multi_source(
                &SEED,
                0,
                &send,
                false,
                hints,
                &built.utxos,
                built.change_sats,
            )
            .unwrap();
        // Signed with the change address's key.
        assert!(signed.raw.windows(33).any(|w| w == pubkey), "{chain_id:?}");
    }
}

#[test]
fn each_input_is_signed_with_the_key_of_its_own_address() {
    use k256::ecdsa::signature::hazmat::PrehashVerifier;
    use k256::ecdsa::{
        Signature,
        VerifyingKey,
    };

    let params = NetworkParams::BITCOIN_MAINNET;
    // Nothing to read: signing asks no server.
    let unused = Box::new(std::io::Cursor::new(Vec::new()));
    let chain = BitcoinChain::new(params.clone(), ElectrumClient::from_transport(unused));
    let address =
        |change, index| derive_address(&SEED, Purpose::Bip84, &params, 0, change, index).unwrap();
    let hash_of = |change, index| decode_p2wpkh_address(&address(change, index), "bc").unwrap();

    let mut utxos = Vec::new();
    let mut hints = Vec::new();
    let mut inputs = Vec::new();
    for (byte, tx_pos, value, index) in [("aa", 0, 60_000, 0), ("bb", 1, 40_000, 1)] {
        let tx_hash = byte.repeat(32);
        inputs.push(TxInput {
            outpoint: Outpoint::from_str(&tx_hash, tx_pos).unwrap(),
            sequence: SEQUENCE_FINAL,
            value_sats: value,
            pubkey_hash: hash_of(0, index),
            // The sighash does not read it.
            pubkey: [0; 33],
        });
        utxos.push(Utxo {
            tx_hash,
            tx_pos,
            height: 1,
            value,
        });
        hints.push(InputHint {
            account: 0,
            change: 0,
            index,
        });
    }
    let outputs = [(hash_of(0, 5), 70_000), (hash_of(1, 0), 29_000)];
    let outputs = outputs.map(|(hash, value_sats)| TxOutput {
        script_pubkey: p2wpkh_script(&hash),
        value_sats,
    });
    let send = SendParams {
        from: Address::new(String::new(), params.chain_id),
        to: Address::new(address(0, 5), params.chain_id),
        amount: Amount::from_atoms(70_000, params.chain_id),
        fee: rate(1),
    };
    let signed = chain
        .sign_multi_source(&SEED, 0, &send, false, &hints, &utxos, 29_000)
        .unwrap();

    // Before the witnesses: version, marker and flag, two inputs with empty
    // scripts and two outputs, each list after its count.
    let mut rest = &signed.raw[4 + 2 + 1 + 2 * 41 + 1 + 2 * 31..];
    for (i, input) in inputs.iter().enumerate() {
        // A stack of two: the signature with its type, then the public key.
        assert_eq!(rest[0], 2);
        let (signature, tail) = rest[2..].split_at(usize::from(rest[1]));
        assert_eq!(tail[0], 33);
        let pubkey = &tail[1..34];
        assert_eq!(hash160(pubkey), input.pubkey_hash, "input {i}");
        let (der, sighash_type) = signature.split_at(signature.len() - 1);
        assert_eq!(sighash_type, [1u8]);
        let sighash = bip143_sighash(&inputs, &outputs, i, 2, 0);
        VerifyingKey::from_sec1_bytes(pubkey)
            .unwrap()
            .verify_prehash(&sighash, &Signature::from_der(der).unwrap())
            .unwrap_or_else(|e| panic!("input {i}: {e}"));
        rest = &tail[34..];
    }
    // All that is left is the locktime.
    assert_eq!(rest, [0u8; 4]);
}

/// A wallet of `coins` coins of [`HELD`] each, on the first address.
fn holding(params: &NetworkParams, coins: u32) -> BitcoinChain {
    let purpose = BitcoinChain::default_send_purpose(params.chain_id);
    let (txid, raw) = previous(&own_script(params, purpose), HELD, coins as usize);
    let server = Server {
        coins: (0..coins).map(|i| coin(&txid, i, HELD)).collect(),
        previous: HashMap::from([(txid, raw)]),
        ..Server::default()
    };
    connect(params.clone(), server)
}

/// The fee of a send from [`holding`] is at least the rate times the size of
/// what is signed.
#[test]
fn a_legacy_send_pays_the_rate_for_its_size() {
    for (params, per_byte) in [
        (NetworkParams::DOGECOIN_MAINNET, 1_000),
        (NetworkParams::BITCOIN_CASH_MAINNET, 2),
    ] {
        let chain_id = params.chain_id;
        for count in [1u32, 10] {
            let chain = holding(&params, count);
            let amount = HELD * u64::from(count) - HELD / 2;
            let to = derive_address(&SEED, chain.purpose, &params, 0, 0, 5).unwrap();
            let send = SendParams {
                from: Address::new(String::new(), chain_id),
                to: Address::new(to, chain_id),
                amount: Amount::from_atoms(amount.into(), chain_id),
                fee: rate(per_byte),
            };
            let built = chain
                .build_tx_multi_source(&SEED, 0, &send, false, 1, None)
                .unwrap();
            assert_eq!(built.utxos.len(), count as usize);
            let fee = HELD * u64::from(count) - amount - built.change_sats;
            assert_eq!(built.fee_sats, fee);
            let signed = chain
                .sign_multi_source(
                    &SEED,
                    0,
                    &send,
                    false,
                    &built.hints,
                    &built.utxos,
                    built.change_sats,
                )
                .unwrap();
            let paid_for = fee / per_byte;
            let size = signed.raw.len() as u64;
            assert!(
                size <= paid_for,
                "{chain_id:?} {count}: {size} > {paid_for}"
            );
            assert!(
                paid_for - size <= 3 * u64::from(count),
                "{chain_id:?} {count}"
            );
        }
    }
}

#[test]
fn change_too_small_to_relay_is_paid_as_fee() {
    let params = NetworkParams::DOGECOIN_MAINNET;
    let dust = 1_000_000;
    // At 1,000 a byte, with change and without it.
    let (with_change, without) = (226_000, 192_000);
    for (amount, change) in [
        (HELD - with_change - dust, dust),
        (HELD - with_change - dust + 1, 0),
        // All there is.
        (HELD - without, 0),
    ] {
        let built = build(&holding(&params, 1), amount, rate(1_000));
        let (coins, got) = built.unwrap_or_else(|e| panic!("{amount}: {e}"));
        assert_eq!((coins.len(), got), (1, change), "{amount}");
    }
    let why = build(&holding(&params, 1), HELD - without + 1, rate(1_000))
        .unwrap_err()
        .to_string();
    // `HELD` less `without`, in coins.
    let most = "the most to send is 4.99808000 DOGE";
    assert!(why.contains(most), "{why}");
}

#[test]
fn an_amount_too_small_to_relay_is_refused_before_any_server_is_asked() {
    for (params, dust, said) in [
        (NetworkParams::BITCOIN_MAINNET, 294, "0.00000294 BTC"),
        (
            NetworkParams::DOGECOIN_MAINNET,
            1_000_000,
            "0.01000000 DOGE",
        ),
    ] {
        // Nothing to read, so that a request would fail with another message.
        let unused = Box::new(std::io::Cursor::new(Vec::new()));
        let chain = BitcoinChain::new(params, ElectrumClient::from_transport(unused));
        for amount in [0, dust - 1] {
            let why = build(&chain, amount, rate(10)).unwrap_err().to_string();
            assert!(why.contains("below the smallest output"), "{why}");
            assert!(why.contains(said), "{why}");
        }
    }
}

#[test]
fn a_built_send_says_what_it_pays_and_leaves() {
    let params = NetworkParams::DOGECOIN_MAINNET;
    let chain = holding(&params, 3);
    let to = derive_address(&SEED, chain.purpose, &params, 0, 0, 5).unwrap();
    let send = SendParams {
        from: Address::new(String::new(), params.chain_id),
        to: Address::new(to, params.chain_id),
        amount: Amount::from_atoms((HELD / 2).into(), params.chain_id),
        fee: rate(1_000),
    };
    let built = chain
        .build_tx_multi_source(&SEED, 0, &send, false, 1, None)
        .unwrap();
    assert_eq!((built.vsize, built.fee_sats), (226, 226_000));
    assert_eq!(built.change_sats, HELD - HELD / 2 - 226_000);
    assert_eq!(built.spendable_sats, 3 * HELD);
    let change = derive_address(&SEED, chain.purpose, &params, 0, 1, 0).unwrap();
    assert_eq!(built.change_address, change);
}

#[test]
fn a_broadcast_is_named_by_what_was_signed_not_by_the_server() {
    let params = NetworkParams::BITCOIN_MAINNET;
    for (id, raw) in [BLOCK_170, BIP_143] {
        let broadcast = |answer: &str| {
            let server = Server {
                broadcast_answer: answer.into(),
                ..Server::default()
            };
            connect(params.clone(), server).broadcast(SignedTx {
                chain: ChainId::Bitcoin,
                raw: hex::decode(raw).unwrap(),
            })
        };
        for answer in [id.to_owned(), id.to_uppercase()] {
            assert_eq!(broadcast(&answer).unwrap().0, id);
        }
        for answer in ["ab".repeat(32), String::new(), "\u{1b}[2J".into()] {
            let why = broadcast(&answer).unwrap_err().to_string();
            assert!(why.contains("another id"), "{why}");
        }
    }
}
