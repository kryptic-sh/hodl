//! The transaction a coin comes from, read from bytes a server sent.
//!
//! Nothing here trusts a length the bytes claim: each is held to what is there
//! before it is used, and nothing is allocated for it.

use crate::psbt::{
    Outpoint,
    dsha256,
};

/// What [`output_of`] says of bytes that are not one whole transaction.
pub(crate) const UNREADABLE: &str = "its previous transaction cannot be read";

/// The value and script of the output `outpoint` names, from the transaction in
/// `raw`, once `raw` has been shown to hash to the outpoint's txid. On failure,
/// what is wrong with `raw`.
pub(crate) fn output_of<'a>(
    raw: &'a [u8],
    outpoint: &Outpoint,
) -> Result<(u64, &'a [u8]), &'static str> {
    let tx = parse(raw, outpoint.vout).ok_or(UNREADABLE)?;
    if dsha256(&tx.txid_form.concat()) != outpoint.txid_bytes {
        return Err("the server sent another transaction than the one it spends");
    }
    tx.output
        .ok_or("its previous transaction has no such output")
}

/// The id of the transaction in `raw`, as it is displayed. `None` unless `raw`
/// is one whole transaction.
pub(crate) fn txid(raw: &[u8]) -> Option<String> {
    let mut id = dsha256(&parse(raw, 0)?.txid_form.concat());
    id.reverse();
    Some(hex::encode(id))
}

struct Parsed<'a> {
    /// The parts the txid is the hash of: the transaction without its witness
    /// and without Litecoin's MWEB part.
    txid_form: [&'a [u8]; 3],
    output: Option<(u64, &'a [u8])>,
}

/// `None` unless `raw` is one whole transaction.
fn parse(raw: &[u8], vout: u32) -> Option<Parsed<'_>> {
    let mut rest = Bytes(raw);
    let version = rest.take(4)?;
    // Where the count of inputs would stand, a zero marks a byte of flags: one
    // for a witness, eight for Litecoin's MWEB part.
    let flags = match rest.0 {
        [0, flags @ (1 | 8 | 9), ..] => *flags,
        _ => 0,
    };
    if flags != 0 {
        rest.take(2)?;
    }
    let body_start = rest.0;
    let inputs = rest.varint()?;
    for _ in 0..inputs {
        rest.take(36)?; // the outpoint spent
        rest.prefixed()?; // scriptSig
        rest.take(4)?; // sequence
    }
    let mut output = None;
    for index in 0..rest.varint()? {
        let value = u64::from_le_bytes(rest.take(8)?.try_into().ok()?);
        let script = rest.prefixed()?;
        if index == u64::from(vout) {
            output = Some((value, script));
        }
    }
    let body = &body_start[..body_start.len() - rest.0.len()];
    if flags & 1 != 0 {
        for _ in 0..inputs {
            for _ in 0..rest.varint()? {
                rest.prefixed()?;
            }
        }
    }
    // In a block, only the transaction that closes a Litecoin block's MWEB has
    // the flag, and its part is empty.
    if flags & 8 != 0 && rest.take(1)? != [0] {
        return None;
    }
    let locktime = rest.take(4)?;
    rest.0.is_empty().then_some(Parsed {
        txid_form: [version, body, locktime],
        output,
    })
}

/// What is left to read.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, len: u64) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(usize::try_from(len).ok()?)?;
        self.0 = rest;
        Some(taken)
    }

    fn varint(&mut self) -> Option<u64> {
        let width: u8 = match self.take(1)?[0] {
            0xfd => 2,
            0xfe => 4,
            0xff => 8,
            small => return Some(small.into()),
        };
        let mut le = [0u8; 8];
        le[..usize::from(width)].copy_from_slice(self.take(width.into())?);
        Some(u64::from_le_bytes(le))
    }

    /// A length, then that many bytes.
    fn prefixed(&mut self) -> Option<&'a [u8]> {
        let len = self.varint()?;
        self.take(len)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // The coinbase transactions of the genesis blocks.
    const BITCOIN_GENESIS: (&str, &str) = (
        "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b",
        "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff4d04\
         ffff001d0104455468652054696d65732030332f4a616e2f32303039204368616e63656c6c6f72206f6e20\
         6272696e6b206f66207365636f6e64206261696c6f757420666f722062616e6b73ffffffff0100f2052a01\
         000000434104678afdb0fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4c\
         ef38c4f35504e51ec112de5c384df7ba0b8d578a4c702b6bf11d5fac00000000",
    );
    const LITECOIN_GENESIS: (&str, &str) = (
        "97ddfbbae6be97fd6cdf3e7ca13232a3afff2353e29badfab7f73011edd4ced9",
        "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff4804\
         ffff001d0104404e592054696d65732030352f4f63742f32303131205374657665204a6f62732c20417070\
         6c65e280997320566973696f6e6172792c2044696573206174203536ffffffff0100f2052a010000004341\
         040184710fa689ad5023690c80f3a49c8f13f8d45b8c857fbcbc8bc4a8e4d3eb4b10f4d4604fa08dce601a\
         af0f470216fe1b51850b4acf21b179c45070ac7b03a9ac00000000",
    );
    const DOGECOIN_GENESIS: (&str, &str) = (
        "5b2a3f53f605d62c53e62932dac6925e3d74afa5a4b459745c36d42d0ed26a69",
        "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff1004\
         ffff001d0104084e696e746f6e646fffffffff010058850c020000004341040184710fa689ad5023690c80\
         f3a49c8f13f8d45b8c857fbcbc8bc4a8e4d3eb4b10f4d4604fa08dce601aaf0f470216fe1b51850b4acf21\
         b179c45070ac7b03a9ac00000000",
    );
    /// Bitcoin's first payment between people, in block 170.
    pub(crate) const BLOCK_170: (&str, &str) = (
        "f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16",
        "0100000001c997a5e56e104102fa209c6a852dd90660a20b2d9c352423edce25857fcd3704000000004847\
         304402204e45e16932b8af514961a1d3a1a25fdf3f4f7732e9d624c6c61548ab5fb8cd410220181522ec8e\
         ca07de4860a4acdd12909d831cc56cbbac4622082221a8768d1d0901ffffffff0200ca9a3b000000004341\
         04ae1a62fe09c5f51b13905f07f06b99a2f7159b2225f374cd378d71302fa28414e7aab37397f554a7df5f\
         142c21c1b7303b8a0626f1baded5c72a704f7e6cd84cac00286bee0000000043410411db93e1dcdb8a016b\
         49840f8c53bc1eb68a382e97b1482ecad7b148a6909a5cb2e0eaddfb84ccf9744464f82e160bfa9b8b64f9\
         d4c03f999b8643f656b412a3ac00000000",
    );
    /// The signed native P2WPKH example of BIP-143. The BIP gives no txid: this
    /// one was computed apart from hodl.
    pub(crate) const BIP_143: (&str, &str) = (
        "e8151a2af31c368a35053ddd4bdb285a8595c769a3ad83e0fa02314a602d4609",
        "01000000000102fff7f7881a8099afa6940d42d1e7f6362bec38171ea3edf433541db4e4ad969f00000000\
         494830450221008b9d1dc26ba6a9cb62127b02742fa9d754cd3bebf337f7a55d114c8e5cdd30be02204052\
         9b194ba3f9281a99f2b1c0a19c0489bc22ede944ccf4ecbab4cc618ef3ed01eeffffffef51e1b804cc89d1\
         82d279655c3aa89e815b1b309fe287d9b2b55d57b90ec68a0100000000ffffffff02202cb206000000001\
         976a9148280b37df378db99f66f85c95a783a76ac7a6d5988ac9093510d000000001976a9143bde42dbee7\
         e4dbe6a21b2d50ce2f0167faa815988ac000247304402203609e17b84f6a7d30c80bfa610b5b4542f32a8a\
         0d5447a12fb1366d7f01cc44d0220573a954c4518331561406f90300e8f3358f51928d43c212a8caed02de\
         67eebee0121025476c2e83188368da1ff3e292e7acafcdb3566bb0ad253f62fc70f07aeee635711000000",
    );

    /// The value and the script's length of output `vout`.
    fn read((txid, raw): (&str, &str), vout: u32) -> Result<(u64, usize), &'static str> {
        let raw = hex::decode(raw).unwrap();
        let outpoint = Outpoint::from_str(txid, vout).unwrap();
        output_of(&raw, &outpoint).map(|(value, script)| (value, script.len()))
    }

    #[test]
    fn known_transactions_give_their_outputs() {
        for (tx, vout, value, script_len) in [
            (BITCOIN_GENESIS, 0, 5_000_000_000, 67),
            (LITECOIN_GENESIS, 0, 5_000_000_000, 67),
            (DOGECOIN_GENESIS, 0, 8_800_000_000, 67),
            (BLOCK_170, 0, 1_000_000_000, 67),
            (BLOCK_170, 1, 4_000_000_000, 67),
            (BIP_143, 0, 112_340_000, 25),
            (BIP_143, 1, 223_450_000, 25),
        ] {
            assert_eq!(read(tx, vout), Ok((value, script_len)), "{}", tx.0);
        }
    }

    /// Laid out by hand, as Litecoin's `SerializeTransaction` writes the
    /// transaction a coin withdrawn from MWEB comes from.
    #[test]
    fn a_litecoin_mweb_withdrawal_gives_its_output() {
        let version: &[u8] = &[2, 0, 0, 0];
        // One input, then one output of 7 to the script `51`.
        let body = [
            &[1][..],
            &[9; 36],
            &[0],
            &[0xff; 4],
            &[1, 7, 0, 0, 0, 0, 0, 0, 0, 1, 0x51],
        ]
        .concat();
        let locktime: &[u8] = &[0; 4];
        let mut txid = dsha256(&[version, &body, locktime].concat());
        txid.reverse();
        let outpoint = Outpoint::from_str(&hex::encode(txid), 0).unwrap();
        let script: &[u8] = &[0x51];
        let raw = [version, &[0, 8], &body, &[0], locktime].concat();
        assert_eq!(output_of(&raw, &outpoint), Ok((7, script)));
        // A part that is not empty is not one found in a block.
        let raw = [version, &[0, 8], &body, &[1], locktime].concat();
        assert_eq!(output_of(&raw, &outpoint), Err(UNREADABLE));
    }

    #[test]
    fn a_transaction_has_the_txid_it_was_published_under() {
        for (id, raw) in [
            BITCOIN_GENESIS,
            LITECOIN_GENESIS,
            DOGECOIN_GENESIS,
            BLOCK_170,
            BIP_143,
        ] {
            assert_eq!(txid(&hex::decode(raw).unwrap()).as_deref(), Some(id));
        }
        assert_eq!(txid(&[1, 0, 0, 0]), None);
    }

    #[test]
    fn another_transaction_or_output_is_refused() {
        let other = (BITCOIN_GENESIS.0, BLOCK_170.1);
        assert!(read(other, 0).unwrap_err().contains("another transaction"));
        assert!(read(BLOCK_170, 2).unwrap_err().contains("no such output"));
    }

    #[test]
    fn bytes_that_are_not_one_whole_transaction_are_refused() {
        let outpoint = Outpoint::from_str(BIP_143.0, 0).unwrap();
        let raw = hex::decode(BIP_143.1).unwrap();
        let unreadable =
            |bytes: &[u8]| output_of(bytes, &outpoint).is_err_and(|why| why.contains("be read"));
        for len in 0..raw.len() {
            assert!(unreadable(&raw[..len]), "cut at {len}");
        }
        assert!(unreadable(&[raw.as_slice(), &[0]].concat()), "a byte more");
        // A count or a length far past the end, wherever one is read.
        let version: &[u8] = &[1, 0, 0, 0];
        let input = [&[0; 36][..], &[0], &[0xff; 4]].concat();
        for (claim, before) in [
            ("inputs", vec![]),
            ("a script", [&[1][..], &[0; 36]].concat()),
            ("outputs", vec![0]),
            ("witness items", [&[0, 1, 1][..], &input, &[0]].concat()),
        ] {
            let bytes = [version, &before, &[0xff; 9]].concat();
            assert!(unreadable(&bytes), "{claim}");
        }
        assert!(unreadable(&[0x5a; 4096]));
    }
}
