//! Chained MQ headers at the front of message data: the MQMD's Format names the first header,
//! each header's Format names what follows it, and the last one describes the body. Pure code.
//!
//! Supported: the dead-letter header (MQDEAD), RFH2 (MQHRF2), RFH version 1 (MQHRF), and the CICS
//! (MQCICS) and IMS (MQIMS) bridge headers, in any order and number.
//! Parsing stops at the first format it does not know; that is where the body starts.

use crate::dlh::{self, DLH_LEN, Dlh, MQFMT_DEAD_LETTER_HEADER};
use crate::ebcdic::Chars;
use crate::fixed::{self, CIH, Fixed, IIH};
use crate::rfh1::{self, MQFMT_RF_HEADER, Rfh1};
use crate::rfh2::{self, MQFMT_RF_HEADER_2, Rfh2};

/// More than this is not a real message.
const MAX_HEADERS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Header {
    Dlh(Dlh),
    Rfh2(Rfh2),
    Rfh1(Rfh1),
    /// A table-described header: CIH or IIH.
    Fixed(Fixed),
}

/// What a header (or the MQMD) says about the data after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Next {
    pub format: String,
    pub ccsid: i32,
    pub encoding: i32,
}

impl Header {
    /// The format name that announces this header.
    pub fn format_name(&self) -> &'static str {
        match self {
            Header::Dlh(_) => MQFMT_DEAD_LETTER_HEADER,
            Header::Rfh2(_) => MQFMT_RF_HEADER_2,
            Header::Rfh1(_) => MQFMT_RF_HEADER,
            Header::Fixed(f) => f.layout.format,
        }
    }

    pub fn next(&self) -> Next {
        let (format, ccsid, encoding) = match self {
            Header::Dlh(h) => (h.format.as_str(), h.ccsid, h.encoding),
            Header::Rfh2(h) => (h.format.as_str(), h.ccsid, h.encoding),
            Header::Rfh1(h) => (h.format.as_str(), h.ccsid, h.encoding),
            Header::Fixed(f) => (f.text("Format"), f.int("CodedCharSetId"), f.int("Encoding")),
        };
        Next {
            format: format.trim().to_string(),
            ccsid,
            encoding,
        }
    }

    pub fn set_next(&mut self, next: &Next) {
        let (format, ccsid, encoding) = match self {
            Header::Dlh(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            Header::Rfh2(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            Header::Rfh1(h) => (&mut h.format, &mut h.ccsid, &mut h.encoding),
            Header::Fixed(f) => {
                f.set_text("Format", &next.format);
                f.set_int("CodedCharSetId", next.ccsid);
                f.set_int("Encoding", next.encoding);
                return;
            }
        };
        *format = next.format.clone();
        *ccsid = next.ccsid;
        *encoding = next.encoding;
    }

    /// The header's bytes: integers in `encoding`, characters in `ccsid` (those of the structure
    /// before it; ASCII unless it is EBCDIC).
    pub fn build(&self, encoding: i32, ccsid: i32) -> Result<Vec<u8>, String> {
        match self {
            Header::Dlh(h) => dlh::build(h, encoding, ccsid),
            Header::Rfh2(h) => rfh2::build(h, encoding, ccsid),
            Header::Rfh1(h) => rfh1::build(h, encoding, ccsid),
            Header::Fixed(f) => fixed::build(f, encoding, ccsid),
        }
    }
}

/// The headers found at the front of some data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    pub headers: Vec<Header>,
    /// Where the body starts.
    pub body: usize,
    /// Why parsing stopped early: a header its format announced could not be read. The body
    /// then starts at that header's bytes.
    pub error: Option<String>,
    /// Headers whose StrucId shows a different character set (ASCII or EBCDIC) from the CCSID
    /// before them. They are read as they are, but Put writes them in that CCSID.
    pub notes: Vec<String>,
}

/// Follows the chain from `format`, `encoding` and `ccsid` (the MQMD's).
pub fn parse_chain(data: &[u8], format: &str, encoding: i32, ccsid: i32) -> Chain {
    let mut chain = Chain {
        headers: Vec::new(),
        body: 0,
        error: None,
        notes: Vec::new(),
    };
    let mut format = format.trim().to_string();
    let (mut encoding, mut ccsid) = (encoding, ccsid);
    while chain.headers.len() < MAX_HEADERS {
        let rest = &data[chain.body..];
        let parsed = match format.as_str() {
            MQFMT_DEAD_LETTER_HEADER => {
                dlh::parse(rest, encoding, ccsid).map(|h| (Header::Dlh(h), DLH_LEN))
            }
            MQFMT_RF_HEADER_2 => {
                rfh2::parse(rest, encoding, ccsid).map(|(h, len)| (Header::Rfh2(h), len))
            }
            MQFMT_RF_HEADER => {
                rfh1::parse(rest, encoding, ccsid).map(|(h, len)| (Header::Rfh1(h), len))
            }
            f if f == CIH.format || f == IIH.format => {
                let layout = if f == CIH.format { &CIH } else { &IIH };
                fixed::parse(layout, rest, encoding, ccsid).map(|h| {
                    let len = h.len();
                    (Header::Fixed(h), len)
                })
            }
            _ => break,
        };
        match parsed {
            Ok((header, len)) => {
                let labelled = Chars::for_ccsid(ccsid).is_ebcdic();
                let actual = rest.first().is_some_and(|&b| b >= 0x80);
                if labelled != actual {
                    let (is, says) = if actual {
                        ("EBCDIC", "an ASCII")
                    } else {
                        ("ASCII", "an EBCDIC")
                    };
                    chain.notes.push(format!(
                        "Header {} ({format}) is in {is}, but the CCSID before it ({ccsid}) is {says} code page; Put writes it in CCSID {ccsid}.",
                        chain.headers.len() + 1
                    ));
                }
                let next = header.next();
                format = next.format;
                encoding = next.encoding;
                ccsid = next.ccsid;
                chain.headers.push(header);
                chain.body += len;
            }
            Err(e) => {
                chain.error = Some(format!(
                    "Header {} ({format}) at byte {}: {e}",
                    chain.headers.len() + 1,
                    chain.body
                ));
                break;
            }
        }
    }
    chain
}

/// Builds the headers in order. Each header's format is set to name the header after it, so only
/// the last header's format (the body's) is taken as given. `md_encoding` and `md_ccsid` are the
/// MQMD's: the first header is written in them, each later one in what the header before says.
pub fn build_chain(headers: &[Header], md_encoding: i32, md_ccsid: i32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let (mut encoding, mut ccsid) = (md_encoding, md_ccsid);
    for (i, header) in headers.iter().enumerate() {
        let mut header = header.clone();
        if let Some(after) = headers.get(i + 1) {
            let next = Next {
                format: after.format_name().into(),
                ..header.next()
            };
            header.set_next(&next);
        }
        out.extend(
            header
                .build(encoding, ccsid)
                .map_err(|e| format!("Header {} ({}): {e}", i + 1, header.format_name()))?,
        );
        encoding = header.next().encoding;
        ccsid = header.next().ccsid;
    }
    Ok(out)
}

/// The header a file starts with, judged by its StrucId, for files saved without an MQMD.
pub fn sniff(data: &[u8]) -> Option<&'static str> {
    let head = data.get(..4)?;
    let ids: [(&[u8; 4], &'static str); 4] = [
        (b"DLH ", MQFMT_DEAD_LETTER_HEADER),
        (b"CIH ", CIH.format),
        (b"IIH ", IIH.format),
        (b"RFH ", MQFMT_RF_HEADER_2),
    ];
    let (_, format) = ids
        .into_iter()
        .find(|(id, _)| Chars::detect(head, id, crate::ebcdic::DEFAULT_EBCDIC).is_some())?;
    if format == MQFMT_RF_HEADER_2 && rfh1::version(data, crate::mqmd::MQENC_NATIVE) == Some(1) {
        return Some(MQFMT_RF_HEADER);
    }
    Some(format)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dlh() -> Dlh {
        Dlh {
            reason: 2053,
            dest_q: "APP.IN".into(),
            ..Dlh::new("MQHRF2", 1208, 273)
        }
    }

    fn rfh() -> Rfh2 {
        Rfh2 {
            folders: vec!["<usr><a>1</a></usr>".into()],
            ..Rfh2::new("MQSTR", 1208, 546)
        }
    }

    #[test]
    fn dlh_then_rfh2_then_body() {
        let headers = vec![Header::Dlh(dlh()), Header::Rfh2(rfh())];
        let mut data = build_chain(&headers, 546, 1208).unwrap();
        let body_at = data.len();
        data.extend_from_slice(b"body");
        let chain = parse_chain(&data, "MQDEAD", 546, 1208);
        assert_eq!(chain.error, None);
        assert_eq!(chain.headers, headers);
        assert_eq!(chain.body, body_at);
        assert_eq!(&data[chain.body..], b"body");
    }

    #[test]
    fn each_header_uses_the_encoding_before_it() {
        // MQMD little-endian; the DLH says what follows is big-endian (273).
        let headers = vec![Header::Dlh(dlh()), Header::Rfh2(rfh())];
        let data = build_chain(&headers, 546, 1208).unwrap();
        assert_eq!(&data[8..12], &2053i32.to_le_bytes());
        // RFH2 version, read big-endian.
        assert_eq!(&data[DLH_LEN + 4..DLH_LEN + 8], &2i32.to_be_bytes());
    }

    #[test]
    fn formats_are_linked_on_build() {
        // The DLH says MQSTR follows, but an RFH2 does: the build corrects it.
        let mut d = dlh();
        d.format = "MQSTR".into();
        let data = build_chain(&[Header::Dlh(d), Header::Rfh2(rfh())], 546, 1208).unwrap();
        let chain = parse_chain(&data, "MQDEAD", 546, 1208);
        assert_eq!(chain.headers.len(), 2);
        assert_eq!(chain.headers[0].next().format, "MQHRF2");
    }

    #[test]
    fn unknown_formats_end_the_chain_and_errors_are_kept() {
        let chain = parse_chain(b"plain text", "MQSTR", 546, 1208);
        assert!(chain.headers.is_empty() && chain.body == 0 && chain.error.is_none());

        let mut data = build_chain(&[Header::Dlh(dlh())], 546, 1208).unwrap();
        data.extend_from_slice(b"not an RFH2");
        let chain = parse_chain(&data, "MQDEAD", 546, 1208);
        assert_eq!(chain.headers.len(), 1);
        assert_eq!(chain.body, DLH_LEN);
        assert!(chain.error.unwrap().contains("Header 2 (MQHRF2)"));
    }

    #[test]
    fn every_kind_chains() {
        let mut cih = Fixed::new(&CIH, "", 1208, 546);
        cih.set_text("TransactionId", "TRN1");
        let headers = vec![
            Header::Dlh(dlh()),
            Header::Rfh1(Rfh1 {
                name_values: "MQPSCommand Publish".into(),
                ..Rfh1::new("", 1208, 546)
            }),
            Header::Rfh2(rfh()),
            Header::Fixed(Fixed::new(&IIH, "", 1208, 546)),
            Header::Fixed(cih),
        ];
        let mut data = build_chain(&headers, 546, 1208).unwrap();
        let body = data.len();
        data.extend_from_slice(b"commarea");
        let chain = parse_chain(&data, "MQDEAD", 546, 1208);
        assert_eq!(chain.error, None);
        assert_eq!(chain.body, body);
        let names: Vec<_> = chain.headers.iter().map(Header::format_name).collect();
        assert_eq!(names, ["MQDEAD", "MQHRF", "MQHRF2", "MQIMS", "MQCICS"]);
        assert!(matches!(&chain.headers[4], Header::Fixed(f) if f.text("TransactionId") == "TRN1"));
        // Built headers have their formats linked; the last one's (the body's) is kept.
        assert_eq!(chain.headers[1].next().format, "MQHRF2");
        assert_eq!(chain.headers[4].next().format, "");
    }

    #[test]
    fn ebcdic_chain_from_z_os() {
        // MQMD in CCSID 500, big-endian; each header says the next is also 500.
        let mut d = dlh();
        d.ccsid = 500;
        d.encoding = 785;
        let mut r = rfh();
        r.ccsid = 500;
        r.encoding = 785;
        let headers = vec![Header::Dlh(d), Header::Rfh2(r)];
        let data = build_chain(&headers, 785, 500).unwrap();
        assert_eq!(&data[..4], &[0xC4, 0xD3, 0xC8, 0x40]);
        assert_eq!(&data[DLH_LEN..DLH_LEN + 4], &[0xD9, 0xC6, 0xC8, 0x40]);
        let chain = parse_chain(&data, "MQDEAD", 785, 500);
        assert_eq!((chain.error, chain.notes.len()), (None, 0));
        assert_eq!(chain.headers, headers);
        assert_eq!(sniff(&data), Some("MQDEAD"));
    }

    #[test]
    fn mislabelled_headers_are_read_and_noted() {
        let data = build_chain(&[Header::Dlh(dlh())], 546, 500).unwrap();
        // Labelled UTF-8, but EBCDIC.
        let chain = parse_chain(&data, "MQDEAD", 546, 1208);
        assert_eq!(chain.headers.len(), 1);
        assert!(chain.notes[0].contains("is in EBCDIC"), "{:?}", chain.notes);
    }

    #[test]
    fn sniffing() {
        let v1 = rfh1::build(&Rfh1::new("", 1208, 546), 546, 1208).unwrap();
        assert_eq!(sniff(&v1), Some("MQHRF"));
        assert_eq!(sniff(b"CIH xxxx"), Some("MQCICS"));
        assert_eq!(sniff(b"IIH xxxx"), Some("MQIMS"));
        assert_eq!(sniff(b"RFH \0\0"), Some("MQHRF2"));
        assert_eq!(sniff(b"DLH "), Some("MQDEAD"));
        assert_eq!(sniff(b"DL"), None);
    }
}
