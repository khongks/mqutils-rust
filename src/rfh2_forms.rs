//! Forms for the RFH2 folders that MQ and JMS define: `mcd` (how the body is parsed), `jms` (JMS
//! header fields) and `psc` (queued publish/subscribe commands). A form is a view of the folder's
//! fields: it reads and writes them by name, in the order MQ documents, and keeps any other field.

use crate::rfh2::{Field, FlatFolder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Free text; empty removes the field.
    Text,
    /// A whole number in the range.
    Number { min: i64, max: i64 },
    /// Milliseconds since 1970 (UTC), shown as a date; `zero` says what 0 means, if anything.
    Millis { zero: &'static str },
    /// One of these values (value, label). A loaded value not in the list is kept.
    Choice(&'static [(&'static str, &'static str)]),
    /// The field can repeat: one text for each element.
    Texts,
    /// The field can repeat: one element for each option chosen.
    Options(&'static [(&'static str, &'static str)]),
}

#[derive(Debug)]
pub struct Spec {
    /// The element name in the folder.
    pub name: &'static str,
    pub label: &'static str,
    /// The `dt` attribute written with the value; empty for a string.
    pub dt: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    /// The psc commands the field is used with; empty for all. A field with a value is shown
    /// whatever the command.
    pub commands: &'static [&'static str],
}

#[derive(Debug)]
pub struct Form {
    pub folder: &'static str,
    pub about: &'static str,
    pub specs: &'static [Spec],
}

const fn spec(
    name: &'static str,
    label: &'static str,
    dt: &'static str,
    kind: Kind,
    help: &'static str,
) -> Spec {
    Spec {
        name,
        label,
        dt,
        kind,
        help,
        commands: &[],
    }
}

const fn psc(
    name: &'static str,
    label: &'static str,
    kind: Kind,
    help: &'static str,
    commands: &'static [&'static str],
) -> Spec {
    Spec {
        name,
        label,
        dt: "",
        kind,
        help,
        commands,
    }
}

const MSD: &[(&str, &str)] = &[
    ("jms_text", "jms_text (TextMessage)"),
    ("jms_bytes", "jms_bytes (BytesMessage)"),
    ("jms_map", "jms_map (MapMessage)"),
    ("jms_stream", "jms_stream (StreamMessage)"),
    ("jms_object", "jms_object (ObjectMessage)"),
    ("jms_none", "jms_none (Message, no body)"),
    ("xmlnsc", "xmlnsc (broker XML)"),
    ("xml", "xml (broker XML)"),
    ("json", "json (broker JSON)"),
    ("mrm", "mrm (broker message set)"),
    ("dfdl", "dfdl (broker DFDL)"),
    ("blob", "blob (broker bytes)"),
];

const DLV: &[(&str, &str)] = &[("1", "1 (non-persistent)"), ("2", "2 (persistent)")];

const COMMANDS: &[(&str, &str)] = &[
    ("Publish", "Publish"),
    ("RegSub", "RegSub (register subscriber)"),
    ("DeregSub", "DeregSub (deregister subscriber)"),
    ("ReqUpdate", "ReqUpdate (request update)"),
    ("DeletePub", "DeletePub (delete publication)"),
];

const PUB_OPTS: &[(&str, &str)] = &[
    ("RetainPub", "RetainPub"),
    ("OtherSubsOnly", "OtherSubsOnly"),
    ("CorrelAsId", "CorrelAsId"),
    ("Local", "Local"),
    ("IsRetainedPub", "IsRetainedPub (set by the queue manager)"),
    ("None", "None"),
];

const REG_OPTS: &[(&str, &str)] = &[
    ("AddName", "AddName"),
    ("CorrelAsId", "CorrelAsId"),
    ("DeregAll", "DeregAll (DeregSub)"),
    ("FullResp", "FullResp"),
    ("InformIfRet", "InformIfRet"),
    ("JoinExcl", "JoinExcl"),
    ("JoinShared", "JoinShared"),
    ("LeaveOnly", "LeaveOnly (DeregSub)"),
    ("Local", "Local"),
    ("NewPubsOnly", "NewPubsOnly"),
    ("NoAlter", "NoAlter"),
    ("NonPers", "NonPers"),
    ("Pers", "Pers"),
    ("PersAsPub", "PersAsPub"),
    ("PersAsQueue", "PersAsQueue"),
    ("PubOnReqOnly", "PubOnReqOnly"),
    ("VariableUserId", "VariableUserId"),
    ("None", "None"),
];

const DEL_OPTS: &[(&str, &str)] = &[("Local", "Local"), ("None", "None")];

const SUBSCRIBE: &[&str] = &["RegSub", "DeregSub", "ReqUpdate"];
const REGISTER: &[&str] = &["RegSub", "DeregSub"];
const TO_QUEUE: &[&str] = &["Publish", "RegSub", "DeregSub", "ReqUpdate"];

pub static FORMS: [Form; 3] = [
    Form {
        folder: "mcd",
        about: "How the body is parsed: its message domain, and for a message set its set, type \
                and format. JMS sets it on every message.",
        specs: &[
            spec(
                "Msd",
                "Domain",
                "",
                Kind::Choice(MSD),
                "Message service domain",
            ),
            spec("Set", "Set", "", Kind::Text, "Message set"),
            spec("Type", "Type", "", Kind::Text, "Message type (JMSType)"),
            spec("Fmt", "Format", "", Kind::Text, "Wire format in the set"),
        ],
    },
    Form {
        folder: "jms",
        about: "JMS header fields that the MQMD cannot hold.",
        specs: &[
            spec(
                "Dst",
                "Destination",
                "",
                Kind::Text,
                "JMSDestination: queue:///QUEUE or topic://topic",
            ),
            spec(
                "Rto",
                "Reply to",
                "",
                Kind::Text,
                "JMSReplyTo: queue://QMGR/QUEUE",
            ),
            spec(
                "Tms",
                "Timestamp",
                "i8",
                Kind::Millis { zero: "" },
                "JMSTimestamp: when the message was sent",
            ),
            spec(
                "Exp",
                "Expiration",
                "i8",
                Kind::Millis { zero: "never" },
                "JMSExpiration: when the message expires",
            ),
            spec(
                "Cid",
                "Correlation ID",
                "",
                Kind::Text,
                "JMSCorrelationID; ID:… is hex bytes",
            ),
            spec(
                "Pri",
                "Priority",
                "i4",
                Kind::Number { min: 0, max: 9 },
                "JMSPriority, 0 to 9",
            ),
            spec(
                "Dlv",
                "Delivery mode",
                "i4",
                Kind::Choice(DLV),
                "JMSDeliveryMode",
            ),
            spec("Gid", "Group ID", "", Kind::Text, "JMSXGroupID"),
            spec(
                "Seq",
                "Group sequence",
                "i4",
                Kind::Number {
                    min: 1,
                    max: i32::MAX as i64,
                },
                "JMSXGroupSeq, from 1",
            ),
        ],
    },
    Form {
        folder: "psc",
        about: "A queued publish/subscribe command, put to SYSTEM.BROKER.DEFAULT.STREAM (publish) \
                or SYSTEM.BROKER.CONTROL.QUEUE (subscribe) with queued pub/sub enabled \
                (PSMODE ENABLED). The reply has a pscr folder.",
        specs: &[
            psc("Command", "Command", Kind::Choice(COMMANDS), "", &[]),
            psc(
                "Topic",
                "Topics",
                Kind::Texts,
                "One or more; subscriptions may use wildcards",
                &[],
            ),
            psc(
                "SubPoint",
                "Subscription point",
                Kind::Text,
                "Empty for the default",
                &[],
            ),
            psc(
                "Filter",
                "Filter",
                Kind::Text,
                "SQL92 selector on the publications",
                SUBSCRIBE,
            ),
            psc(
                "RegOpt",
                "Registration options",
                Kind::Options(REG_OPTS),
                "",
                SUBSCRIBE,
            ),
            psc(
                "PubOpt",
                "Publication options",
                Kind::Options(PUB_OPTS),
                "",
                &["Publish"],
            ),
            psc(
                "DelOpt",
                "Delete options",
                Kind::Options(DEL_OPTS),
                "",
                &["DeletePub"],
            ),
            psc(
                "QMgrName",
                "Queue manager",
                Kind::Text,
                "Subscriber's; empty uses the MQMD ReplyToQMgr",
                TO_QUEUE,
            ),
            psc(
                "QName",
                "Queue",
                Kind::Text,
                "Subscriber's; empty uses the MQMD ReplyToQ",
                TO_QUEUE,
            ),
            psc("SubName", "Subscription name", Kind::Text, "", SUBSCRIBE),
            psc(
                "SubIdentity",
                "Subscriber identity",
                Kind::Text,
                "Up to 64 characters",
                REGISTER,
            ),
            psc(
                "SubUserData",
                "Subscriber user data",
                Kind::Text,
                "",
                REGISTER,
            ),
            psc(
                "PubTime",
                "Publish time",
                Kind::Text,
                "YYYYMMDDHHMMSSTH, UTC",
                &["Publish"],
            ),
            psc(
                "SeqNum",
                "Sequence number",
                Kind::Number {
                    min: i32::MIN as i64,
                    max: i32::MAX as i64,
                },
                "",
                &["Publish"],
            ),
        ],
    },
];

/// The form for a folder name, if it has one.
pub fn form(folder: &str) -> Option<&'static Form> {
    FORMS.iter().find(|f| f.folder == folder)
}

impl Form {
    pub fn knows(&self, name: &str) -> bool {
        self.specs.iter().any(|s| s.name == name)
    }

    fn rank(&self, name: &str) -> usize {
        self.specs
            .iter()
            .position(|s| s.name == name)
            .unwrap_or(usize::MAX)
    }

    /// Whether the form shows the field: always outside psc; in psc, when it is used with the
    /// command or has a value.
    pub fn shows(&self, spec: &Spec, flat: &FlatFolder) -> bool {
        spec.commands.is_empty()
            || spec.commands.contains(&value(flat, "Command").as_str())
            || flat.fields.iter().any(|f| f.name == spec.name)
    }

    /// Checks the values the form knows, naming the folder and field in the message.
    pub fn check(&self, flat: &FlatFolder) -> Result<(), String> {
        for spec in self.specs {
            let at = || format!("{}.{} ({})", self.folder, spec.name, spec.label);
            for v in values(flat, spec.name) {
                match spec.kind {
                    Kind::Number { min, max } => match v.trim().parse::<i64>() {
                        Ok(n) if (min..=max).contains(&n) => {}
                        _ => return Err(format!("{}: enter a number from {min} to {max}.", at())),
                    },
                    Kind::Millis { .. } => {
                        if v.trim().parse::<i64>().is_err() {
                            return Err(format!("{}: enter milliseconds since 1970.", at()));
                        }
                    }
                    Kind::Texts if v.trim().is_empty() => {
                        return Err(format!("{}: enter a value or remove it.", at()));
                    }
                    _ => {}
                }
            }
        }
        if self.folder == "psc" {
            let command = value(flat, "Command");
            if command.is_empty() {
                return Err("psc: choose a Command.".into());
            }
            if matches!(command.as_str(), "Publish" | "RegSub") && values(flat, "Topic").is_empty()
            {
                return Err(format!("psc: {command} needs a topic."));
            }
        }
        Ok(())
    }
}

/// The values of every field named `name`, in order.
pub fn values(flat: &FlatFolder, name: &str) -> Vec<String> {
    flat.fields
        .iter()
        .filter(|f| f.name == name)
        .map(|f| f.value.clone())
        .collect()
}

/// The first value of the field, or empty.
pub fn value(flat: &FlatFolder, name: &str) -> String {
    flat.fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.value.clone())
        .unwrap_or_default()
}

/// Replaces the fields named by `spec` with one element for each value. They go where the field
/// was, or before the first field that comes after it in the form, so the folder stays in MQ's
/// order; other fields keep their place.
pub fn set_values(form: &Form, flat: &mut FlatFolder, spec: &Spec, values: &[String]) {
    let me = form.rank(spec.name);
    let at = flat
        .fields
        .iter()
        .position(|f| f.name == spec.name)
        .or_else(|| flat.fields.iter().position(|f| form.rank(&f.name) > me))
        .unwrap_or(flat.fields.len());
    flat.fields.retain(|f| f.name != spec.name);
    for (i, v) in values.iter().enumerate() {
        flat.fields.insert(
            at + i,
            Field {
                name: spec.name.to_string(),
                dt: spec.dt.to_string(),
                value: v.clone(),
            },
        );
    }
}

/// Milliseconds since 1970 as a UTC date and time, such as `2026-12-07 05:23:01.364 UTC`.
pub fn format_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        ms.rem_euclid(1000)
    )
}

/// The current time in milliseconds since 1970.
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rfh2::{flat_to_xml, parse_flat};

    fn spec_of(form: &'static Form, name: &str) -> &'static Spec {
        form.specs.iter().find(|s| s.name == name).unwrap()
    }

    #[test]
    fn set_values_keeps_mq_order_and_other_fields() {
        let jms = form("jms").unwrap();
        let mut flat = parse_flat("<jms><Dst>queue:///A</Dst><Xyz>1</Xyz></jms>").unwrap();
        set_values(jms, &mut flat, spec_of(jms, "Pri"), &["4".into()]);
        set_values(jms, &mut flat, spec_of(jms, "Rto"), &["queue:///R".into()]);
        assert_eq!(
            flat_to_xml(&flat),
            "<jms><Dst>queue:///A</Dst><Rto>queue:///R</Rto><Pri dt='i4'>4</Pri><Xyz>1</Xyz></jms>"
        );
        // Empty removes it; a changed value stays in place.
        set_values(jms, &mut flat, spec_of(jms, "Rto"), &[]);
        set_values(jms, &mut flat, spec_of(jms, "Dst"), &["topic://t".into()]);
        assert_eq!(
            flat_to_xml(&flat),
            "<jms><Dst>topic://t</Dst><Pri dt='i4'>4</Pri><Xyz>1</Xyz></jms>"
        );
    }

    #[test]
    fn repeated_fields() {
        let psc = form("psc").unwrap();
        let mut flat =
            parse_flat("<psc><Command>RegSub</Command><Topic>a</Topic><QName>Q</QName></psc>")
                .unwrap();
        set_values(
            psc,
            &mut flat,
            spec_of(psc, "Topic"),
            &["a".into(), "b/#".into()],
        );
        set_values(
            psc,
            &mut flat,
            spec_of(psc, "RegOpt"),
            &["PersAsPub".into(), "NonPers".into()],
        );
        assert_eq!(values(&flat, "Topic"), ["a", "b/#"]);
        assert_eq!(
            flat_to_xml(&flat),
            "<psc><Command>RegSub</Command><Topic>a</Topic><Topic>b/#</Topic>\
             <RegOpt>PersAsPub</RegOpt><RegOpt>NonPers</RegOpt><QName>Q</QName></psc>"
        );
    }

    #[test]
    fn psc_shows_the_fields_for_its_command() {
        let psc = form("psc").unwrap();
        let flat = parse_flat("<psc><Command>Publish</Command><Filter>x</Filter></psc>").unwrap();
        assert!(psc.shows(spec_of(psc, "PubOpt"), &flat));
        assert!(!psc.shows(spec_of(psc, "RegOpt"), &flat));
        // Shown because it has a value.
        assert!(psc.shows(spec_of(psc, "Filter"), &flat));
    }

    #[test]
    fn checks() {
        let jms = form("jms").unwrap();
        let flat = parse_flat("<jms><Pri dt='i4'>12</Pri></jms>").unwrap();
        assert!(jms.check(&flat).unwrap_err().contains("jms.Pri (Priority)"));
        let flat = parse_flat("<jms><Tms dt='i8'>soon</Tms></jms>").unwrap();
        assert!(jms.check(&flat).is_err());
        let psc = form("psc").unwrap();
        let flat = parse_flat("<psc><Topic>t</Topic></psc>").unwrap();
        assert!(psc.check(&flat).unwrap_err().contains("Command"));
        let flat = parse_flat("<psc><Command>Publish</Command></psc>").unwrap();
        assert!(psc.check(&flat).unwrap_err().contains("topic"));
        let flat = parse_flat("<psc><Command>Publish</Command><Topic></Topic></psc>").unwrap();
        assert!(psc.check(&flat).unwrap_err().contains("enter a value"));
        let flat =
            parse_flat("<psc><Command>DeregSub</Command><RegOpt>DeregAll</RegOpt></psc>").unwrap();
        assert!(psc.check(&flat).is_ok());
    }

    #[test]
    fn millis_as_dates() {
        assert_eq!(format_millis(0), "1970-01-01 00:00:00.000 UTC");
        assert_eq!(
            format_millis(1_796_620_981_364),
            "2026-12-07 05:23:01.364 UTC"
        );
        assert_eq!(
            format_millis(951_782_400_000),
            "2000-02-29 00:00:00.000 UTC"
        );
    }
}
