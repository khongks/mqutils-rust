//! EBCDIC code pages, for header character data and (through [`crate::codepage`]) message
//! bodies. Pure code.
//!
//! The base pages come from generated tables (see `ebcdic_tables.rs`). The euro pages
//! 1140–1149 and 1155 are their base page with the currency sign ¤ replaced by €. 1047 (z/OS
//! Unix, Latin-1) is 037 with six characters in other places.

use crate::ebcdic_tables::BASE;

/// Euro CCSIDs and the page each is based on.
const EURO: [(i32, i32); 11] = [
    (1140, 37),
    (1141, 273),
    (1142, 277),
    (1143, 278),
    (1144, 280),
    (1145, 284),
    (1146, 285),
    (1147, 297),
    (1148, 500),
    (1149, 871),
    (1155, 1026),
];

/// Where 1047 differs from 037: (byte, character).
const CP1047: [(u8, char); 6] = [
    (0x5F, '^'),
    (0xAD, '['),
    (0xB0, '¬'),
    (0xBA, 'Ý'),
    (0xBB, '¨'),
    (0xBD, ']'),
];

/// Every EBCDIC CCSID this module converts, for the user.
pub fn supported() -> Vec<i32> {
    let mut all: Vec<i32> = BASE
        .iter()
        .map(|(c, _)| *c)
        .chain(EURO.iter().map(|(c, _)| *c))
        .collect();
    all.push(1047);
    all.sort_unstable();
    all
}

/// The byte-to-character table for an EBCDIC CCSID, or `None` if it is not one this module knows.
pub fn table(ccsid: i32) -> Option<[char; 256]> {
    let base = |c: i32| {
        BASE.iter()
            .find(|(id, _)| *id == c)
            .map(|(_, t)| t.map(|u| char::from_u32(u.into()).expect("BMP")))
    };
    if let Some(t) = base(ccsid) {
        return Some(t);
    }
    if let Some((_, from)) = EURO.iter().find(|(id, _)| *id == ccsid) {
        let mut t = base(*from)?;
        let at = t
            .iter()
            .position(|&c| c == '¤')
            .expect("every base page has ¤");
        t[at] = '€';
        return Some(t);
    }
    if ccsid == 1047 {
        let mut t = base(37)?;
        for (b, c) in CP1047 {
            t[usize::from(b)] = c;
        }
        return Some(t);
    }
    None
}

pub fn is_ebcdic(ccsid: i32) -> bool {
    table(ccsid).is_some()
}

pub fn decode(bytes: &[u8], ccsid: i32) -> Option<String> {
    let t = table(ccsid)?;
    Some(bytes.iter().map(|&b| t[usize::from(b)]).collect())
}

/// Encodes `text`; fails naming the first character the page does not have.
pub fn encode(text: &str, ccsid: i32) -> Result<Vec<u8>, String> {
    let t = table(ccsid)
        .ok_or_else(|| format!("CCSID {ccsid} is not an EBCDIC code page this app converts."))?;
    text.chars()
        .map(|c| {
            t.iter()
                .position(|&x| x == c)
                .map(|b| b as u8)
                .ok_or_else(|| format!("'{c}' cannot be written in CCSID {ccsid}."))
        })
        .collect()
}

/// How the character fields of a header are written: in the CCSID of the structure before it.
/// Anything that is not EBCDIC is treated as ASCII (UTF-8 and the ASCII-based single-byte pages
/// agree on the characters header fields use).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chars {
    /// An EBCDIC CCSID, or `None` for ASCII.
    pub ebcdic: Option<i32>,
}

/// EBCDIC page used when a header is in EBCDIC but the CCSID before it does not say which page.
pub const DEFAULT_EBCDIC: i32 = 500;

impl Chars {
    pub const ASCII: Chars = Chars { ebcdic: None };

    pub fn for_ccsid(ccsid: i32) -> Chars {
        Chars {
            ebcdic: is_ebcdic(ccsid).then_some(ccsid),
        }
    }

    /// The characters to read a header with, given the 4-byte StrucId it should start with: the
    /// StrucId decides ASCII or EBCDIC (a header is sometimes labelled with the wrong CCSID); the
    /// CCSID before it picks the EBCDIC page when it names one.
    pub fn detect(data: &[u8], struc_id: &[u8; 4], ccsid: i32) -> Option<Chars> {
        let head = data.get(..4)?;
        if head == struc_id {
            return Some(Chars::ASCII);
        }
        let page = if is_ebcdic(ccsid) {
            ccsid
        } else {
            DEFAULT_EBCDIC
        };
        (head == encode_ascii_id(struc_id, page).as_slice()).then_some(Chars { ebcdic: Some(page) })
    }

    pub fn is_ebcdic(self) -> bool {
        self.ebcdic.is_some()
    }

    /// Text from header bytes, blanks and nulls at the end removed.
    pub fn read(self, bytes: &[u8]) -> String {
        let text = match self.ebcdic {
            Some(page) => decode(bytes, page).expect("known page"),
            None => String::from_utf8_lossy(bytes).into_owned(),
        };
        text.trim_end_matches([' ', '\0']).to_string()
    }

    /// Header bytes for `text`, blank-padded to `n` (blank is 0x40 in EBCDIC).
    pub fn write(self, field: &str, text: &str, n: usize) -> Result<Vec<u8>, String> {
        let mut out = self.bytes(field, text)?;
        if out.len() > n {
            return Err(format!("{field} is longer than {n} characters."));
        }
        out.resize(n, self.blank());
        Ok(out)
    }

    /// `text` in these characters, unpadded.
    pub fn bytes(self, field: &str, text: &str) -> Result<Vec<u8>, String> {
        match self.ebcdic {
            Some(page) => encode(text, page).map_err(|e| format!("{field}: {e}")),
            None if text.is_ascii() => Ok(text.as_bytes().to_vec()),
            None => Err(format!("{field} must use ASCII characters only.")),
        }
    }

    pub fn blank(self) -> u8 {
        if self.is_ebcdic() { 0x40 } else { b' ' }
    }

    pub fn struc_id(self, id: &[u8; 4]) -> Vec<u8> {
        match self.ebcdic {
            Some(page) => encode_ascii_id(id, page),
            None => id.to_vec(),
        }
    }
}

fn encode_ascii_id(id: &[u8; 4], page: i32) -> Vec<u8> {
    encode(std::str::from_utf8(id).expect("ASCII StrucId"), page)
        .expect("StrucIds are invariant characters")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_one_to_one_and_has_the_invariant_characters() {
        for ccsid in supported() {
            let t = table(ccsid).unwrap();
            let mut sorted = t.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), 256, "CCSID {ccsid}");
            // Letters, digits and the characters MQ names use are the same bytes in every page.
            let invariant = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 ._%/";
            assert_eq!(
                encode(invariant, ccsid).unwrap(),
                encode(invariant, 500).unwrap(),
                "CCSID {ccsid}"
            );
            assert_eq!(
                decode(&encode(invariant, ccsid).unwrap(), ccsid).unwrap(),
                invariant
            );
        }
    }

    #[test]
    fn known_bytes() {
        assert_eq!(encode("MQSTR", 37).unwrap(), [0xD4, 0xD8, 0xE2, 0xE3, 0xD9]);
        assert_eq!(encode("RFH ", 500).unwrap(), [0xD9, 0xC6, 0xC8, 0x40]);
        // 037 and 500 differ in brackets and !.
        assert_eq!(encode("[]!", 37).unwrap(), [0xBA, 0xBB, 0x5A]);
        assert_eq!(encode("[]!", 500).unwrap(), [0x4A, 0x5A, 0x4F]);
        // 1047 moves brackets and caret.
        assert_eq!(encode("[]^¬", 1047).unwrap(), [0xAD, 0xBD, 0x5F, 0xB0]);
        // Euro pages.
        assert_eq!(encode("€", 1140).unwrap(), [0x9F]);
        assert_eq!(encode("€", 1148).unwrap(), [0x9F]);
        assert_eq!(encode("€", 1142).unwrap(), [0x5A]);
        assert!(encode("€", 37).unwrap_err().contains("CCSID 37"));
        // German 273: umlauts.
        assert_eq!(decode(&[0xC0, 0x4A, 0x5A], 273).unwrap(), "äÄÜ");
        assert!(!is_ebcdic(1208) && !is_ebcdic(819) && is_ebcdic(1047));
    }

    #[test]
    fn chars_detect_by_struc_id() {
        let ebcdic_rfh = encode("RFH ", 37).unwrap();
        assert_eq!(Chars::detect(b"RFH xx", b"RFH ", 37), Some(Chars::ASCII));
        assert_eq!(
            Chars::detect(&ebcdic_rfh, b"RFH ", 37),
            Some(Chars { ebcdic: Some(37) })
        );
        // Labelled ASCII, but EBCDIC: read with the default page.
        assert_eq!(
            Chars::detect(&ebcdic_rfh, b"RFH ", 1208),
            Some(Chars { ebcdic: Some(500) })
        );
        assert_eq!(Chars::detect(b"XXXX", b"RFH ", 37), None);
    }

    #[test]
    fn chars_write_and_read() {
        let c = Chars::for_ccsid(500);
        let b = c.write("Format", "MQSTR", 8).unwrap();
        assert_eq!(b.len(), 8);
        assert_eq!(&b[5..], [0x40; 3]);
        assert_eq!(c.read(&b), "MQSTR");
        assert!(
            c.write("Format", "TOOLONGFMT", 8)
                .unwrap_err()
                .contains("longer")
        );
        assert!(
            Chars::ASCII
                .write("Format", "é", 8)
                .unwrap_err()
                .contains("ASCII")
        );
        assert_eq!(Chars::for_ccsid(1208), Chars::ASCII);
    }
}
