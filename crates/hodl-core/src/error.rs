//! Cross-cutting error type for hodl chain implementations.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config error: {0}")]
    Config(String),
    #[error("chain error: {0}")]
    Chain(String),
    #[error("endpoint error: {0}")]
    Endpoint(String),
    #[error("address codec error: {0}")]
    Codec(String),
    #[error("network error: {0}")]
    Network(String),
    /// TOFU cert mismatch — the server presented a different leaf certificate
    /// than the one pinned on first connect. This is a security signal, not a
    /// transient network failure. Do NOT retry automatically.
    ///
    /// To recover: verify the cert rotation was intentional, then remove the
    /// entry from `<data_root>/known_hosts.toml` and reconnect to re-pin.
    #[error(
        "TOFU mismatch for {host}: pinned {pinned}, server presented {presented}. \
         Cert changed since first connect — potential MitM or operator key rotation. \
         Remove the entry from known_hosts.toml to re-pin."
    )]
    TofuMismatch {
        host: String,
        pinned: String,
        presented: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

/// The most of a server's error text that hodl repeats.
const SERVER_TEXT_CHARS: usize = 200;
/// The length of a hash in hex. A longer run of digits is not one.
const HASH_HEX_CHARS: usize = 64;

/// Whether `c` acts on a terminal, or changes what is read without being seen:
/// a control, direction or zero-width character, among other invisible ones.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// `text` with each character that is [`unseen`] written out as its escape.
pub fn escape_unseen(text: &str) -> String {
    let mut shown = String::new();
    for c in text.chars() {
        if unseen(c) {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
    }
    shown
}

/// Text from a server as far as a message, a screen or the log repeats it.
///
/// A server may echo the transaction it refused, which names the wallet's
/// addresses, and characters that are [`unseen`] are escaped.
pub fn server_text(text: &str) -> String {
    let mut out = String::new();
    // Each piece is a run of hex digits and the character that ends it.
    for piece in text.split_inclusive(|c: char| !c.is_ascii_hexdigit()) {
        let digits = piece
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(piece.len());
        if digits > HASH_HEX_CHARS {
            out.push('…');
            out.push_str(&piece[digits..]);
        } else {
            out.push_str(piece);
        }
    }
    let mut out = escape_unseen(&out);
    if let Some((end, _)) = out.char_indices().nth(SERVER_TEXT_CHARS) {
        out.truncate(end);
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_echoed_transaction_is_left_out_of_a_server_error() {
        let hash = "a".repeat(HASH_HEX_CHARS);
        let raw = "0f".repeat(HASH_HEX_CHARS);
        let shown = server_text(&format!("refused {hash}: [0x{raw}] fee"));
        assert_eq!(shown, format!("refused {hash}: [0x…] fee"));
    }

    #[test]
    fn control_characters_in_a_server_error_are_shown_escaped() {
        let shown = server_text("\u{1b}[2J no\r\nfunds\u{9b}");
        assert_eq!(shown, "\\u{1b}[2J no\\r\\nfunds\\u{9b}");
    }

    #[test]
    fn invisible_characters_in_a_server_error_are_shown_escaped() {
        let shown = server_text("to \u{202e}evil\u{202c} a\u{200b}b\u{2066}\u{feff}");
        assert_eq!(
            shown,
            "to \\u{202e}evil\\u{202c} a\\u{200b}b\\u{2066}\\u{feff}"
        );
    }

    #[test]
    fn a_long_server_error_is_cut() {
        let shown = server_text(&"é ".repeat(SERVER_TEXT_CHARS));
        assert_eq!(shown.chars().count(), SERVER_TEXT_CHARS + 1);
        assert!(shown.ends_with('…'));
    }
}
