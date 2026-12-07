//! The dead-letter header (MQDLH): parse and build. Pure code, no MQ calls.
//!
//! Layout (172 bytes, version 1): StrucId "DLH ", Version, Reason, DestQName (48),
//! DestQMgrName (48), Encoding, CodedCharSetId, Format (8), PutApplType, PutApplName (28),
//! PutDate (8), PutTime (8). Integers use the encoding of the structure before it; Encoding,
//! CodedCharSetId and Format describe what follows.

use crate::ebcdic::Chars;

pub const MQFMT_DEAD_LETTER_HEADER: &str = "MQDEAD";
pub const DLH_LEN: usize = 172;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dlh {
    /// Why the message was put on the dead-letter queue: an MQRC_* or MQFB_* value.
    pub reason: i32,
    pub dest_q: String,
    pub dest_qmgr: String,
    pub encoding: i32,
    pub ccsid: i32,
    pub format: String,
    pub put_appl_type: i32,
    pub put_appl_name: String,
    pub put_date: String,
    pub put_time: String,
}

impl Dlh {
    /// A header for data with this format, CCSID and encoding, with no reason or destination yet.
    pub fn new(format: &str, ccsid: i32, encoding: i32) -> Self {
        Dlh {
            reason: 0,
            dest_q: String::new(),
            dest_qmgr: String::new(),
            encoding,
            ccsid,
            format: format.into(),
            put_appl_type: 0,
            put_appl_name: String::new(),
            put_date: String::new(),
            put_time: String::new(),
        }
    }
}

fn little_endian(encoding: i32) -> bool {
    encoding & 0x0F != 1
}

fn read_i32(data: &[u8], at: usize, le: bool) -> i32 {
    let b: [u8; 4] = data[at..at + 4].try_into().expect("4 bytes");
    if le {
        i32::from_le_bytes(b)
    } else {
        i32::from_be_bytes(b)
    }
}

/// Parses a DLH at the start of `data`. `encoding` and `ccsid` are those of the structure before
/// it; its characters are ASCII or EBCDIC as its StrucId shows.
pub fn parse(data: &[u8], encoding: i32, ccsid: i32) -> Result<Dlh, String> {
    if data.len() < DLH_LEN {
        return Err("Data is too short for a dead-letter header.".into());
    }
    let c = Chars::detect(data, b"DLH ", ccsid)
        .ok_or("Data does not start with a dead-letter header (StrucId 'DLH ').")?;
    let le = little_endian(encoding);
    let version = read_i32(data, 4, le);
    if version != 1 {
        return Err(format!(
            "Dead-letter header version {version} is not supported (only version 1)."
        ));
    }
    Ok(Dlh {
        reason: read_i32(data, 8, le),
        dest_q: c.read(&data[12..60]),
        dest_qmgr: c.read(&data[60..108]),
        encoding: read_i32(data, 108, le),
        ccsid: read_i32(data, 112, le),
        format: c.read(&data[116..124]),
        put_appl_type: read_i32(data, 124, le),
        put_appl_name: c.read(&data[128..156]),
        put_date: c.read(&data[156..164]),
        put_time: c.read(&data[164..172]),
    })
}

/// Builds the header bytes: integers in `encoding`, characters in `ccsid` (those of the
/// structure before it).
pub fn build(dlh: &Dlh, encoding: i32, ccsid: i32) -> Result<Vec<u8>, String> {
    let c = Chars::for_ccsid(ccsid);
    let le = little_endian(encoding);
    let int = |v: i32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let text = |name: &str, s: &str, n| c.write(&format!("Dead-letter header {name}"), s, n);
    let mut out = Vec::with_capacity(DLH_LEN);
    out.extend(c.struc_id(b"DLH "));
    out.extend(int(1));
    out.extend(int(dlh.reason));
    out.extend(text("DestQName", &dlh.dest_q, 48)?);
    out.extend(text("DestQMgrName", &dlh.dest_qmgr, 48)?);
    out.extend(int(dlh.encoding));
    out.extend(int(dlh.ccsid));
    out.extend(text("Format", &dlh.format, 8)?);
    out.extend(int(dlh.put_appl_type));
    out.extend(text("PutApplName", &dlh.put_appl_name, 28)?);
    out.extend(text("PutDate", &dlh.put_date, 8)?);
    out.extend(text("PutTime", &dlh.put_time, 8)?);
    debug_assert_eq!(out.len(), DLH_LEN);
    Ok(out)
}

/// Reasons commonly found in dead-letter headers.
pub const REASONS: [(i32, &str); 22] = [
    (2001, "MQRC_ALIAS_BASE_Q_TYPE_ERROR"),
    (2030, "MQRC_MSG_TOO_BIG_FOR_Q"),
    (2031, "MQRC_MSG_TOO_BIG_FOR_Q_MGR"),
    (2035, "MQRC_NOT_AUTHORIZED"),
    (2048, "MQRC_PERSISTENT_NOT_ALLOWED"),
    (2051, "MQRC_PUT_INHIBITED"),
    (2052, "MQRC_Q_DELETED"),
    (2053, "MQRC_Q_FULL"),
    (2056, "MQRC_Q_SPACE_NOT_AVAILABLE"),
    (2057, "MQRC_Q_TYPE_ERROR"),
    (2082, "MQRC_UNKNOWN_ALIAS_BASE_Q"),
    (2085, "MQRC_UNKNOWN_OBJECT_NAME"),
    (2087, "MQRC_UNKNOWN_REMOTE_Q_MGR"),
    (2110, "MQRC_FORMAT_ERROR"),
    (2189, "MQRC_CLUSTER_RESOLUTION_ERROR"),
    (2196, "MQRC_UNKNOWN_XMIT_Q"),
    (2197, "MQRC_UNKNOWN_DEF_XMIT_Q"),
    (2198, "MQRC_DEF_XMIT_Q_TYPE_ERROR"),
    (2199, "MQRC_DEF_XMIT_Q_USAGE_ERROR"),
    (258, "MQFB_EXPIRATION"),
    (265, "MQFB_APPL_CANNOT_BE_STARTED"),
    (266, "MQFB_TM_ERROR"),
];

/// The name of a reason code, or "" when it is not in [`REASONS`].
pub fn reason_name(reason: i32) -> &'static str {
    REASONS
        .iter()
        .find(|(r, _)| *r == reason)
        .map_or("", |(_, n)| n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Dlh {
        Dlh {
            reason: 2053,
            dest_q: "APP.IN".into(),
            dest_qmgr: "QM1".into(),
            put_appl_type: 6,
            put_appl_name: "amqrmppa".into(),
            put_date: "20261207".into(),
            put_time: "09301500".into(),
            ..Dlh::new("MQSTR", 1208, 546)
        }
    }

    #[test]
    fn round_trip_both_byte_orders() {
        for enc in [546, 273] {
            let bytes = build(&sample(), enc, 1208).unwrap();
            assert_eq!(bytes.len(), DLH_LEN);
            assert_eq!(parse(&bytes, enc, 1208).unwrap(), sample());
        }
        let le = build(&sample(), 546, 1208).unwrap();
        assert_eq!(&le[8..12], &2053i32.to_le_bytes());
        let be = build(&sample(), 273, 1208).unwrap();
        assert_eq!(&be[8..12], &2053i32.to_be_bytes());
    }

    #[test]
    fn ebcdic_round_trip() {
        let bytes = build(&sample(), 785, 500).unwrap();
        assert_eq!(&bytes[0..4], &[0xC4, 0xD3, 0xC8, 0x40]);
        // "MQSTR" then EBCDIC blanks.
        assert_eq!(
            &bytes[116..124],
            &[0xD4, 0xD8, 0xE2, 0xE3, 0xD9, 0x40, 0x40, 0x40]
        );
        assert_eq!(parse(&bytes, 785, 500).unwrap(), sample());
        // Labelled with an ASCII CCSID, it is still read (as CCSID 500).
        assert_eq!(parse(&bytes, 785, 1208).unwrap(), sample());
    }

    #[test]
    fn bad_headers() {
        assert!(parse(b"DLH ", 546, 1208).unwrap_err().contains("short"));
        let mut bytes = build(&sample(), 546, 1208).unwrap();
        bytes[0] = b'X';
        assert!(parse(&bytes, 546, 1208).unwrap_err().contains("StrucId"));
        let mut bytes = build(&sample(), 546, 1208).unwrap();
        bytes[4] = 2;
        assert!(parse(&bytes, 546, 1208).unwrap_err().contains("version"));
        let long = Dlh {
            dest_q: "Q".repeat(49),
            ..sample()
        };
        assert!(build(&long, 546, 1208).unwrap_err().contains("DestQName"));
        let accented = Dlh {
            dest_q: "QUEUE.É".into(),
            ..sample()
        };
        assert!(build(&accented, 546, 1208).unwrap_err().contains("ASCII"));
        // EBCDIC 500 has É.
        assert!(build(&accented, 546, 500).is_ok());
    }

    #[test]
    fn reason_names() {
        assert_eq!(reason_name(2053), "MQRC_Q_FULL");
        assert_eq!(reason_name(1), "");
    }
}
