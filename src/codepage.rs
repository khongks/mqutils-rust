//! Message body text in the CCSIDs the app converts: UTF-8, UTF-16, ASCII, the ASCII-based
//! single-byte pages (Latin-1, Latin-9, Windows 1252, PC 437/850/858), the EBCDIC pages in
//! [`crate::ebcdic`], and the Japanese, Chinese, Korean and Greek EBCDIC pages in
//! [`crate::mbcs`]. Pure code.
//!
//! UTF-16 (1200, and its UCS-2 subset 13488) is in the byte order of the integer encoding, as MQ
//! converts it.

use std::collections::HashMap;
use std::sync::Arc;

use crate::codepage_tables::ASCII_PAGES;
use crate::ebcdic;
use crate::mbcs::{self, Mbcs};

pub const UTF8: i32 = 1208;
const ASCII: i32 = 367;
const LATIN1: i32 = 819;
const UTF16: i32 = 1200;
const UCS2: i32 = 13488;
/// 1252 with the euro sign, Z caron and z caron. IBM's 1252 has none of them.
const WINDOWS_EURO: i32 = 5348;

/// How bytes in a CCSID become characters.
#[derive(Debug, Clone, PartialEq)]
pub enum Coding {
    Utf8,
    Utf16 {
        big_endian: bool,
        bmp_only: bool,
    },
    /// 7-bit US-ASCII.
    Ascii,
    /// A single-byte page: one character per byte, every byte defined.
    Single(Box<[char; 256]>),
    /// A multi-byte page: Japanese, Chinese or Korean.
    Multi(Arc<Mbcs>),
}

impl Coding {
    pub fn for_ccsid(ccsid: i32, encoding: i32) -> Option<Coding> {
        let big_endian = encoding & 0x0F == 1;
        Some(match ccsid {
            UTF8 => Coding::Utf8,
            UTF16 | UCS2 => Coding::Utf16 {
                big_endian,
                bmp_only: ccsid == UCS2,
            },
            ASCII => Coding::Ascii,
            _ => match single_table(ccsid) {
                Some(t) => Coding::Single(Box::new(t)),
                None => {
                    let page = mbcs::load(ccsid)?;
                    match page.as_single() {
                        Some(t) => Coding::Single(Box::new(t)),
                        None => Coding::Multi(page),
                    }
                }
            },
        })
    }

    /// Whether this is an EBCDIC page with NL (0x15, U+0085) as well as LF (0x25). MQ converts
    /// both to LF, and LF to 0x25.
    pub fn has_ebcdic_nl(&self) -> bool {
        match self {
            Coding::Single(t) => t[0x15] == NL && t[0x25] == '\n',
            Coding::Multi(m) => m.decode(&[0x15]).0 == "\u{85}" && m.decode(&[0x25]).0 == "\n",
            _ => false,
        }
    }

    /// The character table when this is a single-byte page.
    pub fn table(&self) -> Option<&[char; 256]> {
        match self {
            Coding::Single(t) => Some(t),
            _ => None,
        }
    }

    /// Text from `bytes`, and whether it is exact: encoding the text again gives the same bytes.
    /// Bytes that are not valid in the coding become U+FFFD.
    pub fn decode(&self, bytes: &[u8]) -> (String, bool) {
        match self {
            Coding::Utf8 => match std::str::from_utf8(bytes) {
                Ok(s) => (s.to_string(), true),
                Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
            },
            Coding::Ascii => {
                let exact = bytes.is_ascii();
                let text = bytes
                    .iter()
                    .map(|&b| {
                        if b.is_ascii() {
                            b as char
                        } else {
                            char::REPLACEMENT_CHARACTER
                        }
                    })
                    .collect();
                (text, exact)
            }
            Coding::Utf16 {
                big_endian,
                bmp_only,
            } => {
                let units = bytes.as_chunks::<2>().0.iter().map(|&p| {
                    if *big_endian {
                        u16::from_be_bytes(p)
                    } else {
                        u16::from_le_bytes(p)
                    }
                });
                let mut exact = bytes.len().is_multiple_of(2);
                let mut text = String::with_capacity(bytes.len() / 2);
                for c in char::decode_utf16(units) {
                    match c {
                        Ok(c) if !(*bmp_only && u32::from(c) > 0xFFFF) => text.push(c),
                        _ => {
                            exact = false;
                            text.push(char::REPLACEMENT_CHARACTER);
                        }
                    }
                }
                if !bytes.len().is_multiple_of(2) {
                    text.push(char::REPLACEMENT_CHARACTER);
                }
                (text, exact)
            }
            Coding::Single(t) => (bytes.iter().map(|&b| t[usize::from(b)]).collect(), true),
            Coding::Multi(m) => m.decode(bytes),
        }
    }

    /// Bytes for `text`; fails naming the first character the coding does not have.
    pub fn encode(&self, text: &str, ccsid: i32) -> Result<Vec<u8>, String> {
        let missing = |c: char| {
            format!(
                "'{c}' (U+{:04X}) cannot be written in CCSID {ccsid}.",
                u32::from(c)
            )
        };
        match self {
            Coding::Utf8 => Ok(text.as_bytes().to_vec()),
            Coding::Ascii => match text.chars().find(|c| !c.is_ascii()) {
                Some(c) => Err(missing(c)),
                None => Ok(text.as_bytes().to_vec()),
            },
            Coding::Utf16 {
                big_endian,
                bmp_only,
            } => {
                if *bmp_only && let Some(c) = text.chars().find(|&c| u32::from(c) > 0xFFFF) {
                    return Err(missing(c));
                }
                Ok(text
                    .encode_utf16()
                    .flat_map(|u| {
                        if *big_endian {
                            u.to_be_bytes()
                        } else {
                            u.to_le_bytes()
                        }
                    })
                    .collect())
            }
            Coding::Single(t) => {
                let back: HashMap<char, u8> =
                    t.iter().enumerate().map(|(b, &c)| (c, b as u8)).collect();
                text.chars()
                    .map(|c| back.get(&c).copied().ok_or_else(|| missing(c)))
                    .collect()
            }
            Coding::Multi(m) => m.encode(text),
        }
    }
}

fn single_table(ccsid: i32) -> Option<[char; 256]> {
    if ccsid == LATIN1 {
        return Some(std::array::from_fn(|b| char::from(b as u8)));
    }
    if let Some((_, t)) = ASCII_PAGES.iter().find(|(id, _)| *id == ccsid) {
        return Some(t.map(|u| char::from_u32(u.into()).expect("BMP")));
    }
    ebcdic::table(ccsid)
}

/// EBCDIC's NL (0x15) as Unicode.
pub const NL: char = '\u{85}';

pub fn is_supported(ccsid: i32) -> bool {
    Coding::for_ccsid(ccsid, 0).is_some()
}

/// What a CCSID is, for the user: "500 (EBCDIC International)".
pub fn label(ccsid: i32) -> String {
    let name = match ccsid {
        0 => "queue manager's CCSID",
        UTF8 => "UTF-8",
        UTF16 => "UTF-16",
        UCS2 => "UCS-2",
        ASCII => "US-ASCII",
        LATIN1 => "ISO 8859-1 Latin-1",
        923 => "ISO 8859-15 Latin-9",
        1252 => "Windows Latin-1",
        WINDOWS_EURO => "Windows Latin-1 with euro",
        437 => "PC US",
        850 => "PC Latin-1",
        858 => "PC Latin-1 with euro",
        37 => "EBCDIC US/Canada",
        273 => "EBCDIC Germany/Austria",
        277 => "EBCDIC Denmark/Norway",
        278 => "EBCDIC Finland/Sweden",
        280 => "EBCDIC Italy",
        284 => "EBCDIC Spain",
        285 => "EBCDIC UK",
        297 => "EBCDIC France",
        500 => "EBCDIC International",
        871 => "EBCDIC Iceland",
        1026 => "EBCDIC Turkey",
        1047 => "EBCDIC Latin-1 (z/OS Unix)",
        1140 => "EBCDIC US/Canada with euro",
        1141 => "EBCDIC Germany/Austria with euro",
        1142 => "EBCDIC Denmark/Norway with euro",
        1143 => "EBCDIC Finland/Sweden with euro",
        1144 => "EBCDIC Italy with euro",
        1145 => "EBCDIC Spain with euro",
        1146 => "EBCDIC UK with euro",
        1147 => "EBCDIC France with euro",
        1148 => "EBCDIC International with euro",
        1149 => "EBCDIC Iceland with euro",
        1155 => "EBCDIC Turkey with euro",
        875 => "EBCDIC Greek",
        4971 => "EBCDIC Greek with euro",
        943 => "Japanese Shift-JIS",
        932 => "Japanese Shift-JIS (older IBM)",
        954 => "Japanese EUC",
        5050 => "Japanese EUC",
        33722 => "Japanese EUC (IBM)",
        930 => "EBCDIC Japanese Katakana",
        5026 => "EBCDIC Japanese Katakana",
        1390 => "EBCDIC Japanese Katakana with euro",
        939 => "EBCDIC Japanese Latin",
        5035 => "EBCDIC Japanese Latin",
        1399 => "EBCDIC Japanese Latin with euro",
        1386 => "Simplified Chinese GBK",
        1392 => "Simplified Chinese GB 18030",
        5488 => "Simplified Chinese GB 18030 (5488)",
        1381 => "Simplified Chinese PC",
        1383 => "Simplified Chinese EUC",
        935 => "EBCDIC Simplified Chinese",
        1388 => "EBCDIC Simplified Chinese GBK",
        950 => "Traditional Chinese Big5",
        964 => "Traditional Chinese EUC",
        937 => "EBCDIC Traditional Chinese",
        1371 => "EBCDIC Traditional Chinese with euro",
        1363 => "Korean Windows",
        949 => "Korean PC",
        970 => "Korean EUC",
        933 => "EBCDIC Korean",
        1364 => "EBCDIC Korean extended",
        _ if is_supported(ccsid) => "",
        _ => "not converted by this app",
    };
    if name.is_empty() {
        ccsid.to_string()
    } else {
        format!("{ccsid} ({name})")
    }
}

/// The CCSIDs a body can be converted to, labelled, in the order a picker shows them: those the
/// app converts and IBM MQ converts from too. The app reads 367 (US-ASCII) and 1155 (EBCDIC
/// Turkey with euro) as well, but MQ 9.4 does not convert them, so they are not offered.
pub fn choices() -> Vec<(i32, String)> {
    let mut ids = vec![
        UTF8,
        UTF16,
        UCS2,
        LATIN1,
        923,
        1252,
        WINDOWS_EURO,
        437,
        850,
        858,
    ];
    ids.extend(ebcdic::supported().into_iter().filter(|&c| c != 1155));
    ids.extend(mbcs::supported());
    ids.into_iter().map(|c| (c, label(c))).collect()
}

/// Text for `bytes` in `ccsid`, inexact bytes replaced: UTF-8 when the app does not convert the
/// CCSID.
pub fn decode_lossy(bytes: &[u8], ccsid: i32, encoding: i32) -> String {
    Coding::for_ccsid(ccsid, encoding)
        .unwrap_or(Coding::Utf8)
        .decode(bytes)
        .0
}

/// Re-encodes `bytes` from one CCSID to another, failing on bytes or characters that do not
/// carry over exactly.
pub fn convert(bytes: &[u8], from: (i32, i32), to: (i32, i32)) -> Result<Vec<u8>, String> {
    let source = Coding::for_ccsid(from.0, from.1)
        .ok_or_else(|| format!("CCSID {} is not one this app converts.", from.0))?;
    let target = Coding::for_ccsid(to.0, to.1)
        .ok_or_else(|| format!("CCSID {} is not one this app converts.", to.0))?;
    let (mut text, exact) = source.decode(bytes);
    if !exact {
        return Err(format!(
            "The data is not valid {}, so it cannot be converted.",
            label(from.0)
        ));
    }
    // As MQ does: EBCDIC NL becomes LF outside EBCDIC.
    if source.has_ebcdic_nl() && !target.has_ebcdic_nl() {
        text = text.replace(NL, "\n");
    }
    target.encode(&text, to.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ebcdic_nl_converts_to_lf_as_mq_does() {
        assert_eq!(
            convert(&[0x81, 0x15, 0x82], (500, 785), (1208, 546)).unwrap(),
            b"a\nb"
        );
        assert_eq!(
            convert(b"a\nb", (1208, 546), (500, 785)).unwrap(),
            [0x81, 0x25, 0x82]
        );
        // Between EBCDIC pages NL stays NL.
        assert_eq!(
            convert(&[0x81, 0x15], (500, 785), (37, 785)).unwrap(),
            [0x81, 0x15]
        );
    }

    #[test]
    fn every_single_byte_page_round_trips_every_byte() {
        let all: Vec<u8> = (0..=255).collect();
        for ccsid in choices().into_iter().map(|(c, _)| c).chain([1155]) {
            let c = Coding::for_ccsid(ccsid, 546).unwrap();
            if let Some(t) = c.table() {
                let mut sorted = t.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                assert_eq!(sorted.len(), 256, "CCSID {ccsid}");
                let (text, exact) = c.decode(&all);
                assert!(exact);
                assert_eq!(c.encode(&text, ccsid).unwrap(), all, "CCSID {ccsid}");
            }
        }
    }

    #[test]
    fn known_characters() {
        let enc = |s: &str, ccsid| Coding::for_ccsid(ccsid, 546).unwrap().encode(s, ccsid);
        // IBM's 1252 has no euro; 5348 does.
        assert!(enc("€", 1252).is_err());
        assert_eq!(enc("é€Ž", 5348).unwrap(), [0xE9, 0x80, 0x8E]);
        assert_eq!(enc("é€", 923).unwrap(), [0xE9, 0xA4]);
        assert_eq!(enc("é", 819).unwrap(), [0xE9]);
        assert!(enc("€", 819).unwrap_err().contains("U+20AC"));
        assert_eq!(enc("é", 850).unwrap(), [0x82]);
        assert_eq!(enc("é", 437).unwrap(), [0x82]);
        // IBM's PC pages: mu, and three controls moved.
        assert_eq!(
            enc("\u{3BC}\u{1C}\u{7F}\u{1A}", 437).unwrap(),
            [0xE6, 0x1A, 0x1C, 0x7F]
        );
        // IBM's mappings where other tables differ.
        assert_eq!(enc("¯", 273).unwrap(), [0xBC]);
        assert_eq!(enc("~¯", 285).unwrap(), [0xBC, 0xA1]);
        assert_eq!(enc("\\É", 278).unwrap(), [0x71, 0xE0]);
        assert_eq!(enc("€", 858).unwrap(), [0xD5]);
        assert_eq!(enc("Hi é", 500).unwrap(), [0xC8, 0x89, 0x40, 0x51]);
        assert!(enc("é", 367).is_err());
    }

    #[test]
    fn utf16_follows_the_integer_encoding() {
        let le = Coding::for_ccsid(1200, 546).unwrap();
        let be = Coding::for_ccsid(1200, 273).unwrap();
        assert_eq!(
            le.encode("A😀", 1200).unwrap(),
            [0x41, 0, 0x3D, 0xD8, 0x00, 0xDE]
        );
        assert_eq!(be.encode("A", 1200).unwrap(), [0, 0x41]);
        assert_eq!(be.decode(&[0, 0x41, 0, 0x42]), ("AB".into(), true));
        // Odd length and unpaired surrogates are not exact.
        assert!(!be.decode(&[0, 0x41, 0]).1);
        assert!(!le.decode(&[0x00, 0xD8]).1);
        let ucs2 = Coding::for_ccsid(13488, 546).unwrap();
        assert!(ucs2.encode("😀", 13488).is_err());
        assert!(!ucs2.decode(&[0x3D, 0xD8, 0x00, 0xDE]).1);
    }

    #[test]
    fn converts_between_ccsids() {
        let ebcdic = convert("Grüße €".as_bytes(), (1208, 546), (1141, 785)).unwrap();
        assert_eq!(decode_lossy(&ebcdic, 1141, 785), "Grüße €");
        assert!(convert("€".as_bytes(), (1208, 546), (273, 785)).is_err());
        assert!(
            convert(&[0xFF], (1208, 546), (500, 785))
                .unwrap_err()
                .contains("not valid")
        );
        assert!(
            convert(b"x", (1208, 546), (1051, 546))
                .unwrap_err()
                .contains("1051")
        );
    }

    #[test]
    fn labels() {
        assert_eq!(label(500), "500 (EBCDIC International)");
        assert_eq!(label(1051), "1051 (not converted by this app)");
        assert!(
            choices()
                .iter()
                .all(|(c, l)| is_supported(*c) && !l.contains("not converted"))
        );
    }
}
