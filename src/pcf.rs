//! PCF (Programmable Command Format) messages for the queue list: an Inquire Queue command to the
//! command server and its responses. Pure code, no MQ calls.
//!
//! A PCF message is an MQCFH header and parameters. The parameters used here are integers
//! (MQCFIN), integer lists (MQCFIL) and strings (MQCFST); others in a response are skipped by
//! their length. Integers are in the message's encoding.

use libmqm_sys as mq;
use libmqm_sys::pcf as cf;

use crate::codepage;

/// The command server's queue, and the model queue replies come back on.
pub const COMMAND_QUEUE: &str = "SYSTEM.ADMIN.COMMAND.QUEUE";
pub const MODEL_QUEUE: &str = "SYSTEM.DEFAULT.MODEL.QUEUE";
/// The MQMD format of a PCF command.
pub const MQFMT_ADMIN: &str = "MQADMIN";

const CFH_LEN: usize = 36;

/// Queue attributes asked for. MQ returns those that apply to each queue's type.
const Q_ATTRS: [i32; 12] = [
    mq::MQCA_Q_NAME,
    mq::MQIA_Q_TYPE,
    mq::MQCA_Q_DESC,
    mq::MQIA_CURRENT_Q_DEPTH,
    mq::MQIA_MAX_Q_DEPTH,
    mq::MQIA_INHIBIT_GET,
    mq::MQIA_INHIBIT_PUT,
    mq::MQIA_OPEN_INPUT_COUNT,
    mq::MQIA_OPEN_OUTPUT_COUNT,
    mq::MQIA_USAGE,
    mq::MQCA_BASE_Q_NAME,
    mq::MQCA_REMOTE_Q_NAME,
];

fn int(v: i32, le: bool) -> [u8; 4] {
    if le { v.to_le_bytes() } else { v.to_be_bytes() }
}

fn little_endian(encoding: i32) -> bool {
    encoding & 0x0F != 1
}

/// An Inquire Queue command for every queue of every type, in `encoding`. The queue name is
/// ASCII (`*` and the generic names MQ accepts).
pub fn inquire_queues(name: &str, encoding: i32) -> Vec<u8> {
    let le = little_endian(encoding);
    let mut out = Vec::new();
    // MQCFH
    for v in [
        cf::MQCFT_COMMAND,
        CFH_LEN as i32,
        cf::MQCFH_VERSION_1,
        cf::MQCMD_INQUIRE_Q,
        1,
        cf::MQCFC_LAST,
        0,
        0,
        3,
    ] {
        out.extend(int(v, le));
    }
    // MQCFST: the queue name, padded to a multiple of 4.
    let mut text = name.as_bytes().to_vec();
    let length = text.len() as i32;
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    for v in [
        cf::MQCFT_STRING,
        20 + text.len() as i32,
        mq::MQCA_Q_NAME,
        0,
        length,
    ] {
        out.extend(int(v, le));
    }
    out.extend(text);
    // MQCFIN: all queue types.
    for v in [cf::MQCFT_INTEGER, 16, mq::MQIA_Q_TYPE, mq::MQQT_ALL] {
        out.extend(int(v, le));
    }
    // MQCFIL: the attributes.
    for v in [
        cf::MQCFT_INTEGER_LIST,
        16 + 4 * Q_ATTRS.len() as i32,
        cf::MQIACF_Q_ATTRS,
        Q_ATTRS.len() as i32,
    ] {
        out.extend(int(v, le));
    }
    for a in Q_ATTRS {
        out.extend(int(a, le));
    }
    out
}

/// One response message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    /// The last response to the command.
    pub last: bool,
    pub comp_code: i32,
    pub reason: i32,
    pub ints: Vec<(i32, i32)>,
    pub strings: Vec<(i32, String)>,
}

impl Response {
    pub fn int(&self, parameter: i32) -> Option<i32> {
        self.ints
            .iter()
            .find(|(p, _)| *p == parameter)
            .map(|(_, v)| *v)
    }

    pub fn string(&self, parameter: i32) -> Option<&str> {
        self.strings
            .iter()
            .find(|(p, _)| *p == parameter)
            .map(|(_, v)| v.as_str())
    }
}

/// Parses a response in `encoding`; strings without their own CCSID are in `ccsid`.
pub fn parse_response(data: &[u8], encoding: i32, ccsid: i32) -> Result<Response, String> {
    let le = little_endian(encoding);
    let read = |at: usize| -> Result<i32, String> {
        let b: [u8; 4] = data
            .get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .ok_or("The PCF response is cut short.")?;
        Ok(if le {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    };
    let kind = read(0)?;
    if kind != cf::MQCFT_RESPONSE && kind != cf::MQCFT_XR_ITEM && kind != cf::MQCFT_XR_SUMMARY {
        return Err(format!("Not a PCF response (Type {kind})."));
    }
    let mut r = Response {
        last: read(20)? == cf::MQCFC_LAST,
        comp_code: read(24)?,
        reason: read(28)?,
        ..Response::default()
    };
    let count = read(32)?;
    let mut at = usize::try_from(read(4)?).map_err(|_| "Bad MQCFH length.")?;
    for _ in 0..count {
        let kind = read(at)?;
        let len = usize::try_from(read(at + 4)?).map_err(|_| "Bad parameter length.")?;
        if len < 8 || at + len > data.len() {
            return Err("A PCF parameter does not fit the response.".into());
        }
        let parameter = read(at + 8)?;
        match kind {
            cf::MQCFT_INTEGER => r.ints.push((parameter, read(at + 12)?)),
            cf::MQCFT_STRING => {
                let own = read(at + 12)?;
                let n = usize::try_from(read(at + 16)?).map_err(|_| "Bad string length.")?;
                let bytes = data
                    .get(at + 20..at + 20 + n)
                    .ok_or("A PCF string does not fit the response.")?;
                let cs = if own > 0 { own } else { ccsid };
                let text = codepage::decode_lossy(bytes, cs, encoding);
                r.strings
                    .push((parameter, text.trim_end_matches([' ', '\0']).to_string()));
            }
            _ => {}
        }
        at += len;
    }
    Ok(r)
}

/// A queue as the queue list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueInfo {
    pub name: String,
    pub q_type: i32,
    pub description: String,
    /// Local queues only.
    pub depth: Option<i32>,
    pub max_depth: Option<i32>,
    pub open_input: Option<i32>,
    pub open_output: Option<i32>,
    pub get_inhibited: bool,
    pub put_inhibited: bool,
    /// A local queue used as a transmission queue.
    pub transmission: bool,
    /// What an alias or remote queue points at.
    pub target: String,
}

impl QueueInfo {
    pub fn from_response(r: &Response) -> Option<QueueInfo> {
        let name = r.string(mq::MQCA_Q_NAME)?.to_string();
        let q_type = r.int(mq::MQIA_Q_TYPE).unwrap_or(0);
        let target = r
            .string(mq::MQCA_BASE_Q_NAME)
            .or_else(|| r.string(mq::MQCA_REMOTE_Q_NAME))
            .unwrap_or_default()
            .to_string();
        Some(QueueInfo {
            name,
            q_type,
            description: r.string(mq::MQCA_Q_DESC).unwrap_or_default().to_string(),
            depth: r.int(mq::MQIA_CURRENT_Q_DEPTH),
            max_depth: r.int(mq::MQIA_MAX_Q_DEPTH),
            open_input: r.int(mq::MQIA_OPEN_INPUT_COUNT),
            open_output: r.int(mq::MQIA_OPEN_OUTPUT_COUNT),
            get_inhibited: r.int(mq::MQIA_INHIBIT_GET) == Some(mq::MQQA_GET_INHIBITED),
            put_inhibited: r.int(mq::MQIA_INHIBIT_PUT) == Some(mq::MQQA_PUT_INHIBITED),
            transmission: r.int(mq::MQIA_USAGE) == Some(mq::MQUS_TRANSMISSION),
            target,
        })
    }

    pub fn type_name(&self) -> &'static str {
        type_name(self.q_type)
    }

    pub fn is_system(&self) -> bool {
        self.name.starts_with("SYSTEM.")
    }
}

pub fn type_name(q_type: i32) -> &'static str {
    match q_type {
        mq::MQQT_LOCAL => "Local",
        mq::MQQT_MODEL => "Model",
        mq::MQQT_ALIAS => "Alias",
        mq::MQQT_REMOTE => "Remote",
        mq::MQQT_CLUSTER => "Cluster",
        _ => "Other",
    }
}

/// The queues the command server listed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueList {
    pub queues: Vec<QueueInfo>,
    /// Queues left out because the user may not display them (+dsp): MQ sends a "not
    /// authorized" response for each, among the others.
    pub hidden: usize,
}

/// Collects the queues from the responses, or the error the command server reported. "No
/// queue matches" is an empty list, not an error, and queues the user may not display are
/// counted, not an error, unless that is all of them.
pub fn queues(responses: &[Response]) -> Result<QueueList, String> {
    let mut out = QueueList::default();
    for r in responses {
        if r.comp_code != 0 {
            match r.reason {
                mq::MQRC_UNKNOWN_OBJECT_NAME => continue,
                mq::MQRC_NOT_AUTHORIZED => {
                    out.hidden += 1;
                    continue;
                }
                reason => {
                    return Err(format!(
                        "The command server refused the inquiry: reason {reason}."
                    ));
                }
            }
        }
        out.queues.extend(QueueInfo::from_response(r));
    }
    if out.queues.is_empty() && out.hidden > 0 {
        return Err(
            "The command server refused the inquiry: reason 2035 (MQRC_NOT_AUTHORIZED).".into(),
        );
    }
    out.queues.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A response as the command server sends it, for one queue.
    fn response(le: bool, last: bool, name: &str, depth: i32) -> Vec<u8> {
        let mut params = Vec::new();
        let mut text = name.as_bytes().to_vec();
        text.resize(48, b' ');
        for v in [cf::MQCFT_STRING, 20 + 48, mq::MQCA_Q_NAME, 819, 48] {
            params.extend(int(v, le));
        }
        params.extend(text);
        for (p, v) in [
            (mq::MQIA_Q_TYPE, mq::MQQT_LOCAL),
            (mq::MQIA_CURRENT_Q_DEPTH, depth),
            (mq::MQIA_INHIBIT_GET, mq::MQQA_GET_INHIBITED),
        ] {
            for x in [cf::MQCFT_INTEGER, 16, p, v] {
                params.extend(int(x, le));
            }
        }
        // An integer list MQ might add: skipped.
        for x in [cf::MQCFT_INTEGER_LIST, 20, 9999, 1, 7] {
            params.extend(int(x, le));
        }
        let mut out = Vec::new();
        for v in [
            cf::MQCFT_RESPONSE,
            36,
            1,
            cf::MQCMD_INQUIRE_Q,
            1,
            if last {
                cf::MQCFC_LAST
            } else {
                cf::MQCFC_NOT_LAST
            },
            0,
            0,
            5,
        ] {
            out.extend(int(v, le));
        }
        out.extend(params);
        out
    }

    #[test]
    fn command_layout() {
        let cmd = inquire_queues("*", 546);
        assert_eq!(&cmd[..4], &cf::MQCFT_COMMAND.to_le_bytes());
        assert_eq!(&cmd[12..16], &13i32.to_le_bytes());
        // Header, a 24-byte string, a 16-byte integer and the list.
        assert_eq!(cmd.len(), 36 + 24 + 16 + 16 + 4 * Q_ATTRS.len());
        let be = inquire_queues("DEV.*", 273);
        assert_eq!(&be[..4], &cf::MQCFT_COMMAND.to_be_bytes());
        assert_eq!(be.len() - cmd.len(), 4);
    }

    #[test]
    fn responses_in_both_byte_orders() {
        for (le, enc) in [(true, 546), (false, 273)] {
            let r = parse_response(&response(le, true, "DEV.QUEUE.1", 7), enc, 1208).unwrap();
            assert!(r.last);
            let q = QueueInfo::from_response(&r).unwrap();
            assert_eq!(
                (q.name.as_str(), q.type_name(), q.depth, q.get_inhibited),
                ("DEV.QUEUE.1", "Local", Some(7), true)
            );
            assert!(!q.put_inhibited && q.max_depth.is_none());
        }
    }

    #[test]
    fn errors_and_empty_lists() {
        let ok = parse_response(&response(true, false, "B", 1), 546, 1208).unwrap();
        let ok2 = parse_response(&response(true, true, "A", 2), 546, 1208).unwrap();
        let list = queues(&[ok.clone(), ok2]).unwrap();
        assert_eq!(
            list.queues
                .iter()
                .map(|q| q.name.as_str())
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        let none = Response {
            last: true,
            comp_code: 2,
            reason: mq::MQRC_UNKNOWN_OBJECT_NAME,
            ..Response::default()
        };
        assert_eq!(
            queues(std::slice::from_ref(&none)).unwrap(),
            QueueList::default()
        );
        let denied = Response {
            reason: mq::MQRC_NOT_AUTHORIZED,
            ..none.clone()
        };
        // Some queues hidden: listed with a count. All hidden: an error.
        let some = queues(&[ok, denied.clone(), denied.clone()]).unwrap();
        assert_eq!((some.queues.len(), some.hidden), (1, 2));
        assert!(queues(&[denied]).unwrap_err().contains("NOT_AUTHORIZED"));
        let other = Response {
            reason: 3008,
            ..none
        };
        assert!(queues(&[other]).unwrap_err().contains("3008"));
        assert!(parse_response(&[0; 8], 546, 1208).is_err());
        let mut cut = response(true, true, "A", 1);
        cut.truncate(60);
        assert!(parse_response(&cut, 546, 1208).is_err());
    }
}
