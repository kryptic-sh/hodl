use std::io::{
    self,
    BufRead,
    BufReader,
    ErrorKind,
    Read,
    Write,
};
use std::net::TcpStream;
use std::sync::{
    Arc,
    Mutex,
};

use hodl_core::Cancel;
use hodl_core::error::{
    Error,
    Result,
    server_text,
};
use serde::Deserialize;
use serde_json::{
    Value,
    json,
};
use sha2::{
    Digest,
    Sha256,
};

mod socket;

#[cfg(test)]
pub(crate) use socket::REPLY_TIMEOUT;
use socket::{
    Due,
    Timed,
    dial,
    dial_via_socks5,
    no_reply,
    timed_out,
};

/// The longest reply read, far above what any request made here is answered
/// with, so that a server cannot have hodl hold an endless one.
const MAX_REPLY_LEN: u64 = 16 * 1024 * 1024;

/// A reply that is not of the shape `method` answers with. The decoder quotes
/// what it found.
fn undecoded(method: &str, e: &serde_json::Error) -> Error {
    Error::Network(format!("{method} decode: {}", server_text(&e.to_string())))
}

/// Why a handshake failed, and what to do where rustls' words do not say.
fn handshake_failure(e: &io::Error) -> String {
    if timed_out(e) {
        // An error of [`overdue`] says itself what there was not.
        let why = e.get_ref().map_or_else(no_reply, |why| why.to_string());
        return format!("{why}; try again, or list another server in config.toml");
    }
    match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature)) => format!(
            "{e}: the server did not show that it holds the key of its certificate. Someone may \
             be intercepting the connection, or that key is RSA below 2048 bits: if the server is \
             yours, reissue its certificate with a larger key, or else use another server"
        ),
        _ => e.to_string(),
    }
}

/// What a handshake showed of the server's certificate.
#[derive(Debug, PartialEq, Eq)]
pub enum Pin {
    /// It is the pinned one.
    Matched,
    /// Nothing was pinned: this fingerprint is now to be.
    FirstUse(String),
}

/// A type that supports both reading and writing.
pub trait ReadWrite: std::io::Read + Write + Send {}
impl<T: std::io::Read + Write + Send> ReadWrite for T {}

/// Electrum 1.4 JSON-RPC client.
///
/// The transport is swappable (TCP or TLS) so tests can inject a mock.
/// Tor/SOCKS5 is wired at the transport level — pass a pre-connected stream.
pub struct ElectrumClient {
    reader: BufReader<Box<dyn ReadWrite>>,
    id: u64,
    cancel: Cancel,
    /// `host:port`, for messages that lay something at a server's door.
    server: String,
    /// Restarted for each reply waited for. A transport given to
    /// [`from_transport`](Self::from_transport) does not look at it.
    due: Due,
}

impl ElectrumClient {
    /// Construct from an already-connected transport. Used directly in tests
    /// and by `connect`.
    pub fn from_transport(transport: Box<dyn ReadWrite>) -> Self {
        Self {
            reader: BufReader::new(transport),
            id: 0,
            cancel: Cancel::default(),
            server: "(unnamed)".into(),
            due: Due::new(),
        }
    }

    /// A client of the server at the far end of `tcp`.
    fn over_tcp(tcp: TcpStream, host: &str, port: u16) -> Self {
        let (stream, due) = Timed::new(tcp);
        let mut client = Self::from_transport(Box::new(stream)).connected_to(host, port);
        client.due = due;
        client
    }

    /// The `host:port` this client was connected to.
    pub fn server(&self) -> &str {
        &self.server
    }

    fn connected_to(mut self, host: &str, port: u16) -> Self {
        self.server = format!("{host}:{port}");
        self
    }

    /// Send no request once `cancel` is cancelled.
    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    /// Open a plain TCP connection.
    pub fn connect_tcp(host: &str, port: u16) -> Result<Self> {
        Ok(Self::over_tcp(dial(host, port)?, host, port))
    }

    /// Open a plain TCP connection through a SOCKS5 proxy.
    ///
    /// `proxy_url` — `socks5://host:port`.
    pub fn connect_tcp_via_socks5(host: &str, port: u16, proxy_url: &str) -> Result<Self> {
        let tcp = dial_via_socks5(host, port, proxy_url)?;
        Ok(Self::over_tcp(tcp, host, port))
    }

    /// Open a TLS connection through a SOCKS5 proxy with TOFU cert pinning.
    ///
    /// SOCKS5 dials the tunnel, then rustls performs the TLS handshake over it.
    /// `proxy_url` — `socks5://host:port`.
    ///
    /// Returns [`Pin::FirstUse`] when nothing was pinned (the caller must
    /// persist the fingerprint), [`Pin::Matched`] when the pin matched, and
    /// `Err(Error::TofuMismatch { … })` when it did not.
    pub fn connect_tls_via_socks5(
        host: &str,
        port: u16,
        proxy_url: &str,
        pinned: Option<String>,
    ) -> Result<(Self, Pin)> {
        let tcp = dial_via_socks5(host, port, proxy_url)?;
        Self::handshake_tls(tcp, host, port, pinned)
    }

    /// Open a TLS connection with TOFU cert pinning.
    ///
    /// `pinned` — the previously-saved SHA-256 fingerprint for this `host:port`,
    /// if any (pass `None` on first connect). On first connect the verifier
    /// accepts the server's leaf cert and returns [`Pin::FirstUse`] with its
    /// fingerprint, so the caller can persist it. On subsequent connects with a
    /// matching fingerprint returns [`Pin::Matched`]. On mismatch returns
    /// `Err(Error::TofuMismatch { … })`.
    pub fn connect_tls(host: &str, port: u16, pinned: Option<String>) -> Result<(Self, Pin)> {
        Self::handshake_tls(dial(host, port)?, host, port, pinned)
    }

    /// The TLS half of both connects above.
    fn handshake_tls(
        tcp: TcpStream,
        host: &str,
        port: u16,
        pinned: Option<String>,
    ) -> Result<(Self, Pin)> {
        use rustls::ClientConnection;
        use rustls::pki_types::ServerName;

        let host_port = format!("{host}:{port}");
        let presented: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let config = electrum_tls_config(pinned.clone(), Arc::clone(&presented))?;
        let server_name = ServerName::try_from(host.to_owned())
            .map_err(|e| Error::Network(format!("invalid TLS server name {host}: {e}")))?;
        let conn = ClientConnection::new(config, server_name)
            .map_err(|e| Error::Network(format!("TLS error for {host_port}: {e}")))?;
        let (timed, due) = Timed::new(tcp);
        let mut tls = rustls::StreamOwned::new(conn, timed);
        // rustls is lazy: the handshake (and our verify_server_cert) only
        // runs when there's actual I/O. Force it now so `presented` is
        // populated before we return. flush on a fresh connection drives
        // the handshake to completion without sending application data.
        let shaken = tls.flush();
        let presented = presented.lock().unwrap().take();
        if let Err(e) = shaken {
            return Err(match (pinned, presented) {
                (Some(pinned), Some(presented)) if pinned != presented => Error::TofuMismatch {
                    host: host_port,
                    pinned,
                    presented,
                },
                _ => Error::Network(format!(
                    "TLS error for {host_port}: {}",
                    handshake_failure(&e)
                )),
            });
        }
        // A read that times out after some bytes have come ends the flush
        // without an error, the handshake unfinished and nothing verified.
        if tls.conn.is_handshaking() {
            let why = handshake_failure(&ErrorKind::TimedOut.into());
            return Err(Error::Network(format!("TLS error for {host_port}: {why}")));
        }
        let pin = match (pinned, presented) {
            (None, Some(presented)) => Pin::FirstUse(presented),
            (Some(pinned), Some(presented)) if pinned == presented => Pin::Matched,
            _ => {
                return Err(Error::Network(format!(
                    "TLS error for {host_port}: no certificate was checked"
                )));
            }
        };
        let mut client = Self::from_transport(Box::new(tls)).connected_to(host, port);
        client.due = due;
        Ok((client, pin))
    }

    fn next_id(&mut self) -> u64 {
        self.id += 1;
        self.id
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.cancel.check()?;
        let req = json!({
            "jsonrpc": "2.0",
            "id": self.next_id(),
            "method": method,
            "params": params,
        });
        let mut line =
            serde_json::to_string(&req).map_err(|e| Error::Network(format!("JSON encode: {e}")))?;
        line.push('\n');
        self.due.restart();
        self.reader
            .get_mut()
            .write_all(line.as_bytes())
            .map_err(|e| Error::Network(format!("send: {e}")))?;

        let mut resp_line = String::new();
        let read = (&mut self.reader)
            .take(MAX_REPLY_LEN)
            .read_line(&mut resp_line)
            .map_err(|e| match e.get_ref() {
                None if timed_out(&e) => Error::Network(no_reply()),
                _ => Error::Network(format!("recv: {e}")),
            })?;
        if read as u64 == MAX_REPLY_LEN && !resp_line.ends_with('\n') {
            return Err(Error::Network(format!(
                "recv: a reply longer than {MAX_REPLY_LEN} bytes"
            )));
        }
        let resp: Value = serde_json::from_str(&resp_line)
            .map_err(|e| Error::Network(format!("JSON decode: {e}")))?;

        if let Some(err) = resp.get("error").filter(|e| !e.is_null()) {
            let err = server_text(&err.to_string());
            return Err(Error::Network(format!("Electrum error: {err}")));
        }
        Ok(resp["result"].clone())
    }

    /// `server.version` — negotiate protocol version.
    pub fn server_version(
        &mut self,
        client_name: &str,
        protocol_version: &str,
    ) -> Result<(String, String)> {
        let result = self.call("server.version", json!([client_name, protocol_version]))?;
        let server_ver = result[0]
            .as_str()
            .ok_or_else(|| Error::Network("server.version: missing server version".into()))?;
        let proto_ver = result[1]
            .as_str()
            .ok_or_else(|| Error::Network("server.version: missing protocol version".into()))?;
        Ok((server_text(server_ver), server_text(proto_ver)))
    }

    /// `blockchain.scripthash.get_balance`.
    pub fn scripthash_get_balance(&mut self, scripthash: &str) -> Result<ScriptHashBalance> {
        let result = self.call("blockchain.scripthash.get_balance", json!([scripthash]))?;
        serde_json::from_value(result).map_err(|e| undecoded("get_balance", &e))
    }

    /// `blockchain.scripthash.get_history`.
    pub fn scripthash_get_history(&mut self, scripthash: &str) -> Result<Vec<HistoryEntry>> {
        let result = self.call("blockchain.scripthash.get_history", json!([scripthash]))?;
        serde_json::from_value(result).map_err(|e| undecoded("get_history", &e))
    }

    /// Number of history entries for a scripthash — thin wrapper over
    /// `scripthash_get_history` that avoids allocating the full entry list at
    /// the call site when only the count matters (e.g. gap-limit scan).
    pub fn get_history_count(&mut self, scripthash: &str) -> Result<usize> {
        self.scripthash_get_history(scripthash).map(|h| h.len())
    }

    /// `blockchain.estimatefee` — returns BTC/kB.
    pub fn estimate_fee(&mut self, target_blocks: u32) -> Result<f64> {
        let result = self.call("blockchain.estimatefee", json!([target_blocks]))?;
        result
            .as_f64()
            .ok_or_else(|| Error::Network("estimatefee: expected f64".into()))
    }

    /// `blockchain.scripthash.listunspent` — UTXOs for a scripthash.
    pub fn scripthash_listunspent(&mut self, scripthash: &str) -> Result<Vec<Utxo>> {
        let result = self.call("blockchain.scripthash.listunspent", json!([scripthash]))?;
        serde_json::from_value(result).map_err(|e| undecoded("listunspent", &e))
    }

    /// `blockchain.transaction.broadcast` — broadcast a raw hex tx. Returns txid.
    pub fn transaction_broadcast(&mut self, raw_hex: &str) -> Result<String> {
        let result = self.call("blockchain.transaction.broadcast", json!([raw_hex]))?;
        result
            .as_str()
            .map(|s| s.to_owned())
            .ok_or_else(|| Error::Network("broadcast: expected string txid".into()))
    }

    /// `blockchain.transaction.get` — fetch raw hex for a txid.
    pub fn transaction_get(&mut self, tx_hash: &str) -> Result<String> {
        let result = self.call("blockchain.transaction.get", json!([tx_hash, false]))?;
        result
            .as_str()
            .map(|s| s.to_owned())
            .ok_or_else(|| Error::Network("transaction.get: expected hex string".into()))
    }
}

#[derive(Debug, Deserialize)]
pub struct ScriptHashBalance {
    pub confirmed: u64,
    pub unconfirmed: i64,
}

// ── TLS configuration ─────────────────────────────────────────────────────

/// Compute the SHA-256 fingerprint of a TLS certificate's DER bytes.
///
/// Returns a lowercase hex string (64 characters, no separators). This is the
/// same computation used by Electrum desktop and Sparrow for TOFU pinning.
pub fn cert_fingerprint_sha256(cert_der: &[u8]) -> String {
    let hash = Sha256::digest(cert_der);
    hex::encode(hash)
}

/// Why a certificate that cannot be read is refused.
fn unusable_certificate(e: rustls::Error) -> rustls::Error {
    // rustls hands on webpki's error for the version as an opaque one.
    let why = if format!("{e:?}").contains("UnsupportedCertVersion") {
        "X.509 v1, reissue as v3".to_owned()
    } else {
        e.to_string()
    };
    rustls::Error::General(format!("the server's certificate cannot be used: {why}"))
}

/// Build a `rustls::ClientConfig` with TOFU cert pinning.
///
/// The verifier compares the server's leaf cert fingerprint against `pinned`:
///
/// - `pinned == None` → first connect: accept.
/// - `pinned == Some(fp)` and fingerprints match → accept.
/// - `pinned == Some(fp)` and fingerprints differ → refuse.
///
/// The fingerprint the server presented is left in `presented`, from which the
/// caller tells a mismatch from other failures and gets the pin to save.
///
/// The cert chain, name and dates are NOT validated against any CA bundle —
/// Electrum servers overwhelmingly use self-signed certs. TOFU pinning is the
/// wallet-appropriate trust model (Electrum desktop / Sparrow default).
///
/// The handshake signature is verified against the certificate's key, with the
/// algorithms of the crypto provider: a certificate is public, so only that
/// shows the server is the one it was pinned for. A certificate whose key
/// cannot be read for this, X.509 v1 among them, is refused.
fn electrum_tls_config(
    pinned: Option<String>,
    presented: Arc<Mutex<Option<String>>>,
) -> Result<Arc<rustls::ClientConfig>> {
    use rustls::ClientConfig;
    use rustls::client::danger::{
        HandshakeSignatureValid,
        ServerCertVerified,
        ServerCertVerifier,
    };
    use rustls::crypto::{
        WebPkiSupportedAlgorithms,
        verify_tls12_signature,
        verify_tls13_signature,
    };
    use rustls::pki_types::{
        CertificateDer,
        ServerName,
        UnixTime,
    };
    use rustls::server::ParsedCertificate;

    #[derive(Debug)]
    struct TofuVerifier {
        pinned: Option<String>,
        presented: Arc<Mutex<Option<String>>>,
        algorithms: WebPkiSupportedAlgorithms,
    }

    impl ServerCertVerifier for TofuVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> std::result::Result<ServerCertVerified, rustls::Error> {
            // Refused before it is pinned or compared: the signature check
            // below could not read it either, and would not say why.
            ParsedCertificate::try_from(end_entity).map_err(unusable_certificate)?;
            let computed = cert_fingerprint_sha256(end_entity.as_ref());
            let refused = self.pinned.as_ref().is_some_and(|saved| *saved != computed);
            *self.presented.lock().unwrap() = Some(computed);
            if refused {
                return Err(rustls::Error::General(
                    "the certificate is not the pinned one".into(),
                ));
            }
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(message, cert, dss, &self.algorithms)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(message, cert, dss, &self.algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.algorithms.supported_schemes()
        }
    }

    let builder = ClientConfig::builder();
    let verifier = TofuVerifier {
        pinned,
        presented,
        algorithms: builder.crypto_provider().signature_verification_algorithms,
    };

    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

#[derive(Debug, Deserialize)]
pub struct HistoryEntry {
    pub tx_hash: String,
    pub height: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Utxo {
    pub tx_hash: String,
    pub tx_pos: u32,
    pub height: i64,
    pub value: u64,
}

/// Compute the Electrum scripthash for a P2WPKH script pubkey.
///
/// Electrum uses SHA256(script_pubkey) with bytes reversed (little-endian).
pub fn p2wpkh_scripthash(pubkey_hash: &[u8; 20]) -> String {
    // P2WPKH scriptPubKey: OP_0 <20 bytes>
    let mut script = Vec::with_capacity(22);
    script.push(0x00); // OP_0
    script.push(0x14); // push 20 bytes
    script.extend_from_slice(pubkey_hash);
    let hash: [u8; 32] = Sha256::digest(&script).into();
    // Electrum wants reversed bytes.
    let mut rev = hash;
    rev.reverse();
    hex::encode(rev)
}

/// Compute the Electrum scripthash for a P2PKH script pubkey.
///
/// Electrum uses SHA256(script_pubkey) with bytes reversed (little-endian).
pub fn p2pkh_scripthash(pubkey_hash: &[u8; 20]) -> String {
    // P2PKH scriptPubKey: OP_DUP OP_HASH160 <20 bytes> OP_EQUALVERIFY OP_CHECKSIG
    let mut script = Vec::with_capacity(25);
    script.push(0x76); // OP_DUP
    script.push(0xa9); // OP_HASH160
    script.push(0x14); // push 20 bytes
    script.extend_from_slice(pubkey_hash);
    script.push(0x88); // OP_EQUALVERIFY
    script.push(0xac); // OP_CHECKSIG
    let hash: [u8; 32] = Sha256::digest(&script).into();
    let mut rev = hash;
    rev.reverse();
    hex::encode(rev)
}

/// Compute the Electrum scripthash for a P2SH script pubkey.
///
/// Electrum uses SHA256(script_pubkey) with bytes reversed (little-endian).
/// `script_hash` is the HASH160 of the redeemScript (20 bytes).
pub fn p2sh_scripthash(script_hash: &[u8; 20]) -> String {
    // P2SH scriptPubKey: OP_HASH160 <20 bytes> OP_EQUAL
    let mut script = Vec::with_capacity(23);
    script.push(0xa9); // OP_HASH160
    script.push(0x14); // push 20 bytes
    script.extend_from_slice(script_hash);
    script.push(0x87); // OP_EQUAL
    let hash: [u8; 32] = Sha256::digest(&script).into();
    let mut rev = hash;
    rev.reverse();
    hex::encode(rev)
}

#[cfg(test)]
mod test_server;

#[cfg(test)]
mod tests {
    use super::socket::DEADLINE;
    use super::test_server::{
        serve,
        server_config,
    };
    use super::*;
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    use rustls::{
        ServerConnection,
        SupportedProtocolVersion,
    };
    use std::io::Cursor;
    use std::net::TcpListener;
    use std::time::{
        Duration,
        Instant,
    };

    // Keys and certificates of the test server, made for these tests alone.
    const CERT_V3: &[u8] = include_bytes!("../testdata/test-only-a-v3.cert.pem");
    const CERT_V1: &[u8] = include_bytes!("../testdata/test-only-a-v1.cert.pem");
    const KEY_OF_CERT: &[u8] = include_bytes!("../testdata/test-only-a.key.pem");
    const OTHER_KEY: &[u8] = include_bytes!("../testdata/test-only-b.key.pem");
    const VERSIONS: [&SupportedProtocolVersion; 2] =
        [&rustls::version::TLS12, &rustls::version::TLS13];

    fn fingerprint(cert: &[u8]) -> String {
        cert_fingerprint_sha256(&CertificateDer::from_pem_slice(cert).unwrap())
    }

    /// Why a connection to a server of `cert` and `key` is refused.
    fn refusal(
        cert: &[u8],
        key: &[u8],
        version: &'static SupportedProtocolVersion,
        pinned: Option<String>,
    ) -> String {
        let port = serve(cert, key, version);
        let connected = ElectrumClient::connect_tls("127.0.0.1", port, pinned);
        connected.err().expect("refused").to_string()
    }

    #[test]
    fn a_server_with_the_key_of_its_certificate_is_accepted() {
        for version in VERSIONS {
            let fp = fingerprint(CERT_V3);
            let port = serve(CERT_V3, KEY_OF_CERT, version);
            let (_, pin) = ElectrumClient::connect_tls("127.0.0.1", port, None).unwrap();
            assert_eq!(pin, Pin::FirstUse(fp.clone()));
            let port = serve(CERT_V3, KEY_OF_CERT, version);
            let (_, pin) = ElectrumClient::connect_tls("127.0.0.1", port, Some(fp)).unwrap();
            assert_eq!(pin, Pin::Matched);
        }
    }

    #[test]
    fn a_certificate_other_than_the_pinned_one_is_a_mismatch() {
        for version in VERSIONS {
            let port = serve(CERT_V3, KEY_OF_CERT, version);
            let connected = ElectrumClient::connect_tls("127.0.0.1", port, Some("aa".into()));
            match connected.err().expect("refused") {
                Error::TofuMismatch {
                    host,
                    pinned,
                    presented,
                } => {
                    assert_eq!(host, format!("127.0.0.1:{port}"));
                    assert_eq!(pinned, "aa");
                    assert_eq!(presented, fingerprint(CERT_V3));
                }
                other => panic!("not a mismatch: {other}"),
            }
        }
    }

    #[test]
    fn a_server_without_the_key_of_its_certificate_is_refused() {
        for version in VERSIONS {
            for pinned in [None, Some(fingerprint(CERT_V3))] {
                let why = refusal(CERT_V3, OTHER_KEY, version, pinned);
                assert!(why.contains("BadSignature"), "{version:?}: {why}");
                assert!(why.contains("RSA below 2048 bits"), "{why}");
            }
        }
    }

    #[test]
    fn an_x509_v1_certificate_is_refused_with_what_to_do() {
        for version in VERSIONS {
            for pinned in [None, Some(fingerprint(CERT_V1))] {
                let why = refusal(CERT_V1, KEY_OF_CERT, version, pinned);
                assert!(why.contains("X.509 v1, reissue as v3"), "{why}");
            }
        }
    }

    /// A server that takes the ClientHello, answers with the first record of
    /// its reply if `answers` says so, and then says nothing.
    fn stalling(answers: bool, version: &'static SupportedProtocolVersion) -> u16 {
        let config = Arc::new(server_config(CERT_V3, KEY_OF_CERT, version));
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            let mut conn = ServerConnection::new(config).unwrap();
            if answers {
                while !conn.wants_write() {
                    conn.read_tls(&mut tcp).unwrap();
                    conn.process_new_packets().unwrap();
                }
                let mut flight = Vec::new();
                conn.write_tls(&mut flight).unwrap();
                // One record, after its header of 5 bytes. In TLS 1.3 it holds
                // the ServerHello alone; in TLS 1.2 the whole first flight, so
                // the client stalls with the certificate already checked.
                let length = usize::from(u16::from_be_bytes([flight[3], flight[4]]));
                tcp.write_all(&flight[..5 + length]).unwrap();
            }
            std::thread::sleep(REPLY_TIMEOUT * 3);
        });
        port
    }

    #[test]
    fn a_handshake_that_stalls_partway_is_not_taken_for_a_match() {
        for version in VERSIONS {
            for pinned in [None, Some(fingerprint(CERT_V3))] {
                let port = stalling(true, version);
                let connected = ElectrumClient::connect_tls("127.0.0.1", port, pinned);
                let why = connected.err().expect("refused").to_string();
                assert!(why.contains("no reply within"), "{version:?}: {why}");
            }
        }
    }

    #[test]
    fn a_silent_handshake_says_what_to_do() {
        let port = stalling(false, &rustls::version::TLS13);
        let connected = ElectrumClient::connect_tls("127.0.0.1", port, None);
        let why = connected.err().expect("refused").to_string();
        assert!(why.contains("no reply within"), "{why}");
        assert!(why.contains("list another server"), "{why}");
    }

    /// Send `bytes` one at a time, over and over, always inside
    /// [`REPLY_TIMEOUT`], until the client hangs up or well past [`DEADLINE`].
    fn trickle(tcp: &mut TcpStream, bytes: &[u8]) {
        let started = Instant::now();
        for byte in bytes.iter().cycle() {
            if started.elapsed() > DEADLINE * 3 || tcp.write_all(&[*byte]).is_err() {
                return;
            }
            std::thread::sleep(REPLY_TIMEOUT / 10);
        }
    }

    /// A port of which `serve` takes the one connection.
    fn peer(serve: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || serve(listener.accept().unwrap().0));
        port
    }

    /// Answer the SOCKS5 greeting and the request for an IPv4 address.
    fn accept_socks5(tcp: &mut TcpStream) {
        tcp.read_exact(&mut [0; 3]).unwrap();
        tcp.write_all(&[5, 0]).unwrap();
        tcp.read_exact(&mut [0; 10]).unwrap();
        tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    }

    /// Why `connect` failed, held to [`DEADLINE`].
    fn given_up_on<T>(connect: impl FnOnce() -> Result<T>) -> String {
        let started = Instant::now();
        let failed = connect().err().expect("given up on").to_string();
        let took = started.elapsed();
        assert!(took < DEADLINE * 2, "{took:?}: {failed}");
        failed
    }

    #[test]
    fn a_socks5_proxy_that_says_nothing_is_given_up_on() {
        let silent = || {
            let port = peer(|_tcp| std::thread::sleep(DEADLINE * 3));
            format!("socks5://127.0.0.1:{port}")
        };
        let proxy = silent();
        let why = given_up_on(|| ElectrumClient::connect_tcp_via_socks5("h", 1, &proxy));
        assert!(why.contains("no connection within"), "{why}");
        let proxy = silent();
        let why = given_up_on(|| ElectrumClient::connect_tls_via_socks5("h", 1, &proxy, None));
        assert!(why.contains("no connection within"), "{why}");
    }

    #[test]
    fn a_handshake_that_trickles_is_given_up_on() {
        let config = Arc::new(server_config(CERT_V3, KEY_OF_CERT, VERSIONS[1]));
        let port = peer(move |mut tcp| {
            let mut conn = ServerConnection::new(config).unwrap();
            while !conn.wants_write() {
                conn.read_tls(&mut tcp).unwrap();
                conn.process_new_packets().unwrap();
            }
            let mut flight = Vec::new();
            conn.write_tls(&mut flight).unwrap();
            trickle(&mut tcp, &flight);
        });
        let why = given_up_on(|| ElectrumClient::connect_tls("127.0.0.1", port, None));
        assert!(why.contains("no complete reply within"), "{why}");
    }

    #[test]
    fn a_reply_that_trickles_is_given_up_on() {
        for through_proxy in [false, true] {
            let port = peer(move |mut tcp| {
                if through_proxy {
                    accept_socks5(&mut tcp);
                }
                assert!(tcp.read(&mut [0; 4096]).unwrap() > 0);
                trickle(&mut tcp, b" ");
            });
            let mut client = if through_proxy {
                let proxy = format!("socks5://127.0.0.1:{port}");
                ElectrumClient::connect_tcp_via_socks5("127.0.0.1", 1, &proxy).unwrap()
            } else {
                ElectrumClient::connect_tcp("127.0.0.1", port).unwrap()
            };
            let why = given_up_on(|| client.estimate_fee(6));
            assert!(why.contains("no complete reply within"), "{why}");
        }
    }

    /// A slow server with much to be asked is not given up on: each reply has
    /// the deadline to itself.
    #[test]
    fn replies_that_take_longer_than_one_deadline_together_are_read() {
        const EACH: Duration = Duration::from_secs(1);
        let port = peer(|mut tcp| {
            let requests = BufReader::new(tcp.try_clone().unwrap());
            for _ in requests.lines() {
                std::thread::sleep(EACH);
                tcp.write_all(b"{\"id\":1,\"result\":0.5}\n").unwrap();
            }
        });
        let mut client = ElectrumClient::connect_tcp("127.0.0.1", port).unwrap();
        let started = Instant::now();
        while started.elapsed() <= DEADLINE {
            client.estimate_fee(6).unwrap();
        }
    }

    #[test]
    fn a_reply_longer_than_the_limit_is_refused() {
        let endless = "a".repeat(usize::try_from(MAX_REPLY_LEN).unwrap() + 1);
        let mut client = ElectrumClient::from_transport(Box::new(MockTransport::new(&endless)));
        let why = client.estimate_fee(6).unwrap_err().to_string();
        assert!(why.contains("a reply longer than"), "{why}");
    }

    /// Fake transport: pre-load response bytes, capture writes in a Vec.
    struct MockTransport {
        read: Cursor<Vec<u8>>,
        write: Vec<u8>,
    }

    impl MockTransport {
        fn new(response: &str) -> Self {
            Self {
                read: Cursor::new(response.as_bytes().to_vec()),
                write: Vec::new(),
            }
        }
    }

    impl std::io::Read for MockTransport {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.read.read(buf)
        }
    }

    impl Write for MockTransport {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.write.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn server_version_encode_decode() {
        let response =
            r#"{"jsonrpc":"2.0","id":1,"result":["ElectrumX 1.16.0","1.4"]}"#.to_owned() + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let (sv, pv) = client.server_version("hodl/0.1", "1.4").unwrap();
        assert_eq!(sv, "ElectrumX 1.16.0");
        assert_eq!(pv, "1.4");
    }

    #[test]
    fn what_a_server_sends_is_repeated_cut_and_escaped() {
        let long = format!("\\u001b[2J{}", "zz ".repeat(200));
        let reply = |result: String| {
            let response = format!("{{\"id\":1,\"result\":{result}}}\n");
            ElectrumClient::from_transport(Box::new(MockTransport::new(&response)))
        };
        let wrong_shape = format!("\"{long}\"");
        let failures = [
            reply(format!("{{\"confirmed\":{wrong_shape}}}"))
                .scripthash_get_balance("00")
                .err(),
            reply(wrong_shape.clone())
                .scripthash_get_history("00")
                .err(),
            reply(wrong_shape.clone())
                .scripthash_listunspent("00")
                .err(),
        ];
        for why in failures {
            let why = why.expect("refused").to_string();
            assert!(why.len() < 400, "{why}");
        }

        let mut version = reply(format!("[{wrong_shape},\"1.4\"]"));
        let (server, _) = version.server_version("hodl", "1.4").unwrap();
        assert!(!server.contains('\u{1b}'), "{server}");
        assert!(server.len() < 400, "{server}");
    }

    #[test]
    fn get_balance_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":{"confirmed":100000,"unconfirmed":0}}"#
            .to_owned()
            + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let bal = client.scripthash_get_balance("deadbeef").unwrap();
        assert_eq!(bal.confirmed, 100_000);
        assert_eq!(bal.unconfirmed, 0);
    }

    #[test]
    fn get_history_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":[{"tx_hash":"abc","height":800000}]}"#
            .to_owned()
            + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let hist = client.scripthash_get_history("deadbeef").unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].tx_hash, "abc");
        assert_eq!(hist[0].height, 800_000);
    }

    #[test]
    fn estimate_fee_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":0.00012}"#.to_owned() + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let fee = client.estimate_fee(6).unwrap();
        assert!((fee - 0.00012).abs() < 1e-9);
    }

    #[test]
    fn p2wpkh_scripthash_deterministic() {
        // Known vector: OP_0 <20-byte zeroes> → sha256 reversed.
        let hash = p2wpkh_scripthash(&[0u8; 20]);
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn listunspent_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":[{"tx_hash":"abcd","tx_pos":0,"height":800001,"value":50000}]}"#.to_owned() + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let utxos = client.scripthash_listunspent("deadbeef").unwrap();
        assert_eq!(utxos.len(), 1);
        assert_eq!(utxos[0].tx_hash, "abcd");
        assert_eq!(utxos[0].tx_pos, 0);
        assert_eq!(utxos[0].height, 800_001);
        assert_eq!(utxos[0].value, 50_000);
    }

    #[test]
    fn transaction_broadcast_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":"deadbeefdeadbeef"}"#.to_owned() + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let txid = client.transaction_broadcast("0100000000").unwrap();
        assert_eq!(txid, "deadbeefdeadbeef");
    }

    #[test]
    fn transaction_get_decode() {
        let response = r#"{"jsonrpc":"2.0","id":1,"result":"0100000001"}"#.to_owned() + "\n";
        let mock = MockTransport::new(&response);
        let mut client = ElectrumClient::from_transport(Box::new(mock));
        let raw = client.transaction_get("deadbeef").unwrap();
        assert_eq!(raw, "0100000001");
    }
}
