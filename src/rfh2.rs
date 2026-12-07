//! The MQRFH2 header: parse it from the front of message data, edit its folders and build it
//! again. Pure code, no MQ calls.
//!
//! Layout: a 36-byte fixed part (StrucId "RFH ", Version 2, StrucLength, Encoding, CodedCharSetId,
//! Format, Flags, NameValueCCSID), then folders, each a 4-byte length and that many bytes of XML,
//! padded with blanks to a multiple of 4. The integers use the encoding of the structure before
//! the RFH2 (the MQMD's Encoding). Encoding, CodedCharSetId and Format describe the data after it.

use crate::ebcdic::Chars;

pub const MQFMT_RF_HEADER_2: &str = "MQHRF2";
const FIXED_LEN: usize = 36;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rfh2 {
    /// Encoding of the data after the header.
    pub encoding: i32,
    /// CCSID of the data after the header.
    pub ccsid: i32,
    /// Format of the data after the header.
    pub format: String,
    pub flags: i32,
    /// CCSID of the folder XML: 1208 (UTF-8), 1200 (UTF-16, in the header's byte order), 13488 or
    /// 17584 (UCS-2), or 819/1252/437/850 and other single-byte ASCII code pages.
    pub name_value_ccsid: i32,
    /// The folders' XML, in order, without padding.
    pub folders: Vec<String>,
}

impl Rfh2 {
    /// An empty header describing data with this format, CCSID and encoding.
    pub fn new(format: &str, ccsid: i32, encoding: i32) -> Self {
        Rfh2 {
            encoding,
            ccsid,
            format: format.into(),
            flags: 0,
            name_value_ccsid: 1208,
            folders: Vec::new(),
        }
    }
}

fn little_endian(md_encoding: i32) -> bool {
    // MQENC_INTEGER_NORMAL (1) is big-endian; MQENC_INTEGER_REVERSED (2), and undefined, little.
    md_encoding & 0x0F != 1
}

fn read_i32(data: &[u8], at: usize, le: bool) -> i32 {
    let b: [u8; 4] = data[at..at + 4].try_into().expect("4 bytes");
    if le {
        i32::from_le_bytes(b)
    } else {
        i32::from_be_bytes(b)
    }
}

fn write_i32(out: &mut Vec<u8>, v: i32, le: bool) {
    out.extend_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
}

/// The UTF-16 NameValueCCSIDs: UTF-16 and the two UCS-2 ones. Their byte order is the RFH2's
/// integer encoding.
fn is_utf16(ccsid: i32) -> bool {
    matches!(ccsid, 1200 | 13488 | 17584)
}

fn utf16(ccsid: i32, encoding: i32) -> crate::codepage::Coding {
    let ccsid = if ccsid == 17584 { 13488 } else { ccsid };
    crate::codepage::Coding::for_ccsid(ccsid, encoding).expect("UTF-16 coding")
}

fn decode(bytes: &[u8], ccsid: i32, encoding: i32) -> Result<String, String> {
    if let Some(text) = crate::ebcdic::decode(bytes, ccsid) {
        return Ok(text);
    }
    if is_utf16(ccsid) {
        return Ok(utf16(ccsid, encoding).decode(bytes).0);
    }
    match ccsid {
        1208 => Ok(String::from_utf8_lossy(bytes).into_owned()),
        // Single-byte code pages whose lower half is ASCII; Latin-1 covers the common upper half.
        819 | 1252 | 437 | 850 | 1051 | 923 => Ok(bytes.iter().map(|&b| b as char).collect()),
        other => Err(format!(
            "RFH2 folders in CCSID {other} are not supported yet (UTF-8, UTF-16, ASCII and EBCDIC code pages are)."
        )),
    }
}

fn encode(text: &str, ccsid: i32, encoding: i32) -> Result<Vec<u8>, String> {
    if crate::ebcdic::is_ebcdic(ccsid) {
        return crate::ebcdic::encode(text, ccsid);
    }
    if ccsid == 1208 {
        return Ok(text.as_bytes().to_vec());
    }
    if is_utf16(ccsid) {
        return utf16(ccsid, encoding).encode(text, ccsid);
    }
    decode(&[], ccsid, encoding)?;
    text.chars()
        .map(|c| {
            u8::try_from(u32::from(c))
                .map_err(|_| format!("'{c}' cannot be written in CCSID {ccsid}."))
        })
        .collect()
}

/// Parses an RFH2 at the start of `data`. `encoding` and `ccsid` are those of the MQMD (or header)
/// before it; the StrucId shows whether its characters are ASCII or EBCDIC. Folders are read in
/// their NameValueCCSID. Returns the header and its length in bytes.
pub fn parse(data: &[u8], encoding: i32, ccsid: i32) -> Result<(Rfh2, usize), String> {
    if data.len() < FIXED_LEN {
        return Err("Data is too short for an RFH2 header.".into());
    }
    let c = Chars::detect(data, b"RFH ", ccsid)
        .ok_or("Data does not start with an RFH2 header (StrucId 'RFH ').")?;
    let le = little_endian(encoding);
    let version = read_i32(data, 4, le);
    if version != 2 {
        return Err(format!(
            "RFH version {version} is not supported (only version 2)."
        ));
    }
    let length = read_i32(data, 8, le);
    let length =
        usize::try_from(length).map_err(|_| "RFH2 StrucLength is negative.".to_string())?;
    if length < FIXED_LEN || length > data.len() {
        return Err(format!(
            "RFH2 StrucLength {length} does not fit the {} bytes of data.",
            data.len()
        ));
    }
    let name_value_ccsid = read_i32(data, 32, le);
    let mut rfh = Rfh2 {
        encoding: read_i32(data, 12, le),
        ccsid: read_i32(data, 16, le),
        format: c.read(&data[20..28]),
        flags: read_i32(data, 28, le),
        name_value_ccsid,
        folders: Vec::new(),
    };
    let mut at = FIXED_LEN;
    while at < length {
        if at + 4 > length {
            return Err("RFH2 folder length runs past the header.".into());
        }
        let n = usize::try_from(read_i32(data, at, le))
            .map_err(|_| "RFH2 folder length is negative.".to_string())?;
        at += 4;
        if at + n > length {
            return Err("RFH2 folder runs past the header.".into());
        }
        let xml = decode(&data[at..at + n], name_value_ccsid, encoding)?;
        rfh.folders
            .push(xml.trim_end_matches([' ', '\0']).to_string());
        at += n;
    }
    Ok((rfh, length))
}

/// Builds the header bytes: integers in `encoding`, StrucId and Format in `ccsid` (those of the
/// structure before it), folders in the NameValueCCSID.
pub fn build(rfh: &Rfh2, encoding: i32, ccsid: i32) -> Result<Vec<u8>, String> {
    let c = Chars::for_ccsid(ccsid);
    let format = c.write("RFH2 data format", &rfh.format, 8)?;
    let le = little_endian(encoding);
    // Folders are padded with blanks to a multiple of 4 bytes.
    let blank = if is_utf16(rfh.name_value_ccsid) {
        encode(" ", rfh.name_value_ccsid, encoding)?
    } else {
        vec![Chars::for_ccsid(rfh.name_value_ccsid).blank()]
    };
    let mut folders = Vec::new();
    for xml in &rfh.folders {
        let mut bytes = encode(xml.trim(), rfh.name_value_ccsid, encoding)?;
        while !bytes.len().is_multiple_of(4) {
            bytes.extend_from_slice(&blank);
        }
        folders.push(bytes);
    }
    let length = FIXED_LEN + folders.iter().map(|f| 4 + f.len()).sum::<usize>();
    let mut out = Vec::with_capacity(length);
    out.extend(c.struc_id(b"RFH "));
    write_i32(&mut out, 2, le);
    write_i32(
        &mut out,
        i32::try_from(length).map_err(|_| "RFH2 is too large.".to_string())?,
        le,
    );
    write_i32(&mut out, rfh.encoding, le);
    write_i32(&mut out, rfh.ccsid, le);
    out.extend_from_slice(&format);
    write_i32(&mut out, rfh.flags, le);
    write_i32(&mut out, rfh.name_value_ccsid, le);
    for f in folders {
        write_i32(&mut out, f.len() as i32, le);
        out.extend_from_slice(&f);
    }
    Ok(out)
}

/// The name of a folder's outer element, e.g. `usr` for `<usr>…</usr>`.
pub fn folder_name(xml: &str) -> String {
    let s = xml.trim_start().trim_start_matches('<');
    s.chars()
        .take_while(|c| !c.is_whitespace() && *c != '>' && *c != '/')
        .collect()
}

/// One element of a flat folder: `<name dt='type'>value</name>`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Field {
    pub name: String,
    /// The `dt` data type: empty for a string, or i1, i2, i4, i8, r4, r8, boolean, bin.hex, …
    pub dt: String,
    pub value: String,
}

/// Data types offered for folder fields.
pub const FIELD_TYPES: [(&str, &str); 9] = [
    ("", "string"),
    ("boolean", "boolean"),
    ("i1", "i1 (int8)"),
    ("i2", "i2 (int16)"),
    ("i4", "i4 (int32)"),
    ("i8", "i8 (int64)"),
    ("r4", "r4 (float)"),
    ("r8", "r8 (double)"),
    ("bin.hex", "bin.hex (bytes)"),
];

/// A folder whose elements all hold a value, as mcd, jms and usr folders do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FlatFolder {
    pub name: String,
    pub fields: Vec<Field>,
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Reads a tag's name and attributes from `<name a='1' b="2"` up to (not including) `>` or `/>`.
/// Only the `dt` attribute is understood; any other makes the folder not flat.
fn parse_tag(s: &str) -> Option<(String, String)> {
    let mut parts = s.split_whitespace();
    let name = parts.next()?.to_string();
    let rest: Vec<&str> = parts.collect();
    let attrs = rest.join(" ");
    let mut dt = String::new();
    let attrs = attrs.trim();
    if !attrs.is_empty() {
        let (key, value) = attrs.split_once('=')?;
        if key.trim() != "dt" {
            return None;
        }
        let value = value.trim();
        let quote = value.chars().next()?;
        if !(quote == '\'' || quote == '"') || !value.ends_with(quote) || value.len() < 2 {
            return None;
        }
        dt = value[1..value.len() - 1].to_string();
    }
    Some((name, dt))
}

/// Parses a folder whose elements each contain only text. Returns `None` for anything else
/// (nested groups, other attributes, comments), which is then edited as XML.
pub fn parse_flat(xml: &str) -> Option<FlatFolder> {
    let xml = xml.trim();
    let rest = xml.strip_prefix('<')?;
    let close = rest.find('>')?;
    let (folder, folder_dt) = parse_tag(&rest[..close])?;
    if !folder_dt.is_empty() {
        return None;
    }
    let mut body = &rest[close + 1..];
    let end_tag = format!("</{folder}>");
    let mut fields = Vec::new();
    loop {
        body = body.trim_start();
        if let Some(after) = body.strip_prefix(end_tag.as_str()) {
            return after.trim().is_empty().then_some(FlatFolder {
                name: folder,
                fields,
            });
        }
        let inner = body.strip_prefix('<')?;
        if inner.starts_with('/') || inner.starts_with('!') || inner.starts_with('?') {
            return None;
        }
        let close = inner.find('>')?;
        let tag = &inner[..close];
        if let Some(empty) = tag.strip_suffix('/') {
            let (name, dt) = parse_tag(empty)?;
            fields.push(Field {
                name,
                dt,
                value: String::new(),
            });
            body = &inner[close + 1..];
            continue;
        }
        let (name, dt) = parse_tag(tag)?;
        let after = &inner[close + 1..];
        let field_end = format!("</{name}>");
        let text_end = after.find(field_end.as_str())?;
        let text = &after[..text_end];
        if text.contains('<') {
            return None;
        }
        fields.push(Field {
            name,
            dt,
            value: unescape(text),
        });
        body = &after[text_end + field_end.len()..];
    }
}

pub fn flat_to_xml(folder: &FlatFolder) -> String {
    let mut xml = format!("<{}>", folder.name);
    for f in &folder.fields {
        if f.dt.is_empty() {
            xml.push_str(&format!("<{0}>{1}</{0}>", f.name, escape(&f.value)));
        } else {
            xml.push_str(&format!(
                "<{0} dt='{2}'>{1}</{0}>",
                f.name,
                escape(&f.value),
                f.dt
            ));
        }
    }
    xml.push_str(&format!("</{}>", folder.name));
    xml
}

/// Checks a folder name or element name: an XML name without spaces or markup.
pub fn validate_name(what: &str, name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'));
    if ok {
        Ok(())
    } else {
        Err(format!("{what} '{name}' is not a valid XML name."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An RFH2 as a JMS client writes it: little-endian, UTF-8 folders, MQSTR data.
    fn sample() -> Rfh2 {
        Rfh2 {
            encoding: 273,
            ccsid: 1208,
            format: "MQSTR".into(),
            flags: 0,
            name_value_ccsid: 1208,
            folders: vec![
                "<mcd><Msd>jms_text</Msd></mcd>".into(),
                "<jms><Dst>queue:///DEV.QUEUE.1</Dst><Pri>4</Pri></jms>".into(),
                "<usr><color>blue</color><count dt='i4'>3</count></usr>".into(),
            ],
        }
    }

    #[test]
    fn build_then_parse_round_trips_both_byte_orders() {
        for enc in [546, 273] {
            let bytes = build(&sample(), enc, 1208).unwrap();
            assert_eq!(&bytes[..4], b"RFH ");
            assert_eq!(bytes.len() % 4, 0);
            let (back, len) = parse(&bytes, enc, 1208).unwrap();
            assert_eq!(len, bytes.len());
            assert_eq!(back, sample());
        }
    }

    #[test]
    fn known_layout() {
        let rfh = Rfh2 {
            folders: vec!["<usr><a>1</a></usr>".into()],
            ..Rfh2::new("MQSTR", 1208, 546)
        };
        let bytes = build(&rfh, 546, 1208).unwrap();
        // 36 fixed + 4 length + 20 bytes of XML (19 padded to 20).
        assert_eq!(bytes.len(), 60);
        assert_eq!(&bytes[8..12], &60i32.to_le_bytes());
        assert_eq!(&bytes[20..28], b"MQSTR   ");
        assert_eq!(&bytes[32..36], &1208i32.to_le_bytes());
        assert_eq!(&bytes[36..40], &20i32.to_le_bytes());
        assert_eq!(&bytes[40..], b"<usr><a>1</a></usr> ");
        let be = build(&rfh, 273, 1208).unwrap();
        assert_eq!(&be[8..12], &60i32.to_be_bytes());
    }

    #[test]
    fn parse_leaves_the_data_after_the_header() {
        let mut bytes = build(&sample(), 546, 1208).unwrap();
        let len = bytes.len();
        bytes.extend_from_slice(b"hello");
        let (_, n) = parse(&bytes, 546, 1208).unwrap();
        assert_eq!(n, len);
        assert_eq!(&bytes[n..], b"hello");
    }

    #[test]
    fn parse_rejects_bad_headers() {
        assert!(
            parse(b"short", 546, 1208)
                .unwrap_err()
                .contains("too short")
        );
        assert!(
            parse(&[b'X'; 40], 546, 1208)
                .unwrap_err()
                .contains("StrucId")
        );
        let mut bytes = build(&sample(), 546, 1208).unwrap();
        bytes[8..12].copy_from_slice(&9999i32.to_le_bytes());
        assert!(
            parse(&bytes, 546, 1208)
                .unwrap_err()
                .contains("StrucLength")
        );
        let mut v1 = build(&sample(), 546, 1208).unwrap();
        v1[4] = 1;
        assert!(parse(&v1, 546, 1208).unwrap_err().contains("version 1"));
    }

    #[test]
    fn ebcdic_header_and_folders() {
        // As a z/OS application writes it: big-endian, CCSID 500 header, folders in 500.
        let rfh = Rfh2 {
            name_value_ccsid: 500,
            folders: vec!["<usr><n>café [1]</n></usr>".into()],
            ..sample()
        };
        let bytes = build(&rfh, 785, 500).unwrap();
        assert_eq!(&bytes[..4], &[0xD9, 0xC6, 0xC8, 0x40]);
        assert_eq!(
            &bytes[20..28],
            &[0xD4, 0xD8, 0xE2, 0xE3, 0xD9, 0x40, 0x40, 0x40]
        );
        // '<' is 0x4C in EBCDIC; padding blanks are 0x40.
        assert_eq!(bytes[40], 0x4C);
        assert_eq!(bytes.last(), Some(&0x40));
        let (back, len) = parse(&bytes, 785, 500).unwrap();
        assert_eq!((back, len), (rfh.clone(), bytes.len()));
        // EBCDIC header, UTF-8 folders: common from MQ on z/OS.
        let mixed = Rfh2 {
            name_value_ccsid: 1208,
            ..rfh
        };
        let bytes = build(&mixed, 785, 37).unwrap();
        assert!(bytes.windows(5).any(|w| w == b"<usr>"));
        assert_eq!(parse(&bytes, 785, 37).unwrap().0, mixed);
    }

    #[test]
    fn latin1_folders() {
        let rfh = Rfh2 {
            name_value_ccsid: 819,
            folders: vec!["<usr><n>café</n></usr>".into()],
            ..sample()
        };
        let bytes = build(&rfh, 546, 1208).unwrap();
        assert!(bytes.windows(4).any(|w| w == [b'c', b'a', b'f', 0xE9]));
        assert_eq!(parse(&bytes, 546, 1208).unwrap().0.folders, rfh.folders);
        let bad = Rfh2 {
            folders: vec!["<usr><n>€</n></usr>".into()],
            ..rfh
        };
        assert!(build(&bad, 546, 1208).is_err());
    }

    #[test]
    fn flat_folders() {
        let f = parse_flat(
            "<usr><color>blue</color><count dt='i4'>3</count><empty/><x dt=\"r8\">1.5</x></usr>",
        )
        .unwrap();
        assert_eq!(f.name, "usr");
        assert_eq!(
            f.fields,
            vec![
                Field {
                    name: "color".into(),
                    dt: "".into(),
                    value: "blue".into()
                },
                Field {
                    name: "count".into(),
                    dt: "i4".into(),
                    value: "3".into()
                },
                Field {
                    name: "empty".into(),
                    dt: "".into(),
                    value: "".into()
                },
                Field {
                    name: "x".into(),
                    dt: "r8".into(),
                    value: "1.5".into()
                },
            ]
        );
        assert_eq!(
            flat_to_xml(&f),
            "<usr><color>blue</color><count dt='i4'>3</count><empty></empty><x dt='r8'>1.5</x></usr>"
        );
    }

    #[test]
    fn escaping_round_trips() {
        let f = FlatFolder {
            name: "usr".into(),
            fields: vec![Field {
                name: "q".into(),
                dt: String::new(),
                value: "a<b & c>d".into(),
            }],
        };
        let xml = flat_to_xml(&f);
        assert_eq!(xml, "<usr><q>a&lt;b &amp; c&gt;d</q></usr>");
        assert_eq!(parse_flat(&xml).unwrap(), f);
    }

    #[test]
    fn nested_or_unusual_folders_are_not_flat() {
        assert!(parse_flat("<psc><Command>Publish</Command><Topic>a</Topic></psc>").is_some());
        assert!(parse_flat("<usr><group><a>1</a></group></usr>").is_none());
        assert!(parse_flat("<usr><a xsi:nil='true'></a></usr>").is_none());
        assert!(parse_flat("<usr><!-- c --></usr>").is_none());
        assert!(parse_flat("<usr><a>1</a>").is_none());
        assert!(parse_flat("not xml").is_none());
    }

    #[test]
    fn names() {
        assert_eq!(folder_name("  <usr><a>1</a></usr>"), "usr");
        assert_eq!(folder_name("<mqext/>"), "mqext");
        assert!(validate_name("Field", "my.prop_1").is_ok());
        assert!(validate_name("Field", "1abc").is_err());
        assert!(validate_name("Field", "a b").is_err());
        assert!(validate_name("Field", "").is_err());
    }

    #[test]
    fn utf16_folders_in_the_headers_byte_order() {
        let rfh = Rfh2 {
            name_value_ccsid: 1200,
            folders: vec![
                "<usr><a>é😀</a></usr>".into(),
                "<mcd><Msd>jms_text</Msd></mcd>".into(),
            ],
            ..Rfh2::new("MQSTR", 1208, 546)
        };
        for enc in [546, 273] {
            let bytes = build(&rfh, enc, 1208).unwrap();
            let (back, len) = parse(&bytes, enc, 1208).unwrap();
            assert_eq!(
                (back.folders.clone(), len),
                (rfh.folders.clone(), bytes.len())
            );
            // "<u" after the fixed part and the folder length.
            let first = &bytes[FIXED_LEN + 4..FIXED_LEN + 8];
            assert_eq!(first, if enc == 546 { b"<\0u\0" } else { b"\0<\0u" });
            assert!(bytes.len().is_multiple_of(4));
        }
        // UCS-2 has no characters beyond the BMP.
        let ucs2 = Rfh2 {
            name_value_ccsid: 13488,
            ..rfh
        };
        assert!(build(&ucs2, 546, 1208).is_err());
    }
}
