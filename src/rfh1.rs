//! The version 1 rules and formatting header (MQRFH, format MQHRF), used by the older
//! publish/subscribe broker and WebSphere MQ Integrator. Pure code, no MQ calls.
//!
//! Layout: StrucId "RFH ", Version 1, StrucLength, Encoding, CodedCharSetId, Format (8), Flags,
//! then a NameValueString of blank-separated names and values, padded to a multiple of 4.

use crate::ebcdic::{Chars, DEFAULT_EBCDIC};

pub const MQFMT_RF_HEADER: &str = "MQHRF";
const FIXED_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rfh1 {
    pub encoding: i32,
    pub ccsid: i32,
    pub format: String,
    pub flags: i32,
    /// e.g. `MQPSCommand Publish MQPSTopic Stock/IBM`.
    pub name_values: String,
}

impl Rfh1 {
    pub fn new(format: &str, ccsid: i32, encoding: i32) -> Self {
        Rfh1 {
            encoding,
            ccsid,
            format: format.into(),
            flags: 0,
            name_values: String::new(),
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

/// The version at bytes 4..8 of an RFH (ASCII or EBCDIC StrucId), read in `encoding`: tells RFH 1
/// from RFH 2.
pub fn version(data: &[u8], encoding: i32) -> Option<i32> {
    Chars::detect(data, b"RFH ", DEFAULT_EBCDIC)?;
    (data.len() >= 8).then(|| read_i32(data, 4, little_endian(encoding)))
}

/// Parses an RFH version 1 at the start of `data`. `encoding` and `ccsid` are those of the
/// structure before it; the name/value string is in that CCSID too. Returns it and its length.
pub fn parse(data: &[u8], encoding: i32, ccsid: i32) -> Result<(Rfh1, usize), String> {
    if data.len() < FIXED_LEN {
        return Err("Data is too short for an RFH header.".into());
    }
    let c = Chars::detect(data, b"RFH ", ccsid)
        .ok_or("Data does not start with an RFH header (StrucId 'RFH ').")?;
    let le = little_endian(encoding);
    let version = read_i32(data, 4, le);
    if version != 1 {
        return Err(format!(
            "The format says RFH version 1, but the header is version {version}."
        ));
    }
    let length = usize::try_from(read_i32(data, 8, le))
        .map_err(|_| "RFH StrucLength is negative.".to_string())?;
    if length < FIXED_LEN || length > data.len() {
        return Err(format!(
            "RFH StrucLength {length} does not fit the {} bytes of data.",
            data.len()
        ));
    }
    Ok((
        Rfh1 {
            encoding: read_i32(data, 12, le),
            ccsid: read_i32(data, 16, le),
            format: c.read(&data[20..28]),
            flags: read_i32(data, 28, le),
            name_values: c.read(&data[FIXED_LEN..length]).trim_start().to_string(),
        },
        length,
    ))
}

/// Builds the header: integers in `encoding`, characters (including the name/value string) in
/// `ccsid`, both those of the structure before it.
pub fn build(rfh: &Rfh1, encoding: i32, ccsid: i32) -> Result<Vec<u8>, String> {
    let c = Chars::for_ccsid(ccsid);
    let format = c.write("RFH data format", &rfh.format, 8)?;
    let le = little_endian(encoding);
    let text = rfh.name_values.trim();
    let mut values = if c.is_ebcdic() {
        c.bytes("RFH name/value string", text)?
    } else {
        // UTF-8 (or ASCII) as typed.
        text.as_bytes().to_vec()
    };
    while !values.len().is_multiple_of(4) {
        values.push(c.blank());
    }
    let length = FIXED_LEN + values.len();
    let int = |v: i32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let mut out = Vec::with_capacity(length);
    out.extend(c.struc_id(b"RFH "));
    out.extend(int(1));
    out.extend(int(
        i32::try_from(length).map_err(|_| "RFH is too large.".to_string())?
    ));
    out.extend(int(rfh.encoding));
    out.extend(int(rfh.ccsid));
    out.extend(format);
    out.extend(int(rfh.flags));
    out.extend(values);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Rfh1 {
        Rfh1 {
            name_values: "MQPSCommand Publish MQPSTopic Stock/IBM".into(),
            ..Rfh1::new("MQSTR", 1208, 546)
        }
    }

    #[test]
    fn round_trip_both_byte_orders() {
        for enc in [546, 273] {
            let bytes = build(&sample(), enc, 1208).unwrap();
            assert_eq!(bytes.len() % 4, 0);
            assert_eq!(version(&bytes, enc), Some(1));
            let (back, len) = parse(&bytes, enc, 1208).unwrap();
            assert_eq!(back, sample());
            assert_eq!(len, bytes.len());
        }
    }

    #[test]
    fn defaults_match_mq() {
        // MQ's default MQRFH: no name/value string.
        let theirs = libmqm_default::MQRFH_DEFAULT;
        let ours = Rfh1::new("", theirs.CodedCharSetId, theirs.Encoding);
        let bytes = build(&ours, 546, 1208).unwrap();
        // SAFETY: MQRFH is plain C data.
        let raw = unsafe {
            std::slice::from_raw_parts(
                (&theirs as *const libmqm_sys::MQRFH).cast::<u8>(),
                std::mem::size_of::<libmqm_sys::MQRFH>(),
            )
        };
        assert_eq!(bytes, raw);
    }

    #[test]
    fn ebcdic_round_trip() {
        let bytes = build(&sample(), 785, 37).unwrap();
        assert_eq!(&bytes[..4], &[0xD9, 0xC6, 0xC8, 0x40]);
        assert_eq!(bytes.last(), Some(&0x40));
        assert_eq!(version(&bytes, 785), Some(1));
        assert_eq!(parse(&bytes, 785, 37).unwrap().0, sample());
    }

    #[test]
    fn version_2_is_not_read_as_version_1() {
        let v2 =
            crate::rfh2::build(&crate::rfh2::Rfh2::new("MQSTR", 1208, 546), 546, 1208).unwrap();
        assert_eq!(version(&v2, 546), Some(2));
        assert!(parse(&v2, 546, 1208).unwrap_err().contains("version 2"));
    }
}
