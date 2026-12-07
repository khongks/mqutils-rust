//! Plain data passed between the MQ worker and the UI, and the pure functions that format it.
//! Nothing here calls MQ, so it is all unit-testable.

use serde::{Deserialize, Serialize};

use crate::mqmd::{Mqmd, PutContext};
use crate::props::{PropValue, Property};

/// Most bytes of a message body the app keeps in memory for display.
pub const MAX_KEEP: usize = 1024 * 1024;
/// Characters of a body shown in the browse table.
pub const PREVIEW_CHARS: usize = 80;

/// How to reach a queue manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectMode {
    /// Client connection built from channel, host and port (an MQSERVER string).
    Client {
        channel: String,
        host: String,
        port: u16,
    },
    /// Client connection using a CCDT, e.g. `file:///path/ccdt.json`.
    Ccdt { url: String },
    /// Server bindings to a local queue manager.
    Bindings,
}

/// Cipher used when TLS is turned on for a channel and none is entered.
pub const DEFAULT_CIPHER: &str = "ANY_TLS12_OR_HIGHER";

/// TLS settings for a client connection. The key repository password is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TlsConfig {
    pub enabled: bool,
    /// Key repository: a `.kdb` path, with or without its extension (with a `.sth` stash file
    /// beside it), or a `.p12` file with its extension (MQ 9.3 or later, needs the key repository
    /// password). Without an extension, MQ 10 uses `name.p12` when it exists.
    pub key_repo: String,
    /// Cipher spec, matching the channel's SSLCIPH. Not used with a CCDT, which carries its own.
    pub cipher: String,
    /// Label of the client certificate to send (mutual TLS). Empty uses MQ's default label.
    pub cert_label: String,
}

impl TlsConfig {
    /// The cipher to send: the one entered, or [`DEFAULT_CIPHER`].
    pub fn cipher_or_default(&self) -> &str {
        match self.cipher.trim() {
            "" => DEFAULT_CIPHER,
            c => c,
        }
    }
}

/// A saved connection. Passwords are never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub qmgr: String,
    pub mode: ConnectMode,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub tls: TlsConfig,
}

impl Profile {
    pub fn local_dev() -> Self {
        Profile {
            name: "Local developer QM1".into(),
            qmgr: "QM1".into(),
            mode: ConnectMode::Client {
                channel: "DEV.APP.SVRCONN".into(),
                host: "localhost".into(),
                port: 1414,
            },
            user: "app".into(),
            tls: TlsConfig::default(),
        }
    }

    /// Whether TLS applies: it is turned on and the connection is a client one.
    pub fn uses_tls(&self) -> bool {
        self.tls.enabled && !matches!(self.mode, ConnectMode::Bindings)
    }

    /// The MQSERVER-style string for a client profile.
    pub fn mqserver(&self) -> Option<String> {
        match &self.mode {
            ConnectMode::Client {
                channel,
                host,
                port,
            } => Some(format!("{}/TCP/{}({})", channel.trim(), host.trim(), port)),
            _ => None,
        }
    }

    /// Checks the fields before any MQ call, returning a message for the user.
    pub fn validate(&self) -> Result<(), String> {
        if self.qmgr.trim().len() > 48 {
            return Err("Queue manager name is longer than 48 characters.".into());
        }
        match &self.mode {
            ConnectMode::Client {
                channel,
                host,
                port,
            } => {
                if channel.trim().is_empty() || channel.trim().len() > 20 {
                    return Err("Channel name must be 1 to 20 characters.".into());
                }
                if host.trim().is_empty() {
                    return Err("Host is required.".into());
                }
                if *port == 0 {
                    return Err("Port must be between 1 and 65535.".into());
                }
            }
            ConnectMode::Ccdt { url } => {
                if url.trim().is_empty() {
                    return Err("CCDT URL is required.".into());
                }
            }
            ConnectMode::Bindings => {}
        }
        if self.user.len() > 1024 {
            return Err("User ID is too long.".into());
        }
        if self.uses_tls() {
            let repo = self.tls.key_repo.trim();
            if repo.is_empty() {
                return Err("TLS needs a key repository.".into());
            }
            if repo.len() > 256 {
                return Err("Key repository path is longer than 256 characters.".into());
            }
            if matches!(self.mode, ConnectMode::Client { .. })
                && self.tls.cipher_or_default().len() > 32
            {
                return Err("Cipher spec is longer than 32 characters.".into());
            }
            if self.tls.cert_label.trim().len() > 64 {
                return Err("Certificate label is longer than 64 characters.".into());
            }
        }
        Ok(())
    }
}

/// Checks a queue name before any MQ call.
pub fn validate_queue(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a queue name.".into());
    }
    if name.len() > 48 {
        return Err("Queue name is longer than 48 characters.".into());
    }
    Ok(name)
}

/// What the UI sends to put a message.
#[derive(Debug, Clone)]
pub struct PutRequest {
    pub queue: String,
    pub md: Mqmd,
    pub data: Vec<u8>,
    /// Ask MQ for a new MsgId instead of using `md.msg_id`.
    pub new_msg_id: bool,
    pub context: PutContext,
    /// Message properties, set through a message handle.
    pub properties: Vec<(String, PropValue)>,
    /// Put under syncpoint: the message appears when the unit of work is committed.
    pub syncpoint: bool,
}

/// One message as read from a queue: its descriptor and data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageInfo {
    /// Position on the queue when browsed, starting at 1.
    pub position: usize,
    pub md: Mqmd,
    /// Full length MQ reported; may exceed `data.len()` for a browsed message.
    pub length: usize,
    /// The data: all of it for a get, cut at [`MAX_KEEP`] for a browse.
    pub data: Vec<u8>,
    /// Message properties returned in a message handle.
    pub properties: Vec<Property>,
    /// A warning from the get, e.g. that MQ could not convert the message.
    pub note: Option<String>,
}

/// How get and browse ask for messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GetOptions {
    pub props: crate::props::PropsOnGet,
    /// Ask the queue manager to convert the message (MQGMO_CONVERT) to UTF-8 and this machine's
    /// encoding: the MQMD, the built-in headers (DLH, RFH, RFH2, CIH, IIH) and MQSTR data.
    pub convert: bool,
    /// How long a get waits for a message, in seconds; 0 returns at once. Browse does not wait.
    pub wait_secs: u32,
    /// Get under syncpoint: the message is removed when the unit of work is committed.
    pub syncpoint: bool,
    /// Which messages get and browse return.
    pub matching: Match,
    pub group: GroupOptions,
}

impl From<crate::props::PropsOnGet> for GetOptions {
    fn from(props: crate::props::PropsOnGet) -> Self {
        GetOptions {
            props,
            ..GetOptions::default()
        }
    }
}

/// Fields a message must have to be returned (MQMO_MATCH_*). `None` matches any value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Match {
    pub msg_id: Option<[u8; 24]>,
    pub correl_id: Option<[u8; 24]>,
    pub group_id: Option<[u8; 24]>,
    pub msg_seq_number: Option<i32>,
}

impl Match {
    pub fn is_any(&self) -> bool {
        *self == Match::default()
    }

    /// For the user: "CorrelId, GroupId".
    pub fn summary(&self) -> String {
        [
            self.msg_id.map(|_| "MsgId".to_string()),
            self.correl_id.map(|_| "CorrelId".to_string()),
            self.group_id.map(|_| "GroupId".to_string()),
            self.msg_seq_number.map(|n| format!("MsgSeqNumber {n}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// Options for message groups and segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GroupOptions {
    /// Messages of a group in order, and the segments of a message in order (MQGMO_LOGICAL_ORDER).
    pub logical_order: bool,
    /// Only return a group's messages once all of them are on the queue
    /// (MQGMO_ALL_MSGS_AVAILABLE).
    pub all_msgs_available: bool,
    /// Only return a segmented message's segments once all are on the queue
    /// (MQGMO_ALL_SEGMENTS_AVAILABLE).
    pub all_segments_available: bool,
    /// Join the segments of a message into one (MQGMO_COMPLETE_MSG).
    pub complete_msg: bool,
}

impl GroupOptions {
    pub fn summary(&self) -> String {
        [
            (self.logical_order, "logical order"),
            (self.all_msgs_available, "all messages available"),
            (self.all_segments_available, "all segments available"),
            (self.complete_msg, "complete message"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// Copy browses the source queue and leaves it as it was; move removes what it puts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transfer {
    #[default]
    Copy,
    Move,
}

/// How a whole-queue operation ended: the messages done (committed), and why it stopped early.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpOutcome {
    pub done: usize,
    pub error: Option<String>,
    pub cancelled: bool,
}

/// How a request ended: the request put, where the reply was awaited, and the reply if one came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestOutcome {
    /// The MsgId MQ gave the request.
    pub msg_id: [u8; 24],
    /// The CorrelId the reply had to carry.
    pub correl_id: [u8; 24],
    /// The queue the reply was awaited on: the one named, or the temporary dynamic queue.
    pub reply_queue: String,
    /// Whether that queue was a temporary dynamic queue, now deleted.
    pub temporary: bool,
    pub reply: Option<MessageInfo>,
    /// From the put until the reply came, or the wait ended.
    pub elapsed_ms: u64,
    pub cancelled: bool,
}

/// Gets and puts done under syncpoint and not yet committed or backed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Uncommitted {
    pub gets: usize,
    pub puts: usize,
}

impl Uncommitted {
    pub fn any(&self) -> bool {
        self.gets + self.puts > 0
    }

    /// "2 gets and 1 put".
    pub fn text(&self) -> String {
        let n = |k: usize, what: &str| format!("{k} {what}{}", if k == 1 { "" } else { "s" });
        match (self.gets, self.puts) {
            (0, 0) => "nothing".into(),
            (g, 0) => n(g, "get"),
            (0, p) => n(p, "put"),
            (g, p) => format!("{} and {}", n(g, "get"), n(p, "put")),
        }
    }
}

/// A queue's depth and use, from MQINQ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueDepth {
    pub depth: i32,
    pub max_depth: i32,
    pub open_input: i32,
    pub open_output: i32,
}

impl MessageInfo {
    pub fn truncated(&self) -> bool {
        self.length > self.data.len()
    }

    /// The body on one line, after any headers.
    /// The start of the body, after any headers, as text in the body's CCSID.
    pub fn preview(&self) -> String {
        let chain = crate::headers::parse_chain(
            &self.data,
            &self.md.format,
            self.md.encoding,
            self.md.ccsid,
        );
        let (ccsid, encoding) =
            chain
                .headers
                .last()
                .map_or((self.md.ccsid, self.md.encoding), |h| {
                    let next = h.next();
                    (next.ccsid, next.encoding)
                });
        // Enough bytes for the characters shown, even in UTF-16 or UTF-8.
        let body = &self.data[chain.body..];
        let body = &body[..body.len().min(PREVIEW_CHARS * 4 + 4)];
        preview(
            &crate::codepage::decode_lossy(body, ccsid, encoding),
            PREVIEW_CHARS,
        )
    }
}

/// Uppercase hex without separators.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02X}");
            s
        })
}

/// Turns MQ's blank-padded fixed fields into a trimmed string.
pub fn mq_chars(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end])
        .trim_end()
        .to_string()
}

pub fn format_put_timestamp(date: &str, time: &str) -> String {
    let date_ok = date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit());
    let time_ok = time.len() == 8 && time.bytes().all(|b| b.is_ascii_digit());
    if !(date_ok && time_ok) {
        return format!("{date} {time}").trim().to_string();
    }
    format!(
        "{}-{}-{} {}:{}:{}.{}",
        &date[0..4],
        &date[4..6],
        &date[6..8],
        &time[0..2],
        &time[2..4],
        &time[4..6],
        &time[6..8]
    )
}

/// The first `max_chars` characters of a body on one line, with control characters and bytes
/// that are not UTF-8 shown as `.`.
pub fn preview(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max_chars)
        .map(|c| {
            if c.is_control() || c == char::REPLACEMENT_CHARACTER {
                '.'
            } else {
                c
            }
        })
        .collect();
    if text.chars().nth(max_chars).is_some() {
        out.push('…');
    }
    out
}

/// Readable byte count.
pub fn size_text(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqserver_from_client_profile() {
        let p = Profile::local_dev();
        assert_eq!(p.mqserver().unwrap(), "DEV.APP.SVRCONN/TCP/localhost(1414)");
    }

    #[test]
    fn mqserver_none_for_bindings() {
        let p = Profile {
            mode: ConnectMode::Bindings,
            ..Profile::local_dev()
        };
        assert_eq!(p.mqserver(), None);
    }

    #[test]
    fn validate_rejects_bad_fields() {
        let mut p = Profile::local_dev();
        assert!(p.validate().is_ok());
        p.qmgr = "Q".repeat(49);
        assert!(p.validate().is_err());
        p = Profile::local_dev();
        p.mode = ConnectMode::Client {
            channel: "".into(),
            host: "h".into(),
            port: 1414,
        };
        assert!(p.validate().is_err());
        p.mode = ConnectMode::Client {
            channel: "C".into(),
            host: " ".into(),
            port: 1414,
        };
        assert!(p.validate().is_err());
        p.mode = ConnectMode::Client {
            channel: "C".into(),
            host: "h".into(),
            port: 0,
        };
        assert!(p.validate().is_err());
        p.mode = ConnectMode::Ccdt { url: "".into() };
        assert!(p.validate().is_err());
        p.mode = ConnectMode::Bindings;
        assert!(p.validate().is_ok());
    }

    #[test]
    fn tls_validation() {
        let mut p = Profile::local_dev();
        p.tls.enabled = true;
        assert!(p.validate().unwrap_err().contains("key repository"));
        p.tls.key_repo = "/keys/client".into();
        assert!(p.validate().is_ok());
        assert_eq!(p.tls.cipher_or_default(), DEFAULT_CIPHER);
        p.tls.cipher = "C".repeat(33);
        assert!(p.validate().is_err());
        // A CCDT carries the cipher, so it is not checked.
        p.mode = ConnectMode::Ccdt {
            url: "file:///c.json".into(),
        };
        assert!(p.validate().is_ok());
        p.tls.cert_label = "L".repeat(65);
        assert!(p.validate().is_err());
        // Bindings never use TLS, whatever is stored.
        p.mode = ConnectMode::Bindings;
        p.tls.key_repo.clear();
        assert!(!p.uses_tls());
        assert!(p.validate().is_ok());
    }

    #[test]
    fn profile_without_tls_field_loads() {
        let json = r#"{"name":"n","qmgr":"Q","mode":"Bindings","user":""}"#;
        let p: Profile = serde_json::from_str(json).unwrap();
        assert_eq!(p.tls, TlsConfig::default());
    }

    #[test]
    fn queue_validation() {
        assert_eq!(validate_queue("  DEV.QUEUE.1 ").unwrap(), "DEV.QUEUE.1");
        assert!(validate_queue("").is_err());
        assert!(validate_queue(&"Q".repeat(49)).is_err());
    }

    #[test]
    fn profile_round_trips_through_json() {
        let p = Profile::local_dev();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
        assert!(!json.contains("password"));
    }

    #[test]
    fn hex_and_chars() {
        assert_eq!(hex(&[0x41, 0x4d, 0x0f]), "414D0F");
        assert_eq!(mq_chars(b"MQSTR   "), "MQSTR");
        assert_eq!(mq_chars(b"ab\0\0"), "ab");
    }

    #[test]
    fn timestamp() {
        assert_eq!(
            format_put_timestamp("20261207", "13054512"),
            "2026-12-07 13:05:45.12"
        );
        assert_eq!(format_put_timestamp("", ""), "");
        assert_eq!(format_put_timestamp("2026", "x"), "2026 x");
    }

    #[test]
    fn preview_reads_the_body_ccsid() {
        let ebcdic = |ccsid| MessageInfo {
            position: 1,
            md: Mqmd {
                format: "MQSTR".into(),
                ccsid,
                encoding: 785,
                ..Mqmd::default()
            },
            length: 4,
            data: vec![0xC8, 0x89, 0x40, 0x51],
            properties: Vec::new(),
            note: None,
        };
        assert_eq!(ebcdic(500).preview(), "Hi é");
        assert_eq!(ebcdic(367).preview(), "..@Q");
    }

    #[test]
    fn preview_cuts_and_masks() {
        assert_eq!(preview("a\nb", 10), "a.b");
        assert_eq!(preview("abcdef", 3), "abc…");
        assert_eq!(preview("\u{FFFD}a", 5), ".a");
    }

    #[test]
    fn option_summaries() {
        assert_eq!(Match::default().summary(), "");
        let m = Match {
            correl_id: Some([1; 24]),
            msg_seq_number: Some(2),
            ..Match::default()
        };
        assert_eq!(m.summary(), "CorrelId, MsgSeqNumber 2");
        assert!(!m.is_any());
        let g = GroupOptions {
            logical_order: true,
            complete_msg: true,
            ..GroupOptions::default()
        };
        assert_eq!(g.summary(), "logical order, complete message");
        let u = Uncommitted { gets: 2, puts: 1 };
        assert_eq!(u.text(), "2 gets and 1 put");
        assert_eq!(Uncommitted { gets: 0, puts: 3 }.text(), "3 puts");
        assert!(!Uncommitted::default().any());
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(10), "10 B");
        assert_eq!(size_text(2048), "2.0 KB");
        assert_eq!(size_text(3 * 1024 * 1024), "3.0 MB");
    }
}
