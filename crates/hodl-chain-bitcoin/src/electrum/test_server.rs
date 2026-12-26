//! A TLS server on 127.0.0.1 for tests of the pinned connection. It takes the
//! certificate and the key apart, so it can stand for someone who has only the
//! public certificate.

use std::net::TcpListener;
use std::sync::Arc;

use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{
    CertificateDer,
    PrivateKeyDer,
};
use rustls::sign::{
    CertifiedKey,
    SingleCertAndKey,
};
use rustls::{
    ServerConfig,
    ServerConnection,
    SupportedProtocolVersion,
};

/// What a server of `version` needs to present `cert` and sign with `key`
/// (both PEM).
pub fn server_config(
    cert: &[u8],
    key: &[u8],
    version: &'static SupportedProtocolVersion,
) -> ServerConfig {
    let cert = CertificateDer::from_pem_slice(cert).unwrap();
    let key = PrivateKeyDer::from_pem_slice(key).unwrap();
    let key = ring::sign::any_supported_type(&key).unwrap();
    let certified = CertifiedKey::new(vec![cert], key);
    ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[version])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SingleCertAndKey::from(certified)))
}

/// Serve one handshake of [`server_config`], and return the port.
pub fn serve(cert: &[u8], key: &[u8], version: &'static SupportedProtocolVersion) -> u16 {
    let config = server_config(cert, key, version);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let mut conn = ServerConnection::new(Arc::new(config)).unwrap();
        // Some tests are of a client that refuses, which fails here too.
        let _ = conn.complete_io(&mut tcp);
    });
    port
}
