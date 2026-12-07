//! An editable message descriptor (MQMD version 1 fields), with MQ's defaults and the checks MQ
//! would otherwise fail on. Conversion to and from the MQ structure is in `mq::session`.

use crate::model::{format_put_timestamp, hex};

pub const MQMT_REQUEST: i32 = 1;
pub const MQMT_REPLY: i32 = 2;
pub const MQMT_REPORT: i32 = 4;
pub const MQMT_DATAGRAM: i32 = 8;

pub const MQPER_NOT_PERSISTENT: i32 = 0;
pub const MQPER_PERSISTENT: i32 = 1;
pub const MQPER_PERSISTENCE_AS_Q_DEF: i32 = 2;

pub const MQPRI_PRIORITY_AS_Q_DEF: i32 = -1;
pub const MQEI_UNLIMITED: i32 = -1;
/// Native encoding on the platforms this app runs on (little-endian integers, IEEE floats).
pub const MQENC_NATIVE: i32 = 546;
pub const CCSID_UTF8: i32 = 1208;
/// OriginalLength when it is not set.
pub const MQOL_UNDEFINED: i32 = -1;

/// Message flags (MQMD version 2), each with a checkbox in the editor.
pub const MSG_FLAGS: [(i32, &str); 5] = [
    (0x01, "Segmentation allowed"),
    (0x02, "Segment"),
    (0x04, "Last segment"),
    (0x08, "Message in group"),
    (0x10, "Last message in group"),
];

/// Report options with a checkbox in the editor. Other bits are kept as they are.
pub const REPORT_FLAGS: [(i32, &str); 8] = [
    (0x0000_0100, "COA"),
    (0x0000_0800, "COD"),
    (0x0100_0000, "Exception"),
    (0x0020_0000, "Expiration"),
    (0x0000_0001, "PAN"),
    (0x0000_0002, "NAN"),
    (0x0000_0080, "Pass MsgId"),
    (0x0000_0040, "Pass CorrelId"),
];

pub const MSG_TYPES: [(i32, &str); 4] = [
    (MQMT_DATAGRAM, "Datagram"),
    (MQMT_REQUEST, "Request"),
    (MQMT_REPLY, "Reply"),
    (MQMT_REPORT, "Report"),
];

pub const PERSISTENCE: [(i32, &str); 3] = [
    (MQPER_PERSISTENCE_AS_Q_DEF, "As queue default"),
    (MQPER_PERSISTENT, "Persistent"),
    (MQPER_NOT_PERSISTENT, "Not persistent"),
];

/// Formats offered in the editor; any 8-character name can be typed.
pub const COMMON_FORMATS: [&str; 5] = ["MQSTR", "", "MQHRF2", "MQDEAD", "MQCICS"];

/// Which context fields a put sets from the editor; the rest MQ fills in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PutContext {
    /// MQ sets all context fields (MQPMO_DEFAULT_CONTEXT).
    #[default]
    Default,
    /// The editor's UserIdentifier, AccountingToken and ApplIdentityData are used
    /// (needs `+setid` authority).
    SetIdentity,
    /// All context fields come from the editor, including PutApplName, PutDate and PutTime
    /// (needs `+setall` authority).
    SetAll,
}

pub const PUT_CONTEXTS: [(PutContext, &str); 3] = [
    (PutContext::Default, "Default (set by MQ)"),
    (PutContext::SetIdentity, "Set identity context"),
    (PutContext::SetAll, "Set all context"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mqmd {
    pub report: i32,
    pub msg_type: i32,
    pub expiry: i32,
    pub feedback: i32,
    pub encoding: i32,
    pub ccsid: i32,
    pub format: String,
    pub priority: i32,
    pub persistence: i32,
    pub msg_id: [u8; 24],
    pub correl_id: [u8; 24],
    pub backout_count: i32,
    pub reply_to_q: String,
    pub reply_to_qmgr: String,
    pub user_id: String,
    pub accounting_token: [u8; 32],
    pub appl_identity_data: String,
    pub put_appl_type: i32,
    pub put_appl_name: String,
    pub put_date: String,
    pub put_time: String,
    pub appl_origin_data: String,
    // Version 2 fields: groups and segments.
    pub group_id: [u8; 24],
    pub msg_seq_number: i32,
    pub offset: i32,
    pub msg_flags: i32,
    pub original_length: i32,
}

impl Default for Mqmd {
    /// MQ's default MQMD, except for text in UTF-8: format MQSTR and CCSID 1208.
    fn default() -> Self {
        Mqmd {
            report: 0,
            msg_type: MQMT_DATAGRAM,
            expiry: MQEI_UNLIMITED,
            feedback: 0,
            encoding: MQENC_NATIVE,
            ccsid: CCSID_UTF8,
            format: "MQSTR".into(),
            priority: MQPRI_PRIORITY_AS_Q_DEF,
            persistence: MQPER_PERSISTENCE_AS_Q_DEF,
            msg_id: [0; 24],
            correl_id: [0; 24],
            backout_count: 0,
            reply_to_q: String::new(),
            reply_to_qmgr: String::new(),
            user_id: String::new(),
            accounting_token: [0; 32],
            appl_identity_data: String::new(),
            put_appl_type: 0,
            put_appl_name: String::new(),
            put_date: String::new(),
            put_time: String::new(),
            appl_origin_data: String::new(),
            group_id: [0; 24],
            msg_seq_number: 1,
            offset: 0,
            msg_flags: 0,
            original_length: MQOL_UNDEFINED,
        }
    }
}

/// The character fields and their MQ lengths, for validation and conversion.
pub const CHAR_FIELDS: [(&str, usize); 9] = [
    ("Format", 8),
    ("ReplyToQ", 48),
    ("ReplyToQMgr", 48),
    ("UserIdentifier", 12),
    ("ApplIdentityData", 32),
    ("PutApplName", 28),
    ("PutDate", 8),
    ("PutTime", 8),
    ("ApplOriginData", 4),
];

impl Mqmd {
    fn char_values(&self) -> [&str; 9] {
        [
            &self.format,
            &self.reply_to_q,
            &self.reply_to_qmgr,
            &self.user_id,
            &self.appl_identity_data,
            &self.put_appl_name,
            &self.put_date,
            &self.put_time,
            &self.appl_origin_data,
        ]
    }

    /// Checks what MQ would reject, returning a message for the user.
    pub fn validate(&self) -> Result<(), String> {
        for ((name, max), value) in CHAR_FIELDS.iter().zip(self.char_values()) {
            if !value.is_ascii() {
                return Err(format!("{name} must use ASCII characters only."));
            }
            if value.len() > *max {
                return Err(format!("{name} is longer than {max} characters."));
            }
        }
        if !(-1..=9).contains(&self.priority) {
            return Err("Priority must be 0 to 9, or -1 for the queue default.".into());
        }
        if !(0..=2).contains(&self.persistence) {
            return Err("Persistence must be 0, 1 or 2.".into());
        }
        if self.expiry == 0 || self.expiry < -1 {
            return Err(
                "Expiry must be a positive number of tenths of a second, or -1 for unlimited."
                    .into(),
            );
        }
        if self.msg_type < 1 {
            return Err("Message type must be positive.".into());
        }
        if self.msg_seq_number < 1 {
            return Err("MsgSeqNumber must be 1 or more.".into());
        }
        if self.offset < 0 {
            return Err("Offset must be 0 or more.".into());
        }
        if self.original_length < -1 {
            return Err("OriginalLength must be 0 or more, or -1 when not set.".into());
        }
        Ok(())
    }

    pub fn msg_id_hex(&self) -> String {
        hex(&self.msg_id)
    }

    pub fn correl_id_hex(&self) -> String {
        hex(&self.correl_id)
    }

    /// `YYYY-MM-DD HH:MM:SS.hh` (GMT, as MQ records it).
    pub fn put_timestamp(&self) -> String {
        format_put_timestamp(&self.put_date, &self.put_time)
    }

    pub fn persistence_text(&self) -> &'static str {
        match self.persistence {
            MQPER_NOT_PERSISTENT => "No",
            MQPER_PERSISTENT => "Yes",
            _ => "?",
        }
    }

    pub fn group_id_hex(&self) -> String {
        hex(&self.group_id)
    }

    pub fn has_msg_flag(&self, flag: i32) -> bool {
        self.msg_flags & flag == flag
    }

    pub fn set_msg_flag(&mut self, flag: i32, on: bool) {
        if on {
            self.msg_flags |= flag;
        } else {
            self.msg_flags &= !flag;
        }
    }

    pub fn has_report(&self, flag: i32) -> bool {
        self.report & flag == flag
    }

    pub fn set_report(&mut self, flag: i32, on: bool) {
        if on {
            self.report |= flag;
        } else {
            self.report &= !flag;
        }
    }
}

/// Parses an identifier typed as hex. Spaces are ignored, and a short value is padded with zero
/// bytes on the right, as rfhutil does. Empty gives all zeros.
pub fn parse_hex_id<const N: usize>(name: &str, text: &str) -> Result<[u8; N], String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() % 2 == 1 {
        return Err(format!("{name} needs an even number of hex digits."));
    }
    if digits.len() > N * 2 {
        return Err(format!(
            "{name} is longer than {N} bytes ({} hex digits).",
            N * 2
        ));
    }
    let mut id = [0u8; N];
    for (i, pair) in digits.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair).map_err(|_| format!("{name} must be hex digits."))?;
        id[i] = u8::from_str_radix(pair, 16)
            .map_err(|_| format!("{name} must be hex digits 0-9 and A-F."))?;
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let md = Mqmd::default();
        assert!(md.validate().is_ok());
        assert_eq!(
            (md.msg_type, md.expiry, md.priority, md.persistence),
            (8, -1, -1, 2)
        );
    }

    #[test]
    fn validation_catches_lengths_and_ranges() {
        let bad = |f: fn(&mut Mqmd)| {
            let mut md = Mqmd::default();
            f(&mut md);
            md.validate().unwrap_err()
        };
        assert!(bad(|m| m.format = "TOOLONGFMT".into()).contains("Format"));
        assert!(bad(|m| m.user_id = "u".repeat(13)).contains("UserIdentifier"));
        assert!(bad(|m| m.reply_to_q = "é".into()).contains("ASCII"));
        assert!(bad(|m| m.priority = 10).contains("Priority"));
        assert!(bad(|m| m.persistence = 3).contains("Persistence"));
        assert!(bad(|m| m.expiry = 0).contains("Expiry"));
        assert!(bad(|m| m.msg_type = 0).contains("type"));
        assert!(bad(|m| m.msg_seq_number = 0).contains("MsgSeqNumber"));
        assert!(bad(|m| m.offset = -1).contains("Offset"));
        assert!(bad(|m| m.original_length = -2).contains("OriginalLength"));
        let md = Mqmd {
            format: "MQHRF2".into(),
            expiry: 600,
            priority: 9,
            ..Mqmd::default()
        };
        assert!(md.validate().is_ok());
    }

    #[test]
    fn report_flags_keep_other_bits() {
        let mut md = Mqmd {
            report: 0x1000_0000,
            ..Mqmd::default()
        };
        md.set_report(0x100, true);
        assert!(md.has_report(0x100));
        md.set_report(0x100, false);
        assert_eq!(md.report, 0x1000_0000);
    }

    #[test]
    fn msg_flags() {
        let mut md = Mqmd::default();
        md.set_msg_flag(0x08, true);
        md.set_msg_flag(0x10, true);
        assert!(md.has_msg_flag(0x08) && md.has_msg_flag(0x10));
        md.set_msg_flag(0x08, false);
        assert_eq!(md.msg_flags, 0x10);
    }

    #[test]
    fn hex_ids() {
        let id: [u8; 24] = parse_hex_id("MsgId", "414D51 20").unwrap();
        assert_eq!(&id[..4], b"AMQ ");
        assert!(id[4..].iter().all(|&b| b == 0));
        assert_eq!(parse_hex_id::<24>("MsgId", "").unwrap(), [0; 24]);
        assert!(
            parse_hex_id::<24>("MsgId", "ABC")
                .unwrap_err()
                .contains("even")
        );
        assert!(
            parse_hex_id::<24>("MsgId", "ZZ")
                .unwrap_err()
                .contains("hex")
        );
        assert!(
            parse_hex_id::<2>("Id", "0102030405")
                .unwrap_err()
                .contains("longer")
        );
        let full = "AB".repeat(24);
        assert_eq!(parse_hex_id::<24>("MsgId", &full).unwrap(), [0xAB; 24]);
    }
}
