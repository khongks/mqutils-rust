//! Whole queues in files, in the format of IBM MQ's `dmpmqmsg` (queue load and unload): files
//! the app saves load with `dmpmqmsg -o`, and files `dmpmqmsg` saves load in the app. Pure code.
//!
//! A file is a few `*` comment lines, then each message: its MQMD as `A <field> <value>` lines,
//! its data as `X <hex>` lines (or, in the text style, `S "<text>"` lines with `X` lines for the
//! other bytes), and a blank line. `dmpmqmsg -dt` writes `T <text>` lines instead, with a line
//! break between two of them; the app reads those too. Message properties are not separate:
//! they are saved as an RFH2 header in the data, as `dmpmqmsg` does.

use std::io::{self, BufRead, Write};

use crate::model::hex;
use crate::mqmd::Mqmd;

/// Data bytes on one `X` line, as `dmpmqmsg` writes them.
const HEX_LINE: usize = 25;
/// Characters in one `S` string, as `dmpmqmsg -dA` writes them.
const TEXT_LINE: usize = 48;

/// How the data is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataStyle {
    /// All of it in hex (`dmpmqmsg`'s default).
    #[default]
    Hex,
    /// Printable ASCII as text, other bytes in hex (`dmpmqmsg -dA`).
    Text,
}

/// The comment lines that start a file. `dmpmqmsg` loads only a file whose first line starts
/// with `* DMPMQMSG` (or `* QLOAD`).
pub fn header(qmgr: &str, queue: &str, created: &str) -> String {
    format!(
        "* DMPMQMSG format, written by mqutil {} Created:{created}\n* Qmgr  = {qmgr}\n* Queue = {queue}\n\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn padded(value: &str, len: usize) -> String {
    format!("{value:<len$}")
}

/// A character field as hex, blank-padded to its length.
fn chars_hex(value: &str, len: usize) -> String {
    hex(padded(value, len).as_bytes())
}

/// One message: its MQMD and data, and the blank line after it.
pub fn write_message(
    out: &mut impl Write,
    md: &Mqmd,
    data: &[u8],
    style: DataStyle,
) -> io::Result<()> {
    let id = |b: &[u8]| hex(b);
    writeln!(out, "A VER 2")?;
    writeln!(out, "A RPT {}", md.report)?;
    writeln!(out, "A MST {}", md.msg_type)?;
    writeln!(out, "A EXP {}", md.expiry)?;
    writeln!(out, "A FDB {}", md.feedback)?;
    writeln!(out, "A ENC {}", md.encoding)?;
    writeln!(out, "A CCS {}", md.ccsid)?;
    writeln!(out, "A FMT {}", padded(&md.format, 8))?;
    writeln!(out, "A PRI {}", md.priority)?;
    writeln!(out, "A PER {}", md.persistence)?;
    writeln!(out, "A MSI {}", id(&md.msg_id))?;
    writeln!(out, "A COI {}", id(&md.correl_id))?;
    writeln!(out, "A BOC {}", md.backout_count)?;
    writeln!(out, "A RTQ {}", padded(&md.reply_to_q, 48))?;
    writeln!(out, "A RTM {}", padded(&md.reply_to_qmgr, 48))?;
    writeln!(out, "A USR {}", padded(&md.user_id, 12))?;
    writeln!(out, "A ACC {}", id(&md.accounting_token))?;
    writeln!(out, "A AIX {}", chars_hex(&md.appl_identity_data, 32))?;
    writeln!(out, "A PAT {}", md.put_appl_type)?;
    writeln!(out, "A PAN {}", padded(&md.put_appl_name, 28))?;
    writeln!(out, "A PTD {}", padded(&md.put_date, 8))?;
    writeln!(out, "A PTT {}", padded(&md.put_time, 8))?;
    writeln!(out, "A AOX {}", chars_hex(&md.appl_origin_data, 4))?;
    writeln!(out, "A GRP {}", id(&md.group_id))?;
    writeln!(out, "A MSQ {}", md.msg_seq_number)?;
    writeln!(out, "A OFF {}", md.offset)?;
    writeln!(out, "A MSF {}", md.msg_flags)?;
    writeln!(out, "A ORL {}", md.original_length)?;
    match style {
        DataStyle::Hex => write_hex(out, data)?,
        DataStyle::Text => write_text(out, data)?,
    }
    writeln!(out)
}

fn write_hex(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return writeln!(out, "X ");
    }
    for chunk in data.chunks(HEX_LINE) {
        writeln!(out, "X {}", hex(chunk))?;
    }
    Ok(())
}

/// Printable ASCII except `"` and `\` goes in `S` strings; anything else in `X` lines.
fn write_text(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return writeln!(out, "S ");
    }
    let printable = |b: u8| (0x20..0x7F).contains(&b) && b != b'"' && b != b'\\';
    let mut at = 0;
    while at < data.len() {
        let run = data[at..]
            .iter()
            .take_while(|&&b| printable(b) == printable(data[at]))
            .count();
        let part = &data[at..at + run];
        if printable(data[at]) {
            for chunk in part.chunks(TEXT_LINE) {
                // Printable ASCII is UTF-8.
                writeln!(out, "S \"{}\"", std::str::from_utf8(chunk).expect("ASCII"))?;
            }
        } else {
            write_hex(out, part)?;
        }
        at += run;
    }
    Ok(())
}

/// A message read from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpMessage {
    pub md: Mqmd,
    pub data: Vec<u8>,
}

/// Reads the messages of a file one at a time, so a large file is not held in memory.
pub struct DumpReader<R> {
    input: R,
    line: usize,
}

impl<R: BufRead> DumpReader<R> {
    pub fn new(input: R) -> Self {
        DumpReader { input, line: 0 }
    }

    /// The next line without its line break, or `None` at the end.
    fn next_line(&mut self) -> Result<Option<Vec<u8>>, String> {
        let mut line = Vec::new();
        let n = self
            .input
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("Cannot read the file: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        self.line += 1;
        while line.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
            line.pop();
        }
        Ok(Some(line))
    }

    fn error(&self, what: &str) -> String {
        format!("Line {}: {what}", self.line)
    }

    fn read_message(&mut self) -> Result<Option<DumpMessage>, String> {
        // MQ's default MQMD where the file has no MQMD (dmpmqmsg -dN): no format, the queue
        // manager's CCSID.
        let mut msg = DumpMessage {
            md: Mqmd {
                format: String::new(),
                ccsid: 0,
                ..Mqmd::default()
            },
            data: Vec::new(),
        };
        let mut started = false;
        let mut after_text = false;
        loop {
            let Some(line) = self.next_line()? else {
                return Ok(started.then_some(msg));
            };
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                if started {
                    return Ok(Some(msg));
                }
                continue;
            }
            let (kind, rest) = (line[0], line.get(1..).unwrap_or_default());
            let rest = rest.strip_prefix(b" ").unwrap_or(rest);
            match kind {
                b'*' => continue,
                b'A' => self.field(&mut msg.md, rest)?,
                b'X' => {
                    let digits: Vec<u8> = rest
                        .iter()
                        .copied()
                        .filter(|b| !b.is_ascii_whitespace())
                        .collect();
                    if !digits.len().is_multiple_of(2) {
                        return Err(self.error("odd number of hex digits."));
                    }
                    for pair in digits.chunks(2) {
                        let text = std::str::from_utf8(pair).unwrap_or("??");
                        msg.data.push(
                            u8::from_str_radix(text, 16).map_err(|_| self.error("not hex."))?,
                        );
                    }
                }
                b'S' => {
                    let text = rest.trim_ascii();
                    if !text.is_empty() {
                        let inner = text
                            .strip_prefix(b"\"")
                            .and_then(|t| t.strip_suffix(b"\""))
                            .ok_or_else(|| self.error("an S line's text must be in quotes."))?;
                        msg.data.extend_from_slice(inner);
                    }
                }
                b'T' => {
                    if after_text {
                        msg.data.push(b'\n');
                    }
                    msg.data.extend_from_slice(rest);
                }
                b'N' => {}
                _ => {
                    return Err(self.error(
                        "not a dmpmqmsg line (expected A, X, S or T, or * for a comment).",
                    ));
                }
            }
            after_text = kind == b'T';
            started = true;
        }
    }

    /// Sets an MQMD field from an `A` line's `<name> <value>`.
    fn field(&self, md: &mut Mqmd, rest: &[u8]) -> Result<(), String> {
        let text = String::from_utf8_lossy(rest);
        let (name, value) = text.split_at(text.len().min(3));
        let raw = value.strip_prefix(' ').unwrap_or(value);
        let chars = raw.trim_end().to_string();
        let int = || {
            raw.trim()
                .parse::<i32>()
                .map_err(|_| self.error(&format!("{name} must be a number.")))
        };
        let bytes = |len: usize| -> Result<Vec<u8>, String> {
            let digits = raw.trim();
            if digits.len() != len * 2 {
                return Err(self.error(&format!("{name} must be {len} bytes in hex.")));
            }
            (0..len)
                .map(|i| {
                    u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16)
                        .map_err(|_| self.error(&format!("{name} is not hex.")))
                })
                .collect()
        };
        let id = |len| bytes(len);
        let text_of = |b: Vec<u8>| String::from_utf8_lossy(&b).trim_end().to_string();
        match name {
            "VER" => {}
            "RPT" => md.report = int()?,
            "MST" => md.msg_type = int()?,
            "EXP" => md.expiry = int()?,
            "FDB" => md.feedback = int()?,
            "ENC" => md.encoding = int()?,
            "CCS" => md.ccsid = int()?,
            "FMT" => md.format = chars,
            "PRI" => md.priority = int()?,
            "PER" => md.persistence = int()?,
            "MSI" => md.msg_id.copy_from_slice(&id(24)?),
            "COI" => md.correl_id.copy_from_slice(&id(24)?),
            "BOC" => md.backout_count = int()?,
            "RTQ" => md.reply_to_q = chars,
            "RTM" => md.reply_to_qmgr = chars,
            "USR" => md.user_id = chars,
            "ACC" => md.accounting_token.copy_from_slice(&id(32)?),
            "AID" => md.appl_identity_data = chars,
            "AIX" => md.appl_identity_data = text_of(bytes(32)?),
            "PAT" => md.put_appl_type = int()?,
            "PAN" => md.put_appl_name = chars,
            "PTD" => md.put_date = chars,
            "PTT" => md.put_time = chars,
            "AOD" => md.appl_origin_data = chars,
            "AOX" => md.appl_origin_data = text_of(bytes(4)?),
            "GRP" => md.group_id.copy_from_slice(&id(24)?),
            "MSQ" => md.msg_seq_number = int()?,
            "OFF" => md.offset = int()?,
            "MSF" => md.msg_flags = int()?,
            "ORL" => md.original_length = int()?,
            // Fields of later dmpmqmsg versions are passed over.
            _ => {}
        }
        Ok(())
    }
}

impl<R: BufRead> Iterator for DumpReader<R> {
    type Item = Result<DumpMessage, String>;

    fn next(&mut self) -> Option<Self::Item> {
        self.read_message().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_md() -> Mqmd {
        Mqmd {
            msg_id: *b"AMQ QM1         \x01\x02\x03\x04\x05\x06\x07\x08",
            correl_id: [0x41; 24],
            reply_to_q: "REPLY.Q".into(),
            reply_to_qmgr: "QM1".into(),
            user_id: "app".into(),
            put_appl_name: "mqutil".into(),
            put_date: "20261208".into(),
            put_time: "10301512".into(),
            appl_identity_data: "ident".into(),
            appl_origin_data: "ab".into(),
            priority: 7,
            persistence: 1,
            ..Mqmd::default()
        }
    }

    fn read_all(text: &[u8]) -> Result<Vec<DumpMessage>, String> {
        DumpReader::new(text).collect()
    }

    #[test]
    fn round_trips_in_both_styles() {
        let data: Vec<u8> = b"line one\nline \"two\" \\ ok\x00\xFF"
            .iter()
            .copied()
            .chain(vec![b'x'; 120])
            .collect();
        for style in [DataStyle::Hex, DataStyle::Text] {
            let mut file = header("QM1", "Q1", "now").into_bytes();
            assert!(file.starts_with(b"* DMPMQMSG "));
            for d in [&data[..], b"", b"short"] {
                write_message(&mut file, &sample_md(), d, style).unwrap();
            }
            let back = read_all(&file).unwrap();
            assert_eq!(back.len(), 3, "{style:?}");
            assert_eq!(back[0].md, sample_md());
            assert_eq!(back[0].data, data, "{style:?}");
            assert_eq!(back[1].data, b"");
            assert_eq!(back[2].data, b"short");
        }
    }

    #[test]
    fn writes_what_dmpmqmsg_writes() {
        let mut out = Vec::new();
        write_message(&mut out, &sample_md(), b"hello world", DataStyle::Hex).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\nA FMT MQSTR   \n"));
        assert!(text.contains(&format!("\nA RTQ REPLY.Q{}\n", " ".repeat(41))));
        assert!(text.contains("\nA AOX 61622020\n"));
        assert!(text.ends_with("A ORL -1\nX 68656C6C6F20776F726C64\n\n"));
        let mut out = Vec::new();
        write_message(&mut out, &Mqmd::default(), b"say \"hi\"\n", DataStyle::Text).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.ends_with("S \"say \"\nX 22\nS \"hi\"\nX 220A\n\n"),
            "{text}"
        );
    }

    /// Lines as `dmpmqmsg -dt` writes them: a line break between two T lines.
    #[test]
    fn reads_text_lines() {
        let file = b"* DMPMQMSG\n\nA VER 2\nA FMT MQSTR   \nT line one\nT line two\nX 09\nT tab \"q\" \\ x\n\nT \nX 0001\n\n";
        let back = read_all(file).unwrap();
        assert_eq!(back[0].data, b"line one\nline two\ttab \"q\" \\ x");
        assert_eq!(back[0].md.format, "MQSTR");
        assert_eq!(back[1].data, [0, 1]);
        // No MQMD: MQ's defaults.
        assert_eq!(back[1].md.format, "");
        assert_eq!(back[1].md.ccsid, 0);
    }

    #[test]
    fn errors_name_the_line() {
        let e = read_all(b"A VER 2\nA PRI x\n").unwrap_err();
        assert!(e.starts_with("Line 2:") && e.contains("PRI"), "{e}");
        assert!(read_all(b"X 0\n").unwrap_err().contains("odd"));
        assert!(
            read_all(b"hello\n")
                .unwrap_err()
                .contains("not a dmpmqmsg line")
        );
        assert!(read_all(b"A MSI 0102\n").unwrap_err().contains("24 bytes"));
        assert!(read_all(b"* only comments\n\n").unwrap().is_empty());
    }
}
