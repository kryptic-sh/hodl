//! Shared amount formatting and parsing helpers for the TUI.

use hodl_core::ChainId;

/// Format a chain-tagged atomic-unit amount as a decimal coin string
/// (e.g. `1.23456789 BTC`, `0.001000 ETH`). Decimal width matches
/// `ChainId::decimals()`.
///
/// Note: takes u64. ETH wei requires u128 — when EVM gets multi-row
/// scans this helper will need widening alongside `BalanceSplit`.
pub fn format_amount(atoms: u64, chain: ChainId) -> String {
    // A balance cut to what fits, or a sum that stopped there: what is held is
    // that or more.
    let at_least = if atoms == u64::MAX { "at least " } else { "" };
    let d = chain.decimals();
    let scale = 10u64.pow(d);
    let whole = atoms / scale;
    let frac = atoms % scale;
    let ticker = chain.ticker();
    format!(
        "{at_least}{whole}.{frac:0width$} {ticker}",
        width = d as usize
    )
}

/// Format an ERC-20 / BEP-20 token balance as a human-readable decimal string.
///
/// `atoms` is the raw `balanceOf` uint256 value (capped at u128).
/// `decimals` is the token's decimal places (e.g. 6 for USDC, 18 for DAI).
/// `symbol` is the display ticker appended to the result.
///
/// Examples:
/// - `format_token(1_000_000, 6, "USDC")` → `"1.000000 USDC"`
/// - `format_token(1_500_000_000_000_000_000, 18, "DAI")` → `"1.500000000000000000 DAI"`
pub fn format_token(atoms: u128, decimals: u8, symbol: &str) -> String {
    let scale = 10u128.pow(decimals as u32);
    let whole = atoms / scale;
    let frac = atoms % scale;
    format!("{whole}.{frac:0width$} {symbol}", width = decimals as usize)
}

/// Read a typed amount of a coin with `decimals` places into its smallest unit.
/// Only digits with at most one dot are taken, nothing is rounded, and the
/// amount is above zero.
pub(crate) fn parse_amount(text: &str, decimals: u32) -> Result<u128, String> {
    if text.is_empty() {
        return Err("amount cannot be empty".into());
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || (whole.is_empty() && fraction.is_empty()) {
        return Err(format!("'{text}' is not a valid decimal amount"));
    }
    let Some(padding) = (decimals as usize).checked_sub(fraction.len()) else {
        return Err(format!("an amount has at most {decimals} decimals"));
    };
    let atoms = whole
        .bytes()
        .chain(fraction.bytes())
        .chain(std::iter::repeat_n(b'0', padding))
        .try_fold(0u128, |atoms, digit| {
            atoms.checked_mul(10)?.checked_add(u128::from(digit - b'0'))
        })
        .ok_or_else(|| format!("'{text}' is too large an amount"))?;
    if atoms == 0 {
        return Err("amount must be > 0".into());
    }
    Ok(atoms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_balance_at_the_limit_is_said_to_be_at_least_that() {
        // Two accounts of 10 ETH, summed as a scan sums them.
        let account = 10_000_000_000_000_000_000u64;
        assert_eq!(
            format_amount(account.saturating_add(account), ChainId::Ethereum),
            "at least 18.446744073709551615 ETH"
        );
    }

    #[test]
    fn btc_standard() {
        assert_eq!(
            format_amount(123_456_789, ChainId::Bitcoin),
            "1.23456789 BTC"
        );
    }

    #[test]
    fn btc_zero_frac() {
        assert_eq!(
            format_amount(100_000_000, ChainId::Bitcoin),
            "1.00000000 BTC"
        );
    }

    #[test]
    fn eth_partial_wei() {
        assert_eq!(
            format_amount(1_000_000_000_000_000, ChainId::Ethereum),
            "0.001000000000000000 ETH"
        );
    }

    #[test]
    fn xmr_standard() {
        assert_eq!(
            format_amount(1_500_000_000_000, ChainId::Monero),
            "1.500000000000 XMR"
        );
    }

    #[test]
    fn zero_btc() {
        assert_eq!(format_amount(0, ChainId::Bitcoin), "0.00000000 BTC");
    }

    #[test]
    fn token_usdc_standard() {
        assert_eq!(format_token(1_000_000, 6, "USDC"), "1.000000 USDC");
    }

    #[test]
    fn token_dai_standard() {
        assert_eq!(
            format_token(1_500_000_000_000_000_000, 18, "DAI"),
            "1.500000000000000000 DAI"
        );
    }

    #[test]
    fn token_zero() {
        assert_eq!(format_token(0, 6, "USDC"), "0.000000 USDC");
    }

    #[test]
    fn token_large_whole() {
        // 1_234_000_000 atoms with 6 decimals = 1234.000000
        assert_eq!(format_token(1_234_000_000, 6, "USDC"), "1234.000000 USDC");
    }

    #[test]
    fn a_typed_amount_is_read_exactly() {
        for (text, decimals, atoms) in [
            ("1.1", 18, 1_100_000_000_000_000_000),
            ("0.000000000000000001", 18, 1),
            ("0.00000001", 8, 1),
            ("21000000", 8, 2_100_000_000_000_000),
            ("0.12345678", 8, 12_345_678),
            (".5", 8, 50_000_000),
            ("5.", 8, 500_000_000),
            // The largest there is.
            ("340282366920938463463.374607431768211455", 18, u128::MAX),
        ] {
            assert_eq!(parse_amount(text, decimals), Ok(atoms), "{text}");
        }
    }

    #[test]
    fn an_amount_that_would_have_to_be_rounded_or_guessed_is_refused() {
        for (text, decimals) in [
            ("0.000000001", 8),
            ("1.000000000", 8),
            ("0.0000000000000000001", 18),
        ] {
            let why = parse_amount(text, decimals).unwrap_err();
            assert!(why.contains("decimals"), "{text}: {why}");
        }
        for text in [
            "", ".", "0", "0.0", "-1", "+1", "1e3", "1,5", "1.2.3", " 1", "1 ", "inf", "NaN",
        ] {
            assert!(parse_amount(text, 8).is_err(), "{text:?}");
        }
        // One past the largest there is.
        assert!(parse_amount("340282366920938463463.374607431768211456", 18).is_err());
    }
}
