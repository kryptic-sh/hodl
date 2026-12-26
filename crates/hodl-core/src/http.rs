//! The HTTP agent every JSON-RPC client shares.

use std::time::Duration;

use crate::error::{
    Error,
    Result,
    server_text,
};
use crate::proxy::socks5_authority;

/// How long to wait for a TCP connection before giving up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest a request may take as a whole, from the name lookup through
/// every redirect to the end of the reply, however steadily it comes. Long
/// enough for Tor, and short in the tests that wait it out.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });

/// How many redirects to follow before failing the request.
const MAX_REDIRECTS: u32 = 5;

/// Build an HTTP agent, routed through `proxy` when one is given.
///
/// The agent never takes a proxy from the environment (`ALL_PROXY`,
/// `HTTPS_PROXY`, ...): traffic goes through `proxy` or straight to the
/// endpoint.
pub fn agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(proxy)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(MAX_REDIRECTS)
        .build();
    ureq::Agent::new_with_config(config)
}

/// Parse a proxy URL such as `socks5://127.0.0.1:9050` (Tor). `socks5://` and
/// `socks5h://` only.
///
/// A `socks5://` proxy resolves host names on the proxy's side, as
/// `socks5h://` does. ureq resolves them locally for `socks5://`, which over
/// Tor would send every endpoint's name to the local resolver in the clear.
pub fn socks_proxy(url: &str) -> Result<ureq::Proxy> {
    let url = format!("socks5h://{}", socks5_authority(url)?);
    ureq::Proxy::new(&url).map_err(|_| Error::Endpoint("tor.socks5 is not a proxy URL".into()))
}

/// The `host[:port]` of an endpoint URL, for logs and messages: the rest of it
/// can carry an API key or a password.
pub fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

/// A request error as text, without the URL, which can carry an API key. It can
/// quote the server, so it is given as [`server_text`].
pub fn error_without_url(e: ureq::Error) -> String {
    match e {
        ureq::Error::BadUri(_) => "bad endpoint URL".to_string(),
        e => server_text(&e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{
        Read,
        Write,
    };
    use std::net::{
        TcpListener,
        TcpStream,
    };
    use std::time::Instant;

    use super::*;

    /// How long a peer of these tests holds on before it hangs up, so that a
    /// request with no deadline of its own ends too, and too late.
    const PEER_HOLDS: Duration = REQUEST_TIMEOUT.saturating_mul(4);

    /// Make a request of a peer that reads it and then does `serve`, and hold
    /// the request to its deadline.
    fn a_request_is_given_up_on(serve: impl FnOnce(TcpStream) + Send + 'static) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            assert!(tcp.read(&mut [0; 4096]).unwrap() > 0);
            serve(tcp);
        });
        let started = Instant::now();
        let reply = agent(None)
            .post(&url)
            .send("{}")
            .and_then(|response| response.into_body().read_to_string());
        let took = started.elapsed();
        assert!(reply.is_err(), "{reply:?}");
        assert!(took < REQUEST_TIMEOUT * 3, "{took:?}");
    }

    #[test]
    fn a_request_error_is_cut_and_escaped() {
        let quoted = format!("\u{1b}]0;{}", "zz ".repeat(200));
        let why = error_without_url(ureq::Error::Io(std::io::Error::other(quoted)));
        assert!(!why.contains('\u{1b}'), "{why}");
        assert!(why.len() < 400, "{why}");
    }

    #[test]
    fn a_silent_peer_is_given_up_on() {
        a_request_is_given_up_on(|_tcp| std::thread::sleep(PEER_HOLDS));
    }

    #[test]
    fn a_peer_that_trickles_is_given_up_on() {
        a_request_is_given_up_on(|mut tcp| {
            tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n")
                .unwrap();
            let started = Instant::now();
            // Until the client hangs up.
            while started.elapsed() < PEER_HOLDS && tcp.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }

    #[test]
    fn socks5_resolves_names_on_the_proxy() {
        let proxy = socks_proxy("socks5://127.0.0.1:9050").unwrap();
        assert!(!proxy.resolve_target());
        assert_eq!(proxy.host(), "127.0.0.1");
        assert_eq!(proxy.port(), 9050);
    }

    #[test]
    fn socks5h_is_kept() {
        let proxy = socks_proxy("socks5h://127.0.0.1:9050").unwrap();
        assert!(!proxy.resolve_target());
    }

    #[test]
    fn only_socks5_is_taken() {
        for url in [
            "socks4://127.0.0.1:9050",
            "socks4a://127.0.0.1:9050",
            "socks://127.0.0.1:9050",
            "http://user:SECRET@127.0.0.1:9050",
            "127.0.0.1:9050",
        ] {
            let message = socks_proxy(url).expect_err(url).to_string();
            assert!(message.contains("tor.socks5"), "{message}");
            assert!(!message.contains("SECRET"), "{message}");
        }
    }

    #[test]
    fn a_request_error_does_not_repeat_the_url() {
        let e = ureq::Error::BadUri("https://node/v3/SECRET is missing host".into());
        assert!(!error_without_url(e).contains("SECRET"));
    }

    #[test]
    fn plain_agent_has_no_proxy() {
        let agent = agent(None);
        assert!(agent.config().proxy().is_none());
    }

    #[test]
    fn agent_keeps_the_given_proxy() {
        let agent = agent(Some(socks_proxy("socks5://127.0.0.1:9050").unwrap()));
        let proxy = agent.config().proxy().expect("proxy set");
        assert!(!proxy.resolve_target());
        assert_eq!(agent.config().max_redirects(), MAX_REDIRECTS);
    }

    #[test]
    fn bad_proxy_is_an_endpoint_error() {
        assert!(matches!(socks_proxy("not a url"), Err(Error::Endpoint(_))));
    }
}
