//! Views of message data: text and a hex dump, in the CCSID of the data.

use crate::codepage::{self, Coding, NL};

/// Bytes shown on one hex dump row.
pub const HEX_ROW: usize = 16;
/// Largest data the text view edits; above this it shows the start read-only.
pub const MAX_TEXT_EDIT: usize = 1024 * 1024;
/// Largest file the app loads (MQ's maximum message length).
pub const MAX_FILE: u64 = 100 * 1024 * 1024;

/// Rows in the hex dump of `len` bytes.
pub fn hex_rows(len: usize) -> usize {
    len.div_ceil(HEX_ROW)
}

/// One hex dump row, rfhutil style: offset, 16 bytes in hex in groups of four, and the bytes as
/// characters with anything not printable shown as `.`. The characters are in `coding` (a
/// single-byte page such as EBCDIC, or a multi-byte page) when given, otherwise ASCII.
pub fn hex_line(data: &[u8], row: usize, coding: Option<&Coding>) -> String {
    use std::fmt::Write;
    let start = row * HEX_ROW;
    let bytes = &data[start.min(data.len())..(start + HEX_ROW).min(data.len())];
    let mut line = format!("{start:08X}  ");
    for i in 0..HEX_ROW {
        match bytes.get(i) {
            Some(b) => {
                let _ = write!(line, "{b:02X}");
            }
            None => line.push_str("  "),
        }
        if i % 4 == 3 {
            line.push(' ');
        }
    }
    line.push(' ');
    let chars = coding.and_then(Coding::table);
    match coding {
        Some(Coding::Multi(m)) => {
            let begin = start.min(data.len());
            line.push_str(&m.hex_column(data, begin, begin + bytes.len()));
        }
        _ => line.extend(bytes.iter().map(|&b| match chars {
            Some(t) if !t[usize::from(b)].is_control() => t[usize::from(b)],
            Some(_) => '.',
            None if (0x20..0x7f).contains(&b) => b as char,
            None => '.',
        })),
    }
    line
}

/// How the text view shows some data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextView {
    pub text: String,
    /// True when editing the text and turning it back into bytes gives the same data: the data is
    /// valid in its CCSID and not too big. Otherwise the text view is read-only.
    pub editable: bool,
    /// Why it is read-only, or how it is shown, for the user.
    pub note: Option<String>,
    /// EBCDIC NL (0x15) is shown as a line break, so a line break is written back as NL.
    pub nl: bool,
}

/// The text of `data` in `ccsid` (with UTF-16 in the byte order of `encoding`).
pub fn text_view(data: &[u8], ccsid: i32, encoding: i32) -> TextView {
    let (coding, unknown) = match Coding::for_ccsid(ccsid, encoding) {
        Some(c) => (c, None),
        None => (
            Coding::Utf8,
            Some(format!(
                "CCSID {ccsid} is not one this app converts, so the data is shown and edited as \
                 UTF-8."
            )),
        ),
    };
    let ebcdic = coding.has_ebcdic_nl();
    if data.len() > MAX_TEXT_EDIT {
        let (mut text, _) = coding.decode(&data[..MAX_TEXT_EDIT]);
        if ebcdic {
            text = text.replace(NL, "\n");
        }
        return TextView {
            text,
            editable: false,
            note: Some(
                "Over 1 MB: showing the first 1 MB read-only. Use the hex view or save to a file."
                    .into(),
            ),
            nl: false,
        };
    }
    let (mut text, exact) = coding.decode(data);
    // EBCDIC has two line ends, NL (0x15) and LF (0x25). NL is shown as a line break, as MQ
    // converts it; when the text has only NL, line breaks are written back as NL, so editing
    // keeps the bytes. With both, which is which would be lost, so the text is read-only.
    if exact && ebcdic && text.contains(NL) {
        let both = text.contains('\n');
        text = text.replace(NL, "\n");
        if both {
            return TextView {
                text,
                editable: false,
                note: Some(
                    "The text has both EBCDIC line ends, NL (0x15) and LF (0x25), shown alike as \
                     line breaks, so it is read-only. The hex view shows which is which."
                        .into(),
                ),
                nl: false,
            };
        }
        return TextView {
            text,
            editable: true,
            note: None,
            nl: true,
        };
    }
    if exact {
        TextView {
            text,
            editable: true,
            note: unknown,
            nl: false,
        }
    } else {
        TextView {
            text,
            editable: false,
            nl: false,
            note: Some(format!(
                "Not valid {}, so shown read-only. Use the hex view to see every byte.",
                if unknown.is_some() {
                    "UTF-8".to_string()
                } else {
                    codepage::label(ccsid)
                }
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows() {
        assert_eq!(hex_rows(0), 0);
        assert_eq!(hex_rows(16), 1);
        assert_eq!(hex_rows(17), 2);
    }

    #[test]
    fn full_and_partial_lines() {
        let data: Vec<u8> = (0x41..0x41 + 20).collect();
        assert_eq!(
            hex_line(&data, 0, None),
            "00000000  41424344 45464748 494A4B4C 4D4E4F50  ABCDEFGHIJKLMNOP"
        );
        assert_eq!(
            hex_line(&data, 1, None),
            "00000010  51525354                             QRST"
        );
        let line = hex_line(&[0, 0x7f, 0xff, b' '], 0, None);
        assert!(line.starts_with("00000000  007FFF20 "));
        assert!(line.ends_with("  ... "), "{line:?}");
    }

    #[test]
    fn line_past_end_is_empty_data() {
        assert!(hex_line(&[1, 2], 5, None).starts_with("00000050"));
    }

    #[test]
    fn ebcdic_characters_in_the_hex_dump() {
        let t = Coding::for_ccsid(500, 785).unwrap();
        let line = hex_line(&[0xC8, 0x89, 0x40, 0x51, 0x15], 0, Some(&t));
        assert!(line.ends_with("  Hi é."), "{line:?}");
    }

    #[test]
    fn japanese_characters_in_the_hex_dump() {
        let c = Coding::for_ccsid(1399, 785).unwrap();
        let data = c.encode("ORDER 42: 注文番号", 1399).unwrap();
        assert!(
            hex_line(&data, 0, Some(&c)).ends_with("  ORDER 42: .注文番"),
            "{:?}",
            hex_line(&data, 0, Some(&c))
        );
        assert!(hex_line(&data, 1, Some(&c)).ends_with("  号."));
    }

    #[test]
    fn text_views() {
        let v = text_view("héllo".as_bytes(), 1208, 546);
        assert!(v.editable && v.note.is_none());
        assert_eq!(v.text, "héllo");
        let v = text_view(&[b'a', 0xff], 1208, 546);
        assert!(!v.editable);
        assert_eq!(v.text, "a\u{FFFD}");
        assert!(v.note.unwrap().contains("UTF-8"));
        let v = text_view(&vec![b'x'; MAX_TEXT_EDIT + 1], 1208, 546);
        assert!(!v.editable);
        assert_eq!(v.text.len(), MAX_TEXT_EDIT);
    }

    #[test]
    fn ebcdic_nl_is_a_line_break() {
        // a NL b: shown with a line break, editable, and written back as NL.
        let v = text_view(&[0x81, 0x15, 0x82], 500, 785);
        assert_eq!((v.text.as_str(), v.editable, v.nl), ("a\nb", true, true));
        // LF only: as before.
        let v = text_view(&[0x81, 0x25, 0x82], 500, 785);
        assert_eq!((v.text.as_str(), v.editable, v.nl), ("a\nb", true, false));
        // Both: read-only, so which is which is not lost.
        let v = text_view(&[0x81, 0x15, 0x82, 0x25], 500, 785);
        assert_eq!((v.text.as_str(), v.editable), ("a\nb\n", false));
        assert!(v.note.unwrap().contains("0x15"));
        // Not EBCDIC: U+0085 in UTF-8 stays itself.
        let v = text_view("a\u{85}b".as_bytes(), 1208, 546);
        assert_eq!((v.text.as_str(), v.nl), ("a\u{85}b", false));
        // A double-byte EBCDIC page too.
        let v = text_view(&[0xC1, 0x15, 0xC2], 1399, 785);
        assert_eq!((v.text.as_str(), v.nl), ("A\nB", true));
    }

    #[test]
    fn text_views_in_other_ccsids() {
        let v = text_view(&[0xC8, 0x89, 0x40, 0x51], 500, 785);
        assert_eq!((v.text.as_str(), v.editable), ("Hi é", true));
        let v = text_view(&[0, b'H', 0, b'i'], 1200, 273);
        assert_eq!((v.text.as_str(), v.editable), ("Hi", true));
        let v = text_view(&[0, b'H', 0], 1200, 273);
        assert!(!v.editable && v.note.unwrap().contains("1200 (UTF-16)"));
        // Not converted: UTF-8, with a note.
        let v = text_view(b"abc", 1051, 546);
        assert!(v.editable && v.note.unwrap().contains("1051"));
    }
}
