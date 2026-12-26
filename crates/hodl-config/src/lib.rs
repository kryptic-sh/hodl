//! TOML endpoint registry and config loader for hodl.
//!
//! Loading a missing file returns `Config::default()` in memory — no file is
//! ever written automatically. A file that is there and does not load, unknown
//! keys included, is an error.

mod address_book;
mod config;
mod error;
mod file;
mod known_hosts;

pub use address_book::{
    AddressBook,
    Contact,
};
pub use config::{
    ChainConfig,
    Config,
    Endpoint,
    KdfPreset,
    LockConfig,
    TokenSpec,
    TorConfig,
    UiConfig,
    electrum_url_tls,
};
pub use error::ConfigError;
pub use file::write_atomic;
pub use known_hosts::KnownHosts;
