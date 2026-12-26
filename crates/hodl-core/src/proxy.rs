//! SOCKS5 proxy URL parsing utilities.

use crate::error::{
    Error,
    Result,
};

/// The error for a proxy URL hodl cannot use. It names the setting and never
/// repeats the URL, which can hold a password.
fn bad_proxy() -> Error {
    Error::Endpoint(
        "tor.socks5 must be socks5://[user:password@]host:port, or the same with socks5h://".into(),
    )
}

/// What follows the scheme of a proxy URL. Only SOCKS5 is taken: with any other
/// scheme host names can be resolved here, outside the proxy.
pub(crate) fn socks5_authority(url: &str) -> Result<&str> {
    url.strip_prefix("socks5://")
        .or_else(|| url.strip_prefix("socks5h://"))
        .ok_or_else(bad_proxy)
}

/// Parse a `socks5://host:port` or `socks5h://host:port` URL into
/// `(host, port)`. Both resolve names on the proxy's side.
pub fn parse_socks5_url(url: &str) -> Result<(String, u16)> {
    // Strip optional trailing slash.
    let rest = socks5_authority(url)?.trim_end_matches('/');

    // Split off userinfo if present (user:pass@host:port).
    let hostport = rest.rsplit_once('@').map_or(rest, |(_, hostport)| hostport);

    let (host, port_str) = hostport.rsplit_once(':').ok_or_else(bad_proxy)?;
    if host.is_empty() {
        return Err(bad_proxy());
    }
    let port = port_str.parse::<u16>().map_err(|_| bad_proxy())?;

    Ok((host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_localhost() {
        let (host, port) = parse_socks5_url("socks5://127.0.0.1:9050").unwrap();
        assert_eq!(host, "127.0.0.1");
        assert_eq!(port, 9050);
    }

    #[test]
    fn happy_path_hostname() {
        let (host, port) = parse_socks5_url("socks5://proxy.example.com:1080").unwrap();
        assert_eq!(host, "proxy.example.com");
        assert_eq!(port, 1080);
    }

    #[test]
    fn bad_scheme_rejected() {
        assert!(parse_socks5_url("http://127.0.0.1:9050").is_err());
        assert!(parse_socks5_url("socks4://127.0.0.1:9050").is_err());
    }

    #[test]
    fn missing_port_rejected() {
        assert!(parse_socks5_url("socks5://127.0.0.1").is_err());
    }

    #[test]
    fn invalid_port_rejected() {
        assert!(parse_socks5_url("socks5://127.0.0.1:notaport").is_err());
        assert!(parse_socks5_url("socks5://127.0.0.1:99999").is_err());
    }

    #[test]
    fn empty_host_rejected() {
        assert!(parse_socks5_url("socks5://:9050").is_err());
    }
}
