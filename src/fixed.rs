//! Fixed-layout MQ headers described by a table of fields: the CICS bridge header (MQCIH) and the
//! IMS bridge header (MQIIH). One parser, builder and form serve both. Pure code, no MQ calls.
//!
//! Each layout starts with StrucId, Version and StrucLength, and has Encoding, CodedCharSetId and
//! Format fields describing what follows. Integers use the encoding of the structure before it.

use crate::ebcdic::Chars;

/// How a field is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Int,
    /// Blank-padded characters.
    Chars(usize),
    /// Bytes, edited as hex.
    Bytes(usize),
}

/// Named values offered for a field; any other value can still be typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choices {
    None,
    Int(&'static [(i32, &'static str)]),
    Text(&'static [(&'static str, &'static str)]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDef {
    /// The MQ field name, e.g. `LinkType`.
    pub name: &'static str,
    pub kind: Kind,
    /// The first structure version with this field.
    pub since: i32,
    pub choices: Choices,
    /// Reserved fields are kept but not shown.
    pub hidden: bool,
}

const fn int(name: &'static str) -> FieldDef {
    FieldDef {
        name,
        kind: Kind::Int,
        since: 1,
        choices: Choices::None,
        hidden: false,
    }
}
const fn int_of(name: &'static str, choices: &'static [(i32, &'static str)]) -> FieldDef {
    FieldDef {
        choices: Choices::Int(choices),
        ..int(name)
    }
}
const fn chars(name: &'static str, n: usize) -> FieldDef {
    FieldDef {
        kind: Kind::Chars(n),
        ..int(name)
    }
}
const fn chars_of(
    name: &'static str,
    n: usize,
    choices: &'static [(&'static str, &'static str)],
) -> FieldDef {
    FieldDef {
        kind: Kind::Chars(n),
        choices: Choices::Text(choices),
        ..int(name)
    }
}
const fn bytes(name: &'static str, n: usize) -> FieldDef {
    FieldDef {
        kind: Kind::Bytes(n),
        ..int(name)
    }
}
const fn reserved(name: &'static str, n: usize) -> FieldDef {
    FieldDef {
        kind: Kind::Chars(n),
        hidden: true,
        ..int(name)
    }
}
const fn v2(f: FieldDef) -> FieldDef {
    FieldDef { since: 2, ..f }
}

#[derive(Debug)]
pub struct Layout {
    /// The format name that announces this header, e.g. `MQCICS`.
    pub format: &'static str,
    pub title: &'static str,
    pub struc_id: &'static [u8; 4],
    /// Versions this app reads and writes.
    pub versions: &'static [i32],
    /// Fields after StrucId, starting with Version and StrucLength.
    pub fields: &'static [FieldDef],
    /// Default values, in field order, for a new header of the latest version.
    pub defaults: fn() -> Vec<Value>,
}

/// Layouts are the same when they announce the same format.
impl PartialEq for Layout {
    fn eq(&self, other: &Self) -> bool {
        self.format == other.format
    }
}

impl Eq for Layout {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i32),
    /// Characters, or hex digits for a bytes field.
    Text(String),
}

const UOW_CONTROLS: &[(i32, &str)] = &[
    (0x111, "Only (MQCUOWC_ONLY)"),
    (0x011, "First (MQCUOWC_FIRST)"),
    (0x010, "Middle (MQCUOWC_MIDDLE)"),
    (0x110, "Last (MQCUOWC_LAST)"),
    (0x100, "Commit (MQCUOWC_COMMIT)"),
    (0x1100, "Backout (MQCUOWC_BACKOUT)"),
    (0x10000, "Continue (MQCUOWC_CONTINUE)"),
];
const LINK_TYPES: &[(i32, &str)] = &[(1, "Program (DPL)"), (2, "Transaction (3270)")];
const GET_WAIT: &[(i32, &str)] = &[
    (-2, "Default (MQCGWI_DEFAULT)"),
    (-1, "Unlimited (MQWI_UNLIMITED)"),
];
const OUTPUT_LENGTH: &[(i32, &str)] = &[(-1, "As input (MQCODL_AS_INPUT)")];
const CONVERSATIONAL: &[(i32, &str)] = &[(0, "No"), (1, "Yes")];
const TASK_END: &[(i32, &str)] = &[
    (0, "No sync (MQCTES_NOSYNC)"),
    (0x100, "Commit (MQCTES_COMMIT)"),
    (0x1100, "Backout (MQCTES_BACKOUT)"),
    (0x10000, "End task (MQCTES_ENDTASK)"),
];
const ADS: &[(i32, &str)] = &[
    (0, "None"),
    (1, "Send"),
    (16, "Receive"),
    (256, "Message format"),
    (273, "Send, receive, message format"),
];
const FUNCTIONS: &[(&str, &str)] = &[("", "None"), ("BRMQ", "BRMQ"), ("ABND", "ABND")];
const START_CODES: &[(&str, &str)] = &[
    ("", "None"),
    ("S", "S (start)"),
    ("SD", "SD (start with data)"),
    ("TD", "TD (terminal input)"),
];

/// MQCIH, versions 1 (164 bytes) and 2 (180 bytes).
pub static CIH: Layout = Layout {
    format: "MQCICS",
    title: "CICS bridge header (MQCIH)",
    struc_id: b"CIH ",
    versions: &[1, 2],
    fields: &[
        int("Version"),
        int("StrucLength"),
        int("Encoding"),
        int("CodedCharSetId"),
        chars("Format", 8),
        int("Flags"),
        int("ReturnCode"),
        int("CompCode"),
        int("Reason"),
        int_of("UOWControl", UOW_CONTROLS),
        int_of("GetWaitInterval", GET_WAIT),
        int_of("LinkType", LINK_TYPES),
        int_of("OutputDataLength", OUTPUT_LENGTH),
        int("FacilityKeepTime"),
        int_of("ADSDescriptor", ADS),
        int_of("ConversationalTask", CONVERSATIONAL),
        int_of("TaskEndStatus", TASK_END),
        bytes("Facility", 8),
        chars_of("Function", 4, FUNCTIONS),
        chars("AbendCode", 4),
        chars("Authenticator", 8),
        reserved("Reserved1", 8),
        chars("ReplyToFormat", 8),
        chars("RemoteSysId", 4),
        chars("RemoteTransId", 4),
        chars("TransactionId", 4),
        chars("FacilityLike", 4),
        chars("AttentionId", 4),
        chars_of("StartCode", 4, START_CODES),
        chars("CancelCode", 4),
        chars("NextTransactionId", 4),
        reserved("Reserved2", 8),
        reserved("Reserved3", 8),
        v2(int("CursorPosition")),
        v2(int("ErrorOffset")),
        v2(int("InputItem")),
        v2(FieldDef {
            hidden: true,
            ..int("Reserved4")
        }),
    ],
    defaults: || {
        use Value::{Int as I, Text as T};
        let blank = || T(String::new());
        vec![
            I(2),
            I(180),
            I(crate::mqmd::MQENC_NATIVE),
            I(0),
            blank(), // Version..Format
            I(0),
            I(0),
            I(0),
            I(0), // Flags, ReturnCode, CompCode, Reason
            I(0x111),
            I(-2),
            I(1),
            I(-1), // UOWControl, GetWaitInterval, LinkType, OutputDataLength
            I(0),
            I(0),
            I(0),
            I(0), // FacilityKeepTime, ADSDescriptor, ConversationalTask, TaskEndStatus
            T("00".repeat(8)), // Facility
            blank(),
            blank(),
            blank(),
            blank(),
            blank(), // Function, AbendCode, Authenticator, Reserved1, ReplyToFormat
            blank(),
            blank(),
            blank(),
            blank(),
            blank(),
            blank(),
            blank(),
            blank(), // RemoteSysId..NextTransactionId
            blank(),
            blank(), // Reserved2, Reserved3
            I(0),
            I(0),
            I(0),
            I(0), // CursorPosition, ErrorOffset, InputItem, Reserved4
        ]
    },
};

const TRAN_STATES: &[(&str, &str)] = &[
    ("", "Not in conversation"),
    ("C", "In conversation"),
    ("A", "Architected"),
];
const COMMIT_MODES: &[(&str, &str)] = &[("0", "Commit then send"), ("1", "Send then commit")];
const SECURITY_SCOPES: &[(&str, &str)] = &[("C", "Check"), ("F", "Full")];

/// MQIIH, version 1 (84 bytes).
pub static IIH: Layout = Layout {
    format: "MQIMS",
    title: "IMS bridge header (MQIIH)",
    struc_id: b"IIH ",
    versions: &[1],
    fields: &[
        int("Version"),
        int("StrucLength"),
        int("Encoding"),
        int("CodedCharSetId"),
        chars("Format", 8),
        int("Flags"),
        chars("LTermOverride", 8),
        chars("MFSMapName", 8),
        chars("ReplyToFormat", 8),
        chars("Authenticator", 8),
        bytes("TranInstanceId", 16),
        chars_of("TranState", 1, TRAN_STATES),
        chars_of("CommitMode", 1, COMMIT_MODES),
        chars_of("SecurityScope", 1, SECURITY_SCOPES),
        reserved("Reserved", 1),
    ],
    defaults: || {
        use Value::{Int as I, Text as T};
        let blank = || T(String::new());
        vec![
            I(1),
            I(84),
            I(crate::mqmd::MQENC_NATIVE),
            I(0),
            blank(), // Version..Format
            I(0),
            blank(),
            blank(),
            blank(),
            blank(),            // Flags..Authenticator
            T("00".repeat(16)), // TranInstanceId
            blank(),
            T("0".into()),
            T("C".into()),
            blank(), // TranState, CommitMode, SecurityScope, Reserved
        ]
    },
};

/// A header of one of these layouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixed {
    pub layout: &'static Layout,
    /// One per field of the layout; fields after this version's end are kept but not written.
    pub values: Vec<Value>,
}

impl Fixed {
    /// A new header of the latest version describing data with this format, CCSID and encoding.
    pub fn new(layout: &'static Layout, format: &str, ccsid: i32, encoding: i32) -> Self {
        let mut f = Fixed {
            layout,
            values: (layout.defaults)(),
        };
        f.set_int("Encoding", encoding);
        f.set_int("CodedCharSetId", ccsid);
        f.set_text("Format", format);
        f
    }

    fn index(&self, name: &str) -> usize {
        self.layout
            .fields
            .iter()
            .position(|f| f.name == name)
            .unwrap_or_else(|| panic!("no field {name}"))
    }

    pub fn int(&self, name: &str) -> i32 {
        match &self.values[self.index(name)] {
            Value::Int(v) => *v,
            Value::Text(_) => 0,
        }
    }

    pub fn text(&self, name: &str) -> &str {
        match &self.values[self.index(name)] {
            Value::Text(s) => s,
            Value::Int(_) => "",
        }
    }

    pub fn set_int(&mut self, name: &str, v: i32) {
        let i = self.index(name);
        self.values[i] = Value::Int(v);
    }

    pub fn set_text(&mut self, name: &str, v: &str) {
        let i = self.index(name);
        self.values[i] = Value::Text(v.to_string());
    }

    /// Format, CodedCharSetId and Encoding of what follows, for editing in place. Every layout
    /// has Encoding, CodedCharSetId and Format as its third to fifth fields.
    pub fn next_mut(&mut self) -> (&mut String, &mut i32, &mut i32) {
        match &mut self.values[2..5] {
            [Value::Int(encoding), Value::Int(ccsid), Value::Text(format)] => {
                (format, ccsid, encoding)
            }
            _ => {
                unreachable!("layouts start Version, StrucLength, Encoding, CodedCharSetId, Format")
            }
        }
    }

    pub fn version(&self) -> i32 {
        self.int("Version")
    }

    /// The fields this header's version has.
    pub fn fields(&self) -> impl Iterator<Item = (usize, &'static FieldDef)> {
        let version = self.version();
        self.layout
            .fields
            .iter()
            .enumerate()
            .filter(move |(_, f)| f.since <= version)
    }

    /// The length of this version, in bytes.
    pub fn len(&self) -> usize {
        4 + self.fields().map(|(_, f)| field_len(f.kind)).sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        false
    }
}

fn field_len(kind: Kind) -> usize {
    match kind {
        Kind::Int => 4,
        Kind::Chars(n) | Kind::Bytes(n) => n,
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

/// Parses a header of `layout` at the start of `data`. `encoding` and `ccsid` are those of the
/// structure before it; the StrucId shows whether the characters are ASCII or EBCDIC.
pub fn parse(
    layout: &'static Layout,
    data: &[u8],
    encoding: i32,
    ccsid: i32,
) -> Result<Fixed, String> {
    let what = layout.title;
    if data.len() < 12 {
        return Err(format!("Data is too short for a {what}."));
    }
    let Some(c) = Chars::detect(data, layout.struc_id, ccsid) else {
        let id = String::from_utf8_lossy(layout.struc_id);
        return Err(format!(
            "Data does not start with a {what} (StrucId '{id}')."
        ));
    };
    let le = little_endian(encoding);
    let version = read_i32(data, 4, le);
    if !layout.versions.contains(&version) {
        return Err(format!("{what} version {version} is not supported."));
    }
    let mut f = Fixed {
        layout,
        values: (layout.defaults)(),
    };
    f.values[0] = Value::Int(version);
    let len = f.len();
    let declared = read_i32(data, 8, le);
    if usize::try_from(declared).ok() != Some(len) {
        return Err(format!(
            "{what} version {version} should be {len} bytes, but StrucLength is {declared}."
        ));
    }
    if data.len() < len {
        return Err(format!("Data is too short for a {what} ({len} bytes)."));
    }
    let mut at = 4;
    let fields: Vec<_> = f.fields().collect();
    for (i, def) in fields {
        let n = field_len(def.kind);
        let raw = &data[at..at + n];
        f.values[i] = match def.kind {
            Kind::Int => Value::Int(read_i32(data, at, le)),
            Kind::Chars(_) => Value::Text(c.read(raw)),
            Kind::Bytes(_) => Value::Text(crate::model::hex(raw)),
        };
        at += n;
    }
    Ok(f)
}

/// Builds the header: integers in `encoding`, characters in `ccsid` (those of the structure
/// before it). StrucLength is set from the version.
pub fn build(f: &Fixed, encoding: i32, ccsid: i32) -> Result<Vec<u8>, String> {
    let c = Chars::for_ccsid(ccsid);
    let what = f.layout.title;
    if !f.layout.versions.contains(&f.version()) {
        return Err(format!("{what} version {} is not supported.", f.version()));
    }
    let le = little_endian(encoding);
    let len = f.len();
    let mut out = Vec::with_capacity(len);
    out.extend(c.struc_id(f.layout.struc_id));
    for (i, def) in f.fields() {
        let value = &f.values[i];
        match (def.kind, value) {
            (Kind::Int, Value::Int(v)) => {
                let v = if def.name == "StrucLength" {
                    len as i32
                } else {
                    *v
                };
                out.extend_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
            }
            (Kind::Chars(n), Value::Text(s)) => {
                out.extend(c.write(&format!("{what} {}", def.name), s, n)?)
            }
            (Kind::Bytes(n), Value::Text(s)) => {
                let name = format!("{what} {}", def.name);
                out.extend_from_slice(&parse_hex_bytes(&name, s, n)?);
            }
            _ => return Err(format!("{what} {} has the wrong kind of value.", def.name)),
        }
    }
    debug_assert_eq!(out.len(), len);
    Ok(out)
}

/// Exactly `n` bytes from hex, padded with zeros on the right.
fn parse_hex_bytes(name: &str, text: &str, n: usize) -> Result<Vec<u8>, String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() % 2 == 1 {
        return Err(format!("{name} needs an even number of hex digits."));
    }
    if digits.len() > n * 2 {
        return Err(format!("{name} is longer than {n} bytes."));
    }
    let mut out = vec![0u8; n];
    for (i, pair) in digits.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair).map_err(|_| format!("{name} must be hex digits."))?;
        out[i] = u8::from_str_radix(pair, 16)
            .map_err(|_| format!("{name} must be hex digits 0-9 and A-F."))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of an MQ C structure.
    fn struct_bytes<T>(s: &T) -> Vec<u8> {
        // SAFETY: MQ structures are plain C data with no padding between fields.
        unsafe {
            std::slice::from_raw_parts((s as *const T).cast::<u8>(), std::mem::size_of::<T>())
        }
        .to_vec()
    }

    /// Each field's offset, as this layout computes it.
    fn offsets(layout: &'static Layout) -> Vec<(&'static str, usize)> {
        let mut at = 4;
        layout
            .fields
            .iter()
            .map(|f| {
                let o = (f.name, at);
                at += field_len(f.kind);
                o
            })
            .collect()
    }

    macro_rules! check_offsets {
        ($layout:expr, $ty:ty, [$($field:ident),* $(,)?]) => {{
            let ours = offsets($layout);
            let theirs = [$((stringify!($field), std::mem::offset_of!($ty, $field))),*];
            assert_eq!(ours.as_slice(), &theirs[1..], "offsets of {}", stringify!($ty));
        }};
    }

    #[test]
    fn layouts_match_the_mq_c_structures() {
        check_offsets!(
            &CIH,
            libmqm_sys::MQCIH,
            [
                StrucId,
                Version,
                StrucLength,
                Encoding,
                CodedCharSetId,
                Format,
                Flags,
                ReturnCode,
                CompCode,
                Reason,
                UOWControl,
                GetWaitInterval,
                LinkType,
                OutputDataLength,
                FacilityKeepTime,
                ADSDescriptor,
                ConversationalTask,
                TaskEndStatus,
                Facility,
                Function,
                AbendCode,
                Authenticator,
                Reserved1,
                ReplyToFormat,
                RemoteSysId,
                RemoteTransId,
                TransactionId,
                FacilityLike,
                AttentionId,
                StartCode,
                CancelCode,
                NextTransactionId,
                Reserved2,
                Reserved3,
                CursorPosition,
                ErrorOffset,
                InputItem,
                Reserved4,
            ]
        );
        check_offsets!(
            &IIH,
            libmqm_sys::MQIIH,
            [
                StrucId,
                Version,
                StrucLength,
                Encoding,
                CodedCharSetId,
                Format,
                Flags,
                LTermOverride,
                MFSMapName,
                ReplyToFormat,
                Authenticator,
                TranInstanceId,
                TranState,
                CommitMode,
                SecurityScope,
                Reserved,
            ]
        );
        assert_eq!(
            Fixed::new(&CIH, "", 0, 546).len(),
            std::mem::size_of::<libmqm_sys::MQCIH>()
        );
        assert_eq!(
            Fixed::new(&IIH, "", 0, 546).len(),
            std::mem::size_of::<libmqm_sys::MQIIH>()
        );
    }

    #[test]
    fn defaults_match_mq() {
        let ours = build(&Fixed::new(&CIH, "", 0, 0), 546, 1208).unwrap();
        assert_eq!(ours, struct_bytes(&libmqm_default::MQCIH_DEFAULT));
        let ours = build(&Fixed::new(&IIH, "", 0, 546), 546, 1208).unwrap();
        let mut theirs = struct_bytes(&libmqm_default::MQIIH_DEFAULT);
        // MQ's default encoding and format for IIH differ from a new header's: compare the rest.
        theirs[12..16].copy_from_slice(&546i32.to_le_bytes());
        theirs[20..28].copy_from_slice(b"        ");
        assert_eq!(ours, theirs);
    }

    #[test]
    fn round_trip_both_byte_orders_and_versions() {
        let mut cih = Fixed::new(&CIH, "", 1208, 273);
        cih.set_text("TransactionId", "ABCD");
        cih.set_int("LinkType", 2);
        cih.set_text("Facility", "0102030405060708");
        for enc in [546, 273] {
            let bytes = build(&cih, enc, 1208).unwrap();
            assert_eq!(bytes.len(), 180);
            assert_eq!(parse(&CIH, &bytes, enc, 1208).unwrap(), cih);
        }
        cih.set_int("Version", 1);
        let v1 = build(&cih, 546, 1208).unwrap();
        assert_eq!(v1.len(), 164);
        assert_eq!(&v1[8..12], &164i32.to_le_bytes());
        let back = parse(&CIH, &v1, 546, 1208).unwrap();
        assert_eq!(back.version(), 1);
        assert_eq!(back.text("TransactionId"), "ABCD");
    }

    #[test]
    fn next_fields_are_where_next_mut_expects() {
        for layout in [&CIH, &IIH] {
            let names: Vec<_> = layout.fields[..5].iter().map(|f| f.name).collect();
            assert_eq!(
                names,
                [
                    "Version",
                    "StrucLength",
                    "Encoding",
                    "CodedCharSetId",
                    "Format"
                ]
            );
            assert_eq!((layout.defaults)().len(), layout.fields.len());
            let mut f = Fixed::new(layout, "MQSTR", 819, 273);
            let (format, ccsid, encoding) = f.next_mut();
            assert_eq!((format.as_str(), *ccsid, *encoding), ("MQSTR", 819, 273));
        }
    }

    #[test]
    fn ebcdic_round_trip() {
        let mut cih = Fixed::new(&CIH, "", 37, 785);
        cih.set_text("TransactionId", "PAY1");
        cih.set_text("Function", "BRMQ");
        let bytes = build(&cih, 785, 37).unwrap();
        assert_eq!(&bytes[..4], &[0xC3, 0xC9, 0xC8, 0x40]);
        assert_eq!(parse(&CIH, &bytes, 785, 37).unwrap(), cih);
        // Facility is binary: the same bytes either way.
        assert_eq!(&bytes[76..84], &[0; 8]);
        let iih = Fixed::new(&IIH, "MQIMSVS", 500, 785);
        let bytes = build(&iih, 785, 500).unwrap();
        // CommitMode '0' is 0xF0 in EBCDIC.
        assert_eq!(bytes[81], 0xF0);
        assert_eq!(parse(&IIH, &bytes, 785, 500).unwrap(), iih);
    }

    #[test]
    fn bad_headers() {
        let bytes = build(&Fixed::new(&IIH, "MQIMSVS", 1208, 546), 546, 1208).unwrap();
        let mut b = bytes.clone();
        b[0..4].copy_from_slice(b"XXXX");
        assert!(parse(&IIH, &b, 546, 1208).unwrap_err().contains("StrucId"));
        let mut b = bytes.clone();
        b[4] = 3;
        assert!(
            parse(&IIH, &b, 546, 1208)
                .unwrap_err()
                .contains("version 3")
        );
        let mut b = bytes.clone();
        b[8] = 80;
        assert!(
            parse(&IIH, &b, 546, 1208)
                .unwrap_err()
                .contains("StrucLength")
        );
        assert!(
            parse(&IIH, &bytes[..40], 546, 1208)
                .unwrap_err()
                .contains("too short")
        );
        let mut f = Fixed::new(&IIH, "", 0, 546);
        f.set_text("LTermOverride", "TOOLONGNAME");
        assert!(build(&f, 546, 1208).unwrap_err().contains("LTermOverride"));
        f.set_text("LTermOverride", "");
        f.set_text("TranInstanceId", "XYZ");
        assert!(build(&f, 546, 1208).is_err());
    }
}
